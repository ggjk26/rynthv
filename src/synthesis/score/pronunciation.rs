use super::{LyricFrontend,lyrics::Alphabet};
use crate::{
    model::{Language, PronunciationDictionary},
    synthesis::{
        plan::NoteInput,
        voice::{PreparedTree, Result},
    },
};

type Syllables = Vec<Vec<String>>;

pub(super) fn resolve_note(
    note: &NoteInput,
    language: Language,
    frontend: &LyricFrontend,
    dictionary: Option<&PronunciationDictionary>,
    word_part: Option<&[String]>,
    keep_older_initials: bool,
    alphabet:Alphabet,
    tree: &PreparedTree,
) -> Result<Syllables> {
    let lyric = note.lyrics.trim();
    let explicit = note.phonemes.trim();
    if explicit.is_empty() && matches!(lyric.to_ascii_lowercase().as_str(), "br" | "sil" | "pau") {
        let token = lyric.to_ascii_lowercase();
        let phone = tree.resolve_phone(language.id(), &token)?;
        return Ok(vec![vec![
            if phone.used_silence_fallback {
                "sil"
            } else {
                &token
            }
            .to_owned(),
        ]]);
    }

    let dictionary_reading = dictionary
        .filter(|dict| dict.language == language)
        .and_then(|dict| dict.entries.get(lyric).map(String::as_str));
    let mut resolved = if keep_older_initials
        && language == Language::Mandarin
        && note.automatic_phonemes
        && !note.attributes.contains_key("phonemes")
        && dictionary_reading.is_none()
        && super::singing_style::guoyin::has_older_initial(lyric)
    {
        read_lyric(lyric, language, frontend, true, alphabet, tree)?
    } else {
        None
    };
    if resolved.is_none() {
        // The project dictionary has no per-entry alphabet metadata yet;
        // do not reinterpret its native tokens using an unrelated note tag.
        for (reading,source) in std::iter::once((explicit,alphabet)).chain(dictionary_reading.map(|r|(r,Alphabet::Native))) {
            if let Some(syllables) = split_input_phones(reading, language, frontend, source, tree)? {
                resolved = Some(syllables);
                break;
            }
        }
    }
    if resolved.is_none() && let Some(phones) = word_part {
        // Contextual readings use the same language-local validation and
        // verified alias conversion as ordinary dictionary readings.
        let mut rows=vec![phones.to_vec()];
        for token in rows.iter_mut().flatten(){
            if !supported_phone(&tree.resolve_phone(language.id(),token)?,language,token){
                if let Some(mapped)=frontend.input_phone(language,token,Alphabet::Original,tree)?{*token=mapped;}
            }
        }
        if supported_reading(&rows,language,tree)? {
            if keep_older_initials && language==Language::Mandarin {
                super::singing_style::guoyin::restore_initials(lyric,&mut rows,tree)?;
            }
            resolved=Some(rows);
        }
    }
    let syllables = match resolved {
        Some(syllables) => syllables,
        None => read_lyric(lyric, language, frontend, keep_older_initials, alphabet, tree)?
            .unwrap_or_else(|| vec![vec!["sil".to_owned()]]),
    };
    if note
        .attributes
        .get("evenSyllableDuration")
        .and_then(serde_json::Value::as_bool)
        == Some(false)
    {
        Ok(vec![syllables.into_iter().flatten().collect()])
    } else {
        Ok(syllables)
    }
}

fn read_lyric(
    lyric: &str,
    language: Language,
    frontend: &LyricFrontend,
    keep_older_initials: bool,
    alphabet:Alphabet,
    tree: &PreparedTree,
) -> Result<Option<Syllables>> {
    let mut result = Vec::new();
    // A full-width space separates literal-phone runs from regular lyrics in SVP.
    for part in lyric
        .split('\u{3000}')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let lyric = if part.starts_with('.') {
            // Japanese phonemes are romanized. Kana or kanji after a literal
            // run start an ordinary lyric even with a plain space separator.
            let (reading, suffix) = if matches!(language,Language::Japanese|Language::Mandarin) {
                part.split_at(part.find(|ch: char| !ch.is_ascii()).unwrap_or(part.len()))
            } else {
                (part, "")
            };
            let Some(syllables) = split_input_phones(reading, language,frontend,alphabet,tree)? else {
                return Ok(None);
            };
            result.extend(syllables);
            suffix
        } else {
            part
        };
        if !lyric.is_empty() {
            // Try model-local aliases before falling back to a different
            // dictionary; a valid contextual reading may use old symbols.
            let mut primary = Some(frontend.resolve(language, lyric));
            let mut accepted = None;
            for attempt in 0..(if language == Language::Mandarin { 2 } else { 1 }) {
                let candidate = if attempt == 0 {
                    primary.take().expect("primary reading")
                } else {
                    frontend.resolve_builtin_mandarin(lyric)
                };
                let Ok(mut rows) = candidate else { continue; };
                for token in rows.iter_mut().flatten() {
                    if !supported_phone(&tree.resolve_phone(language.id(),token)?,language,token) {
                        if let Some(mapped) = frontend.input_phone(language,token,Alphabet::Original,tree)? {
                            *token = mapped;
                        }
                    }
                }
                if supported_reading(&rows,language,tree)? {
                    accepted = Some(rows);
                    break;
                }
            }
            let Some(mut syllables) = accepted else {
                eprintln!("RynthV: {} lyric {lyric:?} has no supported local reading", language.id());
                return Ok(None);
            };
            if keep_older_initials && language == Language::Mandarin {
                super::singing_style::guoyin::restore_initials(lyric, &mut syllables, tree)?;
            }
            result.extend(syllables);
        }
    }
    Ok((!result.is_empty()).then_some(result))
}

pub(super) fn split_input_phones(reading:&str,language:Language,frontend:&LyricFrontend,alphabet:Alphabet,tree:&PreparedTree)->Result<Option<Syllables>>{
    if alphabet==Alphabet::Native{return split_phones(reading,language,tree);}
    let reading=reading.trim();
    let reading=reading.strip_prefix('.').unwrap_or(reading);
    let mut native=Vec::new();
    for token in reading.split_whitespace(){
        let Some(mapped)=frontend.input_phone(language,token,alphabet,tree)? else{return Ok(None);};
        native.push(mapped);
    }
    split_phones(&native.join(" "),language,tree)
}

pub(super) fn split_phones(
    reading: &str,
    language: Language,
    tree: &PreparedTree,
) -> Result<Option<Syllables>> {
    let reading = reading.trim();
    let reading = reading.strip_prefix('.').unwrap_or(reading);
    let tokens: Vec<_> = reading.split_whitespace().collect();
    if tokens.is_empty() {
        return Ok(None);
    }

    let mut parts = Vec::new();
    let mut start = 0;
    let mut nucleus = None;
    for (index, token) in tokens.iter().enumerate() {
        let phone = tree.resolve_phone(language.id(), token)?;
        if !supported_phone(&phone,language,token) {
            return Ok(None);
        }
        if matches!(phone.source_class, Some("vowel" | "diphthong")) {
            if let Some(previous) = nucleus {
                parts.push(
                    tokens[start..previous]
                        .iter()
                        .map(|&token| token.to_owned())
                        .collect(),
                );
                start = previous;
            }
            nucleus = Some(index + 1);
        } else if nucleus == Some(index) && (
            phone.source_class == Some("coda")
            || (language == Language::Mandarin && matches!( *token, ":n" | "N" | r":\i"))
        ) {
            // A contiguous, explicitly classified coda belongs to the
            // preceding nucleus, not to the next syllable's onset.
            // Ordinary consonants remain ambiguous; keep the old split.
            nucleus = Some(index + 1);
        }
    }
    parts.push(
        tokens[start..]
            .iter()
            .map(|&token| token.to_owned())
            .collect(),
    );
    Ok(Some(parts))
}


// The multiphone table may contain English symbols such as "ih" even when
// Mandarin's local table has no such phone. Never treat that pass-through
// as a valid native reading. Common control phones can legitimately live
// only in the unified table.
fn supported_phone(phone:&crate::synthesis::voice::ResolvedPhone<'_>,language:Language,token:&str)->bool{
    !phone.used_silence_fallback && (!matches!(language,Language::Mandarin|Language::Spanish|Language::French|Language::German|Language::Portuguese|Language::Italian|Language::Korean) ||
        phone.selected_phone_set.contains(language.id())&&phone.local_stored_index.is_some()
        || matches!(token,"sil"|"pau"|"br"|"cl"|"vf"))
}
fn supported_reading(rows:&Syllables,language:Language,tree:&PreparedTree)->Result<bool>{
    for token in rows.iter().flatten(){
        if !supported_phone(&tree.resolve_phone(language.id(),token)?,language,token){return Ok(false);}
    }
    Ok(true)
}
#[cfg(test)]
mod compatibility_tests{
    use super::*;
    #[test]
    fn mandarin_rejects_foreign_unified_pass_through(){
        let mut phone=crate::synthesis::voice::ResolvedPhone{
            language_index:0,selected_phone_set:"mandarin-xsampa",local_stored_index:None,source_class:None,
            unified_phone_index:1,unified_symbol:"ih",used_silence_fallback:false,
        };
        assert!(!supported_phone(&phone,Language::Mandarin,"ih"));
        assert!(supported_phone(&phone,Language::English,"ih"));
        assert!(supported_phone(&phone,Language::Mandarin,"br"));
        phone.local_stored_index=Some(1);phone.unified_symbol="i";
        assert!(supported_phone(&phone,Language::Mandarin,"i"));
        phone.used_silence_fallback=true;
        assert!(!supported_phone(&phone,Language::Mandarin,"i"));
    }
}
