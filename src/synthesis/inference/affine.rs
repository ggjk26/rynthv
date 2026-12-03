//! Dense affine reference: y = W x, followed by an optional bias addition.

mod batch;
pub mod device;
mod lanes;

use std::sync::Arc;

use super::{
    matrix::{DenseMatrix, MatrixError, check_length},
    quantized::{self, FixedInput, Kernel},
};

pub const AFFINE_TYPE_ID: [u8; 16] = [
    0xff, 0xe7, 0x93, 0xdc, 0x27, 0x62, 0x4c, 0x3d, 0x31, 0xda, 0xe4, 0x51, 0x2f, 0x20, 0xf1, 0xc1,
];

/// CPU reference for the plain affine module.
///
/// Prepared weights and bias are shared by clones. The reference follows the
/// four-input accumulation grouping without fused multiply
/// adds; this is not a claim of bit identity with every SIMD or batch backend.
#[derive(Clone)]
pub struct Affine {
    id: u64,
    matrix: DenseMatrix,
    bias: Option<Arc<[f32]>>,
}

impl Affine {
    pub fn new(matrix: DenseMatrix, bias: Option<Arc<[f32]>>) -> Result<Self, MatrixError> {
        if let Some(bias) = &bias {
            check_length("affine bias", matrix.rows(), bias.len())?;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(Self { id, matrix, bias })
    }

    pub fn input_channels(&self) -> usize {
        self.matrix.columns()
    }

    pub fn output_channels(&self) -> usize {
        self.matrix.rows()
    }

    pub fn matrix(&self) -> &DenseMatrix {
        &self.matrix
    }

    pub fn bias(&self) -> Option<&[f32]> {
        self.bias.as_deref()
    }

    /// Accumulating dense operation. Existing output is
    /// the initial accumulator; the optional bias is added after the dot product.
    pub fn execute_accumulate(&self, input: &[f32], output: &mut [f32]) -> Result<(), MatrixError> {
        check_length("affine input", self.input_channels(), input.len())?;
        check_length("affine output", self.output_channels(), output.len())?;
        let mut scratch = FixedInput::default();
        let fixed = self.fixed(input, crate::synthesis::execution::kernel(), &mut scratch);
        for (channel, target) in output.iter_mut().enumerate() {
            let mut value = self.dot(channel, input, fixed, *target);
            if let Some(bias) = &self.bias {
                value += bias[channel];
            }
            *target = value;
        }
        Ok(())
    }

    fn fixed<'a>(
        &self,
        input: &[f32],
        kernel: Kernel,
        scratch: &'a mut FixedInput,
    ) -> Option<&'a FixedInput> {
        let quant = self.matrix.quantization()?;
        if kernel == Kernel::NativeFixed {
            return FixedInput::prepare_native(scratch, input, quant.input_exponent);
        }
        if quant.bits != 8 { return None; }
        FixedInput::prepare(scratch, input, kernel)
    }

    fn dot(&self, row: usize, input: &[f32], fixed: Option<&FixedInput>, initial: f32) -> f32 {
        if let Some((weights, scale)) = self.matrix.compact(row) {
            if let Some(result) = fixed.and_then(|f| f.native_dot(weights.iter().map(|&w| i32::from(w)), 8, scale * 128.0, initial)) {
                return result;
            }
            quantized::dot(weights, scale, input, fixed, initial)
        } else {
            if let Some((weights, scale)) = self.matrix.native_i16_row(row) {
                if let Some(result) = fixed.and_then(|f| f.native_dot(weights.iter().map(|&w| i32::from(w)), 16, scale, initial)) {
                    return result;
                }
            }
            baseline_dot_from(
                self.matrix.float_row(row).expect("prepared float weights"),
                input,
                initial,
            )
        }
    }

    pub fn execute(&self, input: &[f32], output: &mut [f32]) -> Result<(), MatrixError> {
        self.execute_batch(input, output, 1)
    }

    /// Input and output are contiguous frames, each with its channel dimension.
    /// Both complete shapes are validated before writing any output.
    pub fn execute_batch(
        &self,
        input: &[f32],
        output: &mut [f32],
        frames: usize,
    ) -> Result<(), MatrixError> {
        // Single-frame calls form the inner recurrent/sample loops. Timing each
        // matrix there would distort their enclosing GRU/sampling measurement.
        #[cfg(feature = "synth-profile")]
        let _profile = (frames > 1).then(|| crate::synthesis::profiling::span("op.affine.batch"));
        let inputs = frames
            .checked_mul(self.input_channels())
            .ok_or(MatrixError::InvalidShape)?;
        let outputs = frames
            .checked_mul(self.output_channels())
            .ok_or(MatrixError::InvalidShape)?;
        check_length("affine input", inputs, input.len())?;
        check_length("affine output", outputs, output.len())?;
        self.execute_frames(input, output, frames)
    }
}

fn baseline_dot_from(weights: &[f32], input: &[f32], mut sum: f32) -> f32 {
    let mut chunks = weights
        .as_chunks::<4>()
        .0
        .iter()
        .zip(input.as_chunks::<4>().0.iter());
    for (weights, input) in &mut chunks {
        let p0 = weights[0] * input[0];
        let p1 = weights[1] * input[1];
        let p2 = weights[2] * input[2];
        let p3 = weights[3] * input[3];
        // Preserve this four-input grouping to keep floating-point rounding stable.
        sum = p3 + ((p2 + p1) + (p0 + sum));
    }
    let tail = weights.len() / 4 * 4;
    for (&weight, &value) in weights[tail..].iter().zip(&input[tail..]) {
        sum += weight * value;
    }
    sum
}

#[cfg(test)]
mod native_integration_tests {
    use super::*;

    #[test]
    fn native_i16_batch_does_not_fall_back_to_float_simd() {
        let packed: Vec<u8> = (0..16).flat_map(|_| 16384_i16.to_le_bytes()).collect();
        let matrix = DenseMatrix::from_quantized(8, 2, 16, 0, &[1.0;8], &packed).unwrap();
        let affine = Affine::new(matrix, None).unwrap();
        let input = [0.5;16];
        let mut native = [0.0;64];
        crate::synthesis::execution::with_native_fixedpoint(|| affine.execute_batch(&input, &mut native, 8)).unwrap();
        assert_eq!(native, [0.0;64]);
        let mut float = [0.0;64];
        crate::synthesis::execution::with_kernel(Kernel::Precise, || affine.execute_batch(&input, &mut float, 8)).unwrap();
        assert_eq!(float, [0.5;64]);
    }
}
