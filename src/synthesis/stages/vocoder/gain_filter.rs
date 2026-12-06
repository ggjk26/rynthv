//! Learned harmonic amplitudes/phases with Hann overlap-add.
//!
//! Synthesizes a bank of cosines using prepared frequency factors and a
//! two-hop overlap buffer, without multiplying an incoming PCM stream.

use std::{f32::consts::TAU, sync::Arc};

use super::excitation::nyquist_gain;
use crate::synthesis::{
    execution::checkpoint,
    inference::Sequence,
    voice::{PreparedTree, Result, TensorStorage, VoiceError},
};

pub struct GainFilter {
    factors: Arc<[f32]>,
    reference: bool,
    hop: usize,
    effective_sample_rate: f32,
    window: Vec<f32>,
    overlap: Vec<f32>,
    work: Vec<f32>,
    first: bool,
    finished: bool,
}

impl GainFilter {
    /// `factors_node` is vocoder root child 4. Root child 5 predicts twice
    /// this vector's width: log amplitudes, followed by phases in radians.
    /// `frame_period` is the time-axis interval used to
    /// derive `hop = round(sample_rate * frame_period)`.
    pub fn prepare(
        tree: &PreparedTree,
        factors_node: usize,
        hop: usize,
        frame_period: f32,
    ) -> Result<Self> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("vocoder.gain_filter.prepare");
        let TensorStorage::FloatVector { values: factors } = tree.tensor(factors_node)? else {
            return Err(VoiceError::new(
                "Vocoder harmonic factors must be a float vector",
            ));
        };
        if factors.is_empty() || factors.iter().any(|value| !value.is_finite()) {
            return Err(VoiceError::new(
                "Vocoder harmonic factors are empty or non-finite",
            ));
        }
        if hop == 0
            || hop > i32::MAX as usize / 2
            || !frame_period.is_finite()
            || frame_period <= 0.0
        {
            return Err(VoiceError::new("Invalid harmonic renderer time axis"));
        }
        let effective_sample_rate = hop as f32 / frame_period;
        if !effective_sample_rate.is_finite() {
            return Err(VoiceError::new(
                "Harmonic renderer sample rate is not finite",
            ));
        }
        let length = hop * 2;
        // Root construction passes scale = 1.0. The period is exactly 2H,
        // rather than the symmetric-window alternative 2H - 1.
        let window = (0..length)
            .map(|sample| (1.0 - (sample as f32 / length as f32 * TAU).cos()) * 0.5)
            .collect();
        Ok(Self {
            factors: Arc::clone(factors),
            reference: crate::synthesis::execution::reference_dsp(),
            hop,
            effective_sample_rate,
            window,
            overlap: vec![0.0; length],
            work: vec![0.0; length],
            first: true,
            finished: false,
        })
    }

    pub fn parameter_channels(&self) -> usize {
        self.factors.len() * 2
    }

    pub fn reset(&mut self) {
        self.overlap.fill(0.0);
        self.work.fill(0.0);
        self.first = true;
        self.finished = false;
    }

    /// `phase_cycles` is the caller's accumulated fundamental phase, before
    /// multiplication by the model's frequency factor and by 2*pi. It is not
    /// the learned phase: that occupies the second half of `parameters`.
    /// Output rows each contain `hop` consecutive PCM samples. The initial
    /// half-window is suppressed; flush emits the trailing half-window.
    pub fn render(
        &mut self,
        frequency_hz: &[f32],
        phase_cycles: &[f64],
        parameters: &Sequence,
        flush: bool,
    ) -> Result<Sequence> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("vocoder.gain_filter.render");
        if self.finished {
            return Err(VoiceError::new(
                "Harmonic renderer was already flushed; reset it first",
            ));
        }
        parameters.validate()?;
        if parameters.channels != self.parameter_channels()
            || frequency_hz.len() != parameters.frames
            || phase_cycles.len() != parameters.frames
        {
            return Err(VoiceError::new(
                "Harmonic controls and network outputs do not align",
            ));
        }
        if frequency_hz
            .iter()
            .chain(&parameters.values)
            .any(|value| !value.is_finite())
            || phase_cycles.iter().any(|phase| !phase.is_finite())
        {
            return Err(VoiceError::new(
                "Harmonic controls contain non-finite values",
            ));
        }
        let flush_tail = flush && (!self.first || parameters.frames > 0);
        let frames = parameters.frames - usize::from(self.first && parameters.frames > 0)
            + usize::from(flush_tail);
        let mut output = Sequence::zeros(frames, self.hop)?;
        let mut emitted = 0;
        for frame in 0..parameters.frames {
            checkpoint()?;
            self.overlap.copy_within(self.hop.., 0);
            self.overlap[self.hop..].fill(0.0);
            self.work.fill(0.0);
            let controls = parameters.frame(frame)?;
            for (band, &factor) in self.factors.iter().enumerate() {
                if self.reference {
                    // TrainSV2's reference modulation intentionally converts
                    // cumulative cycles to float32 before multiplying ratios.
                    let amplitude = controls[band].exp();
                    let phase = controls[self.factors.len() + band];
                    let step = factor * (1.0 / self.effective_sample_rate);
                    let base = phase_cycles[frame] as f32 * factor;
                    for (sample, target) in self.work.iter_mut().enumerate() {
                        let local = (sample as f32 - self.hop as f32) * frequency_hz[frame];
                        let angle = (local * step + base) * TAU + phase;
                        *target += angle.cos() * amplitude;
                    }
                    continue;
                }
                let cycles_per_sample = f64::from(frequency_hz[frame]) * f64::from(factor)
                    / f64::from(self.effective_sample_rate);
                let gain = nyquist_gain((2.0 * cycles_per_sample.abs()) as f32);
                // A fully retired partial cannot contribute audio. Skip it
                // before exp(), which would otherwise permit infinity * zero
                // for a large but finite model log amplitude.
                if gain == 0.0 {
                    continue;
                }
                let amplitude = controls[band].exp() * gain;
                let phase = phase_cycles[frame] * f64::from(factor) * std::f64::consts::TAU
                    + f64::from(controls[self.factors.len() + band]);
                if !amplitude.is_finite() || !phase.is_finite() {
                    return Err(VoiceError::new("Harmonic amplitude or phase overflow"));
                }
                add_harmonic(
                    &mut self.work,
                    self.hop,
                    cycles_per_sample,
                    phase,
                    amplitude,
                );
            }
            for ((target, &value), &weight) in
                self.overlap.iter_mut().zip(&self.work).zip(&self.window)
            {
                *target += value * weight;
                if !target.is_finite() {
                    return Err(VoiceError::new(
                        "Harmonic overlap-add produced a non-finite sample",
                    ));
                }
            }
            if !self.first {
                output.values[emitted * self.hop..(emitted + 1) * self.hop]
                    .copy_from_slice(&self.overlap[..self.hop]);
                emitted += 1;
            }
            self.first = false;
        }
        if flush_tail {
            output.values[emitted * self.hop..(emitted + 1) * self.hop]
                .copy_from_slice(&self.overlap[self.hop..]);
        }
        self.finished = flush;
        Ok(output)
    }
}

fn add_harmonic(
    output: &mut [f32],
    hop: usize,
    cycles_per_sample: f64,
    phase: f64,
    amplitude: f32,
) {
    if amplitude == 0.0 {
        return;
    }
    let step = cycles_per_sample * std::f64::consts::TAU;
    let (step_sin, step_cos) = step.sin_cos();
    let (mut sin, mut cos) = (phase - hop as f64 * step).sin_cos();
    for output in output {
        *output += (cos as f32) * amplitude;
        (sin, cos) = (
            sin * step_cos + cos * step_sin,
            cos * step_cos - sin * step_sin,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> GainFilter {
        let hop = 240;
        GainFilter {
            factors: Arc::from([1.0_f32, 2.0, 3.5]),
            reference: false,
            hop,
            effective_sample_rate: 48_000.0,
            window: (0..hop * 2).map(|i| (1.0 - (i as f32 / (hop * 2) as f32 * TAU).cos()) * 0.5).collect(),
            overlap: vec![0.0; hop * 2],
            work: vec![0.0; hop * 2],
            first: true,
            finished: false,
        }
    }

    #[test]
    fn retired_harmonics_do_not_overflow_at_nyquist() {
        let mut filter = fixture();
        // At 10 kHz the 3.5x band is above Nyquist. Its finite
        // log-amplitude would overflow exp() if evaluated before gating.
        let ordinary = Sequence::from_values(6, vec![-2.0, -3.0, 0.0, 0.1, 0.2, 0.3]).unwrap();
        let extreme = Sequence::from_values(6, vec![-2.0, -3.0, 1000.0, 0.1, 0.2, 0.3]).unwrap();
        let expected = filter.render(&[10_000.0], &[50.0], &ordinary, true).unwrap();
        filter.reset();
        let actual = filter.render(&[10_000.0], &[50.0], &extreme, true).unwrap();
        assert_eq!(actual.values, expected.values);
        assert!(actual.values.iter().any(|&v| v != 0.0));
    }

    #[test]
    fn modulation_empty_flush_and_chunked_glide_keep_frame_count() {
        let mut filter = fixture();
        let empty = Sequence::zeros(0, 6).unwrap();
        assert_eq!(filter.render(&[], &[], &empty, true).unwrap().frames, 0);
        filter.reset();
        let hz: Vec<_> = (0..21).map(|i| 180.0 + 3.0 * i as f32).collect();
        let phase: Vec<_> = (0..21).map(|i| i as f64 * 1.2).collect();
        let params = Sequence::from_values(6, [-2.0, -3.0, -4.0, 0.1, 0.2, 0.3].repeat(hz.len())).unwrap();
        let whole = filter.render(&hz, &phase, &params, true).unwrap();
        assert_eq!(whole.frames, hz.len());
        filter.reset();
        let mut actual = Vec::new();
        for start in (0..hz.len()).step_by(5) {
            let end = (start + 5).min(hz.len());
            let part = params.slice_frames(start..end).unwrap();
            actual.extend(filter.render(&hz[start..end], &phase[start..end], &part, false).unwrap().values);
        }
        actual.extend(filter.render(&[], &[], &empty, true).unwrap().values);
        assert_eq!(actual, whole.values);
    }
}

#[cfg(test)]
mod reference_tests {
    use super::*;

    #[test]
    fn reference_modulation_matches_direct_float32_phase_after_long_context() {
        let hop = 240;
        let mut filter = GainFilter {
            factors: Arc::from([1.25_f32]), reference: true, hop,
            effective_sample_rate: 48_000.0,
            window: (0..2*hop).map(|i| (1.0 - (i as f32/(2*hop) as f32*TAU).cos())*0.5).collect(),
            overlap: vec![0.0; 2*hop], work: vec![0.0; 2*hop], first: true, finished: false,
        };
        let params = Sequence::from_values(2, vec![0.0, 0.3]).unwrap();
        let cycles = 12000.123456789_f64;
        let result = filter.render(&[220.0], &[cycles], &params, true).unwrap();
        for (i, &value) in result.values.iter().enumerate() {
            let angle = ((i as f32 * 220.0) * (1.25 * (1.0 / 48_000.0)) + cycles as f32 * 1.25) * TAU + 0.3;
            assert_eq!(value, angle.cos() * filter.window[i+hop]);
        }
    }
}
