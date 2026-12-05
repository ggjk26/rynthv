//! Immutable weights packed by output lanes for temporal convolution.

use super::{DenseMatrix, MatrixError};
use std::sync::Arc;

pub(super) const OUTPUT_BLOCK: usize = 8;

#[derive(Clone)]
pub(super) struct PackedWeights {
    input_channels: usize,
    output_channels: usize,
    block_length: usize,
    values: PackedValues,
    // Preserve tap order and original quantized codes for diagnostic execution.
    native_taps: Option<Arc<[crate::synthesis::inference::affine::Affine]>>,
}

#[derive(Clone)]
enum PackedValues {
    Float(Arc<[f32]>),
    Compact {
        values: Arc<[i8]>,
        scales: Arc<[[f32; OUTPUT_BLOCK]]>,
    },
}

impl PackedWeights {
    pub(super) fn new(taps: &[DenseMatrix]) -> Result<Self, MatrixError> {
        let input_channels = taps[0].columns();
        let output_channels = taps[0].rows();
        let tap_length = input_channels
            .checked_mul(OUTPUT_BLOCK)
            .ok_or(MatrixError::InvalidShape)?;
        let block_length = taps
            .len()
            .checked_mul(tap_length)
            .ok_or(MatrixError::InvalidShape)?;
        let blocks = output_channels.div_ceil(OUTPUT_BLOCK);
        let length = blocks
            .checked_mul(block_length)
            .ok_or(MatrixError::InvalidShape)?;
        let values = if taps.iter().all(|tap| tap.compact(0).is_some()) {
            let mut values = vec![0; length];
            let mut scales = vec![[0.0; OUTPUT_BLOCK]; blocks * taps.len()];
            for (block, target) in values.chunks_exact_mut(block_length).enumerate() {
                let first = block * OUTPUT_BLOCK;
                let count = (output_channels - first).min(OUTPUT_BLOCK);
                for (tap, matrix) in taps.iter().enumerate() {
                    let offset = tap * tap_length;
                    let group = &mut scales[block * taps.len() + tap];
                    for (lane, scale) in group.iter_mut().take(count).enumerate() {
                        let (row, gain) = matrix.compact(first + lane).expect("i8 tap");
                        *scale = gain;
                        for (input, &weight) in row.iter().enumerate() {
                            target[offset + input * OUTPUT_BLOCK + lane] = weight;
                        }
                    }
                }
            }
            PackedValues::Compact {
                values: values.into(),
                scales: scales.into(),
            }
        } else {
            let mut values = vec![0.0; length];
            for (block, target) in values.chunks_exact_mut(block_length).enumerate() {
                let first = block * OUTPUT_BLOCK;
                let count = (output_channels - first).min(OUTPUT_BLOCK);
                for (tap, matrix) in taps.iter().enumerate() {
                    let offset = tap * tap_length;
                    for lane in 0..count {
                        for (input, weight) in matrix.row(first + lane).enumerate() {
                            target[offset + input * OUTPUT_BLOCK + lane] = weight;
                        }
                    }
                }
            }
            PackedValues::Float(values.into())
        };
        let native_taps = if taps.iter().any(|tap| tap.quantization().is_some()) {
            Some(taps.iter().cloned().map(|tap| crate::synthesis::inference::affine::Affine::new(tap, None))
                .collect::<Result<Vec<_>, _>>()?.into())
        } else { None };
        Ok(Self {
            native_taps,
            input_channels,
            output_channels,
            block_length,
            values,
        })
    }

    pub(super) fn native_taps(&self) -> Option<&[crate::synthesis::inference::affine::Affine]> {
        self.native_taps.as_deref()
    }

    pub(super) fn input_channels(&self) -> usize {
        self.input_channels
    }
    pub(super) fn output_channels(&self) -> usize {
        self.output_channels
    }

    pub(super) fn blocks(&self) -> Option<std::slice::ChunksExact<'_, f32>> {
        let PackedValues::Float(values) = &self.values else {
            return None;
        };
        Some(values.chunks_exact(self.block_length))
    }

    pub(super) fn compact_tap(&self, block: usize, tap: usize) -> (&[i8], &[f32; OUTPUT_BLOCK]) {
        let PackedValues::Compact { values, scales } = &self.values else {
            unreachable!("floating-point convolution has no compact taps");
        };
        let tap_length = self.input_channels * OUTPUT_BLOCK;
        let start = block * self.block_length + tap * tap_length;
        (
            &values[start..start + tap_length],
            &scales[start / tap_length],
        )
    }
}
