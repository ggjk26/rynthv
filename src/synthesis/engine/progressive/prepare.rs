#[path = "curve_edit.rs"]
mod curve_edit;
use super::{PcmStore, PreparedRender};
use crate::synthesis::{
    engine::{
        PreparedModelFeatures, PreparedRenderAcoustics, RenderStage,
        incremental::{IncrementalEdit, acoustics},
        models, prepare_acoustics,
    },
    plan::OwnerInput,
    render_cache::CompletedOwner,
    rendered::RenderedPhonemeTrack,
    score::{self, HOP_SAMPLES, LyricFrontend, SAMPLE_RATE},
    voice::{PreparedVoice, Result, VoiceError, VoiceFamily},
};

/// Both voice generations prepare duration and pitch before choosing a demand
/// position. Frame-level acoustics and PCM remain deferred to streaming cursors.
pub fn prepare(
    voice: &PreparedVoice,
    identity: Option<u64>,
    input: &OwnerInput,
    lexicon: &LyricFrontend,
    base: Option<&CompletedOwner>,
    mut checkpoint: impl FnMut(RenderStage) -> Result<()>,
) -> Result<PreparedRender> {
    let phrase = score::prepare_owner(input, lexicon, voice.model("duration")?, voice.family)?;
    // Precise rendering must not combine independently initialized neural
    // states or reuse a PCM suffix whose upstream recurrent history changed.
    // Exact completed-owner cache hits are still handled above this layer.
    // Fixed14 remains the fast, approximate incremental preview path.
    let legacy = voice.family == VoiceFamily::Sv2
        && crate::synthesis::stages::timbre::LegacyTimbreNetwork::matches(voice.model("timbre")?)?;
    // Acoustic A's U-Net and prior are computed for the complete owner.
    // Never reuse B-specific local note or curve patches for this topology.
    // RoPE/attention contextual rows depend on neighbouring record positions.
    // Until a dirty-radius contract exists for these graphs, do not splice
    // old contextual rows, pitch curves or PCM into a changed owner.
    let mut phonetic=false;
    if voice.family==VoiceFamily::Sv2 && base.is_some(){
        for role in ["f0","timbre"]{
            let tree=voice.model(role)?;
            let root=tree.node(tree.root_index())?;
            if let Some(&frontend)=root.children.first(){
                phonetic|=tree.node(frontend)?.type_id==crate::synthesis::stages::f0::features::phonetic_projection::PHONETIC_NOTE_FRONTEND_TYPE_ID;
            }
        }
    }
    let sixteen=voice.family==VoiceFamily::Sv2 && {
        let tree=voice.model("timbre")?;
        tree.node(tree.root_index())?.type_id==crate::synthesis::stages::timbre::TIMBRE16_ROOT_TYPE_ID
    };
    // Duration ownership crosses several musical notes in a linked sustain.
    // The old local preview assumes one independent duration record per note.
    // Rebuild the owner instead of splicing a stale vowel position or PCM.
    let linked = |p:&score::PreparedPhrase|p.records.iter().any(|r|!r.linked_durations_seconds.is_empty());
    let base = base.filter(|base| !legacy && !phonetic && !sixteen
        && !linked(&phrase) && !linked(&base.clip.state.prepared.phrase)
        && input.kernel != crate::synthesis::inference::quantized::Kernel::Precise);
    let curves = base
        .map(|base| curve_edit::reuse(base, input, &phrase))
        .transpose()?
        .flatten();
    // Note edits require the SV2 feature program.
    let base = base.filter(|base| {
        curves.is_none()
            && input.kernel == base.input.kernel
            && input.ensemble.is_none()
            && voice.family == VoiceFamily::Sv2
            && matches!(
                base.clip.state.prepared.features,
                PreparedModelFeatures::Sv2 { .. }
            )
    });
    let edit = base
        .map(|base| {
            IncrementalEdit::between(
                &base.input,
                input,
                &base.clip.state.prepared.phrase,
                &phrase,
            )
        })
        .transpose()?
        .flatten()
        .filter(|_| {
            let previous = &base.expect("an edit requires a baseline").clip.state;
            let pcm = &previous.components;
            previous.pitch.pitch.len().checked_mul(HOP_SAMPLES) == Some(pcm.primary.len())
                && pcm.primary.len() == pcm.secondary.len()
                && ((pcm.start_seconds - phrase.start_seconds) * f64::from(SAMPLE_RATE)).abs()
                    < 0.0001
        });
    let (acoustic, pcm) = if let Some(reused) = curves {
        reused
    } else if let Some((base, edit)) = base.zip(edit) {
        let updated = acoustics::recompute(
            voice,
            models::required_identity(identity)?,
            &phrase,
            &base.clip.state,
            &edit,
            &mut checkpoint,
        )?;
        let pcm = PcmStore::from_existing(
            &base.clip.state.components,
            edit.first_block..edit.stop_block,
        )?;
        (
            PreparedRenderAcoustics {
                prepared: updated.state.prepared,
                duration: updated.state.duration,
                pitch: updated.state.pitch,
                timings: updated.timings,
            },
            pcm,
        )
    } else {
        let acoustic = prepare_acoustics(voice, identity, &phrase, checkpoint)?;
        let frames = match acoustic.prepared.features {
            PreparedModelFeatures::Sv1Local => acoustic
                .prepared
                .phones
                .iter()
                .try_fold(0_usize, |total, phone| total.checked_add(phone.frames)),
            PreparedModelFeatures::Sv2 { .. } => Some(acoustic.pitch.pitch.len()),
        }
        .ok_or_else(|| VoiceError::new("Progressive acoustic frame count overflow"))?;
        let samples = frames
            .checked_mul(HOP_SAMPLES)
            .ok_or_else(|| VoiceError::new("Progressive PCM size overflow"))?;
        let pcm = PcmStore::new(phrase.start_seconds, samples)?;
        (acoustic, pcm)
    };
    let pitch = models::pitch_track(voice, &acoustic.prepared.phrase, acoustic.pitch.clone())?;
    let phonemes =
        RenderedPhonemeTrack::from_phrase(&acoustic.prepared.phrase, &acoustic.duration)?;
    Ok(PreparedRender {
        acoustic,
        pcm,
        pitch,
        phonemes,
        timbre_frames: Default::default(),
    })
}
