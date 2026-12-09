//! Arbitrary-frequency Fourier synthesis used by the harmonic excitation.
//!
//! Computes `sum(x[n] * exp(-i * angle * n * k))`.
//! Bluestein convolution removes the FFT's scale only: there is no
//! division by the coefficient count and no one-sided-spectrum doubling.

use super::fourier::{Complex, fft, multiply};
use crate::synthesis::voice::{Result, VoiceError};

/// Scratch and FFT roots persist across frames; chirps depend on each frame's
/// frequency.
#[derive(Debug)]
pub struct ChirpSynthesizer {
    reference: bool,
    vector: bool,
    chirp: Vec<Complex>,
    input: Vec<Complex>,
    kernel: Vec<Complex>,
    roots: Vec<Complex>,
    cached_angle: Option<u32>,
}

impl ChirpSynthesizer {
    pub fn new(sample_count: usize) -> Result<Self> {
        if sample_count == 0 {
            return Err(VoiceError::new(
                "Excitation Fourier sample count must be positive",
            ));
        }
        let fft_count = sample_count
            .checked_next_power_of_two()
            .and_then(|count| count.checked_mul(2))
            .ok_or_else(|| VoiceError::new("Excitation Fourier scratch size overflows"))?;
        let mut roots = buffer(fft_count / 2)?;
        for (index, root) in roots.iter_mut().enumerate() {
            let angle = -std::f64::consts::TAU * index as f64 / fft_count as f64;
            let (sin, cos) = angle.sin_cos();
            *root = [cos as f32, sin as f32];
        }
        Ok(Self {
            reference: crate::synthesis::execution::reference_dsp(),
            vector: crate::synthesis::inference::quantized::avx2()
                && !crate::synthesis::execution::reference_dsp(),
            chirp: buffer(sample_count)?,
            input: buffer(fft_count)?,
            kernel: buffer(fft_count)?,
            roots,
            cached_angle: None,
        })
    }

    /// Batch Bluestein transforms for independent harmonic windows.
    /// The CPU still computes the exact f64 quadratic phases, and verifies
    /// representative complete windows before overlap/add can consume them.
    pub(super) fn try_batch(&mut self, angles:&[f32], coefficients:&[f32]) -> Result<Option<Vec<f32>>> {
        let width=self.chirp.len();
        let frames=angles.len();
        if self.reference || frames<16 || frames>128
            || crate::synthesis::execution::reference_dsp()
            || crate::synthesis::tuning::active().backend!=crate::synthesis::tuning::Backend::Cuda
            || frames.checked_mul(width).and_then(|n|n.checked_mul(2))!=Some(coefficients.len())
            || coefficients.len().saturating_mul(2)>8*1024*1024 {
            return Ok(None);
        }
        let mut payload=Vec::with_capacity(coefficients.len()*2);
        for (row,&angle) in coefficients.chunks_exact(width*2).zip(angles) {
            if !angle.is_finite()||row.iter().any(|x|!x.is_finite()){return Ok(None);}
            payload.extend_from_slice(row);
            append_chirp(&mut payload,width,angle);
        }
        let mut output=vec![0.0;frames*width];
        let success=crate::synthesis::inference::affine::device::run_special(2,
            [self.input.len() as u64,width as u64,frames as u64,0,0,0,0,0],&payload,&mut output);
        crate::synthesis::execution::checkpoint()?;
        if !success {return Ok(None);}
        let mut real=vec![0.0;width];
        let mut imag=vec![0.0;width];
        let mut expected=vec![0.0;width];
        for frame in [0,frames/2,frames-1]{
            for (i,pair) in coefficients[frame*width*2..(frame+1)*width*2].chunks_exact(2).enumerate(){
                real[i]=pair[0];imag[i]=pair[1];
            }
            self.synthesize(angles[frame],&real,&imag,&mut expected)?;
            let actual=&output[frame*width..(frame+1)*width];
            let peak=expected.iter().map(|x|x.abs()).fold(0.0_f32,f32::max);
            if expected.iter().zip(actual).any(|(&a,&b)| !b.is_finite()||(a-b).abs()>5e-5*peak+1e-9){
                return Ok(None);
            }
        }
        Ok(Some(output))
    }

    /// Writes exactly `sample_count` real output samples. The coefficient
    /// arrays may include the caller's spare element at index `sample_count`;
    /// the transform does not read that element.
    pub fn synthesize(
        &mut self,
        angle: f32,
        real: &[f32],
        imag: &[f32],
        output: &mut [f32],
    ) -> Result<()> {
        let count = self.chirp.len();
        if real.len() < count || imag.len() < count || output.len() != count {
            return Err(VoiceError::new(
                "Excitation Fourier buffers have invalid lengths",
            ));
        }
        if !angle.is_finite()
            || real[..count]
                .iter()
                .chain(&imag[..count])
                .any(|x| !x.is_finite())
        {
            return Err(VoiceError::new("Excitation Fourier input must be finite"));
        }
        let fft_count = self.input.len();
        // The convolution kernel depends only on the exact F0 angle, not
        // harmonic amplitudes or phases. Reuse its FFT on repeated pitches.
        // Do not quantize F0: that would create a staircase in portamento.
        if self.cached_angle != Some(angle.to_bits()) {
            self.cached_angle = None;
            self.kernel.fill([0.0; 2]);
            for (index, chirp) in self.chirp.iter_mut().enumerate() {
                // Keep the quadratic phase in f64 until sin/cos. Rounding
                // large phases to f32 first introduces avoidable phase error
                // in high harmonics and at the end of the synthesis window.
                let phase = index as f64 * index as f64 * (angle as f64 * -0.5);
                if !phase.is_finite() {
                    return Err(VoiceError::new("Excitation Fourier chirp angle overflows"));
                }
                let (sin, cos) = if self.reference {
                    let (sin, cos) = (phase as f32).sin_cos();
                    (sin, cos)
                } else {
                    let (sin, cos) = phase.sin_cos();
                    (sin as f32, cos as f32)
                };
                *chirp = [cos, -sin];
                self.kernel[index] = *chirp;
                if index != 0 {
                    self.kernel[fft_count - index] = *chirp;
                }
            }
            fft(&mut self.kernel, &self.roots, false);
            self.cached_angle = Some(angle.to_bits());
        }
        self.input[count..].fill([0.0; 2]);
        for (index, chirp) in self.chirp.iter().enumerate() {
            self.input[index] = multiply([real[index], imag[index]], conjugate(*chirp));
        }
        fft(&mut self.input, &self.roots, false);
        multiply_kernel(&mut self.input, &self.kernel, self.vector);
        fft(&mut self.input, &self.roots, true);
        let scale = 1.0 / fft_count as f32;
        for (index, value) in output.iter_mut().enumerate() {
            let [real, imag] = self.input[index];
            let [chirp_real, chirp_imag] = self.chirp[index];
            *value = (real * chirp_real + imag * chirp_imag) * scale;
            if !value.is_finite() {
                return Err(VoiceError::new("Excitation Fourier output is not finite"));
            }
        }
        Ok(())
    }
}

/// Pointwise complex convolution in the Fourier domain. The vector path
/// uses separate multiply/add/subtract instructions, never FMA.
fn multiply_kernel(input: &mut [Complex], kernel: &[Complex], vector: bool) {
    assert_eq!(input.len(), kernel.len());
    #[cfg(target_arch = "x86_64")]
    if vector {
        // SAFETY: the stream captures runtime AVX2 availability at creation.
        unsafe { multiply_kernel_avx2(input, kernel) };
        return;
    }
    let _ = vector;
    for (input, kernel) in input.iter_mut().zip(kernel) {
        *input = multiply(*input, *kernel);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn multiply_kernel_avx2(input: &mut [Complex], kernel: &[Complex]) {
    use std::arch::x86_64::*;
    let bulk = input.len() / 4 * 4;
    let (input, tail) = input.split_at_mut(bulk);
    let (kernel, tail_kernel) = kernel.split_at(bulk);
    for (a, b) in input.chunks_exact_mut(4).zip(kernel.chunks_exact(4)) {
        // SAFETY: each complex block contains exactly eight floats.
        unsafe {
            let av = _mm256_loadu_ps(a.as_ptr().cast());
            let bv = _mm256_loadu_ps(b.as_ptr().cast());
            let direct = _mm256_mul_ps(_mm256_moveldup_ps(av), bv);
            let cross = _mm256_mul_ps(_mm256_movehdup_ps(av), _mm256_permute_ps::<0xb1>(bv));
            let product = _mm256_addsub_ps(direct, cross);
            _mm256_storeu_ps(a.as_mut_ptr().cast(), product);
        }
    }
    for (a, &b) in tail.iter_mut().zip(tail_kernel) {
        *a = multiply(*a, b);
    }
}

fn append_chirp(payload:&mut Vec<f32>,width:usize,angle:f32){
    for index in 0..width{
        let phase=index as f64*index as f64*(angle as f64*-0.5);
        let (sin,cos)=phase.sin_cos();
        payload.extend([cos as f32,-(sin as f32)]);
    }
}

fn buffer(count: usize) -> Result<Vec<Complex>> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| VoiceError::new("Could not allocate excitation Fourier scratch"))?;
    values.resize(count, [0.0; 2]);
    Ok(values)
}

fn conjugate([real, imag]: Complex) -> Complex {
    [real, -imag]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_chirp_payload_matches_scalar_kernel_phase(){
        let mut op=ChirpSynthesizer::new(480).unwrap();
        op.reference=false;
        let real=vec![0.0;480];let imag=real.clone();
        let mut output=real.clone();
        for angle in [-0.01_f32,-0.021,-0.0001]{
            op.synthesize(angle,&real,&imag,&mut output).unwrap();
            let mut payload=Vec::new();
            append_chirp(&mut payload,480,angle);
            assert!(payload.chunks_exact(2).zip(&op.chirp).all(|(a,b)|
                a[0].to_bits()==b[0].to_bits()&&a[1].to_bits()==b[1].to_bits()));
        }
    }

    #[test]
    fn complex_kernel_preserves_scalar_bits_including_unaligned_tails() {
        if !crate::synthesis::inference::quantized::avx2() { return; }
        for count in [0, 1, 3, 4, 5, 7, 17, 480, 1024, 2048] {
            let mut values: Vec<_> = (0..count+2).map(|i| [
                (i as f32 * 0.17).sin(), (i as f32 * 0.31).cos(),
            ]).collect();
            let kernel: Vec<_> = (0..count+2).map(|i| [
                (i as f32 * 0.23).cos(), -(i as f32 * 0.7).sin(),
            ]).collect();
            let mut scalar = values.clone();
            multiply_kernel(&mut scalar[1..count+1], &kernel[1..count+1], false);
            multiply_kernel(&mut values[1..count+1], &kernel[1..count+1], true);
            assert!(values.iter().zip(&scalar).all(|(a,b)|
                a.map(f32::to_bits) == b.map(f32::to_bits)), "count={count}");
        }
    }

    #[test]
    fn chirp_vector_kernel_preserves_glide_and_repeated_pitch_samples() {
        if !crate::synthesis::inference::quantized::avx2() { return; }
        let mut scalar = ChirpSynthesizer::new(480).unwrap();
        scalar.vector = false;
        let mut vector = ChirpSynthesizer::new(480).unwrap();
        vector.vector = true;
        let mut a = [0.0; 480];
        let mut b = [0.0; 480];
        for (index, f0) in [55.0_f32, 220.0, 220.0, 221.5, 440.0, 880.0, 440.0].into_iter().enumerate() {
            let angle = -std::f32::consts::TAU * f0 / 48_000.0;
            let real: Vec<_> = (0..480).map(|i| ((i + index) as f32 * 0.23).sin()).collect();
            let imag: Vec<_> = (0..480).map(|i| (i as f32 * 0.17).cos()).collect();
            scalar.synthesize(angle, &real, &imag, &mut a).unwrap();
            vector.synthesize(angle, &real, &imag, &mut b).unwrap();
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
    }

    #[test]
    fn chirp_matches_direct_fourier_at_native_window_size() {
        let count = 480;
        let mut synth = ChirpSynthesizer::new(count).unwrap();
        let mut output = vec![0.0; count];
        for f0 in [55.0_f32, 110.0, 220.0, 440.0, 880.0, 1760.0] {
            let angle = -std::f32::consts::TAU * f0 / 48_000.0;
            let harmonics = ((24_000.0 / f0) as usize).min(count - 1);
            let mut real = vec![0.0; count];
            let mut imag = vec![0.0; count];
            for n in 1..=harmonics {
                real[n] = (n as f32 * 0.27).cos() / n as f32;
                imag[n] = (n as f32 * 0.19).sin() / n as f32;
            }
            synth.synthesize(angle, &real, &imag, &mut output).unwrap();
            for (k, &actual) in output.iter().enumerate() {
                let expected: f64 = (1..=harmonics).map(|n| {
                    let phase = -f64::from(angle) * n as f64 * k as f64;
                    let (sin, cos) = phase.sin_cos();
                    f64::from(real[n]) * cos - f64::from(imag[n]) * sin
                }).sum();
                assert!((f64::from(actual) - expected).abs() < 3e-5,
                    "F0 {f0}, sample {k}: {actual} vs {expected}");
            }
        }
    }

    #[test]
    fn cached_kernel_matches_fresh_transform_across_pitch_changes() {
        let mut cached = ChirpSynthesizer::new(32).unwrap();
        let mut actual = [0.0; 32];
        let mut expected = [0.0; 32];
        for (index, angle) in [-0.04, -0.04, -0.05, -0.05, -0.04].into_iter().enumerate() {
            let real: Vec<_> = (0..32).map(|i| (i as f32 + index as f32).sin()).collect();
            let imag: Vec<_> = (0..32).map(|i| (i as f32 * 0.3).cos()).collect();
            cached.synthesize(angle, &real, &imag, &mut actual).unwrap();
            ChirpSynthesizer::new(32).unwrap()
                .synthesize(angle, &real, &imag, &mut expected).unwrap();
            assert_eq!(actual, expected);
        }
    }
}
