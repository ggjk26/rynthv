//! Reuse contextual neural predictions only when all upstream inputs match.
use super::*;
use crate::synthesis::{
    score::{FRAME_SECONDS, PreparedPhrase},
    stages::vocoder::VoiceControl,
};

pub(super) fn reuse(
    base: &CompletedOwner,
    input: &OwnerInput,
    phrase: &PreparedPhrase,
) -> Result<Option<(PreparedRenderAcoustics, PcmStore)>> {
    let previous = &base.clip.state;
    let pcm = &previous.components;
    if input.ensemble.is_some()
        || pcm.start_seconds != phrase.start_seconds
        || pcm.primary.len() != pcm.secondary.len()
        || !pcm.primary.len().is_multiple_of(HOP_SAMPLES)
        || (base.input.automation == input.automation
            && base.input.track_automation == input.track_automation)
    {
        return Ok(None);
    }
    let mut comparable = input.clone();
    for (current, old) in [
        (&mut comparable.automation, &base.input.automation),
        (
            &mut comparable.track_automation,
            &base.input.track_automation,
        ),
    ] {
        for key in ["loudness", "tension", "breathiness", "voicing", "gender"] {
            current.remove(key);
            if let Some(value) = old.get(key) {
                current.insert(key.to_owned(), value.clone());
            }
        }
    }
    if comparable != *base.input {
        return Ok(None);
    }
    let frames = pcm.primary.len() / HOP_SAMPLES;
    let mut first = frames;
    let mut end = 0;
    for start in (0..frames).step_by(512) {
        crate::synthesis::execution::checkpoint()?;
        let count = (frames - start).min(512);
        let sample = |p: &PreparedPhrase| -> Result<Option<Vec<VoiceControl>>> {
            p.voice_controls
                .as_ref()
                .map(|c| {
                    c.sample_vocoder_controls(
                        p.start_seconds + start as f64 * FRAME_SECONDS,
                        FRAME_SECONDS,
                        count,
                    )
                })
                .transpose()
                .map(Option::flatten)
        };
        let old = sample(&previous.prepared.phrase)?;
        let new = sample(phrase)?;
        for i in 0..count {
            let at = |v: &Option<Vec<VoiceControl>>| v.as_ref().map(|v| v[i]).unwrap_or_default();
            if at(&old) != at(&new) {
                first = first.min(start + i);
                end = start + i + 1;
            }
        }
    }
    if end == 0 {
        return Ok(None);
    }
    let block = |i: usize| ((pcm.start_seconds + i as f64 * FRAME_SECONDS) * 2.0).floor();
    // Include one half-second guard on each side for filters and seam alignment.
    if block(first) < 1.0 && pcm.start_seconds < 0.0 {
        return Ok(None);
    }
    let dirty = (block(first) - 1.0).max(0.0) as usize..(block(end) + 2.0) as usize;
    let store = PcmStore::from_existing(pcm, dirty)?;
    let mut prepared = previous.prepared.clone();
    prepared.phrase.automations = phrase.automations.clone();
    prepared.phrase.voice_controls = phrase.voice_controls.clone();
    Ok(Some((
        PreparedRenderAcoustics {
            prepared,
            duration: previous.duration.clone(),
            pitch: previous.pitch.clone(),
            timings: Default::default(),
        },
        store,
    )))
}
