//! Temporal convolution with ordered matrix taps, stride and zero padding.

mod kernel;
mod packing;
mod stream;
mod transpose;

pub use stream::ConvolutionStream;
pub use transpose::{
    TRANSPOSED_CONVOLUTION_TYPE_ID, TransposedConvolution, TransposedConvolutionStream,
};

use std::{fmt, sync::{Arc, OnceLock}};

use super::{affine::{Affine, device}, matrix::{DenseMatrix, MatrixError, check_length}};
use packing::PackedWeights;

pub const CONVOLUTION_TYPE_ID: [u8; 16] = [
    0x6d, 0xf2, 0xee, 0x48, 0x5c, 0xad, 0xe1, 0x27, 0xdf, 0x03, 0x0b, 0x97, 0x91, 0x87, 0xcc, 0x1a,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConvolutionConfig {
    pub kernel: usize,
    pub stride: usize,
    pub padding: usize,
    pub dilation: usize,
}

impl ConvolutionConfig {
    /// The payload excludes the resource's 16-byte module type prefix.
    pub fn parse(payload: &[u8]) -> Result<Self, ConvolutionError> {
        if payload.len() != 20 {
            return Err(ConvolutionError::InvalidConfig("expected five u32 words"));
        }
        let mut words = [0; 5];
        for (word, bytes) in words.iter_mut().zip(payload.as_chunks::<4>().0.iter()) {
            *word = u32::from_le_bytes(*bytes) as usize;
        }
        if words[4] != 1 {
            return Err(ConvolutionError::InvalidConfig("last word must be one"));
        }
        let config = Self {
            kernel: words[0],
            stride: words[1],
            padding: words[2],
            dilation: words[3],
        };
        config.validate()?;
        Ok(config)
    }

    fn validate(self) -> Result<(), ConvolutionError> {
        if self.kernel == 0 || self.stride == 0 || self.dilation == 0 {
            return Err(ConvolutionError::InvalidConfig(
                "zero kernel, stride or dilation",
            ));
        }
        // The queue consumer needs overlapping or adjacent windows.
        if self.stride > self.receptive_frames()? {
            return Err(ConvolutionError::InvalidConfig(
                "stride exceeds receptive window",
            ));
        }
        self.padding
            .checked_mul(2)
            .ok_or(MatrixError::InvalidShape)?;
        Ok(())
    }

    pub fn receptive_frames(self) -> Result<usize, ConvolutionError> {
        self.kernel
            .checked_sub(1)
            .and_then(|n| n.checked_mul(self.dilation))
            .and_then(|n| n.checked_add(1))
            .ok_or(MatrixError::InvalidShape.into())
    }

    fn available_outputs(self, frames: usize) -> Result<usize, ConvolutionError> {
        Ok(frames
            .checked_sub(self.receptive_frames()?)
            .map_or(0, |n| n / self.stride + 1))
    }
}

#[derive(Debug)]
pub enum ConvolutionError {
    InvalidConfig(&'static str),
    Matrix(MatrixError),
    Finished,
    Cancelled,
    Parallel(String),
}

impl From<MatrixError> for ConvolutionError {
    fn from(value: MatrixError) -> Self {
        Self::Matrix(value)
    }
}

impl fmt::Display for ConvolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(f, "Invalid convolution: {message}"),
            Self::Matrix(error) => error.fmt(f),
            Self::Finished => f.write_str("Convolution stream has already been finalized"),
            Self::Cancelled => f.write_str("Synthesis cancelled"),
            Self::Parallel(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ConvolutionError {}

/// Immutable, shared CPU weights, packed once across independent output channels.
/// Every output accumulates taps in order, then input channels within each tap.
#[derive(Clone)]
pub struct Convolution {
    config: ConvolutionConfig,
    weights: PackedWeights,
    bias: Option<Arc<[f32]>>,
    // Lazily decode only GPU-eligible layers; stream clones share the ID
    // and the immutable lowered weights used by the device cache.
    device_affine: Arc<OnceLock<Affine>>,
}

impl Convolution {
    pub fn new(
        config: ConvolutionConfig,
        taps: Vec<DenseMatrix>,
        bias: Option<Arc<[f32]>>,
    ) -> Result<Self, ConvolutionError> {
        config.validate()?;
        check_length("convolution taps", config.kernel, taps.len())?;
        let rows = taps[0].rows();
        let columns = taps[0].columns();
        if taps
            .iter()
            .any(|tap| tap.rows() != rows || tap.columns() != columns)
        {
            return Err(ConvolutionError::InvalidConfig("tap matrix shapes differ"));
        }
        if let Some(bias) = &bias {
            check_length("convolution bias", rows, bias.len())?;
        }
        Ok(Self {
            config,
            weights: PackedWeights::new(&taps)?,
            bias,
            device_affine: Arc::new(OnceLock::new()),
        })
    }

    pub fn config(&self) -> ConvolutionConfig {
        self.config
    }

    pub fn input_channels(&self) -> usize {
        self.weights.input_channels()
    }

    pub fn output_channels(&self) -> usize {
        self.weights.output_channels()
    }

    pub fn has_bias(&self) -> bool {
        self.bias.is_some()
    }

    pub fn output_frames(&self, input_frames: usize) -> Result<usize, ConvolutionError> {
        let padded = input_frames
            .checked_add(self.config.padding * 2)
            .ok_or(MatrixError::InvalidShape)?;
        self.config.available_outputs(padded)
    }

    pub fn stream(&self) -> Result<ConvolutionStream, ConvolutionError> {
        ConvolutionStream::new(self.clone())
    }

    /// Execute one complete sequence. Input/output are contiguous frames.
    pub fn execute(&self, input: &[f32]) -> Result<Vec<f32>, ConvolutionError> {
        self.stream()?.process(input, true)
    }

    fn input_frames(&self, input: &[f32]) -> Result<usize, ConvolutionError> {
        if !input.len().is_multiple_of(self.input_channels()) {
            return Err(ConvolutionError::InvalidConfig("partial input frame"));
        }
        Ok(input.len() / self.input_channels())
    }

    /// Decode packed taps into output-major [output, tap, input] weights.
    /// This is a lossless layout conversion, not new quantization.
    fn lowered_affine(&self) -> Result<&Affine, MatrixError> {
        if let Some(affine) = self.device_affine.get() {
            return Ok(affine);
        }
        let inputs = self.input_channels();
        let outputs = self.output_channels();
        let width = inputs.checked_mul(self.config.kernel).ok_or(MatrixError::InvalidShape)?;
        let count = width.checked_mul(outputs).ok_or(MatrixError::InvalidShape)?;
        let mut values = vec![0.0; count];
        let lanes = packing::OUTPUT_BLOCK;
        if let Some(blocks) = self.weights.blocks() {
            for (block, weights) in blocks.enumerate() {
                for (i, row) in weights.chunks_exact(lanes).enumerate() {
                    for (lane, &weight) in row.iter().enumerate() {
                        let output = block * lanes + lane;
                        if output < outputs { values[output * width + i] = weight; }
                    }
                }
            }
        } else {
            for block in 0..outputs.div_ceil(lanes) {
                for tap in 0..self.config.kernel {
                    let (weights, scales) = self.weights.compact_tap(block, tap);
                    for (i, row) in weights.chunks_exact(lanes).enumerate() {
                        for (lane, &weight) in row.iter().enumerate() {
                            let output = block * lanes + lane;
                            if output < outputs {
                                values[output * width + tap * inputs + i] =
                                    f32::from(weight) * scales[lane];
                            }
                        }
                    }
                }
            }
        }
        let affine = Affine::new(DenseMatrix::from_float(outputs, width, values.into())?, self.bias.clone())?;
        let _ = self.device_affine.set(affine);
        Ok(self.device_affine.get().expect("initialized device affine"))
    }

    /// Materialize just the requested output windows. Padding, stride and
    /// dilation are owned by the existing stream, not by the device worker.
    fn lower_windows(&self, pending: &[f32], first: usize, frames: usize, target: &mut Vec<f32>) {
        let inputs = self.input_channels();
        let width = self.config.kernel * inputs;
        target.clear();
        target.resize(frames * width, 0.0);
        for (frame, row) in target.chunks_exact_mut(width).enumerate() {
            let base = (first + frame) * self.config.stride;
            for (tap, dst) in row.chunks_exact_mut(inputs).enumerate() {
                let start = (base + tap * self.config.dilation) * inputs;
                if let Some(src) = pending.get(start..start + inputs) {
                    dst.copy_from_slice(src);
                }
            }
        }
    }

    fn try_device(&self, pending: &[f32], frames: usize, output: &mut [f32]) -> Result<bool, ConvolutionError> {
        use crate::synthesis::{execution, inference::quantized::Kernel, tuning};
        if frames < 8 || execution::kernel() != Kernel::Precise
            || execution::reference_dsp() || tuning::active().backend == tuning::Backend::Cpu {
            return Ok(false);
        }
        let width = self.input_channels().checked_mul(self.config.kernel).ok_or(MatrixError::InvalidShape)?;
        let outputs = self.output_channels();
        let macs = width.checked_mul(outputs).ok_or(MatrixError::InvalidShape)?;
        // Bound additional host weights (32 MiB per eligible operator) and
        // transfer buffers. Small batches keep the packed CPU SIMD path.
        if macs > 8 * 1024 * 1024 || frames.saturating_mul(macs) < 16 * 1024 * 1024 {
            return Ok(false);
        }
        let cancellation = execution::current();
        let check = || {
            if cancellation.as_ref().is_some_and(execution::Cancellation::is_cancelled) {
                Err(ConvolutionError::Cancelled)
            } else { Ok(()) }
        };
        check()?;
        let affine = self.lowered_affine()?;
        let chunk = (4 * 1024 * 1024 / width.max(outputs)).max(1).min(frames);
        let mut windows = Vec::new();
        let mut cpu = vec![0.0; outputs];
        for first in (0..frames).step_by(chunk) {
            check()?;
            let count = chunk.min(frames - first);
            self.lower_windows(pending, first, count, &mut windows);
            let target = &mut output[first * outputs..(first + count) * outputs];
            let success = device::run(affine, &windows, target);
            check()?;
            if !success { return Ok(false); }
            // The worker validates the affine projection. Also compare
            // representative rows against the original packed convolution,
            // whose reduction order differs from the flattened matrix.
            for local in [0, count / 2, count - 1] {
                let start = (first + local) * self.config.stride * self.input_channels();
                let source = pending.get(start..).unwrap_or(&[]);
                self.weights.execute_pending(self.config, source, &mut cpu, self.bias.as_deref())?;
                if cpu.iter().zip(&target[local * outputs..(local + 1) * outputs])
                    .any(|(&a, &b)| !a.is_finite() || !b.is_finite()
                        || (a - b).abs() > 2e-4 + 2e-4 * a.abs()) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Queue already contains the left padding. Missing trailing rows are zero.
    fn execute_pending(
        &self,
        pending: &[f32],
        frames: usize,
    ) -> Result<Vec<f32>, ConvolutionError> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("kernel.convolution");
        let output_channels = self.output_channels();
        let length = frames
            .checked_mul(output_channels)
            .ok_or(MatrixError::InvalidShape)?;
        // Establish the source-address bound before the packed kernel derives
        // any per-frame slices, including logical trailing zero-padding rows.
        if frames != 0 {
            (frames - 1)
                .checked_mul(self.config.stride)
                .and_then(|frame| frame.checked_add(self.config.receptive_frames().ok()? - 1))
                .and_then(|frame| frame.checked_add(1))
                .and_then(|frames| frames.checked_mul(self.input_channels()))
                .ok_or(MatrixError::InvalidShape)?;
        }
        let mut output = vec![0.0; length];
        if self.try_device(pending, frames, &mut output)? {
            return Ok(output);
        }
        // Any rejected device chunk recomputes the whole batch with the
        // original convolution kernel, not the lowered affine CPU kernel.
        self.weights
            .execute_pending(self.config, pending, &mut output, self.bias.as_deref())?;
        Ok(output)
    }
}

#[cfg(test)]
mod compact_batch_tests {
    use super::*;
    #[test]
    fn lowered_windows_match_packed_convolution_for_float_and_compact_taps() {
        for compact in [false, true] {
            for (stride, padding, dilation) in [(1, 2, 2), (2, 2, 1), (1, 0, 1)] {
                let (inputs, outputs) = (5, 11);
                let taps = (0..3).map(|tap| {
                    if compact {
                        let weights: Vec<u8> = (0..inputs * outputs).map(|i| ((i*37+tap*19)%251) as u8).collect();
                        DenseMatrix::from_quantized(outputs, inputs, 8, 7, &vec![0.1; outputs], &weights).unwrap()
                    } else {
                        let weights: Vec<f32> = (0..inputs * outputs).map(|i| ((i+tap*13) as f32*0.37).sin()*0.1).collect();
                        DenseMatrix::from_float(outputs, inputs, weights.into()).unwrap()
                    }
                }).collect();
                let op = Convolution::new(ConvolutionConfig { kernel: 3, stride, padding, dilation },
                    taps, Some(vec![0.012; outputs].into())).unwrap();
                let data: Vec<f32> = (0..19*inputs).map(|i| (i as f32*0.11).sin()).collect();
                let mut pending = vec![0.0; padding * inputs];
                pending.extend(&data);
                let frames = op.output_frames(19).unwrap();
                let mut expected = vec![0.0; frames*outputs];
                op.weights.execute_pending(op.config, &pending, &mut expected, op.bias.as_deref()).unwrap();
                let affine = op.lowered_affine().unwrap();
                assert!(std::ptr::eq(affine, op.lowered_affine().unwrap()));
                let cloned = op.clone();
                assert!(std::ptr::eq(affine, cloned.lowered_affine().unwrap()));
                let mut actual = vec![0.0; frames*outputs];
                let mut windows = Vec::new();
                for first in (0..frames).step_by(4) {
                    let count = 4.min(frames-first);
                    op.lower_windows(&pending, first, count, &mut windows);
                    affine.execute_batch(&windows, &mut actual[first*outputs..(first+count)*outputs], count).unwrap();
                }
                assert!(actual.iter().zip(&expected).all(|(a,b)| (a-b).abs() < 1e-5),
                    "compact={compact}, stride={stride}, dilation={dilation}");
            }
        }
    }

    #[test]
    fn compact_batch_is_bitwise_equal_to_single_frame_streaming() {
        // Odd channel counts, dilation, stride, bias, missing right padding,
        // a partial output block and an incomplete four-frame batch.
        for (stride, padding, dilation) in [(1,2,2),(2,2,1),(1,0,1)] {
            let (inputs, outputs) = (17,13);
            let taps = (0..3).map(|tap| {
                let weights: Vec<u8> = (0..inputs*outputs)
                    .map(|i| ((i*37+tap*19)%251) as u8).collect();
                let scales: Vec<f32> = (0..outputs).map(|i| (i+1) as f32*0.01).collect();
                DenseMatrix::from_quantized(outputs,inputs,8,7,&scales,&weights).unwrap()
            }).collect();
            let op = Convolution::new(ConvolutionConfig {kernel:3,stride,padding,dilation},
                taps,Some((0..outputs).map(|i| i as f32*0.002).collect())).unwrap();
            let data: Vec<f32> = (0..27*inputs).map(|i| (i as f32*0.11).sin()).collect();
            let full = op.execute(&data).unwrap();
            let mut stream = op.stream().unwrap();
            let mut split = Vec::new();
            for row in data.chunks_exact(inputs) {
                split.extend(stream.process(row,false).unwrap());
            }
            split.extend(stream.process(&[],true).unwrap());
            assert_eq!(full.len(),split.len());
            assert!(full.iter().zip(&split).all(|(a,b)| a.to_bits()==b.to_bits()),
                "stride={stride}, padding={padding}, dilation={dilation}");
        }
    }
}
