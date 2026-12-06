//! DDS pitch program with SV1 NOFS and SV2 compatibility input contracts.

mod controls;
mod features;
mod frontend;
mod sampler;
mod statistics;
mod timing;

use crate::synthesis::{
    inference::{ModelRuntime, Sequence},
    stages::f0::{PitchResult, TimedPhone, frontend::FrontendNote},
    voice::{
        PreparedTree, Result, VoiceError,
        embedded::types::{F0_ROOT_TYPE_ID, F0_WRAPPER_TYPE_ID},
    },
};

use frontend::Frontend;

#[derive(Clone, Copy)]
enum Contract {
    Compatible,
    Native { enhancement: f32 },
}

fn dds_note_kind(kind: u32) -> Result<u32> {
    match kind {
        // A continuation already carries its sustained phone. DDS conditions
        // it as singing while retaining the separate pitch and duration.
        0 | 2 => Ok(0),
        1 => Ok(1),
        _ => Err(VoiceError::new(format!(
            "Unsupported DDS F0 note kind: {kind}"
        ))),
    }
}

pub struct Sv1F0Stage<'a> {
    tree: &'a PreparedTree,
    frontend: Frontend<'a>,
    features: usize,
    sampler: usize,
    style: Vec<f32>,
    contract: Contract,
    defaults: controls::Defaults,
}

impl<'a> Sv1F0Stage<'a> {
    pub fn prepare(tree: &'a PreparedTree) -> Result<Self> {
        Self::prepare_contract(tree, Contract::Compatible, None)
    }

    pub fn prepare_native(tree: &'a PreparedTree, enhancement: f32) -> Result<Self> {
        Self::prepare_native_style(tree, enhancement, None)
    }

    pub(crate) fn prepare_native_style(
        tree: &'a PreparedTree,
        enhancement: f32,
        base_style: Option<&[f32]>,
    ) -> Result<Self> {
        if !enhancement.is_finite() {
            return Err(VoiceError::new("Native DDS F0 enhancement must be finite"));
        }
        Self::prepare_contract(
            tree,
            Contract::Native {
                enhancement: enhancement.clamp(0.0, 1.0),
            },
            base_style,
        )
    }

    fn prepare_contract(
        tree: &'a PreparedTree,
        contract: Contract,
        base_style: Option<&[f32]>,
    ) -> Result<Self> {
        let wrapper = tree.node(tree.root_index())?;
        let payload = tree.payload(tree.root_index())?;
        if wrapper.type_id != F0_WRAPPER_TYPE_ID
            || wrapper.children.len() != 1
            || payload.len() != 16
        {
            return Err(VoiceError::new("Expected the compatible DDS F0 wrapper"));
        }
        let parameters: Vec<f32> = payload
            .as_chunks::<4>()
            .0
            .iter()
            .take(3)
            .map(|value| f32::from_le_bytes(*value))
            .collect();
        if parameters.iter().any(|value| !value.is_finite()) {
            return Err(VoiceError::new("Compatible DDS F0 controls must be finite"));
        }
        let root = tree.node(wrapper.children[0])?;
        if root.type_id != F0_ROOT_TYPE_ID
            || root.children.len() != 5
            || !tree.payload(wrapper.children[0])?.is_empty()
        {
            return Err(VoiceError::new(
                "Expected the five-child compatible DDS F0 model",
            ));
        }
        let frontend = Frontend::prepare(tree, root.children[0])?;
        let stored_style = tree
            .tensor(root.children[1])?
            .vector()
            .ok_or_else(|| VoiceError::new("Compatible F0 style is not a float vector"))?;
        let base_style = base_style.unwrap_or(stored_style);
        if base_style.len() != stored_style.len()
            || base_style.iter().any(|value| !value.is_finite())
        {
            return Err(VoiceError::new(
                "DDS F0 base style does not match the model vector",
            ));
        }
        let mut style = base_style.to_vec();
        // Enable the default scalar style flag. Add its learned contribution
        // to the stored style independently of position C.
        let mut runtime = ModelRuntime::new(tree);
        let projection =
            runtime.execute(root.children[2], &Sequence::new(1, 1, vec![1.0])?, true)?;
        if projection.frames != 1 || projection.channels != style.len() {
            return Err(VoiceError::new(
                "Compatible F0 style projection width differs from the stored style",
            ));
        }
        for (style, &projected) in style.iter_mut().zip(&projection.values) {
            *style += projected;
        }
        Ok(Self {
            tree,
            frontend,
            features: root.children[3],
            sampler: root.children[4],
            style,
            contract,
            defaults: controls::Defaults {
                temperature: match contract {
                    Contract::Compatible => 1.0,
                    Contract::Native { .. } => parameters[0],
                },
                flagged_temperature_scale: parameters[2],
                position_scale: match contract {
                    Contract::Compatible => 1.0,
                    Contract::Native { .. } => parameters[1],
                },
            },
        })
    }

    pub(crate) fn verify_phone_mapping(
        &self,
        language: &str,
        token: &str,
        mapped: &str,
    ) -> Result<()> {
        self.frontend.verify_phone_mapping(language, token, mapped)
    }

    pub fn note_frames(&self, notes: &[FrontendNote]) -> Result<Vec<usize>> {
        match self.contract {
            Contract::Compatible => frontend::note_frame_counts(notes, self.frontend.frame_seconds),
            Contract::Native { .. } => {
                timing::note_frame_counts(notes, self.frontend.frame_seconds)
            }
        }
    }

    pub fn frame_seconds(&self) -> f64 {
        f64::from(self.frontend.frame_seconds)
    }

    pub fn predict_singing(
        &self,
        notes: &[FrontendNote],
        phones: &[TimedPhone],
        pitch_seeds: &[u32],
        vibrato: Option<&[f32]>,
    ) -> Result<PitchResult> {
        if !matches!(self.contract, Contract::Compatible) {
            return Err(VoiceError::new(
                "Native DDS F0 requires continuous phone durations",
            ));
        }
        // The SV2 adapter consumes the duration stage's corrected phone frame
        // counts directly; it does not quantize NOFS phone seconds.
        let phone_frames: Vec<_> = phones.iter().map(|phone| phone.frames).collect();
        self.predict(notes, phones, &phone_frames, pitch_seeds, vibrato)
    }

    pub fn predict_native(
        &self,
        notes: &[FrontendNote],
        phones: &[TimedPhone],
        phone_seconds: &[f64],
        pitch_seeds: &[u32],
        vibrato: Option<&[f32]>,
    ) -> Result<PitchResult> {
        if !matches!(self.contract, Contract::Native { .. }) || phone_seconds.len() != phones.len()
        {
            return Err(VoiceError::new(
                "Invalid native DDS F0 phone timing request",
            ));
        }
        let phone_frames = timing::phone_frame_counts(phone_seconds, self.frontend.frame_seconds)?;
        self.predict(notes, phones, &phone_frames, pitch_seeds, vibrato)
    }

    fn predict(
        &self,
        notes: &[FrontendNote],
        phones: &[TimedPhone],
        phone_frames: &[usize],
        pitch_seeds: &[u32],
        vibrato: Option<&[f32]>,
    ) -> Result<PitchResult> {
        if notes.is_empty() || phones.is_empty() {
            return Err(VoiceError::new(
                "Compatible F0 needs aligned note, phone and duration records",
            ));
        }
        let note_frames = self.note_frames(notes)?;
        let transpose = transposition(notes)?;
        let encoded =
            self.frontend
                .encode(notes, phones, phone_frames, transpose, self.contract)?;
        let features = features::execute(
            self.tree,
            self.features,
            &encoded,
            &note_frames,
            phone_frames,
            &self.style,
        )?;
        let controls = controls::prepare(
            notes,
            &note_frames,
            phones,
            phone_frames,
            self.defaults,
            self.contract,
            pitch_seeds,
        )?;
        if controls.positions.len() != features.context.frames {
            return Err(VoiceError::new(
                "Compatible F0 rounded phone clock extends beyond the note controls",
            ));
        }
        let expression = controls::vibrato(notes, &note_frames, vibrato)?;
        let sampled = sampler::sample(
            self.tree,
            self.sampler,
            sampler::Request {
                source: &features.source,
                context: &features.context,
                positions: &controls.positions,
                noise: &controls.noise,
                expression: &expression,
                notes,
                note_frames: &note_frames,
                vowel_mask: &encoded.vowel_mask,
                normalizer: self.frontend.normalizer,
                transpose,
                contract: self.contract,
            },
        )?;
        let inverse = |value| {
            self.frontend
                .normalizer
                .denormalize_scalar(2, value)
                .map_err(|error| VoiceError::new(error.to_string()))
        };
        let mut pitch = Vec::with_capacity(sampled.pitch.len());
        for frame in 0..sampled.pitch.len() {
            // Initial boundary checks are asymmetric: frame 0 contributes only
            // its right neighbor, and frame 1 has no left term.
            let left = if frame > 1 {
                sampled.pitch[frame - 1] * 0.25
            } else {
                0.0
            };
            let center = if frame > 0 {
                sampled.pitch[frame] * 0.5
            } else {
                0.0
            };
            let right = sampled.pitch.get(frame + 1).copied().unwrap_or(0.0) * 0.25;
            pitch.push(inverse(left + center + right)? - transpose);
        }
        if pitch.iter().any(|value| !value.is_finite()) {
            return Err(VoiceError::new(
                "Compatible DDS F0 produced non-finite pitch",
            ));
        }
        // TrainSV's DDS pitch postprocessing targets long-note intonation
        // after denormalization, before any downstream drawn pitch override.
        // Do not change the distinct SV2 compatibility contract.
        if matches!(self.contract, Contract::Native { .. }) {
            calibrate_native_pitch(&mut pitch, &encoded.vowel_mask, notes, &note_frames,
                f64::from(self.frontend.frame_seconds));
        }
        Ok(PitchResult {
            pitch,
            frame_seconds: f64::from(self.frontend.frame_seconds),
            predicted_controls: sampled.predicted_controls,
        })
    }
}

fn transposition(notes: &[FrontendNote]) -> Result<f32> {
    let mut minimum = f32::INFINITY;
    let mut maximum = f32::NEG_INFINITY;
    for note in notes {
        let pitch = note.pitch + note.pitch_offset;
        if !pitch.is_finite() {
            return Err(VoiceError::new("Compatible F0 note pitch is not finite"));
        }
        // Round the upper/lower bounds outward before computing the
        // whole-phrase shift shared by all notes.
        minimum = minimum.min(pitch.floor());
        maximum = maximum.max(pitch.ceil());
    }
    Ok(if minimum < 36.0 {
        36.0 - minimum
    } else if maximum > 79.0 {
        79.0 - maximum
    } else {
        0.0
    })
}


/// Adapted from TrainSV opensv_train/pitch.py::postprocess. The RynthV
/// adaptation uses corrected frame counts and model-local vowel masks,
/// excludes rests and explicitly controlled note centres, and tapers the
/// correction to zero at note boundaries. MIDI pitch is not a voicing flag.
fn calibrate_native_pitch(
    pitch: &mut [f32],
    vowels: &[bool],
    notes: &[FrontendNote],
    counts: &[usize],
    frame_seconds: f64,
) {
    if !frame_seconds.is_finite() || frame_seconds <= 0.0 || notes.len() != counts.len() {
        return;
    }
    let mut start = 0usize;
    for (note, &count) in notes.iter().zip(counts) {
        let Some(end) = start.checked_add(count) else { return; };
        let range = start.min(pitch.len())..end.min(pitch.len());
        start = end;
        if note.kind == 1 || note.performance.r_intonation.is_some()
            || note.performance.r_tone.is_some()
            || note.phones.iter().all(|p| matches!(p.as_str(), "sil" | "pau" | "br"))
                && note.kind != 2
        {
            continue;
        }
        calibrate_note_center(&mut pitch[range.clone()],
            vowels.get(range).unwrap_or(&[]), note.pitch + note.pitch_offset, frame_seconds);
    }
}

fn calibrate_note_center(pitch: &mut [f32], vowels: &[bool], target: f32, hop: f64) {
    let n = pitch.len();
    if n != vowels.len() || n < 3 || !target.is_finite() {
        return;
    }
    let duration = n as f64 * hop;
    let strength = ((duration - 0.3) * 10.0).clamp(0.0, 1.0);
    if strength == 0.0 { return; }
    let mut sum = 0.0_f64;
    let mut weights = 0.0_f64;
    let mut samples = 0;
    for i in n / 4..n - n / 4 {
        if !vowels[i] { continue; }
        let center = f64::from(pitch[i]);
        // Do not use a consonant or silence frame to judge vowel stability.
        // The model may carry a continuous pitch value through such frames.
        let previous = if i > 0 && vowels[i - 1] { f64::from(pitch[i - 1]) } else { center };
        let next = if i + 1 < n && vowels[i + 1] { f64::from(pitch[i + 1]) } else { center };
        let weight = 1.0 / (0.1 + (previous - center).abs() + (next - center).abs());
        sum += center * weight;
        weights += weight;
        samples += 1;
    }
    // A consonant-only note or a very short vowel cannot establish a centre.
    if samples < 3 || weights <= 0.0 || !weights.is_finite() { return; }
    let error = f64::from(target) - sum / weights;
    if !error.is_finite() || error.abs() <= 0.2 { return; }
    // Bound the correction rather than flattening deliberate octave motion
    // or compensating for a completely incompatible model.
    let correction = error.clamp(-2.0, 2.0) * strength;
    // Reserve the correction for contiguous vowel/diphthong runs. The
    // note edge still has a 50 ms taper; internal phone boundaries use a
    // shorter 25 ms taper so neighboring consonants remain unchanged.
    let mut begin = 0;
    while begin < n {
        if !vowels[begin] {
            begin += 1;
            continue;
        }
        let mut end = begin + 1;
        while end < n && vowels[end] { end += 1; }
        for i in begin..end {
            let note_edge = i.min(n - 1 - i) as f64 * hop;
            let phone_edge = (i - begin).min(end - 1 - i) as f64 * hop;
            let taper = (note_edge / 0.05).min(phone_edge / 0.025).clamp(0.0, 1.0);
            pitch[i] = (f64::from(pitch[i]) + taper * correction) as f32;
        }
        begin = end;
    }
}

#[cfg(test)]
mod calibration_tests {
    use super::*;

    #[test]
    fn train_sv_long_note_correction_preserves_boundaries_and_vibrato() {
        let mut pitch = (0..100).map(|i| 59.0 + if i % 2 == 0 { 0.1 } else { -0.1 }).collect::<Vec<f32>>();
        let before = pitch.clone();
        calibrate_note_center(&mut pitch, &[true; 100], 60.0, 0.005);
        assert_eq!(pitch[0], before[0]);
        assert_eq!(pitch[99], before[99]);
        assert!((pitch[50] - 60.1).abs() < 0.001);
        assert!(((pitch[50] - pitch[51]) - (before[50] - before[51])).abs() < 0.001);
    }

    #[test]
    fn calibration_skips_short_and_unvoiced_notes_and_small_errors() {
        let mut short = [58.0; 40];
        calibrate_note_center(&mut short, &[true; 40], 60.0, 0.005);
        assert_eq!(short, [58.0; 40]);
        let mut unvoiced = [58.0; 100];
        calibrate_note_center(&mut unvoiced, &[false; 100], 60.0, 0.005);
        assert_eq!(unvoiced, [58.0; 100]);
        let mut close = [59.9; 100];
        calibrate_note_center(&mut close, &[true; 100], 60.0, 0.005);
        assert_eq!(close, [59.9; 100]);
    }

    #[test]
    fn calibration_uses_vowel_center_and_limits_large_errors() {
        let mut pitch = [20.0; 100];
        pitch[40..60].fill(55.0);
        let mut mask = [false; 100];
        mask[40..60].fill(true);
        calibrate_note_center(&mut pitch, &mask, 60.0, 0.005);
        assert_eq!(pitch[50], 57.0);
        assert_eq!(pitch[0], 20.0);
        assert_eq!(pitch[99], 20.0);
        assert_eq!(&pitch[..40], &[20.0; 40]);
        assert_eq!(&pitch[60..], &[20.0; 40]);
        assert_eq!(pitch[40], 55.0);
        assert_eq!(pitch[59], 55.0);
    }

    #[test]
    fn calibration_preserves_consonants_between_vowel_runs() {
        let mut pitch = [59.0; 120];
        let mut mask = [true; 120];
        mask[50..70].fill(false);
        pitch[50..70].fill(48.0);
        calibrate_note_center(&mut pitch, &mask, 60.0, 0.005);
        assert_eq!(&pitch[50..70], &[48.0; 20]);
        assert_eq!(pitch[49], 59.0);
        assert_eq!(pitch[70], 59.0);
        assert!((pitch[40] - 60.0).abs() < 0.001);
        assert!((pitch[80] - 60.0).abs() < 0.001);
        assert!(pitch[48] > pitch[49] && pitch[48] < pitch[40]);
    }
}
