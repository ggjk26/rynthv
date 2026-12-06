//! Shared complex arithmetic for excitation chirps and spectral filtering.

pub(super) type Complex = [f32; 2];

pub(super) fn multiply([ar, ai]: Complex, [br, bi]: Complex) -> Complex {
    [ar * br - ai * bi, ar * bi + ai * br]
}

/// Unnormalized radix-2 FFT on a power-of-two complex buffer.
///
/// `roots[j] = exp(-i * TAU * j / count)` for `0 <= j < count/2`.
/// The forward transform uses a negative exponent; inverse uses a positive
/// exponent. Callers apply their own `1/count` normalization after inversion.
pub(super) fn fft(values: &mut [Complex], roots: &[Complex], inverse: bool) {
    fft_impl(values, roots, inverse, crate::synthesis::inference::quantized::avx2()
        && !crate::synthesis::execution::reference_dsp());
}

fn fft_impl(values: &mut [Complex], roots: &[Complex], inverse: bool, vector: bool) {
    #[cfg(not(target_arch = "x86_64"))]
    let _ = vector;
    let count = values.len();
    debug_assert!(count.is_power_of_two());
    debug_assert!(roots.len() >= count / 2);
    if count <= 1 {
        return;
    }
    let bits = count.trailing_zeros();
    for index in 0..count {
        let reversed = index.reverse_bits() >> (usize::BITS - bits);
        if index < reversed {
            values.swap(index, reversed);
        }
    }
    let mut width = 2;
    loop {
        let half = width / 2;
        let stride = count / width;
        // The last stage uses contiguous twiddles. Four independent
        // complex butterflies fit in one AVX register, with the same
        // separate multiply/add/subtract order as the scalar implementation.
        #[cfg(target_arch = "x86_64")]
        if vector && width == count && half >= 4 {
            let (left, right) = values.split_at_mut(half);
            // SAFETY: fft() checks AVX2 at runtime; power-of-two halves
            // are divisible by four, and the roots cover the whole stage.
            unsafe { contiguous_butterflies(left, right, &roots[..half], inverse) };
            break;
        }
        for chunk in values.chunks_exact_mut(width) {
            let (left, right) = chunk.split_at_mut(half);
            for (index, (a, b)) in left.iter_mut().zip(right).enumerate() {
                let [real, imag] = roots[index * stride];
                let root = [real, if inverse { -imag } else { imag }];
                let product = multiply(*b, root);
                let previous = *a;
                *a = [previous[0] + product[0], previous[1] + product[1]];
                *b = [previous[0] - product[0], previous[1] - product[1]];
            }
        }
        if width == count {
            break;
        }
        width *= 2;
    }
}


#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn contiguous_butterflies(
    left: &mut [Complex], right: &mut [Complex], roots: &[Complex], inverse: bool,
) {
    use std::arch::x86_64::*;
    debug_assert_eq!(left.len(), right.len());
    debug_assert_eq!(left.len(), roots.len());
    debug_assert!(left.len().is_multiple_of(4));
    unsafe {
        let conjugation = if inverse {
            _mm256_setr_ps(0.0, -0.0, 0.0, -0.0, 0.0, -0.0, 0.0, -0.0)
        } else {
            _mm256_setzero_ps()
        };
        for ((a, b), w) in left.chunks_exact_mut(4).zip(right.chunks_exact_mut(4))
            .zip(roots.chunks_exact(4))
        {
            let av = _mm256_loadu_ps(a.as_ptr().cast());
            let bv = _mm256_loadu_ps(b.as_ptr().cast());
            let root = _mm256_xor_ps(_mm256_loadu_ps(w.as_ptr().cast()), conjugation);
            // [br, bi] * [wr, wi] = [br*wr-bi*wi, br*wi+bi*wr].
            // No FMA or horizontal reduction: scalar rounding is retained.
            let direct = _mm256_mul_ps(_mm256_moveldup_ps(bv), root);
            let cross = _mm256_mul_ps(_mm256_movehdup_ps(bv), _mm256_permute_ps::<0xb1>(root));
            let product = _mm256_addsub_ps(direct, cross);
            _mm256_storeu_ps(a.as_mut_ptr().cast(), _mm256_add_ps(av, product));
            _mm256_storeu_ps(b.as_mut_ptr().cast(), _mm256_sub_ps(av, product));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_butterflies_match_scalar_fft_bits_in_both_directions() {
        if !crate::synthesis::inference::quantized::avx2() { return; }
        for count in [2_usize, 4, 8, 16, 64, 256, 1024, 2048] {
            let roots: Vec<_> = (0..count/2).map(|i| {
                let (sin, cos) = (-std::f64::consts::TAU * i as f64 / count as f64).sin_cos();
                [cos as f32, sin as f32]
            }).collect();
            for inverse in [false, true] {
                let mut scalar: Vec<_> = (0..count).map(|i| {
                    [(i as f32 * 0.37).sin(), (i as f32 * 0.21).cos() * 0.001]
                }).collect();
                let mut vector = scalar.clone();
                fft_impl(&mut scalar, &roots, inverse, false);
                fft_impl(&mut vector, &roots, inverse, true);
                assert!(scalar.iter().zip(&vector).all(|(a,b)|
                    a.map(f32::to_bits) == b.map(f32::to_bits)), "size={count}, inverse={inverse}");
            }
        }
    }
}
