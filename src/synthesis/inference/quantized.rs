use smallvec::SmallVec;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kernel {
    #[default]
    Precise,
    Fixed14,
}

#[derive(Default)]
pub(super) struct FixedInput {
    values: SmallVec<[i16; 512]>,
    step: f32,
}

impl FixedInput {
    pub(super) fn prepare<'a>(
        buffer: &'a mut Self,
        input: &[f32],
        kernel: Kernel,
    ) -> Option<&'a Self> {
        if kernel != Kernel::Fixed14 || !avx2() {
            return None;
        }
        let maximum = input.iter().try_fold(0.0_f32, |peak, &value| {
            value.is_finite().then(|| peak.max(value.abs()))
        })?;
        if maximum < f32::MIN_POSITIVE * 8192.0 {
            return None;
        }
        buffer.step = maximum / 8191.0;
        let scale = 1.0 / buffer.step;
        buffer.values.clear();
        buffer
            .values
            .extend(input.iter().map(|value| (*value * scale).round() as i16));
        Some(buffer)
    }
}

pub(crate) fn avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

pub(crate) fn fma() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        avx2() && std::arch::is_x86_feature_detected!("fma")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

pub(super) fn dot(
    weights: &[i8],
    scale: f32,
    input: &[f32],
    fixed: Option<&FixedInput>,
    initial: f32,
) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if let Some(fixed) = fixed {
            // FixedInput::prepare verifies AVX2 before constructing this input.
            return initial
                + unsafe { integer_dot(weights, &fixed.values) } as f32 * fixed.step * scale;
        }
        if fma() {
            // AVX2 and FMA are both checked before calling the vector kernel.
            return initial + unsafe { float_dot(weights, input, scale) };
        }
    }
    let _ = fixed;
    weights
        .iter()
        .zip(input)
        .fold(initial, |sum, (&weight, &value)| {
            sum + f32::from(weight) * scale * value
        })
}

#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn float_dot(weights: &[i8], input: &[f32], scale: f32) -> f32 {
    let mut sum = _mm256_setzero_ps();
    let gain = _mm256_set1_ps(scale);
    for (weights, input) in weights
        .as_chunks::<8>()
        .0
        .iter()
        .zip(input.as_chunks::<8>().0)
    {
        // These are exactly eight byte weights and eight input floats.
        unsafe {
            let bytes = _mm_loadl_epi64(weights.as_ptr().cast());
            let values = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(bytes));
            sum = _mm256_fmadd_ps(
                _mm256_mul_ps(values, gain),
                _mm256_loadu_ps(input.as_ptr()),
                sum,
            );
        }
    }
    let mut lanes = [0.0; 8];
    unsafe { _mm256_storeu_ps(lanes.as_mut_ptr(), sum) };
    let tail = weights.len() / 8 * 8;
    weights[tail..]
        .iter()
        .zip(&input[tail..])
        .fold(lanes.into_iter().sum(), |sum, (&a, &b)| {
            sum + f32::from(a) * scale * b
        })
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn integer_dot(weights: &[i8], input: &[i16]) -> i64 {
    let mut total = 0_i64;
    // Periodic i64 reduction bounds the i32 accumulators for arbitrary widths.
    for (weights, input) in weights.chunks(1024).zip(input.chunks(1024)) {
        let mut sum = _mm256_setzero_si256();
        for (weights, input) in weights
            .as_chunks::<16>()
            .0
            .iter()
            .zip(input.as_chunks::<16>().0)
        {
            // Complete vectors, with unaligned reads.
            unsafe {
                let bytes = _mm_loadu_si128(weights.as_ptr().cast());
                let words = _mm256_loadu_si256(input.as_ptr().cast());
                sum = _mm256_add_epi32(sum, _mm256_madd_epi16(_mm256_cvtepi8_epi16(bytes), words));
            }
        }
        let mut lanes = [0_i32; 8];
        unsafe { _mm256_storeu_si256(lanes.as_mut_ptr().cast(), sum) };
        total += lanes.into_iter().map(i64::from).sum::<i64>();
        let tail = weights.len() / 16 * 16;
        total += weights[tail..]
            .iter()
            .zip(&input[tail..])
            .map(|(&a, &b)| i64::from(a) * i64::from(b))
            .sum::<i64>();
    }
    total
}

pub(crate) fn benchmark(kernel: Kernel, repetitions: usize) -> f64 {
    let weights = [53_i8; 1024];
    let input = [0.21_f32; 1024];
    let mut scratch = FixedInput::default();
    let start = std::time::Instant::now();
    for _ in 0..repetitions {
        let input = std::hint::black_box(&input);
        let fixed = FixedInput::prepare(&mut scratch, input, kernel);
        for _ in 0..64 {
            std::hint::black_box(dot(std::hint::black_box(&weights), 0.01, input, fixed, 0.0));
        }
    }
    repetitions as f64 * 64.0 * 1024.0 / start.elapsed().as_secs_f64()
}
