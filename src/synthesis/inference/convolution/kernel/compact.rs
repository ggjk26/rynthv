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
