//! TrainSV NHV glottal spectrum in cycles of one fundamental period.

use crate::synthesis::voice::{Result, VoiceError};
use num_complex::Complex64;
use std::f64::consts::{PI, TAU};

#[path = "excitation_spectrum_data.rs"]
mod data;

const REFERENCE_PERIOD: f64 = 0.005;

/// Fill consecutive partials, normalized to the second harmonic as in the NHV source.
pub(super) fn spectrum(
    shape: f32,
    first_harmonic: usize,
    amplitudes: &mut [f32],
    phases: &mut [f32],
) -> Result<()> {
    if amplitudes.len() != phases.len() || first_harmonic == 0 || !shape.is_finite() {
        return Err(VoiceError::new("Invalid excitation spectrum input"));
    }
    let pulse = Pulse::new(shape);
    let reference = pulse.harmonic(2).norm();
    if !reference.is_finite() || reference <= 0.0 {
        return Err(VoiceError::new("Excitation reference magnitude is invalid"));
    }
    for (index, (amplitude, phase)) in amplitudes.iter_mut().zip(phases).enumerate() {
        let value = pulse.harmonic(first_harmonic + index);
        *amplitude = (value.norm() / reference) as f32;
        *phase = value.arg() as f32;
        if !amplitude.is_finite() || !phase.is_finite() {
            return Err(VoiceError::new("Excitation harmonic is not finite"));
        }
    }
    Ok(())
}

pub(super) struct Pulse {
    closing: f64,
    return_time: f64,
    decay: f64,
    growth: f64,
    source_omega: f64,
    sin_closing: f64,
    omega_cos_closing: f64,
    onset: f64,
}

impl Pulse {
    pub(super) fn new(shape: f32) -> Self {
        let table = &data::SHAPE_TABLE;
        let right = table.partition_point(|row| f32::from_bits(row[0]) <= shape);
        let lower = table[right.saturating_sub(1)].map(|bits| f64::from(f32::from_bits(bits)));
        let upper = table[right.min(table.len() - 1)].map(|bits| f64::from(f32::from_bits(bits)));
        let weight = if lower[0] == upper[0] {
            0.0
        } else {
            (f64::from(shape) - lower[0]) / (upper[0] - lower[0])
        };
        let parameter = |i: usize| lower[i] + (upper[i] - lower[i]) * weight;
        let closing = parameter(1);
        let source_omega = PI / parameter(2);
        let growth = parameter(5).exp() * REFERENCE_PERIOD;
        let (sin_closing, cos_closing) = (source_omega * closing).sin_cos();
        Self {
            closing,
            return_time: parameter(3),
            decay: parameter(4).exp() * REFERENCE_PERIOD,
            growth,
            source_omega,
            sin_closing,
            omega_cos_closing: source_omega * cos_closing,
            onset: source_omega * (-growth * closing).exp(),
        }
    }

    pub(super) fn harmonic(&self, number: usize) -> Complex64 {
        let omega = TAU * number as f64;
        let s = Complex64::new(self.growth, -omega);
        let rotation = Complex64::cis(-omega * self.closing);
        // TrainSV 1.3.1 and TrainSV2 2.1 both subtract the squared source frequency.
        let opening = -(rotation * (s * self.sin_closing - self.omega_cos_closing) + self.onset)
            / (self.sin_closing * (s * s - self.source_omega * self.source_omega));
        let rate = Complex64::new(self.decay, omega);
        let mut returning = -rotation / rate;
        let endpoint = 1.0 - self.decay * self.return_time;
        if self.decay * endpoint >= REFERENCE_PERIOD {
            let tail = 1.0 - self.closing;
            returning += rotation * endpoint * (1.0 - Complex64::cis(-omega * tail))
                / (Complex64::new(0.0, omega) * self.return_time * rate);
        }
        opening + returning
    }
}
