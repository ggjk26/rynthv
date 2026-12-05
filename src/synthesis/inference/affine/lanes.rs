//! Eight independent frames per vector. Keep the scalar dot's reduction order.
use super::Affine;

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
pub(super) fn eight(op: &Affine, input: &[f32], output: &mut [f32], packed: &mut [[f32; 8]]) {
    use std::arch::x86_64::*;
    for (col, values) in packed.iter_mut().enumerate() {
        for (lane, value) in values.iter_mut().enumerate() {
            *value = input[lane * op.input_channels() + col];
        }
    }
    for row in 0..op.output_channels() {
        let weights = op.matrix.float_row(row).unwrap();
        let product = |i: usize| {
            // Each packed element holds exactly eight initialized floats.
            unsafe {
                _mm256_mul_ps(
                    _mm256_set1_ps(weights[i]),
                    _mm256_loadu_ps(packed[i].as_ptr()),
                )
            }
        };
        let mut sum = _mm256_setzero_ps();
        let aligned = weights.len() / 4 * 4;
        for i in (0..aligned).step_by(4) {
            let pair = _mm256_add_ps(product(i + 2), product(i + 1));
            sum = _mm256_add_ps(
                product(i + 3),
                _mm256_add_ps(pair, _mm256_add_ps(product(i), sum)),
            );
        }
        for i in aligned..weights.len() {
            sum = _mm256_add_ps(sum, product(i));
        }
        if let Some(bias) = op.bias() {
            sum = _mm256_add_ps(sum, _mm256_set1_ps(bias[row]));
        }
        let mut values = [0.0; 8];
        unsafe { _mm256_storeu_ps(values.as_mut_ptr(), sum) };
        for (lane, value) in values.into_iter().enumerate() {
            output[lane * op.output_channels() + row] = value;
        }
    }
}
