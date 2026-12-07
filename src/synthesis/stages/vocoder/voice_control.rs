//! Frame-aligned source-shape and spectral-envelope controls.

use crate::synthesis::voice::{Result, VoiceError};

use super::{fourier::Complex, voice_control_tension};

/// Controls applied to the learned filter spectra, before excitation filtering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceControl {
    /// Signed LF-shape adjustment; increasing vocal tension uses a negative value.
    pub tension: f32,
    pub primary_gain: f32,
    pub secondary_gain: f32,
    pub formant_ratio: f32,
}

impl Default for VoiceControl {
    fn default() -> Self {
        Self {
            tension: 0.0,
            primary_gain: 1.0,
            secondary_gain: 1.0,
            formant_ratio: 1.0,
        }
    }
}

impl VoiceControl {
    pub(super) fn validate(self) -> Result<()> {
        if !self.tension.is_finite()
            || !self.primary_gain.is_finite()
            || self.primary_gain < 0.0
            || !self.secondary_gain.is_finite()
            || self.secondary_gain < 0.0
            || !self.formant_ratio.is_finite()
            || self.formant_ratio <= 0.0
        {
            return Err(VoiceError::new("Invalid vocoder voice control"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SpectralControl {
    pub voice: VoiceControl,
    pub f0_hz: f32,
    pub shape: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Component {
    Primary,
    Secondary,
}

/// Scratch belongs to each filter so frame-window latency never changes which
/// control record is paired with a learned frequency response.
#[derive(Debug)]
pub(super) struct SpectralControlFilter {
    component: Component,
    nyquist_hz: f32,
    frequencies: Vec<f32>,
    magnitudes: Vec<f32>,
    warped: Vec<f32>,
    noise_gains: Vec<f32>,
    noise_gain_inputs: Option<(f32, f32)>,
}

impl SpectralControlFilter {
    pub fn new(component: Component, sample_rate: u32, fft_size: usize) -> Self {
        let count = fft_size / 2;
        let nyquist_hz = sample_rate as f32 * 0.5;
        Self {
            component,
            nyquist_hz,
            frequencies: (0..count)
                .map(|i| i as f32 * nyquist_hz / count as f32)
                .collect(),
            magnitudes: vec![0.0; count],
            warped: vec![0.0; count],
            noise_gains: Vec::new(),
            noise_gain_inputs: None,
        }
    }

    pub fn apply(&mut self, spectrum: &mut [Complex], control: SpectralControl) -> Result<()> {
        let voice = control.voice;
        if voice == VoiceControl::default() {
            return Ok(());
        }
        let count = self.frequencies.len();
        // Do not switch the entire formant warp on at a 1% threshold.
        // Smoothly introduce it over a small interval, so slow gender
        // automation cannot produce an abrupt spectral step.
        let warp_amount = smooth_activation((voice.formant_ratio - 1.0).abs(), 0.02);
        let warp = warp_amount > 0.0;
        let scalar_gain = match self.component {
            Component::Primary if !warp && voice.tension == 0.0 => Some(voice.primary_gain),
            // Loudness applied equally to both branches is a scalar, not a
            // change in the relative aspiration spectrum.
            Component::Secondary if !warp && voice.secondary_gain == voice.primary_gain =>
                Some(voice.secondary_gain),
            _ => None,
        };
        if let Some(gain) = scalar_gain {
            // Pure gain needs no logarithms or phase reconstruction.
            for value in spectrum.iter_mut() {
                value[0] *= gain;
                value[1] *= gain;
                if !value[0].is_finite() || !value[1].is_finite() {
                    return Err(VoiceError::new("Vocoder voice gain produced a non-finite response"));
                }
            }
            return Ok(());
        }
        if matches!(self.component, Component::Secondary) {
            let gains = (voice.primary_gain, voice.secondary_gain);
            if self.noise_gain_inputs != Some(gains) {
                self.noise_gains.clear();
                self.noise_gains.extend(self.frequencies.iter().map(|&frequency| {
                    secondary_spectral_gain(voice.primary_gain, voice.secondary_gain, frequency)
                }));
                self.noise_gains.push(voice.secondary_gain);
                self.noise_gain_inputs = Some(gains);
            }
            if !warp {
                for (value, &gain) in spectrum.iter_mut().zip(&self.noise_gains) {
                    value[0] *= gain;
                    value[1] *= gain;
                }
                return validate_response(spectrum);
            }
        }
        for (target, value) in self.magnitudes.iter_mut().zip(&spectrum[..count]) {
            *target = value[0].hypot(value[1]).max(f32::MIN_POSITIVE).ln();
        }
        if warp {
            // Keep the fundamental and the upper spectrum anchored while the
            // middle formants move. This changes magnitude, never FFT phase.
            let last = self.frequencies[count - 1];
            // Keep anchors strictly ordered even for extreme high notes.
            let upper = 8000.0_f32.min(last * 0.9);
            let middle = 4000.0_f32.min(upper * 0.8);
            let fundamental = control.f0_hz.clamp(0.0, middle * 0.9);
            let shifted = (middle * voice.formant_ratio)
                .clamp(fundamental + (upper - fundamental) * 0.001,
                       upper - (upper - fundamental) * 0.001);
            let source = [0.0, fundamental, shifted, upper, last];
            let destination = [0.0, fundamental, middle, upper, last];
            for (i, &frequency) in self.frequencies.iter().enumerate() {
                let coordinate = piecewise(&source, &destination, frequency);
                let warped = uniform(&self.magnitudes,
                    coordinate * count as f32 / self.nyquist_hz);
                self.warped[i] = self.magnitudes[i] + warp_amount * (warped - self.magnitudes[i]);
            }
        } else {
            self.warped.copy_from_slice(&self.magnitudes);
        }
        match self.component {
            Component::Primary => {
                let adjusted = adjusted_shape(control.shape, voice.tension);
                // Blend the normalized glottal correction continuously at
                // the small-shape-change cutoff used by the pulse solver.
                let tension_mix = smooth_activation(
                    ((adjusted - control.shape).abs() - 0.01).max(0.0), 0.02);
                if tension_mix > 0.0 {
                    let ratio = voice_control_tension::log_ratio(
                        control.f0_hz,
                        control.shape,
                        adjusted,
                        self.nyquist_hz,
                        &self.frequencies,
                    )?;
                    for (magnitude, change) in self.warped.iter_mut().zip(ratio) {
                        *magnitude += tension_mix * change;
                    }
                }
                for (i, value) in spectrum.iter_mut().take(count).enumerate() {
                    let magnitude = self.warped[i].exp() * voice.primary_gain;
                    replace_magnitude(value, magnitude);
                }
                spectrum[count][0] *= voice.primary_gain;
                spectrum[count][1] *= voice.primary_gain;
            }
            Component::Secondary => {
                for (i, value) in spectrum.iter_mut().take(count).enumerate() {
                    let magnitude = self.warped[i].exp() * self.noise_gains[i];
                    replace_magnitude(value, magnitude);
                }
                // At Nyquist the ramp is fully active on the native 48 kHz
                // grid. The old path accidentally left this bin at unity.
                spectrum[count][0] *= voice.secondary_gain;
                spectrum[count][1] *= voice.secondary_gain;
            }
        }
        validate_response(spectrum)
    }
}

fn validate_response(spectrum: &[Complex]) -> Result<()> {
    if spectrum.iter().flatten().any(|value| !value.is_finite()) {
        return Err(VoiceError::new("Vocoder voice controls produced a non-finite response"));
    }
    Ok(())
}

// Work in relative gain so a track's Loudness cannot alter the noise
// coloration when Breathiness and Voicing are held constant. Preserve
// exact muting and the fully active high-frequency endpoint.
fn secondary_spectral_gain(primary: f32, secondary: f32, frequency: f32) -> f32 {
    if secondary == 0.0 || primary == 0.0 || primary == secondary {
        return secondary;
    }
    // Fade out the coloration as the primary source disappears; a
    // breath-only sound must not inherit an arbitrary gain discontinuity.
    let primary = f64::from(primary);
    let secondary = f64::from(secondary);
    let reference = primary.max(secondary * 0.25);
    let ratio = secondary / reference;
    let ramp = if ratio >= 1.0 {
        ((frequency - 500.0) / 1500.0).clamp(0.0, 1.0)
    } else {
        ((frequency - 3000.0) / 4000.0).clamp(0.0, 1.0)
    };
    if ramp == 1.0 {
        return secondary as f32;
    }
    let amount = ratio.log2().abs().min(1.0);
    let presence = (primary / (secondary * 0.25)).min(1.0);
    let weight = 1.0 - (1.0 - f64::from(ramp)) * 0.3 * amount * presence;
    (reference * ratio.powf(weight)) as f32
}

fn smooth_activation(distance: f32, width: f32) -> f32 {
    let t = (distance / width).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn adjusted_shape(shape: f32, control: f32) -> f32 {
    let base = shape.clamp(0.1, 3.0);
    let control = control.clamp(-1.0, 1.0);
    let adjusted = base
        + control
            * if control > 0.0 {
                3.0 - base
            } else {
                base - 0.1
            };
    let convert = |value: f32| (value + 0.0749).ln() * -3.1276 - 6.7906;
    let original = convert(base);
    let difference = convert(adjusted) - original;
    let difference = if difference > 0.0 {
        ((f64::from(difference) / 3.0).tanh() * 3.0) as f32
    } else {
        difference
    };
    (((difference + original + 6.7906) / -3.1276).exp() - 0.0749).clamp(0.1, 3.0)
}

fn piecewise(x: &[f32; 5], y: &[f32; 5], value: f32) -> f32 {
    if value <= x[0] {
        return y[0];
    }
    let mut lower = 0;
    while lower + 1 < x.len() && x[lower + 1] < value {
        lower += 1;
    }
    if lower + 1 == x.len() {
        return y[lower];
    }
    (value - x[lower]) * (y[lower + 1] - y[lower]) / (x[lower + 1] - x[lower]) + y[lower]
}

fn uniform(values: &[f32], position: f32) -> f32 {
    if position <= 0.0 {
        return values[0];
    }
    if position >= (values.len() - 1) as f32 {
        return values[values.len() - 1];
    }
    let lower = position as usize;
    values[lower] + (values[lower + 1] - values[lower]) * (position - lower as f32)
}

fn replace_magnitude(value: &mut Complex, magnitude: f32) {
    let phase = value[1].atan2(value[0]);
    let (sin, cos) = phase.sin_cos();
    *value = [magnitude * cos, magnitude * sin];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secondary_color_is_invariant_to_common_loudness_gain() {
        for (primary, secondary) in [(1.0, 0.4), (1.0, 2.0), (0.7, 1.0)] {
            for frequency in [0.0, 500.0, 1800.0, 4000.0, 12000.0, 24000.0] {
                let a = secondary_spectral_gain(primary, secondary, frequency);
                let b = secondary_spectral_gain(primary * 0.25, secondary * 0.25, frequency);
                assert!((a * 0.25 - b).abs() < 1e-6);
            }
        }
        assert_eq!(secondary_spectral_gain(1.0, 0.0, 0.0), 0.0);
        assert_eq!(secondary_spectral_gain(0.0, 0.5, 0.0), 0.5);
        assert_eq!(secondary_spectral_gain(0.5, 0.5, 0.0), 0.5);
        assert_eq!(secondary_spectral_gain(1.0, 0.5, 24000.0), 0.5);
        assert!(secondary_spectral_gain(1.0, 1e-9, 0.0) < 1e-5);
        assert!((secondary_spectral_gain(1e-9, 0.5, 0.0) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn formant_activation_has_no_one_percent_jump() {
        assert_eq!(smooth_activation(0.0, 0.02), 0.0);
        assert_eq!(smooth_activation(0.02, 0.02), 1.0);
        let a = smooth_activation(0.00999, 0.02);
        let b = smooth_activation(0.01001, 0.02);
        assert!((a - b).abs() < 0.002);
    }

    #[test]
    fn interpolation_reaches_last_bin_continuously() {
        let values = [0.0, 1.0, 2.0];
        assert!((uniform(&values, 1.995) - 1.995).abs() < 1e-6);
        assert_eq!(uniform(&values, 2.0), 2.0);
    }

    #[test]
    fn equal_loudness_gain_scales_secondary_without_spectral_coloration() {
        let mut filter = SpectralControlFilter::new(Component::Secondary, 48_000, 8);
        let mut spectrum = [[0.3, -0.7]; 5];
        filter.apply(&mut spectrum, SpectralControl {
            voice: VoiceControl { primary_gain: 0.5, secondary_gain: 0.5, ..VoiceControl::default() },
            f0_hz: 440.0, shape: 1.0,
        }).unwrap();
        assert_eq!(spectrum, [[0.15, -0.35]; 5]);
    }

    #[test]
    fn secondary_nyquist_bin_obeys_gain() {
        let mut filter = SpectralControlFilter::new(Component::Secondary, 48_000, 8);
        let mut spectrum = [[1.0, 0.0]; 5];
        filter.apply(&mut spectrum, SpectralControl {
            voice: VoiceControl { secondary_gain: 0.5, ..VoiceControl::default() },
            f0_hz: 440.0, shape: 1.0,
        }).unwrap();
        assert_eq!(spectrum[4], [0.5, 0.0]);
    }

    #[test]
    fn pure_primary_gain_preserves_phase_and_scales_all_bins() {
        let mut filter = SpectralControlFilter::new(Component::Primary, 48_000, 8);
        let mut spectrum = [[0.3, -0.7]; 5];
        filter.apply(&mut spectrum, SpectralControl {
            voice: VoiceControl { primary_gain: 0.5, ..VoiceControl::default() },
            f0_hz: 440.0, shape: 1.0,
        }).unwrap();
        assert_eq!(spectrum, [[0.15, -0.35]; 5]);
    }
}
