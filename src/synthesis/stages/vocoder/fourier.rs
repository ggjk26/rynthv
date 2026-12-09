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

/// Execute independent FFT windows in a single device request. Publish
/// nothing until representative full transforms match the original FFT.
/// The caller retains the same input on failure and can run scalar/SIMD FFT.
pub(super) fn try_device_fft(values: &mut [Complex], count: usize, roots: &[Complex], inverse: bool)
    -> crate::synthesis::voice::Result<bool> {
    use crate::synthesis::{execution, tuning, inference::affine::device};
    if count < 2 || !count.is_power_of_two() || roots.len()<count/2
        || !values.len().is_multiple_of(count) || execution::reference_dsp()
        || tuning::active().backend!=tuning::Backend::Cuda || values.len()>2*1024*1024 {
        return Ok(false);
    }
    let frames=values.len()/count;
    if frames<16 || frames>128 {return Ok(false);}
    let payload:Vec<f32>=values.iter().flat_map(|v|v.iter().copied()).collect();
    let mut result=vec![0.0;payload.len()];
    let success=device::run_special(1,[count as u64,frames as u64,u64::from(inverse),0,0,0,0,0],&payload,&mut result);
    execution::checkpoint()?;
    if !success {return Ok(false);}
    for row in [0,frames/2,frames-1] {
        let mut reference=values[row*count..(row+1)*count].to_vec();
        fft(&mut reference,roots,inverse);
        let actual=&result[row*count*2..(row+1)*count*2];
        let peak=reference.iter().flatten().map(|v|v.abs()).fold(0.0_f32,f32::max);
        if reference.iter().flatten().zip(actual).any(|(&a,&b)|
            !a.is_finite()||!b.is_finite()||(a-b).abs()>5e-5*peak+1e-12) {
            return Ok(false);
        }
    }
    for (value,pair) in values.iter_mut().zip(result.chunks_exact(2)) {
        *value=[pair[0],pair[1]];
    }
    Ok(true)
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
    // Bound the thread-local cache. Very large or tiny transforms retain
    // the original path rather than allocating a disproportionate plan.
    #[cfg(target_arch = "x86_64")]
    if vector && (8..=16_384).contains(&count) {
        FFT_PLANS.with(|plans| {
            let mut plans = plans.borrow_mut();
            let roots = &roots[..count / 2];
            let index = match plans.iter().position(|plan| plan.matches(count, roots)) {
                Some(index) => index,
                None => {
                    if plans.len() == 4 { plans.remove(0); }
                    plans.push(FftPlan::new(count, roots));
                    plans.len() - 1
                }
            };
            plans[index].execute(values, inverse);
        });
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


// Plans are private to the render worker. No lock is needed during a
// transform, and buffers are bounded even if a bank uses several FFT sizes.
#[cfg(target_arch = "x86_64")]
thread_local! {
    static FFT_PLANS: std::cell::RefCell<Vec<FftPlan>> = const {
        std::cell::RefCell::new(Vec::new())
    };
}

#[cfg(target_arch = "x86_64")]
#[derive(Debug)]
struct FftPlan {
    count: usize,
    roots: Vec<Complex>,
    swaps: Vec<(usize, usize)>,
    // Each level stores its strided twiddles contiguously once.
    levels: Vec<Vec<Complex>>,
}

#[cfg(target_arch = "x86_64")]
impl FftPlan {
    fn new(count: usize, roots: &[Complex]) -> Self {
        let bits = count.trailing_zeros();
        let swaps = (0..count).filter_map(|index| {
            let reversed = index.reverse_bits() >> (usize::BITS - bits);
            (index < reversed).then_some((index, reversed))
        }).collect();
        let levels = (1..=bits).map(|level| {
            let width = 1_usize << level;
            let stride = count / width;
            (0..width/2).map(|i| roots[i * stride]).collect()
        }).collect();
        Self { count, roots: roots.to_vec(), swaps, levels }
    }

    fn matches(&self, count: usize, roots: &[Complex]) -> bool {
        self.count == count && self.roots.len() == roots.len()
            && self.roots.iter().zip(roots).all(|(a, b)|
                a[0].to_bits() == b[0].to_bits() && a[1].to_bits() == b[1].to_bits())
    }

    fn execute(&self, values: &mut [Complex], inverse: bool) {
        debug_assert_eq!(values.len(), self.count);
        for &(a, b) in &self.swaps {
            values.swap(a, b);
        }
        for roots in &self.levels {
            let half = roots.len();
            for chunk in values.chunks_exact_mut(half * 2) {
                let (left, right) = chunk.split_at_mut(half);
                if half >= 4 {
                    // SAFETY: only the runtime-checked AVX2 dispatcher
                    // calls this plan. All widths are powers of two.
                    unsafe { contiguous_butterflies(left, right, roots, inverse) };
                } else {
                    for ((a, b), &[real, imag]) in left.iter_mut().zip(right).zip(roots) {
                        let product = multiply(*b, [real, if inverse { -imag } else { imag }]);
                        let previous = *a;
                        *a = [previous[0] + product[0], previous[1] + product[1]];
                        *b = [previous[0] - product[0], previous[1] - product[1]];
                    }
                }
            }
        }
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

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn plans_match_exact_roots_and_remain_bounded_across_sizes() {
        if !crate::synthesis::inference::quantized::avx2() { return; }
        FFT_PLANS.with(|p| p.borrow_mut().clear());
        for count in [8_usize, 16, 32, 64, 128, 16, 256, 8] {
            let roots: Vec<_> = (0..count/2).map(|i| {
                let (sin, cos) = (-std::f64::consts::TAU * i as f64 / count as f64).sin_cos();
                [cos as f32, sin as f32]
            }).collect();
            // Same FFT length with distinct root values must not reuse
            // the earlier plan, even when just one signed zero differs.
            for altered in [false, true, false] {
                let mut roots = roots.clone();
                if altered {
                    roots[0][1] = 0.0;
                    roots[1][0] *= 0.99;
                }
                let mut scalar: Vec<_> = (0..count).map(|i|
                    [((i*17)%23) as f32 * 0.03, -((i*7%13) as f32) * 0.02]).collect();
                let mut vector = scalar.clone();
                fft_impl(&mut scalar, &roots, altered, false);
                fft_impl(&mut vector, &roots, altered, true);
                assert_eq!(scalar.iter().map(|x| x.map(f32::to_bits)).collect::<Vec<_>>(),
                    vector.iter().map(|x| x.map(f32::to_bits)).collect::<Vec<_>>());
                FFT_PLANS.with(|plans| {
                    let plans = plans.borrow();
                    assert!(plans.len() <= 4);
                    assert!(plans.iter().any(|plan| plan.matches(count, &roots)));
                });
            }
        }
    }

    #[test]
    fn vector_butterflies_match_scalar_fft_bits_in_both_directions() {
        if !crate::synthesis::inference::quantized::avx2() { return; }
        for count in [2_usize, 4, 8, 16, 64, 256, 1024, 2048, 4096, 16384] {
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
