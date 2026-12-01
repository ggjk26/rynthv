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
            chirp: buffer(sample_count)?,
            input: buffer(fft_count)?,
            kernel: buffer(fft_count)?,
            roots,
            cached_angle: None,
        })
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
                let phase = (index as f64 * index as f64 * (angle as f64 * -0.5)) as f32;
                if !phase.is_finite() {
                    return Err(VoiceError::new("Excitation Fourier chirp angle overflows"));
                }
                let (sin, cos) = f64::from(phase).sin_cos();
                *chirp = [cos as f32, -(sin as f32)];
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
        for (input, kernel) in self.input.iter_mut().zip(&self.kernel) {
            *input = multiply(*input, *kernel);
        }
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
