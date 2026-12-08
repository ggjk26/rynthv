//! Pitch-control sampling shared by full, progressive and local synthesis.

use crate::{
    model::Parameter,
    synthesis::{
        score::PreparedPhrase,
        stages::f0::{PitchResult, frontend::frame_count},
        voice::{Result, VoiceError},
    },
};

pub(super) fn sv2_controls(phrase: &PreparedPhrase) -> Result<Option<Vec<f32>>> {
    let Some(controls) = &phrase.pitch_controls else {
        return Ok(None);
    };
    let count = phrase.notes.iter().try_fold(0_usize, |count, note| {
        count
            .checked_add(frame_count(note)?)
            .ok_or_else(|| VoiceError::new("Pitch control frame count overflow"))
    })?;
    controls
        .sample(
            phrase.start_seconds,
            crate::synthesis::score::FRAME_SECONDS,
            count,
        )
        .map(Some)
}

pub(super) fn expressiveness(
    phrase: &PreparedPhrase,
    step: f64,
    count: usize,
) -> Result<Option<Vec<f32>>> {
    phrase
        .performance_controls
        .as_ref()
        .map(|controls| controls.sample(phrase.start_seconds, step, count))
        .transpose()
}

/// The DDS adapter consumes absolute curves after its native F0 prediction.
/// It overwrites only specified frames; SV2's neural conditioning and 15-frame
/// control blending are deliberately not substituted for this contract.
pub(super) fn apply_dds_curves(phrase: &PreparedPhrase, pitch: &mut PitchResult) -> Result<()> {
    let Some(controls) = &phrase.pitch_controls else {
        return Ok(());
    };
    let controls = controls.sample(phrase.start_seconds, pitch.frame_seconds, pitch.pitch.len())?;
    for (value, control) in pitch.pitch.iter_mut().zip(controls) {
        if control.is_finite() {
            *value = control;
        }
    }
    Ok(())
}

/// Parameter pitch deviation is applied after model prediction and absolute
/// pitch controls. Local replacements use their frame position in the owner.
pub(super) fn apply_pitch_delta(
    phrase: &PreparedPhrase,
    pitch: &mut PitchResult,
    first_frame: usize,
) -> Result<()> {
    let legacy = phrase.performance_controls.as_ref()
        .filter(|controls| controls.has_legacy_controls());
    let style = phrase.voice_controls.as_ref()
        .filter(|controls| controls.has_singing_style());
    if legacy.is_some() || style.is_some() {
        let origin = phrase.start_seconds + first_frame as f64 * pitch.frame_seconds;
        let count = pitch.pitch.len();
        let modulation = legacy
            .map(|performance| performance.sample(origin, pitch.frame_seconds, count))
            .transpose()?;
        let absolute = phrase.pitch_controls.as_ref()
            .map(|controls| controls.sample(origin, pitch.frame_seconds, count)).transpose()?;
        let tuning = phrase.voice_controls.as_ref().map_or(0.0, |voice| voice.tuning_semitones());
        for (index, value) in pitch.pitch.iter_mut().enumerate() {
            // Hand-drawn pitch and manual legacy F0 take precedence.
            if absolute.as_ref().is_some_and(|curve| curve[index].is_finite()) {
                continue;
            }
            let time = origin + index as f64 * pitch.frame_seconds;
            if let Some((performance, modulation)) = legacy.zip(modulation.as_ref())
                && let Some(manual) = performance.legacy_pitch(time, tuning, modulation[index])
            {
                *value = manual;
            } else if let Some(style) = style
                && (0.0..=127.0).contains(value)
            {
                let offset = style.singing_style_pitch_offset(time);
                if offset != 0.0 {
                    *value = (*value + offset).clamp(0.0, 127.0);
                }
            }
        }
    }
    let Some(automations) = &phrase.automations else {
        return Ok(());
    };
    if !automations.has_parameter(Parameter::Pitch) {
        return Ok(());
    }
    let values = automations.sample_parameter(
        Parameter::Pitch,
        phrase.start_seconds + first_frame as f64 * pitch.frame_seconds,
        pitch.frame_seconds,
        pitch.pitch.len(),
    )?;
    for (pitch, cents) in pitch.pitch.iter_mut().zip(values) {
        // Bound the final absolute MIDI pitch, not the editable SVP curve.
        if pitch.is_finite() {
            *pitch = (f64::from(*pitch) + f64::from(cents) / 100.0)
                .clamp(0.0, 127.0) as f32;
        }
    }
    Ok(())
}
