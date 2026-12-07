//! Normalized glottal-source spectrum adjustment for vocal tension.

use super::{excitation_spectrum::Pulse, output::FRAME_SAMPLES};
use crate::synthesis::voice::{Result, VoiceError};

pub(super) fn log_ratio(
    f0_hz: f32,
    old_shape: f32,
    new_shape: f32,
    nyquist_hz: f32,
    frequencies: &[f32],
) -> Result<Vec<f32>> {
    if [f0_hz, old_shape, new_shape, nyquist_hz]
        .iter()
        .any(|value| !value.is_finite() || *value <= 0.0)
        || frequencies
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
    {
        return Err(VoiceError::new("Invalid tension spectrum parameters"));
    }
    // The two-hop source emits at most this many non-DC harmonics.
    let count = ((nyquist_hz / f0_hz) as usize).min(2 * FRAME_SAMPLES - 1);
    if (old_shape - new_shape).abs() <= 0.01 || count < 2 {
        return Ok(vec![0.0; frequencies.len()]);
    }
    let old = Pulse::new(old_shape);
    let new = Pulse::new(new_shape);
    let old_reference = old.harmonic(1).norm();
    let new_reference = new.harmonic(1).norm();
    let mut ratios = Vec::with_capacity(count);
    ratios.push(0.0); // Tension colors the spectrum relative to its fundamental.
    for harmonic in 2..=count {
        let before = old.harmonic(harmonic).norm() / old_reference;
        let after = new.harmonic(harmonic).norm() / new_reference;
        let change = (after / before).ln() as f32;
        if !change.is_finite() {
            return Err(VoiceError::new("Invalid tension harmonic magnitude"));
        }
        ratios.push(change);
    }
    // Entry zero is F0, entry one is 2*F0, and so on. Map FFT bins
    // onto that harmonic grid and hold the end values outside it.
    let result: Vec<_> = frequencies
        .iter()
        .map(|frequency| {
            let position = (*frequency / f0_hz - 1.0).max(0.0);
            if position >= (count - 1) as f32 {
                return ratios[count - 1];
            }
            let lower = position as usize;
            (ratios[lower + 1] - ratios[lower]) * (position - lower as f32) + ratios[lower]
        })
        .collect();
    if result.iter().any(|value| !value.is_finite()) {
        return Err(VoiceError::new("Tension spectrum is not finite"));
    }
    Ok(result)
}
