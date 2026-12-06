//! Family-specific record-level onset placement.
//!
//! The original note retains its phonemes. Only the derived frontend records
//! move leading consonants into the preceding record before duration inference.

use crate::synthesis::{
    stages::{duration::DurationRecord, f0::frontend::FrontendNote},
    voice::{PreparedTree, Result, VoiceError, VoiceFamily},
};

/// Keep the score's individual note/pitch rows but let a truly inherited
/// sustain share one continuous phone allocation with its lexical owner.
/// Adapted from the reference RynthV linked-duration approach (MIT).
/// Native SV1 retains continuous seconds; frame-based families use their quantized partition.
pub(super) fn link_sustains(
    tree:&PreparedTree,records:&mut [DurationRecord],notes:&mut [FrontendNote],
    family:VoiceFamily,seeds:&[Option<crate::model::RetakeSeeds>],
    controls:Option<&super::PreparedPerformanceControls>,
)->Result<()>{
    if records.len()!=notes.len()||records.len()!=seeds.len(){return Err(VoiceError::new("Sustain record count mismatch"));}
    let mut owner:Option<usize>=None;
    for index in 0..records.len(){
        if notes[index].kind==2 && records[index].phones.len()==1{
            let candidate=&records[index].phones[0];
            if let Some(anchor)=owner{
                let mut nucleus=None;
                let mut consonant=None;
                for phone in &records[anchor].phones{
                    let p=tree.resolve_phone(&phone.language,&phone.token)?;
                    if matches!(phone.token.as_str(),"sil"|"pau"|"br")||p.used_silence_fallback
                        ||matches!(p.source_class,Some("silence"|"breath")){
                        nucleus=None;consonant=None;
                    }else if matches!(p.source_class,Some("vowel"|"diphthong")){
                        nucleus=Some(phone);
                    }else{
                        consonant=Some(phone);
                    }
                }
                let inherited=nucleus.or(consonant).is_some_and(|p|p.language==candidate.language&&p.token==candidate.token);
                // Explicit per-phone edits cannot be merged without losing
                // their source-note identity; keep those records independent.
                // Duration sampling is owned by the anchor, and DDS
                // timbre sampling uses per-phone seeds. Never discard an
                // explicitly different retake while linking a sustain.
                let anchor_seed=seeds[anchor].unwrap_or_default();
                let candidate_seed=seeds[index].unwrap_or_default();
                let compatible_seed=if family==VoiceFamily::Sv2 {
                    anchor_seed.duration==candidate_seed.duration
                }else{anchor_seed.timbre==candidate_seed.timbre};
                let has_timing=|phone:&crate::synthesis::stages::duration::ExplicitPhone| {
                    phone.duration_seconds.is_some()||phone.attributes!=Default::default()
                        ||phone.source.is_some_and(|source|controls.is_some_and(|c|c.has_legacy_phone_timing(source.note_id)))
                };
                // Explicit durations on the anchor refer to its original
                // syllable clock, not to an arbitrarily expanded tie chain.
                // Keep both owners when either has independent timing edits.
                // A rap syllable has its own tone/accent and articulation.
                // Sharing its phoneme allocation with a sung vowel removes
                // that syllable from the duration model's input altogether.
                // Keep ordinary singing ties linked, including pitch changes.
                let compatible_mode = notes[anchor].performance.mode == crate::model::NoteMode::Singing
                    && notes[index].performance.mode == crate::model::NoteMode::Singing
                    && notes[anchor].tag == notes[index].tag;
                if inherited && compatible_seed && compatible_mode && !has_timing(candidate)
                    && !records[anchor].phones.iter().any(has_timing){
                    let seconds=if family==VoiceFamily::Sv1{
                        notes[index].duration_seconds/f64::from(notes[index].parts)
                    }else{
                        crate::synthesis::stages::f0::frontend::frame_count(&notes[index])? as f64*notes[index].frame_seconds
                    };
                    records[anchor].linked_durations_seconds.push(seconds);
                    records[index].phones.clear();
                    notes[index].phones.clear();
                    continue;
                }
            }
        }
        owner=if notes[index].kind==1 || records[index].phones.iter().all(|p|matches!(p.token.as_str(),"sil"|"pau"|"br")){
            None
        }else{Some(index)};
    }
    Ok(())
}

pub(super) fn redistribute_onsets(
    tree: &PreparedTree,
    records: &mut [DurationRecord],
    notes: &mut [FrontendNote],
    family: VoiceFamily,
    audible_preroll: Option<usize>,
) -> Result<()> {
    if records.len() != notes.len() {
        return Err(VoiceError::new(
            "Onset redistribution requires matching frontend records",
        ));
    }

    // Resolve every source class before mutating either array. The selected
    // language table matters: classifying the unified symbol is not equivalent.
    let mut prefixes = Vec::with_capacity(records.len());
    let mut barriers = Vec::with_capacity(records.len());
    for record in records.iter() {
        let mut ends_in_pause = false;
        let mut interrupted = false;
        let mut first_core = None;
        for (index, phone) in record.phones.iter().enumerate() {
            let resolved = tree.resolve_phone(&phone.language, &phone.token)?;
            ends_in_pause = matches!(phone.token.as_str(), "sil" | "pau" | "br")
                || matches!(resolved.source_class, Some("silence" | "breath"));
            interrupted |= ends_in_pause && first_core.is_none();
            let core = match family {
                // SV1 transfers every leading non-vowel, including
                // semivowels; silence and breath are not nuclei.
                VoiceFamily::Sv1 => {
                    matches!(resolved.source_class, Some("vowel" | "diphthong"))
                }
                // SV2 treats sil/pau and language-local silence/breath
                // classes as nuclei in addition to vowels and diphthongs.
                VoiceFamily::Sv2Compatible | VoiceFamily::Sv2 => {
                    matches!(phone.token.as_str(), "sil" | "pau")
                        || matches!(
                            resolved.source_class,
                            Some("vowel" | "diphthong" | "silence" | "breath")
                        )
                }
            };
            if core && first_core.is_none() {
                first_core = Some(index);
            }
        }
        barriers.push(ends_in_pause);
        prefixes.push(if interrupted {
            0
        } else {
            first_core.unwrap_or(0)
        });
    }

    // The final empty tie remains a musical note, but its phoneme owner
    // is the last nonempty record. Borrow the next onset from that owner.
    let mut previous:Option<usize>=None;
    for (index,&prefix) in prefixes.iter().enumerate(){
        if records[index].phones.is_empty(){continue;}
        if let Some(earlier_index)=previous{
            if notes[index].kind!=2 && prefix>0
                && (!barriers[earlier_index]||audible_preroll==Some(earlier_index))
                && (notes[earlier_index].kind!=1||audible_preroll==Some(earlier_index)){
                let (earlier,current)=records.split_at_mut(index);
                earlier[earlier_index].phones.extend(current[0].phones.drain(..prefix));
            }
        }
        previous=Some(index);
    }

    for (record, note) in records.iter().zip(notes) {
        note.phones = record
            .phones
            .iter()
            .map(|phone| phone.token.clone())
            .collect();
    }
    Ok(())
}
