//! Transposed temporal convolution with ordered tap overlap-add.

use super::{Convolution, ConvolutionError, MatrixError, DenseMatrix, Affine, device, Arc, OnceLock};

use crate::synthesis::{execution, inference::quantized::Kernel, tuning};

pub const TRANSPOSED_CONVOLUTION_TYPE_ID: [u8; 16] = [
    0xbd, 0x96, 0x2b, 0x2e, 0x4a, 0x96, 0x75, 0x93, 0xb0, 0xfd, 0xdc, 0x63, 0x89, 0x97, 0x19, 0x1c,
];

/// Transposed convolution shares the same tap layout and five-word config as
/// ordinary convolution, but crops output boundaries instead of padding input.
#[derive(Clone)]
pub struct TransposedConvolution {
    inner: Convolution,
    device_projection: Arc<OnceLock<Affine>>,
}

impl TransposedConvolution {
    pub fn from_convolution(inner: Convolution) -> Self {
        Self { inner, device_projection: Arc::new(OnceLock::new()) }
    }

    pub fn input_channels(&self) -> usize {
        self.inner.input_channels()
    }

    pub fn output_channels(&self) -> usize {
        self.inner.output_channels()
    }

    pub fn output_frames(&self, frames: usize) -> Result<usize, ConvolutionError> {
        Ok(self
            .uncropped_frames(frames)?
            .saturating_sub(self.inner.config.padding * 2))
    }

    fn uncropped_frames(&self, frames: usize) -> Result<usize, ConvolutionError> {
        if frames == 0 {
            return Ok(0);
        }
        (frames - 1)
            .checked_mul(self.inner.config.stride)
            .and_then(|frames| frames.checked_add(self.inner.config.receptive_frames().ok()?))
            .ok_or(MatrixError::InvalidShape.into())
    }

    // Project each input into all tap/output pairs at once. Bias belongs
    // to the destination timeline, not to individual tap projections.
    fn projection(&self) -> Result<&Affine, MatrixError> {
        if let Some(op) = self.device_projection.get() { return Ok(op); }
        let op = &self.inner;
        let inputs = op.input_channels();
        let outputs = op.output_channels();
        let rows = outputs.checked_mul(op.config.kernel).ok_or(MatrixError::InvalidShape)?;
        let count = rows.checked_mul(inputs).ok_or(MatrixError::InvalidShape)?;
        let mut values = vec![0.0; count];
        let lanes = super::packing::OUTPUT_BLOCK;
        if let Some(blocks) = op.weights.blocks() {
            for (block, weights) in blocks.enumerate() {
                for (i, weights) in weights.chunks_exact(lanes).enumerate() {
                    let tap = i / inputs;
                    let channel = i % inputs;
                    for (lane, &weight) in weights.iter().enumerate() {
                        let output = block * lanes + lane;
                        if output < outputs {
                            values[(tap * outputs + output) * inputs + channel] = weight;
                        }
                    }
                }
            }
        } else {
            for block in 0..outputs.div_ceil(lanes) {
                for tap in 0..op.config.kernel {
                    let (weights, scales) = op.weights.compact_tap(block, tap);
                    for (channel, row) in weights.chunks_exact(lanes).enumerate() {
                        for (lane, &weight) in row.iter().enumerate() {
                            let output = block * lanes + lane;
                            if output < outputs {
                                values[(tap * outputs + output) * inputs + channel] =
                                    f32::from(weight) * scales[lane];
                            }
                        }
                    }
                }
            }
        }
        let affine = Affine::new(DenseMatrix::from_float(rows, inputs, values.into())?, None)?;
        let _ = self.device_projection.set(affine);
        Ok(self.device_projection.get().expect("initialized transpose projection"))
    }

    pub fn stream(&self) -> TransposedConvolutionStream {
        TransposedConvolutionStream {
            operator: self.clone(),
            pending: Vec::new(),
            origin: 0,
            input_frames: 0,
            finished: false,
        }
    }

    pub fn execute(&self, input: &[f32]) -> Result<Vec<f32>, ConvolutionError> {
        self.stream().process(input, true)
    }
}

/// Retains only overlap output rows, including the right crop until finalization.
#[derive(Clone)]
pub struct TransposedConvolutionStream {
    operator: TransposedConvolution,
    pending: Vec<f32>,
    origin: usize,
    input_frames: usize,
    finished: bool,
}

impl TransposedConvolutionStream {
    pub fn reset(&mut self) {
        self.pending.clear();
        self.origin = 0;
        self.input_frames = 0;
        self.finished = false;
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn pending_frames(&self) -> usize {
        self.pending.len() / self.operator.output_channels()
    }

    fn try_device(&mut self, input: &[f32]) -> Result<bool, ConvolutionError> {
        let op = &self.operator.inner;
        let inputs = op.input_channels();
        let outputs = op.output_channels();
        let frames = input.len() / inputs;
        if frames < 8 || execution::kernel() != Kernel::Precise || execution::reference_dsp()
            || tuning::active().backend == tuning::Backend::Cpu { return Ok(false); }
        let rows = outputs.checked_mul(op.config.kernel).ok_or(MatrixError::InvalidShape)?;
        let macs = rows.checked_mul(inputs).ok_or(MatrixError::InvalidShape)?;
        if macs > 8 * 1024 * 1024 || frames.saturating_mul(macs) < 16 * 1024 * 1024
            || self.pending.len() > 4 * 1024 * 1024 { return Ok(false); }
        let cancellation = execution::current();
        let check = || if cancellation.as_ref().is_some_and(execution::Cancellation::is_cancelled) {
            Err(ConvolutionError::Cancelled)
        } else { Ok(()) };
        check()?;
        let projection = self.operator.projection()?;
        let chunk = (4 * 1024 * 1024 / rows.max(inputs)).max(1).min(frames);
        let mut pending = self.pending.clone();
        let mut projected = Vec::new();
        let mut cpu = vec![0.0; outputs];
        for first in (0..frames).step_by(chunk) {
            check()?;
            let count = chunk.min(frames - first);
            projected.resize(count * rows, 0.0);
            let source = &input[first * inputs..(first + count) * inputs];
            let success = device::run(projection, source, &mut projected);
            check()?;
            if !success { return Ok(false); }
            for local in [0, count / 2, count - 1] {
                let row = &source[local * inputs..(local + 1) * inputs];
                for tap in 0..op.config.kernel {
                    cpu.fill(0.0);
                    op.weights.accumulate(tap, row, &mut cpu);
                    let offset = local * rows + tap * outputs;
                    if cpu.iter().zip(&projected[offset..offset + outputs]).any(|(&a, &b)|
                        !a.is_finite() || !b.is_finite() || (a-b).abs() > 2e-4 + 2e-4*a.abs()) {
                        return Ok(false);
                    }
                }
            }
            add_projected(op, &mut pending, self.origin, self.input_frames + first, &projected);
        }
        check()?;
        if pending.iter().any(|v| !v.is_finite()) { return Ok(false); }
        self.pending = pending;
        Ok(true)
    }

    pub fn process(
        &mut self,
        input: &[f32],
        final_chunk: bool,
    ) -> Result<Vec<f32>, ConvolutionError> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("op.transposed_convolution");
        if self.finished {
            return Err(ConvolutionError::Finished);
        }
        let op = &self.operator.inner;
        let frames = op.input_frames(input)?;
        let count = self
            .input_frames
            .checked_add(frames)
            .ok_or(MatrixError::InvalidShape)?;
        let extent = self.operator.uncropped_frames(count)?;
        let output_channels = op.output_channels();
        let length = extent
            .checked_sub(self.origin)
            .and_then(|frames| frames.checked_mul(output_channels))
            .ok_or(MatrixError::InvalidShape)?;
        let stable = if final_chunk {
            extent
        } else {
            count
                .checked_mul(op.config.stride)
                .ok_or(MatrixError::InvalidShape)?
        };
        let previous_length = self.pending.len();
        self.pending.resize(length, 0.0);
        // Unlike ordinary convolution, the transpose operation initializes
        // each new output row with bias BEFORE adding matrix contributions.
        if let Some(bias) = &op.bias {
            for row in self.pending[previous_length..].chunks_exact_mut(output_channels) {
                row.copy_from_slice(bias);
            }
        }
        {
            #[cfg(feature = "synth-profile")]
            let _profile = crate::synthesis::profiling::span("kernel.transposed_convolution");
            // GPU attempts are transactional: preserve existing overlap
            // and bias until every projection chunk passes validation.
            if !self.try_device(input)? {
                let op = &self.operator.inner;
                let cancellation = execution::current();
                for (frame, source) in input.chunks_exact(op.input_channels()).enumerate() {
                    if frame.is_multiple_of(32) && cancellation.as_ref().is_some_and(execution::Cancellation::is_cancelled) {
                        return Err(ConvolutionError::Cancelled);
                    }
                    for tap in 0..op.config.kernel {
                        let target_frame =
                            (self.input_frames + frame) * op.config.stride + tap * op.config.dilation;
                        let offset = (target_frame - self.origin) * output_channels;
                        let target = &mut self.pending[offset..offset + output_channels];
                        op.weights.accumulate(tap, source, target);
                    }
                }
            }
        }
        self.input_frames = count;
        // Reborrow after the mutable device/overlap operation. The earlier
        // reference to the operator must not span try_device(&mut self).
        let op = &self.operator.inner;
        let end = stable.saturating_sub(op.config.padding);
        let start = self.origin.max(op.config.padding);
        let output = if end > start {
            self.pending
                [(start - self.origin) * output_channels..(end - self.origin) * output_channels]
                .to_vec()
        } else {
            Vec::new()
        };
        if final_chunk {
            self.pending.clear();
            self.finished = true;
        } else {
            let consumed = end.max(op.config.padding.min(stable)).max(self.origin);
            self.pending
                .drain(..(consumed - self.origin) * output_channels);
            self.origin = consumed;
        }
        Ok(output)
    }
}


/// Keep the original chronological frame/tap overlap order and crop clock.
/// Each projected tap is summed into an already bias-initialized row.
fn add_projected(op: &Convolution, pending: &mut [f32], origin: usize, first: usize, projected: &[f32]) {
    let outputs = op.output_channels();
    let rows = outputs * op.config.kernel;
    for (frame, source) in projected.chunks_exact(rows).enumerate() {
        for (tap, values) in source.chunks_exact(outputs).enumerate() {
            let target = ((first + frame) * op.config.stride + tap * op.config.dilation - origin) * outputs;
            for (dst, &value) in pending[target..target + outputs].iter_mut().zip(values) {
                *dst += value;
            }
        }
    }
}

#[cfg(test)]
mod device_tests {
    use super::*;
    use super::super::ConvolutionConfig;

    #[test]
    fn projected_taps_match_original_overlap_and_bias() {
        for compact in [false, true] {
            for (stride, padding, dilation) in [(1,0,1), (2,1,1), (3,2,2)] {
                let (inputs, outputs, frames) = (5, 11, 19);
                let taps = (0..3).map(|tap| {
                    if compact {
                        let data: Vec<u8> = (0..inputs*outputs).map(|i| ((i*37+tap*19)%251) as u8).collect();
                        DenseMatrix::from_quantized(outputs, inputs, 8, 7, &vec![0.1; outputs], &data).unwrap()
                    } else {
                        let data: Vec<f32> = (0..inputs*outputs).map(|i| ((i+tap*13) as f32*0.37).sin()*0.1).collect();
                        DenseMatrix::from_float(outputs, inputs, data.into()).unwrap()
                    }
                }).collect();
                let op = TransposedConvolution::from_convolution(Convolution::new(
                    ConvolutionConfig { kernel: 3, stride, padding, dilation },
                    taps, Some(vec![0.012; outputs].into())).unwrap());
                let input: Vec<f32> = (0..frames*inputs).map(|i| (i as f32*0.11).sin()).collect();
                let mut pending = vec![0.012; op.uncropped_frames(frames).unwrap()*outputs];
                let affine = op.projection().unwrap();
                let clone = op.clone();
                assert!(std::ptr::eq(affine, clone.projection().unwrap()));
                for first in (0..frames).step_by(4) {
                    let count = 4.min(frames-first);
                    let mut projected = vec![0.0; count*outputs*3];
                    affine.execute_batch(&input[first*inputs..(first+count)*inputs], &mut projected, count).unwrap();
                    add_projected(&op.inner, &mut pending, 0, first, &projected);
                }
                let cropped = &pending[padding*outputs..pending.len()-padding*outputs];
                let expected = op.execute(&input).unwrap();
                assert_eq!(cropped.len(), expected.len());
                assert!(cropped.iter().zip(expected).all(|(a,b)| (a-b).abs()<1e-5),
                    "compact={compact}, stride={stride}, padding={padding}, dilation={dilation}");
            }
        }
    }
}
