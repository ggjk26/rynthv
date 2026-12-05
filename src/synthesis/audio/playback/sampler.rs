use crate::synthesis::audio::live::{LIVE_BLOCK_FRAMES, LiveAudio, LiveBlock};
use crate::synthesis::audio::metronome::MetronomeSampler;
use crate::synthesis::audio::{
    PlaybackSource,
    source::{TrackPlayback, VocalTrack},
};
use std::sync::{MutexGuard, RwLockReadGuard};

type Block<'a> = (usize, RwLockReadGuard<'a, LiveBlock>);

/// Read locks protect immutable block revisions for one device callback. A
/// normal callback touches one block; crossing its edge acquires its neighbour
/// once. No per-sample locking, Arc ownership changes or allocations occur.
pub(super) struct Sampler<'a> {
    source: &'a LiveAudio,
    current: Option<Block<'a>>,
    next: Option<Block<'a>>,
}

impl<'a> Sampler<'a> {
    pub fn new(source: &'a LiveAudio) -> Self {
        Self {
            source,
            current: None,
            next: None,
        }
    }

    /// Interpolation waits for the actual neighbouring block, rather than
    /// extending each block's final sample. Only the true project end holds.
    pub fn sample(&mut self, position: f64) -> Option<[f32; 2]> {
        let left = position.floor() as usize;
        if left >= self.source.total_frames() {
            return Some([0.0; 2]);
        }
        let index = left / LIVE_BLOCK_FRAMES;
        if self
            .current
            .as_ref()
            .is_none_or(|(block, _)| *block != index)
        {
            self.current = match self.next.take() {
                Some(next) if next.0 == index => Some(next),
                _ => Some((index, self.source.block(index)?)),
            };
        }
        let a = frame(&self.current.as_ref()?.1, left % LIVE_BLOCK_FRAMES)?;
        let fraction = position.fract();
        if fraction == 0.0 || left + 1 == self.source.total_frames() {
            return Some(a);
        }
        let right = left + 1;
        let b = if right / LIVE_BLOCK_FRAMES == index {
            frame(&self.current.as_ref()?.1, right % LIVE_BLOCK_FRAMES)?
        } else {
            if self.next.is_none() {
                self.next = Some((index + 1, self.source.block(index + 1)?));
            }
            frame(&self.next.as_ref()?.1, 0)?
        };
        Some(std::array::from_fn(|channel| {
            (f64::from(a[channel]) * (1.0 - fraction) + f64::from(b[channel]) * fraction) as f32
        }))
    }
}

struct TrackSampler<'a> {
    track: &'a VocalTrack,
    paths: smallvec::SmallVec<[Sampler<'a>; 2]>,
    render: MutexGuard<'a, TrackPlayback>,
}

impl<'a> TrackSampler<'a> {
    fn new(track: &'a VocalTrack, seek_serial: u64) -> Option<Self> {
        let mut render = track.render.try_lock().ok()?;
        if render.seek_serial != Some(seek_serial) {
            render.seek_serial = Some(seek_serial);
            render.position = None;
        }
        if let Some((effects, unison)) = track.control.settings() {
            render.chain.set(effects, unison);
        }
        Some(Self {
            track,
            render,
            paths: track
                .sources
                .iter()
                .map(|source| Sampler::new(source))
                .collect(),
        })
    }

    fn sample(&mut self, position: f64) -> Option<[f32; 2]> {
        let first = position.floor() as usize;
        let last = position.ceil() as usize;
        if self.render.position.is_some_and(|prior| {
            first.saturating_add(1) < prior || first > prior.saturating_add(48)
        }) {
            self.render.position = None;
        }
        let next = self.render.position.map_or(first, |prior| prior + 1);
        for frame in next..=last {
            let mut dry = [0.0; 2];
            for path in &mut self.paths {
                let sample = path.sample(frame as f64)?;
                dry[0] += sample[0];
                dry[1] += sample[1];
            }
            if self.render.position.is_none() {
                self.render.chain.seek(frame);
            }
            self.render.previous = self.render.current;
            self.render.current = self.render.chain.process(dry);
            self.render.position = Some(frame);
        }
        if self.render.position == Some(first) {
            return Some(self.render.current);
        }
        let fraction = position.fract() as f32;
        Some(std::array::from_fn(|channel| {
            let start = self.render.previous[channel];
            start + (self.render.current[channel] - start) * fraction
        }))
    }
}

impl Drop for TrackSampler<'_> {
    fn drop(&mut self) {
        self.track.control.publish(self.render.chain.meter());
    }
}

pub(super) struct MixSampler<'a> {
    source: &'a PlaybackSource,
    vocals: smallvec::SmallVec<[Sampler<'a>; 8]>,
    tracks: smallvec::SmallVec<[TrackSampler<'a>; 12]>,
    metronome: Option<MetronomeSampler<'a>>,
}

impl<'a> MixSampler<'a> {
    pub fn new(source: &'a PlaybackSource, seek_serial: u64) -> Self {
        Self {
            source,
            vocals: source.vocals.iter().map(|v| Sampler::new(v)).collect(),
            tracks: source
                .tracks
                .iter()
                .filter_map(|track| TrackSampler::new(track, seek_serial))
                .collect(),
            metronome: source.metronome.as_deref().map(MetronomeSampler::new),
        }
    }

    pub fn restart_loop(&mut self) -> bool {
        if self.tracks.len() != self.source.tracks.len() {
            return false;
        }
        for track in &mut self.tracks {
            track.render.position = None;
        }
        true
    }

    pub fn sample(&mut self, position: f64) -> Option<[f32; 2]> {
        let frame = position.floor() as usize;
        if self.tracks.len() != self.source.tracks.len()
            || self.source.pending.iter().any(|r| r.contains(&frame))
        {
            return None;
        }
        let mut output = [0.0; 2];
        for vocals in &mut self.vocals {
            let sample = vocals.sample(position)?;
            output[0] += sample[0];
            output[1] += sample[1];
        }
        for track in &mut self.tracks {
            let sample = track.sample(position)?;
            output[0] += sample[0];
            output[1] += sample[1];
        }
        for layer in &self.source.layers {
            let sample = layer.sample(position);
            output[0] += sample[0];
            output[1] += sample[1];
        }
        if let Some(piano) = &self.source.piano {
            let sample = piano.sample(position);
            output[0] += sample[0];
            output[1] += sample[1];
        }
        if let Some(metronome) = &mut self.metronome {
            let click = metronome.sample(position);
            output[0] += click;
            output[1] += click;
        }
        Some(output)
    }
}

fn frame(block: &LiveBlock, frame: usize) -> Option<[f32; 2]> {
    match block {
        LiveBlock::Pending => None,
        LiveBlock::Silence => Some([0.0; 2]),
        LiveBlock::Pcm(samples) => Some([samples[frame * 2], samples[frame * 2 + 1]]),
    }
}
