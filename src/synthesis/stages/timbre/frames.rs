//! Current-owner frame conditioning, projected only as the stream consumes it.
use std::{ops::Range, sync::OnceLock};

use crate::synthesis::{
    inference::Sequence,
    stages::f0::features::ExpandedFeatures,
    voice::{Result, VoiceError},
};

use super::TimbreNetwork;

const BLOCK_FRAMES: usize = 256;

/// Frame conditions shared by all cursors of one immutable owner revision.
/// The blocks contain independent projection results, never recurrent state or
/// a previous edit's synthesis result. Dropping the prepared owner releases all.
pub struct PreparedTimbreFrames {
    expanded: ExpandedFeatures,
    channels: usize,
    pub(super) note_frames: Vec<usize>,
    blocks: Vec<OnceLock<FeatureBlock>>,
}

struct FeatureBlock {
    convolutional: Sequence,
    pointwise: Option<Sequence>,
}

impl FeatureBlock {
    fn branch(&self, pointwise: bool) -> Result<&Sequence> {
        if pointwise {
            self.pointwise.as_ref().ok_or_else(|| VoiceError::new(
                "16-child mean requires a distinct pointwise feature branch",
            ))
        } else {
            Ok(&self.convolutional)
        }
    }
}

impl PreparedTimbreFrames {
    pub(super) fn new(
        expanded: ExpandedFeatures,
        channels: usize,
        note_frames: Vec<usize>,
    ) -> Self {
        let blocks = (0..expanded.frames.div_ceil(BLOCK_FRAMES))
            .map(|_| OnceLock::new())
            .collect();
        Self {
            expanded,
            channels,
            note_frames,
            blocks,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.expanded.frames
    }

    pub(super) fn pointwise_rows(
        &self, network: &TimbreNetwork<'_>, range: Range<usize>,
    ) -> Result<Sequence> {
        self.branch_rows(network, range, true)
    }

    pub(super) fn rows(
        &self, network: &TimbreNetwork<'_>, range: Range<usize>,
    ) -> Result<Sequence> {
        self.branch_rows(network, range, false)
    }

    fn branch_rows(
        &self, network: &TimbreNetwork<'_>, range: Range<usize>, pointwise: bool,
    ) -> Result<Sequence> {
        if range.start > range.end || range.end > self.len() {
            return Err(VoiceError::new("Timbre feature interval is out of bounds"));
        }
        if pointwise && network.sampler.ppg_mean.is_none() {
            return Err(VoiceError::new("Timbre stream has no PPG mean projection"));
        }
        let mut values = Vec::with_capacity(range.len() * self.channels);
        let mut position = range.start;
        while position < range.end {
            let index = position / BLOCK_FRAMES;
            let block_start = index * BLOCK_FRAMES;
            let block_end = (block_start + BLOCK_FRAMES).min(self.len());
            let slot = &self.blocks[index];
            if slot.get().is_none() {
                crate::synthesis::execution::checkpoint()?;
                // Both branches use exactly the same absolute read interval
                // and the real convolution support of the full owner.
                let projected = network.feature_network
                    .project_range(&self.expanded, block_start..block_end)?;
                let block = make_block(
                    projected, self.channels, network.sampler.ppg_mean.is_some(),
                )?;
                // Publish both heads together. A canceled or invalid
                // projection cannot leave one head cached without the other.
                let _ = slot.set(block);
            }
            let block = slot.get().expect("projected block was published above");
            let end = range.end.min(block_end);
            append_slice(&mut values, block, pointwise, position - block_start..end - block_start)?;
            position = end;
        }
        Sequence::new(range.len(), self.channels, values)
    }
}

fn make_block(
    projected: crate::synthesis::stages::f0::features::FrameConditioning,
    channels: usize,
    keep_pointwise: bool,
) -> Result<FeatureBlock> {
    let frames = projected.frames;
    let checked = |values: Vec<f32>| -> Result<Sequence> {
        if values.iter().any(|value| !value.is_finite()) {
            return Err(VoiceError::new("Invalid timbre projected feature value"));
        }
        Sequence::new(frames, channels, values)
    };
    let convolutional = checked(projected.convolutional)?;
    let pointwise = if keep_pointwise {
        Some(checked(projected.pointwise.ok_or_else(|| VoiceError::new(
            "16-child mean requires a distinct pointwise feature branch",
        ))?)?)
    } else {
        None
    };
    Ok(FeatureBlock { convolutional, pointwise })
}

fn append_slice(
    output: &mut Vec<f32>, block: &FeatureBlock, pointwise: bool, range: Range<usize>,
) -> Result<()> {
    let rows = block.branch(pointwise)?;
    if range.start > range.end || range.end > rows.frames {
        return Err(VoiceError::new("Timbre cached feature slice is out of bounds"));
    }
    output.extend_from_slice(&rows.values[range.start * rows.channels..range.end * rows.channels]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthesis::stages::f0::features::FrameConditioning;

    fn projected(start: usize, frames: usize) -> FrameConditioning {
        FrameConditioning {
            frames,
            convolutional: (start..start+frames).map(|i| i as f32).collect(),
            pointwise: Some((start..start+frames).map(|i| 1000.0 + i as f32).collect()),
        }
    }

    #[test]
    fn both_heads_keep_distinct_absolute_rows_across_cache_boundaries() {
        let first = make_block(projected(0, 256), 1, true).unwrap();
        let second = make_block(projected(256, 23), 1, true).unwrap();
        for pointwise in [false, true] {
            let mut values = Vec::new();
            append_slice(&mut values, &first, pointwise, 251..256).unwrap();
            append_slice(&mut values, &second, pointwise, 0..9).unwrap();
            let offset = if pointwise { 1000.0 } else { 0.0 };
            assert_eq!(values, (251..265).map(|i| offset + i as f32).collect::<Vec<_>>());
        }
    }

    #[test]
    fn absent_or_invalid_required_mean_cannot_publish_half_a_block() {
        let mut rows = projected(0, 2);
        rows.pointwise = None;
        assert!(make_block(rows, 1, true).is_err());
        let mut rows = projected(0, 2);
        rows.pointwise = Some(vec![f32::NAN; 2]);
        assert!(make_block(rows, 1, true).is_err());
        let block = make_block(projected(0, 2), 1, false).unwrap();
        assert!(block.pointwise.is_none());
        assert!(block.branch(true).is_err());
        assert_eq!(block.branch(false).unwrap().values, vec![0.0, 1.0]);
    }
}
