use super::{
    ExplicitScore, FRAME_SECONDS, LyricFrontend, PreparedPhrase, ScoreNote, ScorePhone,
    joins_english_word, options,
};
use crate::{
    model::{Language, PronunciationDictionary, QUARTER},
    synthesis::{
        plan::{GlobalBlick, NoteInput, OwnerInput, TempoMapping},
        voice::{PreparedTree, Result, VoiceError, VoiceFamily},
    },
};

pub fn prepare_owner(
    input: &OwnerInput,
    lexicon: &LyricFrontend,
    duration_tree: &PreparedTree,
    family: VoiceFamily,
) -> Result<PreparedPhrase> {
    let score = ExplicitScore::from_owner(input, lexicon, duration_tree, family)?;
    let performance_controls=super::PreparedPerformanceControls::new(input)?;
    let mut phrase = score.prepare_with_timing_controls(duration_tree, family,performance_controls.as_ref())?;
    let style = super::singing_style::PreparedSingingStyle::new(input.singing_style, &score);
    drop(score);
    phrase.automations = super::PreparedAutomations::new(input)?.map(std::sync::Arc::new);
    phrase.voice_controls =
        super::PreparedVoiceControls::new(input, family, phrase.automations.clone(), style)?;
    let tuning = phrase
        .voice_controls
        .as_ref()
        .map_or(0.0, super::PreparedVoiceControls::tuning_semitones);
    if tuning != 0.0 {
        // Apply tuning to model conditions after validating the score's MIDI
        // pitches. Rest and boundary records share the same group tuning.
        for (record, note) in phrase.records.iter_mut().zip(&mut phrase.notes) {
            record.pitch_offset += tuning as f32;
            note.pitch_offset += tuning as f32;
        }
    }
    phrase.pitch_controls = super::PreparedPitchControls::new(input, tuning);
    phrase.performance_controls = performance_controls;
    Ok(phrase)
}

impl ExplicitScore {
    pub fn from_owner(
        input: &OwnerInput,
        lexicon: &LyricFrontend,
        duration_tree: &PreparedTree,
        family: VoiceFamily,
    ) -> Result<Self> {
        options::validate_owner(input, family)?;
        if !input.singing_style.valid() {
            return Err(VoiceError::new("RynthV 演唱风格强度超出范围"));
        }
        validate_tempo(&input.tempo)?;
        let language = lexicon.language(input)?;
        let mut sources = Vec::new();
        for note in &input.notes {
            if options::muted(&note.attributes)? {
                continue;
            }
            options::validate_note(note, family)?;
            if note.duration <= 0 {
                return Err(VoiceError::new(format!(
                    "Note {} has non-positive duration",
                    note.id
                )));
            }
            let begin = note
                .onset
                .0
                .checked_add(input.content_offset.0)
                .ok_or_else(|| VoiceError::new("Global note onset overflows"))?;
            let end = begin
                .checked_add(note.duration)
                .ok_or_else(|| VoiceError::new("Global note end overflows"))?;
            sources.push(SourceNote {
                begin,
                end,
                note,
                language,
            });
        }
        sources.sort_by_key(|source| (source.begin, source.note.id));
        if sources.windows(2).any(|pair| pair[0].end > pair[1].begin) {
            return Err(VoiceError::new(
                "Overlapping notes within one synthesis owner are not supported",
            ));
        }
        let dictionary = input.voice.dictionary.as_ref();
        for index in 0..sources.len() {
            let source = &sources[index];
            let previous = index.checked_sub(1).map(|index| &sources[index]);
            let joined = previous.is_some_and(|previous| previous.joins(source))
                || sources.get(index + 1).is_some_and(|next| source.joins(next));
            let inherited = if crate::model::is_sustain_lyric(&source.note.lyrics) {
                previous
                    .filter(|previous| previous.end == source.begin)
                    .map_or(language, |previous| previous.language)
            } else {
                language
            };
            sources[index].language =
                lexicon.note_language(source.note, inherited, dictionary, joined)?;
        }
        let mut word_parts = split_english_words(&sources, lexicon, dictionary);
        contextual_mandarin_words(&sources,lexicon,dictionary,&mut word_parts);
        let visible_begin_seconds = seconds_at(&input.tempo, input.visible_begin)?;
        let visible_end_seconds = input
            .visible_end
            .map(|end| seconds_at(&input.tempo, end))
            .transpose()?;
        let start_seconds = sources
            .first()
            .map(|source| seconds_at(&input.tempo, GlobalBlick(source.begin)))
            .transpose()?
            .unwrap_or(visible_begin_seconds);
        let mut score = Self {
            start_seconds,
            visible_begin_seconds,
            visible_end_seconds,
            notes: Vec::new(),
        };
        let mut previous_time = 0.0;
        let mut previous_end_seconds = start_seconds;
        let mut previous_pitch = 60.0;
        for (source, word_part) in sources.into_iter().zip(word_parts) {
            let SourceNote {
                begin,
                end,
                note,
                language: note_language,
            } = source;
            let begin_seconds = seconds_at(&input.tempo, GlobalBlick(begin))?;
            let end_seconds = seconds_at(&input.tempo, GlobalBlick(end))?;
            let begin_time = relative_time(begin_seconds - start_seconds, family)?;
            let end_time = relative_time(end_seconds - start_seconds, family)?;
            let (duration_seconds, gap_seconds) = if family == VoiceFamily::Sv1 {
                (
                    end_seconds - begin_seconds,
                    begin_seconds - previous_end_seconds,
                )
            } else {
                (
                    (end_time - begin_time) * FRAME_SECONDS,
                    (begin_time - previous_time) * FRAME_SECONDS,
                )
            };
            if end_time <= begin_time {
                return Err(VoiceError::new(format!(
                    "Note {} is shorter than one model frame",
                    note.id
                )));
            }
            let detune = note
                .extensions
                .get("detune")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or_default();
            let pitch = note
                .pitch
                .checked_add(input.pitch_offset)
                .filter(|pitch| (0..=127).contains(pitch))
                .map(|pitch| f64::from(pitch) + detune / 100.0)
                .filter(|pitch| (0.0..=127.0).contains(pitch))
                .ok_or_else(|| {
                    VoiceError::new(format!("Note {} pitch is outside MIDI range", note.id))
                })? as f32;
            let previous_count = score.notes.len();
            if gap_seconds > 0.0 {
                // SV1 gaps are flagged rest records (kind 1); SV2 gaps
                // use the default kind and an unset flag.
                score.notes.push(ScoreNote {
                    source_note_id: None,
                    retake_seeds: Default::default(),
                    performance: Default::default(),
                    duration_seconds: gap_seconds,
                    // Match the SV2 reference frontend: the following note owns
                    // the rest pitch context. Native DDS retains the prior pitch.
                    pitch: if family == VoiceFamily::Sv1 { previous_pitch } else { pitch },
                    phones: vec![ScorePhone {
                                duration_seconds: None,
                        language: language.id().to_owned(),
                        token: "sil".to_owned(),
                        source: None,
                        attributes: Default::default(),
                        source_note_onset_seconds: None,
                    }],
                    kind: u32::from(family == VoiceFamily::Sv1),
                    flag: family == VoiceFamily::Sv1,
                    tag: None,
                    parts: 1,
                    part_index: 0,
                });
            }
            let extension = crate::model::is_sustain_lyric(&note.lyrics);
            // Imported note boundaries can differ by less than the 5 ms model
            // frame. Keep the gap on the score clock and carry only the phone.
            let predecessor = if extension && begin_seconds - previous_end_seconds < FRAME_SECONDS {
                score.notes[..previous_count].last()
            } else {
                None
            };
            let inherited_language = predecessor
                .and_then(|previous| previous.phones.last())
                .and_then(|phone| crate::model::Language::parse(&phone.language))
                .unwrap_or(language);
            let note_language = if extension {
                lexicon.note_language(note, inherited_language, dictionary, false)?
            } else { note_language };
            let alphabet=options::alphabet(input,note);
            let explicit = note.phonemes.trim();
            let placeholder = sustain_placeholder(explicit);
            let syllables = if extension {
                let override_phones = if placeholder {
                    None
                } else {
                    super::pronunciation::split_input_phones(explicit,note_language,lexicon,alphabet,duration_tree)?
                };
                match override_phones {
                    Some(phones) => phones,
                    None => {
                        let token = last_sustained_phone(predecessor, note_language.id(), duration_tree)?;
                        vec![vec![token.unwrap_or_else(|| "sil".to_owned())]]
                    }
                }
            } else {
                super::pronunciation::resolve_note(
                    note,
                    note_language,
                    lexicon,
                    dictionary,
                    word_part.as_deref(),
                    input.singing_style.uses_older_initials() && note.musical_type == "singing",
                    alphabet,
                    duration_tree,
                )?
            };
            let parts = u32::try_from(syllables.len())
                .map_err(|_| VoiceError::new("Too many syllables in one note"))?;
            if parts == 0 || syllables.iter().any(Vec::is_empty) {
                return Err(VoiceError::new(format!("Note {} has no phonemes", note.id)));
            }
            let phoneme_attributes =
                crate::model::PhonemeAttributes::read(&note.attributes).map_err(VoiceError::new)?;
            let extension_has_sound = extension && syllables.iter().flatten()
                .any(|token| !matches!(token.as_str(), "sil" | "pau" | "br"));
            let mut phone_index = 0;
            for (part_index, tokens) in syllables.into_iter().enumerate() {
                score.notes.push(ScoreNote {
                    source_note_id: Some(note.id),
                    retake_seeds: Some(super::retakes::note_seeds(note, family)?),
                    performance: crate::model::NotePerformance::from_parts(
                        &note.musical_type,
                        &note.attributes,
                    )
                    .map_err(VoiceError::new)?,
                    duration_seconds,
                    pitch,
                    phones: tokens
                        .into_iter()
                        .map(|token| {
                            let index = phone_index;
                            phone_index += 1;
                            ScorePhone {
                                duration_seconds: None,
                                language: note_language.id().to_owned(),
                                token,
                                source: Some(crate::model::SourcePhone {
                                    note_id: note.id,
                                    phone_index: index,
                                }),
                                attributes: phoneme_attributes
                                    .get(index)
                                    .copied()
                                    .unwrap_or_default(),
                                source_note_onset_seconds: Some(begin_seconds),
                            }
                        })
                        .collect(),
                    kind: if extension_has_sound { 2 } else { 0 },
                    // SV1 uses the note flag for even syllable splitting,
                    // which is enabled unless the note explicitly disables it.
                    flag: family == VoiceFamily::Sv1
                        && note
                            .attributes
                            .get("evenSyllableDuration")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(true),
                    tag: note
                        .extensions
                        .get("accent")
                        .and_then(serde_json::Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned),
                    parts,
                    part_index: part_index as u32,
                });
            }
            previous_time = end_time;
            previous_end_seconds = end_seconds;
            previous_pitch = pitch;
        }
        // ExplicitScore::prepare materializes the boundary context
        // and moves leading consonants into the preceding temporal record.
        Ok(score)
    }
}

struct SourceNote<'a> {
    begin: i64,
    end: i64,
    note: &'a NoteInput,
    language: Language,
}

impl SourceNote<'_> {
    fn joins(&self, next: &Self) -> bool {
        self.end == next.begin && joins_english_word(&self.note.lyrics, &next.note.lyrics)
    }

    fn english_fragment(&self, dictionary: Option<&PronunciationDictionary>) -> Option<&str> {
        let lyric = self.note.lyrics.trim();
        if self.language != Language::English
            || matches!(lyric.to_ascii_lowercase().as_str(), "br" | "sil" | "pau")
            || !self.note.phonemes.trim().is_empty()
            || dictionary.is_some_and(|dict| {
                dict.language == Language::English && dict.entries.contains_key(lyric)
            })
        {
            return None;
        }
        super::lyrics::english::word(lyric)
    }
}

/// Resolve genuine Mandarin words spread across successive single-Han
/// notes. Respect explicit/frozen phonemes, language changes, rests and
/// project dictionary entries. No syllable is moved across a note boundary.
fn contextual_mandarin_words(sources:&[SourceNote<'_>],lexicon:&LyricFrontend,
    dictionary:Option<&PronunciationDictionary>,parts:&mut [Option<Vec<String>>]){
    let eligible=|source:&SourceNote<'_>|{
        let lyric=source.note.lyrics.trim();
        source.language==Language::Mandarin
            && source.note.phonemes.trim().is_empty()
            && !dictionary.is_some_and(|d|d.language==Language::Mandarin&&d.entries.contains_key(lyric))
            && lyric.chars().count()==1
            && lyric.chars().all(|ch|matches!(ch as u32,0x3400..=0x4dbf|0x4e00..=0x9fff|0xf900..=0xfaff|0x20000..=0x323af))
    };
    let mut start=0;
    while start<sources.len(){
        if !eligible(&sources[start]){start+=1;continue;}
        let mut end=start+1;
        while end<sources.len() && end-start<8 && sources[end-1].end==sources[end].begin && eligible(&sources[end]){
            end+=1;
        }
        let mut matched=false;
        for last in (start+2..=end).rev(){
            let word:String=sources[start..last].iter().map(|s|s.note.lyrics.trim()).collect();
            if let Some(rows)=lexicon.mandarin_word_reading(&word)
                && rows.len()==last-start{
                for (slot,phones) in parts[start..last].iter_mut().zip(rows){*slot=Some(phones);}
                start=last;
                matched=true;
                break;
            }
        }
        if !matched{start+=1;}
    }
}

fn split_english_words(
    sources: &[SourceNote<'_>],
    lexicon: &LyricFrontend,
    dictionary: Option<&PronunciationDictionary>,
) -> Vec<Option<Vec<String>>> {
    let mut parts = vec![None; sources.len()];
    let mut start = 0;
    while start + 1 < sources.len() {
        let current = &sources[start];
        if !current.joins(&sources[start + 1]) {
            start += 1;
            continue;
        }
        let Some(first) = current.english_fragment(dictionary) else {
            start += 1;
            continue;
        };
        let mut word = first.to_owned();
        let mut end = start + 1;
        while end < sources.len() && sources[end - 1].joins(&sources[end]) {
            let Some(fragment) = sources[end].english_fragment(dictionary) else {
                break;
            };
            word.push_str(fragment);
            end += 1;
        }
        if end > start + 1
            && let Some(syllables) = lexicon.english_reading(&word)
            && syllables.len() == end - start
        {
            for (slot, phones) in parts[start..end].iter_mut().zip(syllables) {
                *slot = Some(phones);
            }
        }
        start = end;
    }
    parts
}

/// Imported and previously frozen continuation labels may contain a literal
/// prefix or several silence tokens. Only discard these placeholder readings
/// for a sustain lyric; an explicit audible phone (or breath) remains an override.
fn sustain_placeholder(reading: &str) -> bool {
    let reading = reading.trim();
    let reading = reading.strip_prefix('.').unwrap_or(reading);
    reading.split_whitespace().all(|token|
        crate::model::is_sustain_lyric(token) || matches!(token, "sil" | "pau"))
}

/// Select the last vowel nucleus of a source note when present. When there
/// is no vowel (e.g. the user explicitly entered a sustained "m" or "n"),
/// carry that consonant instead. A silence/breath record breaks inheritance.
fn last_sustained_phone(
    previous: Option<&ScoreNote>,
    language: &str,
    tree: &PreparedTree,
) -> Result<Option<String>> {
    let Some(previous) = previous.filter(|note| note.source_note_id.is_some()) else {
        return Ok(None);
    };
    let mut last_consonant = None;
    let mut last_vowel = None;
    for phone in &previous.phones {
        if phone.language != language
            || matches!(phone.token.as_str(), "sil" | "pau" | "br")
        {
            last_consonant = None;
            last_vowel = None;
            continue;
        }
        let resolved = tree.resolve_phone(language, &phone.token)?;
        if resolved.used_silence_fallback || matches!(resolved.source_class, Some("silence" | "breath")) {
            last_consonant = None;
            last_vowel = None;
            continue;
        }
        if matches!(resolved.source_class, Some("vowel" | "diphthong")) {
            last_vowel = Some(phone.token.clone());
        } else {
            last_consonant = Some(phone.token.clone());
        }
    }
    Ok(last_vowel.or(last_consonant))
}

/// Native SV1 retains seconds; SV2 uses integer frame positions. The latter
/// remain exact f64 integers so subtraction happens before scaling to seconds.
fn relative_time(seconds: f64, family: VoiceFamily) -> Result<f64> {
    let frames = seconds / FRAME_SECONDS;
    if !frames.is_finite() || frames < 0.0 || frames >= u32::MAX as f64 {
        return Err(VoiceError::new(
            "Score time exceeds the supported model frame range",
        ));
    }
    match family {
        // SV1 retains the mapped note duration in seconds. Both
        // syllable partitioning and phone timing corrections precede its
        // acoustic consumer's cumulative frame quantization.
        VoiceFamily::Sv1 => Ok(seconds),
        // Quantize SV2 absolute boundaries relative to the phrase origin,
        // rather than each duration independently, to avoid accumulated drift.
        VoiceFamily::Sv2Compatible | VoiceFamily::Sv2 => {
            Ok((frames + f64::from_bits(0x3fdf_ffff_ffff_ffff)).trunc())
        }
    }
}

fn validate_tempo(mapping: &TempoMapping) -> Result<()> {
    if !mapping.origin_seconds.is_finite()
        || mapping
            .points
            .first()
            .is_none_or(|point| point.position.0 != 0)
        || mapping
            .points
            .iter()
            .any(|point| !point.bpm.is_finite() || point.bpm <= 0.0)
        || mapping
            .points
            .windows(2)
            .any(|pair| pair[0].position.0 >= pair[1].position.0)
    {
        return Err(VoiceError::new("Invalid project tempo mapping"));
    }
    Ok(())
}

fn seconds_at(mapping: &TempoMapping, position: GlobalBlick) -> Result<f64> {
    let mut seconds = mapping.origin_seconds;
    if position.0 < 0 {
        seconds += position.0 as f64 / QUARTER as f64 * 60.0 / mapping.points[0].bpm;
    } else {
        for (index, point) in mapping.points.iter().enumerate() {
            if position.0 <= point.position.0 {
                break;
            }
            let end = mapping
                .points
                .get(index + 1)
                .map_or(position.0, |next| next.position.0.min(position.0));
            let distance = i128::from(end) - i128::from(point.position.0);
            seconds += distance as f64 / QUARTER as f64 * 60.0 / point.bpm;
        }
    }
    if !seconds.is_finite() {
        return Err(VoiceError::new("Project time mapping is non-finite"));
    }
    Ok(seconds)
}

#[cfg(test)]
mod sustain_tests {
    use super::*;
    use crate::{model::{Note, Project}, synthesis::plan::Planner};

    #[test]
    fn mandarin_word_context_respects_gaps_and_manual_labels(){
        let frontend=LyricFrontend::new(None,"mandarin",&["mandarin".into()]).unwrap();
        let mut project=Project::default();
        for (beat,lyric,phones) in [(0,"银",""),(1,"行",""),(3,"银",""),(5,"行",""),(6,"音",""),(7,"乐","manual")]{
            let mut note=Note::new(beat*QUARTER,QUARTER,60);
            note.lyrics=lyric.into();
            note.phonemes=phones.into();
            project.tracks[0].main_group.notes.push(note);
        }
        let mut planner=Planner::default();
        let plan=planner.update(&project,1, |_|None);
        let input=&plan.requests.values().next().unwrap().input;
        let notes=&input.notes;
        let sources:Vec<_>=notes.iter().map(|note|SourceNote{
            begin:note.onset.0,end:note.onset.0+note.duration,note,language:Language::Mandarin,
        }).collect();
        let mut parts=vec![None;sources.len()];
        contextual_mandarin_words(&sources,&frontend,None,&mut parts);
        assert_eq!(parts[0],frontend.resolve(Language::Mandarin,"yin").unwrap().into_iter().next());
        assert_eq!(parts[1],frontend.resolve(Language::Mandarin,"hang").unwrap().into_iter().next());
        assert!(parts[2..].iter().all(Option::is_none));
    }

    #[test]
    fn mandarin_hanzi_native_mapping_and_explicit_override(){
        use crate::synthesis::voice::{PHONE_SET_TYPE_ID,embedded::Record,test_prepared_tree};
        fn string(out:&mut Vec<u8>,v:&str){out.extend((v.len() as u32).to_le_bytes());out.extend(v.as_bytes());}
        fn strings(out:&mut Vec<u8>,v:&[&str]){out.extend((v.len() as u32).to_le_bytes());for s in v{string(out,s);}}
        fn table(name:&str,symbols:&[&str],classes:&[&str])->Record{
            let mut bytes=PHONE_SET_TYPE_ID.to_vec();
            string(&mut bytes,name);strings(&mut bytes,symbols);strings(&mut bytes,classes);
            strings(&mut bytes,symbols);strings(&mut bytes,&["silence","breath","stop","vowel","nasal","coda"]);
            Record{bytes,children:vec![]}
        }
        let tree=test_prepared_tree(vec![
            table("english-arpabet",&["sil","pau","br","t","ih","n"],&["silence","silence","breath","stop","vowel","nasal"]),
            table("mandarin-xsampa",&["sil","pau","br","t","th","i","n",":n","N"],&["silence","silence","breath","stop","stop","vowel","nasal","coda","coda"]),
            table("multiphone",&["sil","pau","br","t","th","i","ih","n",":n","N"],&["silence","silence","breath","stop","stop","vowel","vowel","nasal","coda","coda"]),
            Record{bytes:vec![0;16],children:vec![0,1,2]}
        ]).unwrap();
        let parts=super::super::pronunciation::split_phones(".th i :n n i N",Language::Mandarin,&tree).unwrap().unwrap();
        assert_eq!(parts,vec![vec!["th","i",":n"],vec!["n","i","N"]]);
        let frontend=LyricFrontend::new(None,"english",&["english".into(),"mandarin".into()]).unwrap();
        let mut project=Project::default();
        let group=&mut project.tracks[0].main_group;
        let mut ids=Vec::new();
        for (index,(lyric,phones,force_mandarin)) in [
            ("亭","",false),("亭","t ih n",false),("亭","th i N",false),
            ("ting","",true),(".th i :n","",true)
        ].into_iter().enumerate(){
            let mut note=Note::new(index as i64*QUARTER,QUARTER,60);
            note.lyrics=lyric.into();note.phonemes=phones.into();
            if force_mandarin{note.attributes.insert("languageOverride".into(),"mandarin".into());}
            ids.push(note.id);group.notes.push(note);
        }
        let mut planner=Planner::default();
        let plan=planner.update(&project,1, |_|None);
        let input=&plan.requests.values().next().unwrap().input;
        let score=ExplicitScore::from_owner(input,&frontend,&tree,VoiceFamily::Sv2).unwrap();
        for (index,id) in ids.into_iter().enumerate(){
            let row=score.notes.iter().find(|n|n.source_note_id==Some(id)).unwrap();
            assert!(row.phones.iter().all(|p|p.language=="mandarin"));
            let actual=row.phones.iter().map(|p|p.token.as_str()).collect::<Vec<_>>();
            assert_eq!(actual,if index==2{vec!["th","i","N"]}else{vec!["th","i",":n"]});
        }
    }

    #[test]
    fn sustain_placeholder_formats_do_not_hide_audible_overrides() {
        for text in ["", "-", "  － ", "ー", "sil", "pau", ".sil", "sil pau", ". sil sil", "- sil"] {
            assert!(sustain_placeholder(text), "{text:?}");
        }
        for text in ["a", ".m", "k a", "br", "sil a"] {
            assert!(!sustain_placeholder(text), "{text:?}");
        }
        assert!(!crate::model::is_sustain_lyric("スーパー"));
        assert!(!crate::model::is_sustain_lyric("しょう"));
    }

    #[test]
    fn legacy_timing_and_explicit_anchor_durations_prevent_linking(){
        use serde_json::json;
        let tree=crate::synthesis::voice::test_sustain_phone_tree().unwrap();
        let frontend=LyricFrontend::new(None,"japanese",&["japanese".into()]).unwrap();
        for edited in [0,1]{
            let mut project=Project::default();
            let mut ids=Vec::new();
            for (index,lyric) in [".a","-","-"].into_iter().enumerate(){
                let mut note=Note::new(index as i64*QUARTER,QUARTER,60);
                note.lyrics=lyric.into();
                if index==edited{
                    note.attributes.insert("dur".into(),json!([1.5]));
                    note.attributes.insert("tNoteOffset".into(),json!(-0.02));
                }
                ids.push(note.id);
                project.tracks[0].main_group.notes.push(note);
            }
            let mut planner=Planner::default();
            let plan=planner.update(&project,1, |_|None);
            let input=&plan.requests.values().next().unwrap().input;
            for family in [VoiceFamily::Sv1,VoiceFamily::Sv2Compatible,VoiceFamily::Sv2]{
                let phrase=prepare_owner(input,&frontend,&tree,family).unwrap();
                let row=phrase.source_note_ids.iter().position(|source|*source==Some(ids[edited])).unwrap();
                assert_eq!(phrase.records[row].phones.len(),1);
                assert!(phrase.records[row].linked_durations_seconds.is_empty());
                assert_eq!(phrase.performance_controls.as_ref().unwrap().legacy_duration(crate::model::SourcePhone{note_id:ids[edited],phone_index:0}),Some(1.5));
                assert_eq!(phrase.performance_controls.as_ref().unwrap().legacy_offset(crate::model::SourcePhone{note_id:ids[edited],phone_index:0}),Some(-0.02));
                let mut score=ExplicitScore::from_owner(input,&frontend,&tree,family).unwrap();
                let explicit_seconds=score.notes[0].duration_seconds;
                score.notes[0].phones[0].duration_seconds=Some(explicit_seconds);
                let prepared=score.prepare(&tree,family).unwrap();
                let first=prepared.source_note_ids.iter().position(|source|*source==Some(ids[0])).unwrap();
                assert!(prepared.records[first].linked_durations_seconds.is_empty());
                assert!(prepared.records[first].phones[0].duration_seconds.is_some());
            }
        }
    }

    #[test]
    fn sustain_chains_preserve_rap_and_accent_boundaries() {
        let tree = crate::synthesis::voice::test_sustain_phone_tree().unwrap();
        let frontend = LyricFrontend::new(None, "japanese", &["japanese".into()]).unwrap();
        let mut project = Project::default();
        for (index, lyric) in [".a", "-", "-", "-", "-", "-"].into_iter().enumerate() {
            let mut note = Note::new(index as i64 * QUARTER, QUARTER, 60 + index as i32);
            note.lyrics = lyric.into();
            project.tracks[0].main_group.notes.push(note);
        }
        let mut planner = Planner::default();
        let plan = planner.update(&project, 1, |_| None);
        let input = &plan.requests.values().next().unwrap().input;
        for family in [VoiceFamily::Sv2Compatible, VoiceFamily::Sv2] {
            let mut score = ExplicitScore::from_owner(input, &frontend, &tree, family).unwrap();
            let ids: Vec<_> = score.notes.iter().map(|note| note.source_note_id).collect();
            score.notes[1].performance.mode = crate::model::NoteMode::Rap;
            score.notes[2].performance.mode = crate::model::NoteMode::Rap;
            score.notes[4].tag = Some("2".into());
            score.notes[5].tag = Some("2".into());
            let prepared = score.prepare(&tree, family).unwrap();
            let rows: Vec<_> = ids.iter().map(|id| {
                prepared.source_note_ids.iter().position(|source| source == id).unwrap()
            }).collect();
            for &row in &rows[..5] {
                assert!(!prepared.records[row].phones.is_empty());
            }
            for &row in &rows[..4] {
                assert!(prepared.records[row].linked_durations_seconds.is_empty());
            }
            assert_eq!(prepared.records[rows[4]].linked_durations_seconds.len(), 1);
            assert!(prepared.records[rows[5]].phones.is_empty());
            assert_eq!(prepared.notes[rows[5]].pitch, 65.0);
        }
    }

    #[test]
    fn sustain_retake_boundary_is_preserved(){
        let tree=crate::synthesis::voice::test_sustain_phone_tree().unwrap();
        let frontend=LyricFrontend::new(None,"japanese",&["japanese".into()]).unwrap();
        let mut project=Project::default();
        for (beat,lyric) in [(0,".a"),(1,"-"),(2,"-")]{
            let mut note=Note::new(beat*QUARTER,QUARTER,60);
            note.lyrics=lyric.into();
            project.tracks[0].main_group.notes.push(note);
        }
        let mut planner=Planner::default();
        let plan=planner.update(&project,1, |_|None);
        let input=&plan.requests.values().next().unwrap().input;
        for family in [VoiceFamily::Sv1,VoiceFamily::Sv2Compatible,VoiceFamily::Sv2]{
            let mut score=ExplicitScore::from_owner(input,&frontend,&tree,family).unwrap();
            let first=score.notes[0].source_note_id;
            let second=score.notes[1].source_note_id;
            let third=score.notes[2].source_note_id;
            let mut seed=crate::model::RetakeSeeds::default();
            if family==VoiceFamily::Sv2{seed.duration=1;}else{seed.timbre=1;}
            score.notes[1].retake_seeds=Some(seed);
            score.notes[2].retake_seeds=Some(seed);
            let prepared=score.prepare(&tree,family).unwrap();
            let find=|id|prepared.source_note_ids.iter().position(|source|*source==id).unwrap();
            assert!(prepared.records[find(first)].linked_durations_seconds.is_empty());
            assert_eq!(prepared.records[find(second)].linked_durations_seconds.len(),1);
            assert!(prepared.records[find(third)].phones.is_empty());
            assert_eq!(prepared.notes[find(third)].pitch,60.);
        }
    }

    #[test]
    fn continuation_chain_is_resolved_before_lexicon_for_all_voice_families() {
        let tree = crate::synthesis::voice::test_sustain_phone_tree().unwrap();
        let frontend = LyricFrontend::new(None, "japanese", &["japanese".to_owned()]).unwrap();
        let mut project = Project::default();
        let group = &mut project.tracks[0].main_group;
        // The two final notes are separated by a genuine rest. An isolated
        // sustain must not invent a vowel across a silent gap.
        let source = [
            (0, 60, "-", "", "sil", 0),
            (1, 60, ".k a", "", "a", 0),
            (2, 64, "-", "sil", "a", 2),
            (3, 67, "ー", ".sil pau", "a", 2),
            (4, 69, "－", "m", "m", 2),
            (5, 71, "-", "", "m", 2),
            (6, 60, "br", "", "br", 0),
            (7, 60, "-", "", "sil", 0),
            (8, 62, ".e", "", "e", 0),
            (10, 74, "-", "", "sil", 0),
        ];
        let mut expected = Vec::new();
        for (beat,pitch,lyric,phonemes,token,kind) in source {
            let mut note = Note::new(beat * QUARTER, QUARTER, pitch);
            note.lyrics = lyric.to_owned();
            note.phonemes = phonemes.to_owned();
            expected.push((note.id, token, kind, pitch));
            group.notes.push(note);
        }
        let mut planner = Planner::default();
        let plan = planner.update(&project, 1, |_| None);
        let input = &plan.requests.values().next().unwrap().input;
        for family in [VoiceFamily::Sv1, VoiceFamily::Sv2Compatible, VoiceFamily::Sv2] {
            let score = ExplicitScore::from_owner(input, &frontend, &tree, family).unwrap();
            for &(id,token,kind,pitch) in &expected {
                let record = score.notes.iter().find(|n| n.source_note_id == Some(id)).unwrap();
                assert_eq!(record.phones.last().unwrap().token, token, "{family:?} {id}");
                assert_eq!(record.kind,kind);
                assert_eq!(record.pitch,pitch as f32);
                if kind == 2 {
                    assert_eq!(record.phones.len(),1);
                }
            }
            let gaps: Vec<_> = score.notes.iter().filter(|n| n.source_note_id.is_none()).collect();
            assert_eq!(gaps.len(), 1);
            assert_eq!(gaps[0].pitch, if family == VoiceFamily::Sv1 { 62.0 } else { 74.0 });
            assert_eq!(gaps[0].phones[0].token, "sil");
            assert_eq!(gaps[0].kind, u32::from(family == VoiceFamily::Sv1));
            // Run the real score preparation, including boundary padding,
            // linked duration ownership and onset redistribution for all families.
            let prepared = score.prepare(&tree, family).unwrap();
            {
                let anchor=prepared.source_note_ids.iter().position(|id|*id==Some(expected[1].0)).unwrap();
                assert_eq!(prepared.records[anchor].linked_durations_seconds.len(),2);
                let explicit_m=prepared.source_note_ids.iter().position(|id|*id==Some(expected[4].0)).unwrap();
                assert_eq!(prepared.records[explicit_m].linked_durations_seconds.len(),1);
                let linked_seconds:f64=prepared.records.iter().flat_map(|r|r.linked_durations_seconds.iter()).sum();
                let missing_seconds:f64=prepared.records.iter().zip(&prepared.notes).filter(|(r,n)|r.phones.is_empty()&&n.kind==2)
                    .map(|(_,n)|if family==VoiceFamily::Sv1{n.duration_seconds/f64::from(n.parts)}else{crate::synthesis::stages::f0::frontend::frame_count(n).unwrap() as f64*n.frame_seconds}).sum();
                assert!((linked_seconds-missing_seconds).abs()<1e-9);
            }
            for &(id,token,kind,_) in &expected {
                if kind == 2 {
                    let inherited = prepared.records.iter().flat_map(|r| &r.phones)
                        .filter(|p| p.source.is_some_and(|s| s.note_id == id))
                        .map(|p| p.token.as_str()).collect::<Vec<_>>();
                    // All three families use an empty phone row for linked ties;
                    // the source note ID and its own pitch row still exist.
                    let row=prepared.source_note_ids.iter().position(|source|*source==Some(id)).unwrap();
                    if token=="a" || (token=="m" && prepared.records[row].phones.is_empty()){
                        assert!(inherited.is_empty());
                        assert!(prepared.records[row].phones.is_empty());
                        assert_eq!(prepared.notes[row].kind,2);
                    }else{assert_eq!(inherited,vec![token]);}
                }
            }
        }
    }
}
