//! Four independent frames by eight independent output channels. The reduction
//! dimension always traverses taps, then inputs; no horizontal sum or FMA.

mod compact;
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod neon;
mod parallel;
#[cfg(not(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
)))]
mod scalar;
#[cfg(target_arch = "x86_64")]
mod sse2;

use super::{
    ConvolutionConfig, ConvolutionError,
    packing::{OUTPUT_BLOCK, PackedWeights},
};
use crate::synthesis::execution::{self, Cancellation};
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
use neon::{Output, accumulate_four, accumulate_one};
#[cfg(not(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
)))]
use scalar::{Output, accumulate_four, accumulate_one};
#[cfg(target_arch = "x86_64")]
use sse2::{Output, accumulate_four, accumulate_one};

impl PackedWeights {
    pub(super) fn execute_pending(
        &self,
        config: ConvolutionConfig,
        pending: &[f32],
        output: &mut [f32],
        bias: Option<&[f32]>,
    ) -> Result<(), ConvolutionError> {
        let cancellation = execution::current();
        if execution::kernel() == crate::synthesis::inference::quantized::Kernel::NativeFixed {
            if let Some(taps) = self.native_taps() {
                // Each tap has its own fixed-point scale and saturation.
                // Accumulate dequantized tap results in serialized order.
                // Do not enter the packed float path for these diagnostics.
                let inputs = self.input_channels();
                let outputs = self.output_channels();
                for (frame, row) in output.chunks_exact_mut(outputs).enumerate() {
                    check_cancelled(cancellation.as_ref())?;
                    row.fill(0.0);
                    for (tap, matrix) in taps.iter().enumerate() {
                        if let Some(input) = source_row(pending, frame, tap, inputs, config) {
                            matrix.execute_accumulate(input, row)?;
                        }
                    }
                    if let Some(bias) = bias {
                        for (value, &offset) in row.iter_mut().zip(bias) {
                            *value += offset;
                        }
                    }
                }
                return Ok(());
            }
        }
        let macs_per_frame = self
            .input_channels()
            .saturating_mul(self.output_channels())
            .saturating_mul(config.kernel);
        parallel::for_frames(
            output,
            self.output_channels(),
            macs_per_frame,
            |first, target| {
                self.execute_frames(config, pending, first, target, bias, cancellation.as_ref())
            },
        )
    }

    fn execute_frames(
        &self,
        config: ConvolutionConfig,
        pending: &[f32],
        first_frame: usize,
        output: &mut [f32],
        bias: Option<&[f32]>,
        cancellation: Option<&Cancellation>,
    ) -> Result<(), ConvolutionError> {
        let inputs = self.input_channels();
        let outputs = self.output_channels();
        let frames = output.len() / outputs;
        let Some(blocks) = self.blocks() else {
            return self.execute_compact(config, pending, first_frame, output, bias, cancellation);
        };
        for (block, weights) in blocks.enumerate() {
            check_cancelled(cancellation)?;
            let channel = block * OUTPUT_BLOCK;
            let width = (outputs - channel).min(OUTPUT_BLOCK);
            let bias = bias.map(|values| Output::load(&values[channel..channel + width]));
            let mut frame = 0;
            while frames - frame >= 4 {
                if frame.is_multiple_of(32) {
                    check_cancelled(cancellation)?;
                }
                let mut sums = [Output::zero(); 4];
                for (tap, weights) in weights.chunks_exact(inputs * OUTPUT_BLOCK).enumerate() {
                    let rows: [_; 4] = std::array::from_fn(|row| {
                        source_row(pending, first_frame + frame + row, tap, inputs, config)
                    });
                    if let [Some(a), Some(b), Some(c), Some(d)] = rows {
                        accumulate_four(weights, [a, b, c, d], &mut sums);
                    } else {
                        // Missing right-padding rows contribute nothing.
                        // Actual left-padding zero rows still pass through
                        // the multiply/add loop.
                        for (sum, row) in sums.iter_mut().zip(rows) {
                            if let Some(row) = row {
                                accumulate_one(weights, row, sum);
                            }
                        }
                    }
                }
                for (row, mut sum) in sums.into_iter().enumerate() {
                    if let Some(bias) = bias {
                        sum.add(bias);
                    }
                    let start = (frame + row) * outputs + channel;
                    sum.store(&mut output[start..start + width]);
                }
                frame += 4;
            }
            for frame in frame..frames {
                let mut sum = Output::zero();
                for (tap, weights) in weights.chunks_exact(inputs * OUTPUT_BLOCK).enumerate() {
                    if let Some(row) = source_row(pending, first_frame + frame, tap, inputs, config)
                    {
                        accumulate_one(weights, row, &mut sum);
                    }
                }
                if let Some(bias) = bias {
                    sum.add(bias);
                }
                let start = frame * outputs + channel;
                sum.store(&mut output[start..start + width]);
            }
        }
        check_cancelled(cancellation)
    }

    fn execute_compact(
        &self,
        config: ConvolutionConfig,
        pending: &[f32],
        first: usize,
        output: &mut [f32],
        bias: Option<&[f32]>,
        cancellation: Option<&Cancellation>,
    ) -> Result<(), ConvolutionError> {
        let inputs = self.input_channels();
        let outputs = self.output_channels();
        // Four frames share each decoded weight vector. Preserve per-frame
        // tap/input order, including the distinction between missing padding
        // and actual zero-valued input rows.
        let frames = output.len() / outputs;
        let mut frame = 0;
        while frames - frame >= 4 {
            if frame.is_multiple_of(32) { check_cancelled(cancellation)?; }
            for channel in (0..outputs).step_by(OUTPUT_BLOCK) {
                let width = (outputs - channel).min(OUTPUT_BLOCK);
                let block = channel / OUTPUT_BLOCK;
                let mut sums = [[0.0; OUTPUT_BLOCK];4];
                for tap in 0..config.kernel {
                    let rows: [_;4] = std::array::from_fn(|i|
                        source_row(pending, first + frame + i, tap, inputs, config));
                    let (weights, scales) = self.compact_tap(block,tap);
                    if let [Some(a),Some(b),Some(c),Some(d)] = rows {
                        compact::accumulate_four(weights, scales, [a,b,c,d], &mut sums);
                    } else {
                        for (sum,row) in sums.iter_mut().zip(rows) {
                            if let Some(row) = row {
                                compact::accumulate(weights,scales,row,sum);
                            }
                        }
                    }
                }
                for (i,sum) in sums.iter().enumerate() {
                    let start = (frame+i)*outputs+channel;
                    for (lane,target) in output[start..start+width].iter_mut().enumerate() {
                        *target = sum[lane] + bias.map_or(0.0, |b| b[channel+lane]);
                    }
                }
            }
            frame += 4;
        }
        let first = first + frame;
        for (frame, output) in output[frame*outputs..].chunks_exact_mut(outputs).enumerate() {
            if frame.is_multiple_of(32) {
                check_cancelled(cancellation)?;
            }
            for (block, target) in output.chunks_mut(OUTPUT_BLOCK).enumerate() {
                let mut sum = [0.0; OUTPUT_BLOCK];
                for tap in 0..config.kernel {
                    if let Some(row) = source_row(pending, first + frame, tap, inputs, config) {
                        let (weights, scales) = self.compact_tap(block, tap);
                        compact::accumulate(weights, scales, row, &mut sum);
                    }
                }
                let start = block * OUTPUT_BLOCK;
                for (lane, sample) in target.iter_mut().enumerate() {
                    *sample = sum[lane] + bias.map_or(0.0, |bias| bias[start + lane]);
                }
            }
        }
        check_cancelled(cancellation)
    }

    /// Transpose overlap-add calls this in chronological frame/tap order, with
    /// each destination already containing its bias and earlier contributions.
    pub(super) fn accumulate(&self, tap: usize, source: &[f32], target: &mut [f32]) {
        let tap_start = tap * self.input_channels() * OUTPUT_BLOCK;
        let tap_end = tap_start + self.input_channels() * OUTPUT_BLOCK;
        if let Some(blocks) = self.blocks() {
            for (weights, target) in blocks.zip(target.chunks_mut(OUTPUT_BLOCK)) {
                let mut sum = Output::load(target);
                accumulate_one(&weights[tap_start..tap_end], source, &mut sum);
                sum.store(target);
            }
        } else {
            for (block, target) in target.chunks_mut(OUTPUT_BLOCK).enumerate() {
                let mut sum = [0.0; OUTPUT_BLOCK];
                sum[..target.len()].copy_from_slice(target);
                let (weights, scales) = self.compact_tap(block, tap);
                compact::accumulate(weights, scales, source, &mut sum);
                target.copy_from_slice(&sum[..target.len()]);
            }
        }
    }
}

#[inline]
fn check_cancelled(cancellation: Option<&Cancellation>) -> Result<(), ConvolutionError> {
    if cancellation.is_some_and(Cancellation::is_cancelled) {
        Err(ConvolutionError::Cancelled)
    } else {
        Ok(())
    }
}

#[inline]
fn source_row(
    pending: &[f32],
    frame: usize,
    tap: usize,
    inputs: usize,
    config: ConvolutionConfig,
) -> Option<&[f32]> {
    // execute_pending checks the largest frame/tap address before calling us.
    let start = (frame * config.stride + tap * config.dilation) * inputs;
    pending.get(start..start + inputs)
}
