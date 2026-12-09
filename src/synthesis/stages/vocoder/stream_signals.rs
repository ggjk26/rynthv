//! Persistent source/filter program, joined by acoustic frame index.

use std::collections::VecDeque;

use crate::synthesis::{
    inference::{ModelRuntime, Sequence},
    voice::{Result, VoiceError},
};

use super::{
    excitation::{Excitation, ExcitationFrame},
    gain_filter::GainFilter,
    interpolation::{SpectralFilterConfig, SpectralFilterStream},
    postfilter::Postfilter,
    stage::{VocoderParameters, VocoderStage},
    stream_queue::{FrameQueue, paired},
    voice_control::{Component, SpectralControl},
};

pub(crate) struct SignalStream {
    source: Excitation,
    modulation_pitch: ModulationPitch,
    gain: GainFilter,
    harmonic_filter: SpectralFilterStream,
    modulated_filter: SpectralFilterStream,
    noise_filter: SpectralFilterStream,
    postfilter: Postfilter,
    hop: usize,
    trailing_scalar: f32,
    diagnostics: Option<LayerStats>,
    spectra: [FrameQueue; 3],
    controls: [VecDeque<SpectralControl>; 3],
    normalized: FrameQueue,
    source_harmonic: FrameQueue,
    source_modulated: FrameQueue,
    source_postfilter: FrameQueue,
    harmonic: FrameQueue,
    modulated: FrameQueue,
    noise: FrameQueue,
    filtered: [FrameQueue; 3],
}

impl SignalStream {
    pub(crate) fn new(stage: &VocoderStage<'_>) -> Result<Self> {
        let hop = stage.condition.frame_samples;
        let period = stage.condition.frame_seconds;
        let make_filter = |node, component| {
            SpectralFilterStream::new(
                SpectralFilterConfig::prepare(stage.tree, node)?,
                hop,
                stage.condition.sample_rate,
                component,
            )
        };
        let postfilter = Postfilter::prepare(
            stage.tree,
            &stage.modules,
            hop,
            stage.config.gate_postfilter_noise,
        )?;
        // TrainSV2 2.1 shares the 65-tap analysis/synthesis boundary
        // implementation between the 13- and 14-child vocoders. Apply
        // it in the SV2 reference diagnostic too; leave ordinary native
        // SV2 rendering unchanged pending matching-model capture validation.
        let postfilter = if stage.positional.is_none() || crate::synthesis::execution::reference_dsp() {
            postfilter.with_native_boundaries()
        } else {
            postfilter
        };
        Ok(Self {
            source: Excitation::new(hop, period, stage.config.excitation_log_gain.exp())?
                .with_legacy_clock(stage.positional.is_none()),
            // Both legacy NHV branches consume the same cumulative clock
            // and physical F0, including the unvoiced frames. The newer
            // positional model keeps its existing release-window policy.
            modulation_pitch: ModulationPitch::new(stage.positional.is_none()
                || crate::synthesis::execution::reference_dsp()),
            gain: GainFilter::prepare(stage.tree, stage.modules.coefficients, hop, period)?,
            harmonic_filter: make_filter(stage.modules.harmonic_filter, Component::Primary)?,
            modulated_filter: make_filter(stage.modules.third_filter, Component::Primary)?,
            noise_filter: make_filter(stage.modules.noise_filter, Component::Secondary)?,
            postfilter,
            hop,
            trailing_scalar: stage.config.trailing_scalar,
            diagnostics: (std::env::var("RYNTHV_VOCODER_DIAGNOSTICS").as_deref()==Ok("1"))
                .then(LayerStats::default),
            spectra: std::array::from_fn(|_| FrameQueue::new(512)),
            controls: std::array::from_fn(|_| VecDeque::new()),
            normalized: FrameQueue::new(72),
            source_harmonic: FrameQueue::new(hop),
            source_modulated: FrameQueue::new(hop),
            source_postfilter: FrameQueue::new(hop),
            harmonic: FrameQueue::new(hop),
            modulated: FrameQueue::new(hop),
            noise: FrameQueue::new(hop),
            filtered: std::array::from_fn(|_| FrameQueue::new(hop)),
        })
    }

    pub(crate) fn process(
        &mut self,
        runtime: &mut ModelRuntime<'_>,
        parameters: VocoderParameters,
        end: bool,
    ) -> Result<(Sequence, Sequence)> {
        if parameters.normalized.frames == 0 && !end {
            return Ok((Sequence::zeros(0, self.hop)?, Sequence::zeros(0, self.hop)?));
        }
        for queue in &mut self.controls {
            queue.extend(parameters.voice_controls.iter().copied());
        }
        self.normalized.push(parameters.normalized)?;
        for (queue, spectrum) in self.spectra.iter_mut().zip(parameters.spectra) {
            queue.push(spectrum)?;
        }
        let excited = self.source.process(&parameters.excitation, end)?;
        // Legacy NHV passes physical F0 unchanged. The positional path
        // holds the preceding voiced F0 through its release window to
        // match the corresponding integrated excitation clock.
        let fundamental = self.modulation_pitch.frequencies(&parameters.excitation);
        let excitation = Sequence::from_values(self.hop, excited.samples)?;
        self.source_harmonic.push(excitation.clone())?;
        self.source_modulated.push(excitation.clone())?;
        self.source_postfilter.push(excitation)?;
        self.harmonic.push(self.gain.render(
            &fundamental,
            &excited.phase_cycles,
            &parameters.harmonic_parameters,
            end,
        )?)?;

        let (source, gain) = paired(&mut self.source_modulated, &mut self.harmonic, end)?;
        self.modulated.push(Sequence::new(
            source.frames,
            self.hop,
            source
                .values
                .iter()
                .zip(&gain.values)
                .map(|(&source, &gain)| source * (self.trailing_scalar + gain))
                .collect(),
        )?)?;

        // The harmonic filter receives raw LF; the modulated filter receives
        // the learned harmonic modulation.
        let (spectrum, source) = paired(&mut self.spectra[0], &mut self.source_harmonic, end)?;
        self.filtered[0].push({
            #[cfg(feature = "synth-profile")]
            let _profile = crate::synthesis::profiling::span("vocoder.spectral_filter.harmonic");
            self.harmonic_filter.process(
                &spectrum,
                &source,
                &take_controls(&mut self.controls[0], spectrum.frames)?,
                end,
            )?
        })?;
        let (spectrum, source) = paired(&mut self.spectra[2], &mut self.modulated, end)?;
        self.filtered[2].push({
            #[cfg(feature = "synth-profile")]
            let _profile = crate::synthesis::profiling::span("vocoder.spectral_filter.modulated");
            self.modulated_filter.process(
                &spectrum,
                &source,
                &take_controls(&mut self.controls[2], spectrum.frames)?,
                end,
            )?
        })?;

        let (condition, source) = paired(&mut self.normalized, &mut self.source_postfilter, end)?;
        self.noise
            .push(self.postfilter.process(runtime, &condition, &source, end)?)?;
        let (spectrum, noise) = paired(&mut self.spectra[1], &mut self.noise, end)?;
        self.filtered[1].push({
            #[cfg(feature = "synth-profile")]
            let _profile = crate::synthesis::profiling::span("vocoder.spectral_filter.noise");
            self.noise_filter.process(
                &spectrum,
                &noise,
                &take_controls(&mut self.controls[1], spectrum.frames)?,
                end,
            )?
        })?;
        let frames = self.filtered.iter().map(FrameQueue::frames).min().unwrap();
        if end
            && (self.filtered.iter().any(|queue| queue.frames() != frames)
                || self.controls.iter().any(|queue| !queue.is_empty()))
        {
            return Err(VoiceError::new("Vocoder final PCM branches do not align"));
        }
        let mut primary = self.filtered[0].take(frames)?;
        let third = self.filtered[2].take(frames)?;
        let secondary = self.filtered[1].take(frames)?;
        if let Some(stats)=&mut self.diagnostics {
            stats.observe(&primary.values,&third.values,&secondary.values);
            if end {stats.report();}
        }
        for (first, third) in primary.values.iter_mut().zip(third.values) {
            *first += third;
        }
        Ok((primary, secondary))
    }
}

/// Optional aggregate dry layer diagnostics. No file writes, gain changes,
/// or per-frame logging. Include stream context; values are not LUFS.
#[derive(Default)]
struct LayerStats {
    samples: usize,
    energy: [f64;5],
    cross: f64,
}

impl LayerStats {
    fn observe(&mut self,harmonic:&[f32],modulated:&[f32],residual:&[f32]){
        debug_assert_eq!(harmonic.len(),modulated.len());
        debug_assert_eq!(harmonic.len(),residual.len());
        for ((&a,&b),&c) in harmonic.iter().zip(modulated).zip(residual){
            let (a,b,c)=(f64::from(a),f64::from(b),f64::from(c));
            for (sum,value) in self.energy.iter_mut().zip([a,b,c,a+b,a+b+c]){
                *sum+=value*value;
            }
            self.cross+=a*b;
            self.samples+=1;
        }
    }

    fn db(&self,index:usize)->f64{
        if self.samples==0 {return -120.0;}
        10.0*(self.energy[index]/self.samples as f64).max(1e-12).log10()
    }

    fn correlation(&self)->f64{
        let denominator=(self.energy[0]*self.energy[1]).sqrt();
        if denominator>0.0 {(self.cross/denominator).clamp(-1.0,1.0)}else{0.0}
    }

    fn report(&self){
        eprintln!("RynthV vocoder layers (stream context included, dB RMS, samples={}): harmonic={:.2}, modulation={:.2}, residual={:.2}, periodic={:.2}, mono={:.2}, harmonic/modulation correlation={:.4}",
            self.samples,self.db(0),self.db(1),self.db(2),self.db(3),self.db(4),self.correlation());
    }
}

fn take_controls(
    queue: &mut VecDeque<SpectralControl>,
    frames: usize,
) -> Result<Vec<SpectralControl>> {
    if queue.len() < frames {
        return Err(VoiceError::new(
            "Vocoder spectral controls lost frame alignment",
        ));
    }
    Ok(queue.drain(..frames).collect())
}


/// The raw LF and learned harmonic modulation share a phase clock. Only the
/// first unvoiced frame carries an audible previous LF half-window; after
/// that no frequency is held across the unvoiced gap. Reference mode keeps
/// the serialized program's original physical F0 inputs.
struct ModulationPitch {
    reference: bool,
    previous_voiced_hz: Option<f32>,
}

impl ModulationPitch {
    fn new(reference: bool) -> Self {
        Self { reference, previous_voiced_hz: None }
    }

    fn frequencies(&mut self, frames: &[ExcitationFrame]) -> Vec<f32> {
        frames.iter().map(|frame| {
            if self.reference {
                return frame.f0_hz;
            }
            if frame.voicing > 0.0 {
                self.previous_voiced_hz = Some(frame.f0_hz);
                frame.f0_hz
            } else {
                self.previous_voiced_hz.take().unwrap_or(frame.f0_hz)
            }
        }).collect()
    }
}

#[cfg(test)]
mod modulation_pitch_tests {
    use super::*;

    fn frame(f0_hz: f32, voicing: f32) -> ExcitationFrame {
        ExcitationFrame { f0_hz, shape: 1.0, voicing }
    }

    #[test]
    fn layer_diagnostics_detect_cancellation_and_preserve_chunk_totals(){
        let (a,b,c)=([1.0,-1.0,1.0,-1.0],[-1.0,1.0,-1.0,1.0],[0.25;4]);
        let mut whole=LayerStats::default();
        whole.observe(&a,&b,&c);
        let mut split=LayerStats::default();
        split.observe(&a[..2],&b[..2],&c[..2]);
        split.observe(&a[2..],&b[2..],&c[2..]);
        assert_eq!(whole.energy,split.energy);
        assert_eq!(whole.samples,4);
        assert_eq!(whole.correlation(),-1.0);
        assert_eq!(whole.db(3),-120.0);
        assert_eq!(whole.db(4),whole.db(2));
    }

    #[test]
    fn release_window_does_not_use_unvoiced_placeholder_pitch() {
        let frames = [
            frame(220.0, 1.0), frame(235.0, 0.2),
            frame(100.0, 0.0), frame(90.0, 0.0),
            frame(330.0, 0.4), frame(340.0, 1.0),
        ];
        let expected = vec![220.0, 235.0, 235.0, 90.0, 330.0, 340.0];
        assert_eq!(ModulationPitch::new(false).frequencies(&frames), expected);
        let mut split = ModulationPitch::new(false);
        let mut actual = split.frequencies(&frames[..2]);
        assert!(split.frequencies(&[]).is_empty());
        actual.extend(split.frequencies(&frames[2..3]));
        actual.extend(split.frequencies(&frames[3..]));
        assert_eq!(actual, expected);
        assert_eq!(ModulationPitch::new(true).frequencies(&frames),
            vec![220.0, 235.0, 100.0, 90.0, 330.0, 340.0]);
    }

    #[test]
    fn initial_unvoiced_frames_and_restarts_do_not_hold_stale_pitch() {
        let mut clock = ModulationPitch::new(false);
        assert_eq!(clock.frequencies(&[frame(100.0, 0.0), frame(200.0, 1.0),
            frame(100.0, 0.0), frame(100.0, 0.0), frame(400.0, 1.0)]),
            vec![100.0, 200.0, 200.0, 100.0, 400.0]);
    }
}
