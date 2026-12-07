//! The ordinary vocoder source excitation.
//! LF spectral coefficients are phase-aligned, synthesized through chirp-Z,
//! and overlap-added with a two-hop Hann window. This is an internal source
//! for the learned vocoder filters, never a substitute singing output.

use super::{excitation_fourier::ChirpSynthesizer, excitation_spectrum};
use crate::synthesis::{
    execution::checkpoint,
    voice::{Result, VoiceError},
};

/// Physical inputs consumed by the excitation generator.
#[derive(Clone, Copy, Debug)]
pub struct ExcitationFrame {
    pub f0_hz: f32,
    pub shape: f32,
    /// Amplitude of the periodic excitation in this frame.
    pub voicing: f32,
}

#[derive(Debug)]
pub struct ExcitationBatch {
    /// Consecutive hop-sized source waveforms. The first input primes overlap;
    /// `final_batch` returns the remaining right half of that overlap.
    pub samples: Vec<f32>,
    /// Phase after each accepted input frame, including the priming frame.
    pub phase_cycles: Vec<f64>,
}

pub struct Excitation {
    hop: usize,
    reference: bool,
    legacy_clock: bool,
    frame_period: f32,
    sample_rate: f32,
    window: Vec<f32>,
    envelope: Option<(f32, usize)>,
    amplitudes: Vec<f32>,
    phases: Vec<f32>,
    frequencies: Vec<f32>,
    real: Vec<f32>,
    imag: Vec<f32>,
    waveform: Vec<f32>,
    overlap: Vec<f32>,
    fourier: ChirpSynthesizer,
    phase: f64,
    previous_hop_cycles: Option<f64>,
    priming: bool,
    finished: bool,
}

impl Excitation {
    /// `gain` is `exp(root.excitation_log_gain)`; `frame_period` comes from
    /// the condition module. For the initial Mo Xu model the hop is 240 and
    /// the period is float32 0.005. The root selects source mode zero.
    pub fn new(hop: usize, frame_period: f32, gain: f32) -> Result<Self> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("vocoder.excitation.prepare");
        if hop == 0
            || hop > i32::MAX as usize / 2
            || !frame_period.is_finite()
            || frame_period <= 0.0
            || !gain.is_finite()
            || gain < 0.0
        {
            return Err(VoiceError::new("Invalid vocoder excitation configuration"));
        }
        let length = hop * 2;
        let sample_rate = hop as f32 / frame_period;
        if !sample_rate.is_finite() {
            return Err(VoiceError::new(
                "Vocoder excitation sample rate is not finite",
            ));
        }
        let window = (0..length)
            .map(|index| {
                let angle = (index as f32 / length as f32) * std::f32::consts::TAU;
                (1.0 - angle.cos()) * 0.5 * gain
            })
            .collect();
        Ok(Self {
            hop,
            reference: crate::synthesis::execution::reference_dsp(),
            legacy_clock: false,
            frame_period,
            sample_rate,
            window,
            envelope: None,
            amplitudes: vec![0.0; length],
            phases: vec![0.0; length],
            frequencies: (1..=length)
                .map(|harmonic| (harmonic * 100) as f32)
                .collect(),
            real: vec![0.0; length + 1],
            imag: vec![0.0; length + 1],
            waveform: vec![0.0; length],
            overlap: vec![0.0; length],
            fourier: ChirpSynthesizer::new(length)?,
            phase: 0.0,
            previous_hop_cycles: None,
            priming: true,
            finished: false,
        })
    }

    /// The 13-child NHV graph was conditioned on the serialized source
    /// clock (f32 increments, f64 cumulative sum). Select this independently
    /// of reference arithmetic so FFT acceleration and precise chirps remain
    /// available in ordinary legacy rendering.
    pub(super) fn with_legacy_clock(mut self, enabled: bool) -> Self {
        self.legacy_clock = enabled;
        self
    }

    /// Reset is an explicit stream boundary, not an unvoiced-frame action.
    pub fn reset(&mut self) {
        self.overlap.fill(0.0);
        self.phase = 0.0;
        self.previous_hop_cycles = None;
        self.priming = true;
        self.finished = false;
    }

    pub fn process(
        &mut self,
        frames: &[ExcitationFrame],
        final_batch: bool,
    ) -> Result<ExcitationBatch> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("vocoder.excitation.process");
        if self.finished {
            return Err(VoiceError::new(
                "Vocoder excitation stream has already finished",
            ));
        }
        for frame in frames {
            if !frame.f0_hz.is_finite()
                || frame.f0_hz < 0.0
                || !(0.0..=1.0).contains(&frame.voicing)
                || (frame.voicing > 0.0 && (frame.f0_hz == 0.0 || !frame.shape.is_finite()))
            {
                return Err(VoiceError::new("Invalid vocoder excitation frame"));
            }
        }
        let flush_tail = final_batch && (!self.priming || !frames.is_empty());
        let output_frames = frames
            .len()
            .checked_add(usize::from(flush_tail))
            .and_then(|count| count.checked_sub(usize::from(self.priming && !frames.is_empty())))
            .ok_or_else(|| VoiceError::new("Vocoder excitation frame count overflow"))?;
        let sample_count = output_frames
            .checked_mul(self.hop)
            .ok_or_else(|| VoiceError::new("Vocoder excitation sample count overflow"))?;
        let mut samples = Vec::new();
        samples
            .try_reserve_exact(sample_count)
            .map_err(|_| VoiceError::new("Could not allocate vocoder excitation samples"))?;
        let mut phase_cycles = Vec::new();
        phase_cycles
            .try_reserve_exact(frames.len())
            .map_err(|_| VoiceError::new("Could not allocate vocoder excitation phase history"))?;

        // Spectral/FFT scratch is reusable and has no musical state. Keep the
        // small overlap/phase state local until every frame has succeeded.
        let mut overlap = self.overlap.clone();
        let mut phase = self.phase;
        let mut previous_hop_cycles = self.previous_hop_cycles;
        let mut priming = self.priming;
        for frame in frames {
            checkpoint()?;
            // Phase is referenced to the center of each two-hop window.
            // Integrate both F0 endpoints so the two oscillators meet in
            // phase halfway through their overlap, where their weights match.
            let hop_cycles = f64::from(self.frame_period) * f64::from(frame.f0_hz);
            // Unvoiced acoustic frames can carry a placeholder F0. Do not
            // interpolate that value into the first audible voiced window.
            // Keep the phase clock running for the learned modulation path.
            phase = if self.reference || self.legacy_clock {
                // Float32 hop increment, float64 cumulative sum; unvoiced
                // frames still advance with their supplied physical F0.
                phase + f64::from(self.frame_period * frame.f0_hz)
            } else {
                advance_phase(&mut previous_hop_cycles, phase, hop_cycles, frame.voicing)
            };
            if !phase.is_finite() {
                return Err(VoiceError::new("Vocoder excitation phase overflow"));
            }
            phase_cycles.push(phase);
        }
        // All source phase clocks are computed chronologically above.
        // Independent two-hop harmonic windows may now be synthesized in
        // bounded GPU batches, but their overlap is still joined in order.
        let width = self.hop * 2;
        let batch_frames = (1024*1024 / width).clamp(1,128);
        for (chunk, phases) in frames.chunks(batch_frames).zip(phase_cycles.chunks(batch_frames)) {
            let device = self.try_device_waveforms(chunk, phases)?;
            for (index, (frame, &phase)) in chunk.iter().zip(phases).enumerate() {
                checkpoint()?;
                overlap.copy_within(self.hop.., 0);
                overlap[self.hop..].fill(0.0);
                if frame.voicing > 0.0 {
                    if let Some(waveforms) = &device {
                        self.waveform.copy_from_slice(&waveforms[index*width..(index+1)*width]);
                    } else {
                        self.synthesize_frame(*frame, phase)?;
                    }
                    for ((sample, &value), &window) in
                        overlap.iter_mut().zip(&self.waveform).zip(&self.window)
                    {
                        *sample += window * value * frame.voicing;
                    }
                }
                if !priming {
                    samples.extend_from_slice(&overlap[..self.hop]);
                }
                priming = false;
            }
        }
        if flush_tail {
            samples.extend_from_slice(&overlap[self.hop..]);
        }
        if samples.iter().any(|sample| !sample.is_finite()) {
            return Err(VoiceError::new(
                "Vocoder excitation produced non-finite samples",
            ));
        }
        self.overlap = overlap;
        self.phase = phase;
        self.previous_hop_cycles = previous_hop_cycles;
        self.priming = priming;
        self.finished = final_batch;
        Ok(ExcitationBatch {
            samples,
            phase_cycles,
        })
    }

    fn try_device_waveforms(&mut self,frames:&[ExcitationFrame],phases:&[f64])->Result<Option<Vec<f32>>>{
        if self.reference || frames.len()<16 || frames.len()>128
            || crate::synthesis::execution::reference_dsp()
            || crate::synthesis::tuning::active().backend!=crate::synthesis::tuning::Backend::Cuda
            || frames.iter().filter(|f|f.voicing>0.0).count()<16 {
            return Ok(None);
        }
        let width=self.hop*2;
        let mut angles=Vec::new();
        let mut coefficients=Vec::new();
        let mut positions=Vec::new();
        for (i,(frame,&phase)) in frames.iter().zip(phases).enumerate(){
            checkpoint()?;
            if frame.voicing>0.0 {
                if let Some(angle)=self.prepare_frame(*frame,phase)?{
                    angles.push(angle);
                    positions.push(i);
                    for (&real,&imag) in self.real[..width].iter().zip(&self.imag[..width]){
                        coefficients.extend([real,imag]);
                    }
                }
            }
        }
        let Some(waves)=self.fourier.try_batch(&angles,&coefficients)? else{return Ok(None);};
        let mut aligned=vec![0.0;frames.len()*width];
        for (i,row) in positions.into_iter().zip(waves.chunks_exact(width)){
            aligned[i*width..(i+1)*width].copy_from_slice(row);
        }
        Ok(Some(aligned))
    }

    fn synthesize_frame(&mut self, frame: ExcitationFrame, phase: f64) -> Result<()> {
        let Some(angle)=self.prepare_frame(frame,phase)? else{return Ok(());};
        self.fourier.synthesize(angle,&self.real,&self.imag,&mut self.waveform)
    }

    fn prepare_frame(&mut self, frame: ExcitationFrame, phase: f64) -> Result<Option<f32>> {
        let limit = (self.sample_rate * 0.5) / frame.f0_hz;
        // An out-of-range harmonic count skips excitation. A saturating cast
        // would instead create the maximum allowed set of harmonics.
        let width = self.hop * 2;
        let count = if self.reference || self.legacy_clock {
            // The reference normalizes by min(floor(Nyquist/F0), width),
            // even though bin zero is DC and the final bin is not generated.
            (limit as usize).min(width)
        } else if limit < i32::MAX as f32 {
            (limit as usize).min(width - 1)
        } else {
            0
        };
        let normalization_count = count;
        let count = count.min(width - 1);
        self.waveform.fill(0.0);
        if count == 0 {
            return Ok(None);
        }
        self.real.fill(0.0);
        self.imag.fill(0.0);
        let cached = self
            .envelope
            .filter(|(shape, _)| *shape == frame.shape)
            .map_or(0, |(_, size)| size);
        if count > cached {
            self.envelope = None;
            excitation_spectrum::spectrum(
                frame.shape,
                100.0,
                &self.frequencies[cached..count],
                &mut self.amplitudes[cached..count],
                &mut self.phases[cached..count],
            )?;
            self.envelope = Some((frame.shape, count));
        }
        let phase_reference = -self.phases[0];
        let fraction = phase.fract() as f32;
        let normalization = if self.legacy_clock {
            normalization_count as f32
        } else {
            limit.min((width - 1) as f32)
        };
        for harmonic in 1..=count {
            let (amplitude, angle) = if self.reference {
                let magnitude = (((self.amplitudes[harmonic - 1] * (1.0 / normalization_count as f32))
                    / frame.f0_hz) * self.sample_rate) * 0.1;
                let aligned = self.phases[harmonic - 1] - harmonic as f32 * self.phases[0];
                let angle = ((fraction - self.frame_period * frame.f0_hz) * harmonic as f32)
                    * std::f32::consts::TAU + aligned;
                (magnitude, angle)
            } else {
                let edge = nyquist_gain(harmonic as f32 / limit);
                let amplitude = (((self.amplitudes[harmonic - 1] / normalization) / frame.f0_hz)
                    * self.sample_rate) * 0.1 * edge;
                let angle = (fraction - self.frame_period * frame.f0_hz)
                    * harmonic as f32 * std::f32::consts::TAU
                    + phase_reference * harmonic as f32 + self.phases[harmonic - 1];
                (amplitude, angle)
            };
            let (sine, cosine) = angle.sin_cos();
            self.real[harmonic] = cosine * amplitude;
            self.imag[harmonic] = sine * amplitude;
        }
        Ok(Some((frame.f0_hz * -std::f32::consts::TAU) / self.sample_rate))
    }
}

/// Smoothly retire partials as their frequency approaches the sampling limit.
pub(super) fn nyquist_gain(ratio: f32) -> f32 {
    let ramp = (20.0 * (1.0 - ratio)).clamp(0.0, 1.0);
    ramp * ramp * (3.0 - 2.0 * ramp)
}

fn advance_phase(previous: &mut Option<f64>, phase: f64, cycles: f64, voicing: f32) -> f64 {
    let advance = if voicing > 0.0 {
        0.5 * (previous.unwrap_or(cycles) + cycles)
    } else {
        previous.unwrap_or(cycles)
    };
    *previous = (voicing > 0.0).then_some(cycles);
    phase + advance
}

#[cfg(test)]
mod phase_tests {
    use super::*;

    #[test]
    fn empty_source_flush_does_not_invent_audio() {
        let mut source = Excitation::new(240, 0.005, 1.0).unwrap();
        let batch = source.process(&[], true).unwrap();
        assert!(batch.samples.is_empty());
        assert!(batch.phase_cycles.is_empty());
        source.reset();
        assert!(source.process(&[], false).unwrap().samples.is_empty());
    }

    #[test]
    fn glides_and_voicing_transitions_are_chunk_invariant() {
        let frames: Vec<_> = (0..37).map(|i| ExcitationFrame {
            f0_hz: 180.0 + 5.0 * i as f32,
            shape: 0.7 + 0.02 * i as f32,
            voicing: if (12..17).contains(&i) { 0.0 } else if i == 17 { 0.4 } else { 1.0 },
        }).collect();
        let mut source = Excitation::new(240, 0.005, 1.0).unwrap();
        let expected = source.process(&frames, true).unwrap();
        assert_eq!(expected.samples.len(), frames.len() * 240);
        source.reset();
        let mut samples = Vec::new();
        let mut phases = Vec::new();
        for chunk in frames.chunks(7) {
            let actual = source.process(chunk, false).unwrap();
            samples.extend(actual.samples);
            phases.extend(actual.phase_cycles);
        }
        samples.extend(source.process(&[], true).unwrap().samples);
        assert_eq!(samples, expected.samples);
        assert_eq!(phases, expected.phase_cycles);
    }

    #[test]
    fn voiced_glide_integrates_both_frequency_endpoints() {
        let mut previous = None;
        let first = advance_phase(&mut previous, 0.0, 1.0, 1.0);
        let second = advance_phase(&mut previous, first, 2.0, 1.0);
        assert_eq!(second, 2.5);
    }

    #[test]
    fn voicing_restart_does_not_interpolate_placeholder_pitch() {
        let mut previous = Some(2.0);
        let silent = advance_phase(&mut previous, 10.0, 0.1, 0.0);
        assert_eq!(silent, 12.0);
        assert_eq!(previous, None);
        assert_eq!(advance_phase(&mut previous, silent, 3.0, 1.0), 15.0);
    }
}

#[cfg(test)]
mod native_clock_tests {
    use super::*;
    #[test]
    fn legacy_model_clock_preserves_serialized_phase_without_reference_fft() {
        let frames: Vec<_> = (0..37).map(|i| ExcitationFrame {
            f0_hz: 180.0 + 6.7 * i as f32,
            shape: 1.2,
            voicing: if (11..16).contains(&i) {0.0} else {1.0},
        }).collect();
        let mut source = crate::synthesis::execution::with_reference_dsp(false, ||
            Excitation::new(240, 0.005, 1.0)).unwrap().with_legacy_clock(true);
        assert!(!source.reference);
        let whole = source.process(&frames, true).unwrap();
        let mut phase = 0.0;
        for (frame, actual) in frames.iter().zip(&whole.phase_cycles) {
            phase += f64::from(0.005_f32 * frame.f0_hz);
            assert_eq!(*actual, phase);
        }
        source.reset();
        let mut samples = Vec::new();
        let mut phases = Vec::new();
        for chunk in frames.chunks(7) {
            let batch = source.process(chunk, false).unwrap();
            samples.extend(batch.samples);
            phases.extend(batch.phase_cycles);
        }
        samples.extend(source.process(&[], true).unwrap().samples);
        assert_eq!(samples, whole.samples);
        assert_eq!(phases, whole.phase_cycles);
    }

    #[test]
    fn native_clock_consumes_unvoiced_pitch_and_is_chunk_invariant() {
        let frames = [ExcitationFrame { f0_hz: 220.0, shape: 1.2, voicing: 1.0 },
            ExcitationFrame { f0_hz: 100.0, shape: 1.2, voicing: 0.0 },
            ExcitationFrame { f0_hz: 330.0, shape: 1.2, voicing: 1.0 }];
        let mut source = crate::synthesis::execution::with_native_fixedpoint(|| Excitation::new(240, 0.005, 1.0)).unwrap();
        let full = source.process(&frames, true).unwrap();
        let mut expected = 0.0;
        for (frame, phase) in frames.iter().zip(&full.phase_cycles) {
            expected += f64::from(0.005_f32 * frame.f0_hz);
            assert_eq!(*phase, expected);
        }
        source.reset();
        let mut split = Vec::new();
        for frame in &frames {
            split.extend(source.process(std::slice::from_ref(frame), false).unwrap().samples);
        }
        split.extend(source.process(&[], true).unwrap().samples);
        assert_eq!(split, full.samples);
    }
}
