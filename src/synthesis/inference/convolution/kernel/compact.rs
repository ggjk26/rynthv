pub(super) fn accumulate(weights: &[i8], scales: &[f32; 8], source: &[f32], sum: &mut [f32; 8]) {
    #[cfg(target_arch = "x86_64")]
    if crate::synthesis::inference::quantized::fma() {
        // The runtime feature check covers both the unpack and FMA instructions.
        unsafe { avx2(weights, scales, source, sum) };
        return;
    }
    for (weights, &sample) in weights.as_chunks::<8>().0.iter().zip(source) {
        for ((sum, &weight), &scale) in sum.iter_mut().zip(weights).zip(scales) {
            *sum += sample * (f32::from(weight) * scale);
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn avx2(weights: &[i8], scales: &[f32; 8], source: &[f32], sum: &mut [f32; 8]) {
    use std::arch::x86_64::*;
    // All reads and writes use the checked eight-lane blocks.
    unsafe {
        let scales = _mm256_loadu_ps(scales.as_ptr());
        let mut output = _mm256_loadu_ps(sum.as_ptr());
        for (weights, &sample) in weights.as_chunks::<8>().0.iter().zip(source) {
            let raw = _mm_loadl_epi64(weights.as_ptr().cast());
            let weight = _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(raw)), scales);
            output = _mm256_fmadd_ps(weight, _mm256_set1_ps(sample), output);
        }
        _mm256_storeu_ps(sum.as_mut_ptr(), output);
    }
}

/// Decode each eight-lane weight vector once for four independent frames.
/// The FMA and scalar paths retain exactly the order of four accumulate calls.
pub(super) fn accumulate_four(weights: &[i8], scales: &[f32; 8], sources: [&[f32]; 4], sums: &mut [[f32;8];4]) {
    #[cfg(target_arch = "x86_64")]
    if crate::synthesis::inference::quantized::fma() {
        unsafe { avx2_four(weights, scales, sources, sums) };
        return;
    }
    for (sum, source) in sums.iter_mut().zip(sources) {
        accumulate(weights, scales, source, sum);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn avx2_four(weights: &[i8], scales: &[f32;8], sources: [&[f32];4], sums: &mut [[f32;8];4]) {
    use std::arch::x86_64::*;
    unsafe {
        let scales = _mm256_loadu_ps(scales.as_ptr());
        let mut a = _mm256_loadu_ps(sums[0].as_ptr());
        let mut b = _mm256_loadu_ps(sums[1].as_ptr());
        let mut c = _mm256_loadu_ps(sums[2].as_ptr());
        let mut d = _mm256_loadu_ps(sums[3].as_ptr());
        for ((((weights, &x), &y), &z), &w) in weights.as_chunks::<8>().0.iter()
            .zip(sources[0]).zip(sources[1]).zip(sources[2]).zip(sources[3]) {
            let raw = _mm_loadl_epi64(weights.as_ptr().cast());
            let weight = _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(raw)), scales);
            a = _mm256_fmadd_ps(weight, _mm256_set1_ps(x), a);
            b = _mm256_fmadd_ps(weight, _mm256_set1_ps(y), b);
            c = _mm256_fmadd_ps(weight, _mm256_set1_ps(z), c);
            d = _mm256_fmadd_ps(weight, _mm256_set1_ps(w), d);
        }
        _mm256_storeu_ps(sums[0].as_mut_ptr(), a);
        _mm256_storeu_ps(sums[1].as_mut_ptr(), b);
        _mm256_storeu_ps(sums[2].as_mut_ptr(), c);
        _mm256_storeu_ps(sums[3].as_mut_ptr(), d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn four_frame_compact_kernel_preserves_single_frame_bits() {
        for width in [1,7,8,63,257] {
            let weights: Vec<i8> = (0..width*8).map(|i| (i*71+13) as i8).collect();
            let scales = [0.001,0.01,0.02,0.05,0.2,0.3,0.0,0.7];
            let sources: [Vec<f32>;4] = std::array::from_fn(|lane|
                (0..width).map(|i| ((i*17+lane*7)%101) as f32 * 0.031 - 1.2).collect());
            let mut expected = [[0.125;8];4];
            let mut actual = expected;
            for _ in 0..3 {
                for (sum, source) in expected.iter_mut().zip(&sources) {
                    accumulate(&weights,&scales,source,sum);
                }
                accumulate_four(&weights,&scales,std::array::from_fn(|i| sources[i].as_slice()),&mut actual);
            }
            assert_eq!(actual.map(|r| r.map(f32::to_bits)),expected.map(|r| r.map(f32::to_bits)));
        }
    }
}
