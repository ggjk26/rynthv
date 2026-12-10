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
    // Exact frame-control keys: cached coefficients never depend on F0 or audio history.
    warp_ratio: Option<f32>,
    warp_positions: Vec<f32>,
    noise_gain_inputs: Option<(f32,f32)>,
    noise_gains: Vec<f32>,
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
            warp_ratio: None,
            warp_positions: vec![0.0; count],
            noise_gain_inputs: None,
            noise_gains: Vec::with_capacity(count+1),
        }
    }

    pub fn apply(&mut self, spectrum: &mut [Complex], control: SpectralControl) -> Result<()> {
        let voice = control.voice;
        voice.validate()?;
        if spectrum.len() != self.frequencies.len() + 1 {
            return Err(VoiceError::new("Vocoder spectral response size mismatch"));
        }
        if voice == VoiceControl::default() {
            return Ok(());
        }
        let count = self.frequencies.len();
        let reference = crate::synthesis::execution::reference_dsp();
        // A muted component has no spectral contribution, regardless of
        // formant or tension controls. Avoid reconstructing its response.
        let component_gain = match self.component {
            Component::Primary => voice.primary_gain,
            Component::Secondary => voice.secondary_gain,
        };
        if !reference && component_gain == 0.0 {
            spectrum.fill([0.0; 2]);
            return Ok(());
        }
        // The ratio already interpolates continuously through unity.
        // A second activation envelope suppresses small gender changes.
        let warp = voice.formant_ratio != 1.0;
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
        // Adapt Astra's gain cache without caching model spectra or frame state.
        if matches!(self.component, Component::Secondary) {
            let gains=(voice.primary_gain,voice.secondary_gain);
            if self.noise_gain_inputs != Some(gains) {
                self.noise_gains.clear();
                self.noise_gains.extend(self.frequencies.iter().map(|&frequency|
                    secondary_spectral_gain(gains.0,gains.1,frequency)));
                self.noise_gains.push(voice.secondary_gain);
                self.noise_gain_inputs=Some(gains);
            }
            if !reference && !warp {
                for (value,&gain) in spectrum.iter_mut().zip(&self.noise_gains) {
                    value[0]*=gain;
                    value[1]*=gain;
                    if !value[0].is_finite() || !value[1].is_finite() {
                        return Err(VoiceError::new("Vocoder aspiration gain produced a non-finite response"));
                    }
                }
                return Ok(());
            }
        }
        for (target, value) in self.magnitudes.iter_mut().zip(&spectrum[..count]) {
            *target = value[0].hypot(value[1]).max(f32::MIN_POSITIVE).ln();
        }
        if warp {
            // Worldline-inspired inverse envelope sampling, with a smooth
            // high-band return to identity for the learned NHV filters.
            // F0 is not involved. Cache exact (unquantized) frame ratios.
            if self.warp_ratio != Some(voice.formant_ratio) {
                let map = FormantMap::new(self.frequencies[count - 1], voice.formant_ratio);
                for (position, &frequency) in self.warp_positions.iter_mut().zip(&self.frequencies) {
                    *position = map.input_hz(frequency) * count as f32 / self.nyquist_hz;
                }
                self.warp_ratio=Some(voice.formant_ratio);
            }
            for (target,&position) in self.warped.iter_mut().zip(&self.warp_positions) {
                *target=uniform(&self.magnitudes,position);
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
                    let gain = self.noise_gains[i];
                    let magnitude = self.warped[i].exp() * gain;
                    replace_magnitude(value, magnitude);
                }
                // At Nyquist the ramp is fully active on the native 48 kHz
                // grid. The old path accidentally left this bin at unity.
                spectrum[count][0] *= voice.secondary_gain;
                spectrum[count][1] *= voice.secondary_gain;
            }
        }
        if spectrum[..=count]
            .iter()
            .flatten()
            .any(|value| !value.is_finite())
        {
            return Err(VoiceError::new(
                "Vocoder voice controls produced a non-finite response",
            ));
        }
        Ok(())
    }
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
    let amount = ratio.log2().abs().min(1.0);
    let ramp = if ratio >= 1.0 {
        ((frequency - 500.0) / 1500.0).clamp(0.0, 1.0)
    } else {
        ((frequency - 3000.0) / 4000.0).clamp(0.0, 1.0)
    };
    if ramp == 1.0 { return secondary as f32; }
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

// Inverse frequency mapping inspired by OpenUtau WORLDLINE ShiftGender:
// https://github.com/openutau/OpenUtau/blob/master/cpp/worldline/model/effects.cpp
// Unlike WORLD's clamped power-envelope sampling, the learned NHV log
// magnitude envelope must not repeat the last bin over a broad high band.
// Keep the established ratio calibration, use exact reciprocal scaling in
// the formant band, then return smoothly and monotonically to identity.
// The transition integrates positive slopes with short linear ramps;
// both boundary derivatives match their adjoining regions.
struct FormantMap {
    ratio: f64,
    knee_in: f64,
    knee_out: f64,
    upper: f64,
    ramp: f64,
    middle_slope: f64,
}

impl FormantMap {
    fn new(last: f32, ratio: f32) -> Self {
        let last = f64::from(last);
        let ratio = f64::from(ratio);
        let knee_in = 4000.0_f64.min(last * 0.5 / ratio.max(1.0));
        let knee_out = knee_in * ratio;
        let upper = last.min(8000.0_f64.max(1.5 * knee_in.max(knee_out)));
        let span = upper - knee_out;
        let rise = upper - knee_in;
        let start_slope = 1.0 / ratio;
        let ramp = (span * 0.25).min(rise / (2.0 * (start_slope + 1.0)));
        let middle_slope = if span > 0.0 {
            (rise - 0.5 * ramp * (start_slope + 1.0)) / (span - ramp)
        } else {
            1.0
        };
        Self { ratio, knee_in, knee_out, upper, ramp, middle_slope }
    }

    fn input_hz(&self, output: f32) -> f32 {
        let x = f64::from(output);
        if self.ratio == 1.0 || x >= self.upper || self.upper == 0.0 {
            return output;
        }
        if x <= self.knee_out {
            return (x / self.ratio) as f32;
        }
        let t = x - self.knee_out;
        let end = self.upper - x;
        let start = 1.0 / self.ratio;
        let m = self.middle_slope;
        let value = if t < self.ramp {
            self.knee_in + t * (start + 0.5 * (m - start) * t / self.ramp)
        } else if end < self.ramp {
            self.upper - end * (1.0 + 0.5 * (m - 1.0) * end / self.ramp)
        } else {
            self.knee_in + 0.5 * self.ramp * (start + m) + (t - self.ramp) * m
        };
        value as f32
    }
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
    fn cached_gender_and_aspiration_match_fresh_filter_across_control_changes() {
        for component in [Component::Primary, Component::Secondary] {
            let mut cached=SpectralControlFilter::new(component,48000,1024);
            for (step,(ratio,primary,secondary)) in [(0.6065,1.0,0.8),(0.6065,1.0,0.8),(0.6065,0.4,1.2),(1.6487,0.4,1.2),(1.0,0.4,1.2),(0.6065,1.0,0.8)].into_iter().enumerate() {
                let voice=VoiceControl{formant_ratio:ratio,primary_gain:primary,secondary_gain:secondary,..VoiceControl::default()};
                let control=SpectralControl{voice,f0_hz:110.0+step as f32*120.0,shape:1.0};
                let source:Vec<Complex>=(0..=512).map(|i| {
                    let a=(0.2+(i as f32*0.037+step as f32*0.1).sin().abs())*0.6;
                    [a,a*0.4]
                }).collect();
                let mut actual=source.clone();
                let mut expected=source;
                cached.apply(&mut actual,control).unwrap();
                SpectralControlFilter::new(component,48000,1024).apply(&mut expected,control).unwrap();
                assert_eq!(actual,expected);
            }
        }
    }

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
    fn formant_mapping_is_neutral_continuous_and_ordered() {
        for last in [7950.0, 11950.0, 23953.125] {
            let neutral = FormantMap::new(last, 1.0);
            for i in 0..=1000 {
                let hz = last * i as f32 / 1000.0;
                assert_eq!(neutral.input_hz(hz), hz);
            }
            for ratio in [0.368, 0.6065, 0.99, 1.01, 1.6487, 2.718] {
                let map = FormantMap::new(last, ratio);
                assert_eq!(map.input_hz(0.0), 0.0);
                assert_eq!(map.input_hz(last), last);
                for fraction in [0.1, 0.5, 1.0] {
                    let input = map.knee_in as f32 * fraction;
                    assert!((map.input_hz(input * ratio) - input).abs() < 0.01);
                }
                let mut previous = 0.0;
                for i in 1..=1000 {
                    let value = map.input_hz(last * i as f32 / 1000.0);
                    assert!(value > previous && value <= last);
                    previous = value;
                }
                for boundary in [map.knee_out, map.knee_out + map.ramp,
                                 map.upper - map.ramp, map.upper] {
                    let h = 0.5_f32;
                    let x = boundary as f32;
                    let l = (map.input_hz(x) - map.input_hz(x - h)) / h;
                    let r = (map.input_hz(x + h) - map.input_hz(x)) / h;
                    assert!((l-r).abs() < 0.02, "ratio {ratio}, hz {x}: {l} vs {r}");
                }
            }
        }
    }

    #[test]
    fn gender_preserves_flat_envelopes_in_both_components() {
        for component in [Component::Primary, Component::Secondary] {
            let mut filter = SpectralControlFilter::new(component, 48000, 1024);
            for ratio in [0.368, 0.6065, 0.999, 1.0, 1.001, 1.6487, 2.718] {
                let mut spectrum = vec![[0.3, -0.4]; 513];
                filter.apply(&mut spectrum, SpectralControl {
                    voice: VoiceControl { formant_ratio: ratio, ..VoiceControl::default() },
                    f0_hz: 440.0, shape: 1.0,
                }).unwrap();
                for value in spectrum {
                    assert!((value[0] - 0.3).abs() < 1e-6);
                    assert!((value[1] + 0.4).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn low_vowel_formants_move_without_pitch_dependent_wobble(){
        let mut filter=SpectralControlFilter::new(Component::Primary,48000,4096);
        for center in [300.0_f32,450.0,700.0] {
            let spectrum:Vec<Complex>=(0..=2048).map(|i|{
                let hz=i as f32*48000.0/4096.0;
                [0.02+(-(hz-center).powi(2)/(2.0*35.0_f32.powi(2))).exp(),0.0]
            }).collect();
            for ratio in [0.6065,1.6487]{
                let voice=VoiceControl{formant_ratio:ratio,..VoiceControl::default()};
                let mut low=spectrum.clone();
                filter.apply(&mut low,SpectralControl{voice,f0_hz:110.0,shape:1.0}).unwrap();
                let mut high=spectrum.clone();
                filter.apply(&mut high,SpectralControl{voice,f0_hz:880.0,shape:1.0}).unwrap();
                assert_eq!(low,high,"Gender alone must not depend on F0");
                let peak=low.iter().enumerate().max_by(|(_,a),(_,b)|a[0].total_cmp(&b[0])).unwrap().0;
                let hz=peak as f32*48000.0/4096.0;
                assert!((hz-center).abs()>40.0,"center {center}, ratio {ratio}, peak {hz}");
                assert_eq!(hz<center,ratio<1.0);
                assert!(low.iter().flatten().all(|v|v.is_finite()));
            }
        }
    }

    #[test]
    fn gender_moves_resonance_without_changing_phase_or_neutral_signal(){
        let mut filter=SpectralControlFilter::new(Component::Primary,48000,1024);
        let spectrum:Vec<Complex>=(0..=512).map(|i|{
            let hz=i as f32*48000.0/1024.0;
            let gain=0.02+(-(hz-4000.0).powi(2)/(2.0*180.0_f32.powi(2))).exp();
            [gain*0.6,gain*0.8]
        }).collect();
        let peak=|s:&[Complex]|s.iter().enumerate().max_by(|(_,a),(_,b)|a[0].hypot(a[1]).total_cmp(&b[0].hypot(b[1]))).unwrap().0;
        let mut neutral=spectrum.clone();
        filter.apply(&mut neutral,SpectralControl{voice:VoiceControl::default(),f0_hz:1200.0,shape:1.0}).unwrap();
        assert_eq!(neutral,spectrum);
        for ratio in [0.6065,0.99,1.01,1.6487] {
            let mut shifted=spectrum.clone();
            filter.apply(&mut shifted,SpectralControl{voice:VoiceControl{formant_ratio:ratio,..VoiceControl::default()},f0_hz:1200.0,shape:1.0}).unwrap();
            let hz=peak(&shifted) as f32*48000.0/1024.0;
            assert!((hz-4000.0*ratio).abs()<100.0,"ratio {ratio}: peak {hz}");
            for bin in 1..512 {
                assert!((shifted[bin][1]*0.6-shifted[bin][0]*0.8).abs()<1e-5);
            }
        }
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
    fn aspiration_gain_preserves_complex_bins_and_exact_spectral_zeros() {
        let mut filter = SpectralControlFilter::new(Component::Secondary, 48_000, 64);
        let voice = VoiceControl { primary_gain: 0.8, secondary_gain: 0.3, ..VoiceControl::default() };
        let mut spectrum = [[0.3, -0.7]; 33];
        spectrum[0] = [0.0, 0.0];
        spectrum[12] = [1e-40, -1e-40];
        let original = spectrum;
        filter.apply(&mut spectrum, SpectralControl { voice, f0_hz: 220.0, shape: 1.0 }).unwrap();
        for (i, (actual, before)) in spectrum.iter().zip(original).enumerate() {
            let gain = secondary_spectral_gain(0.8, 0.3, i as f32 * 750.0);
            assert_eq!(*actual, [before[0] * gain, before[1] * gain]);
        }
        assert_eq!(spectrum[0], [0.0, 0.0]);
    }

    #[test]
    fn muted_component_does_not_reconstruct_warped_spectrum() {
        for component in [Component::Primary, Component::Secondary] {
            let mut filter = SpectralControlFilter::new(component, 48_000, 64);
            let mut spectrum = [[f32::MAX, f32::MAX]; 33];
            filter.apply(&mut spectrum, SpectralControl {
                voice: VoiceControl { primary_gain: 0.0, secondary_gain: 0.0,
                    formant_ratio: 1.2, tension: 0.4 },
                f0_hz: 440.0, shape: 1.0,
            }).unwrap();
            assert_eq!(spectrum, [[0.0; 2]; 33]);
        }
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
