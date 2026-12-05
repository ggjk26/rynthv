use super::LyricFrontend;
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
        read_lyric(lyric, language, frontend, true, tree)?
    } else {
        None
    };
    if resolved.is_none() {
        for reading in std::iter::once(explicit).chain(dictionary_reading) {
            if let Some(syllables) = split_phones(reading, language, tree)? {
                resolved = Some(syllables);
                break;
            }
        }
    }
    if resolved.is_none() && let Some(phones) = word_part {
        let mut supported = true;
        for phone in phones {
            supported &= !tree.resolve_phone(language.id(), phone)?.used_silence_fallback;
        }
        if supported {
            resolved = Some(vec![phones.to_vec()]);
        }
    }
    let syllables = match resolved {
        Some(syllables) => syllables,
        None => read_lyric(lyric, language, frontend, keep_older_initials, tree)?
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
            let (reading, suffix) = if language == Language::Japanese {
                part.split_at(part.find(|ch: char| !ch.is_ascii()).unwrap_or(part.len()))
            } else {
                (part, "")
            };
            let Some(syllables) = split_phones(reading, language, tree)? else {
                return Ok(None);
            };
            result.extend(syllables);
            suffix
        } else {
            part
        };
        if !lyric.is_empty() {
            let mut syllables = match frontend.resolve(language, lyric) {
                Ok(syllables) => syllables,
                Err(error) => {
                    eprintln!("RynthV: unresolved {} lyric {lyric:?}: {error}", language.id());
                    return Ok(None);
                }
            };
            for token in syllables.iter().flatten() {
                if tree
                    .resolve_phone(language.id(), token)?
                    .used_silence_fallback
                {
                    eprintln!("RynthV: {} lyric {lyric:?} maps to unsupported voice phoneme {token:?}", language.id());
                    return Ok(None);
                }
            }
            if keep_older_initials && language == Language::Mandarin {
                super::singing_style::guoyin::restore_initials(lyric, &mut syllables, tree)?;
            }
            result.extend(syllables);
        }
    }
    Ok((!result.is_empty()).then_some(result))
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
        if phone.used_silence_fallback {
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
