//! Mandarin lookup from the configured pronunciation resources.
//!
//! Exact lexical lookup does not disambiguate pronunciation from context.
//! Prefer the bundled common pronunciation when available; explicit phones override it.

use std::{collections::HashMap, fs, path::Path};

use crate::synthesis::voice::{Result, VoiceError};

mod pinyin;

#[derive(Debug)]
pub struct MandarinLexicon {
    pinyin: pinyin::Pinyin,
    words: HashMap<String, Vec<Vec<String>>>,
    longest_word: usize,
}

impl MandarinLexicon {
    pub fn load(directory: impl AsRef<Path>) -> Result<Self> {
        let directory = directory.as_ref();
        let mut builtin = Self::builtin();
        match pinyin::Pinyin::load(&directory.join("mandarin-xsampa-dict.txt")) {
            Ok(installed) => builtin.pinyin.overlay(installed),
            Err(error) => eprintln!("RynthV: Mandarin phone dictionary fallback: {error}"),
        }
        let word_path = directory.join("cedict.txt");
        let source = match fs::read_to_string(&word_path) {
            Ok(source) => source,
            Err(error) => {
                eprintln!("RynthV: Mandarin word dictionary fallback: {error}");
                return Ok(builtin);
            }
        };
        let mut words: HashMap<String, Vec<Vec<String>>> = HashMap::new();
        let mut longest_word = builtin.longest_word;
        for line in source.lines() {
            let line = line.trim().trim_start_matches('\u{feff}');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((spellings, pronunciation)) = line.split_once('[') else {
                continue;
            };
            let Some((pronunciation, _)) = pronunciation.split_once(']') else {
                continue;
            };
            let spellings: Vec<_> = spellings.split_whitespace().collect();
            let pronunciation: Vec<_> = pronunciation
                .split_whitespace()
                .map(|syllable| syllable.to_lowercase().replace("u:", "v").replace('ü', "v"))
                .collect();
            if spellings.len() != 2 || pronunciation.is_empty()
                || !pronunciation.iter().all(|s| builtin.pinyin.syllable(s).is_ok()) {
                continue;
            }
            for spelling in spellings {
                longest_word = longest_word.max(spelling.chars().count());
                let alternatives = words.entry(spelling.to_owned()).or_default();
                if !alternatives.contains(&pronunciation) {
                    alternatives.push(pronunciation.clone());
                }
            }
        }
        for (word, mut alternatives) in words {
            if let Some(preferred) = builtin.words.get(&word).and_then(|v| v.first()) {
                let preferred_phones = preferred.iter().map(|s| builtin.pinyin.syllable(s))
                    .collect::<Result<Vec<_>>>().ok();
                if let Some(index) = alternatives.iter().position(|entry|
                    entry.iter().map(|s| builtin.pinyin.syllable(s)).collect::<Result<Vec<_>>>().ok() == preferred_phones)
                { alternatives.swap(0, index); }
            }
            builtin.words.insert(word, alternatives);
        }
        builtin.longest_word = longest_word;
        Ok(builtin)
    }


    /// Offline dictionary of common Hanzi readings. Single-character readings
    /// are supplemented by a short list of context-sensitive polyphonic words.
    /// Unknown readings remain errors instead of silently choosing bad phones.
    pub fn builtin() -> Self {
        const DATA: &str = include_str!("mandarin/kMandarin_8105.txt");
        let pinyin = pinyin::Pinyin::builtin(DATA);
        let mut words = HashMap::new();
        for line in DATA.lines() {
            let Some((code, reading)) = line.split_once(": ") else {
                continue;
            };
            let Some(character) = code.strip_prefix("U+")
                .and_then(|code| u32::from_str_radix(code, 16).ok())
                .and_then(char::from_u32)
            else {
                continue;
            };
            let spelling = reading.split('#').next().unwrap_or_default()
                .trim().split(',').next().unwrap_or_default().trim();
            if pinyin.syllable(spelling).is_ok() {
                words.insert(character.to_string(), vec![vec![spelling.to_owned()]]);
            }
        }
        for (word, pinyin_text) in [
            ("音乐", "yin yue"), ("快乐", "kuai le"), ("银行", "yin hang"),
            ("重庆", "chong qing"), ("长大", "zhang da"),
            ("重量", "zhong liang"), ("重要", "zhong yao"),
            ("成长", "cheng zhang"), ("重新", "chong xin"),
            ("行走", "xing zou"), ("睡觉", "shui jiao"),
            ("了解", "liao jie"), ("便宜", "pian yi"),
            ("朝阳", "zhao yang"), ("结果", "jie guo"),
        ] {
            let syllables: Vec<String> = pinyin_text.split_whitespace().map(str::to_owned).collect();
            if syllables.iter().all(|syllable| pinyin.syllable(syllable).is_ok()) {
                words.insert(word.to_owned(), vec![syllables]);
            }
        }
        Self { pinyin, words, longest_word: 2 }
    }

    /// Returns one phoneme list per syllable, preserving lyric order.
    pub fn resolve(&self, lyrics: &str) -> Result<Vec<Vec<String>>> {
        let lyrics = lyrics.trim();
        if lyrics.is_empty() {
            return Err(VoiceError::new(
                "Empty Mandarin lyrics require explicit phonemes",
            ));
        }
        if self.words.contains_key(lyrics) {
            return self.resolve_word(lyrics);
        }
        let mut result = Vec::new();
        for token in lyrics.split(|ch: char| {
            ch.is_whitespace() || ",.!?;，。！？；：、…（）「」“”\"'’".contains(ch)
        }) {
            if token.is_empty() {
                continue;
            }
            if self.words.contains_key(token) {
                result.extend(self.resolve_word(token)?);
            } else if token.chars().any(is_han) {
                result.extend(self.resolve_phrase(token)?);
            } else {
                result.extend(self.pinyin.resolve(token)?);
            }
        }
        if result.is_empty() {
            return Err(VoiceError::new("Mandarin lyrics contain no syllables"));
        }
        Ok(result)
    }

    /// Context across note boundaries must be a genuine dictionary word,
    /// not a successful concatenation of unrelated single-character readings.
    pub(super) fn exact_word(&self, word:&str)->Option<Vec<Vec<String>>> {
        if word.chars().count()<2 || !self.words.contains_key(word) {return None;}
        self.resolve_word(word).ok()
    }

    fn resolve_word(&self, word: &str) -> Result<Vec<Vec<String>>> {
        let alternatives = self.words.get(word).ok_or_else(|| unknown(word))?;
        let mut phoneme_readings = Vec::new();
        for alternative in alternatives {
            let phones = alternative
                .iter()
                .map(|syllable| self.pinyin.syllable(syllable))
                .collect::<Result<Vec<_>>>()?;
            if !phoneme_readings.contains(&phones) {
                phoneme_readings.push(phones);
            }
        }
        // Prefer a valid lexical reading over silence. Explicit phones win.
        phoneme_readings.into_iter().next().ok_or_else(|| unknown(word))
    }

    fn resolve_phrase(&self, phrase: &str) -> Result<Vec<Vec<String>>> {
        let mut boundaries: Vec<_> = phrase.char_indices().map(|(index, _)| index).collect();
        boundaries.push(phrase.len());
        let mut start = 0;
        let mut result = Vec::new();
        while start + 1 < boundaries.len() {
            let last = (start + self.longest_word).min(boundaries.len() - 1);
            let matched = ((start + 1)..=last).rev().find(|&end| {
                self.words
                    .contains_key(&phrase[boundaries[start]..boundaries[end]])
            });
            let Some(end) = matched else {
                return Err(unknown(&phrase[boundaries[start]..]));
            };
            result.extend(self.resolve_word(&phrase[boundaries[start]..boundaries[end]])?);
            start = end;
        }
        Ok(result)
    }
}

fn unknown(text: &str) -> VoiceError {
    VoiceError::new(format!(
        "No installed Mandarin pronunciation for {text:?}; provide explicit phonemes or spaced pinyin"
    ))
}

pub(super) fn is_han(ch: char) -> bool {
    matches!(ch, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hanzi_resolve_without_external_files() {
        let dictionary = MandarinLexicon::builtin();
        for (word, pinyin) in [("你", "ni"), ("我", "wo"), ("爱", "ai"),
            ("中国", "zhong guo"), ("音乐", "yin yue"), ("长大", "zhang da")] {
            assert_eq!(dictionary.resolve(word).unwrap(), dictionary.resolve(pinyin).unwrap(), "{word}");
        }
        let missing = std::env::temp_dir().join(format!("rynthv-missing-{}", uuid::Uuid::new_v4()));
        let fallback = MandarinLexicon::load(missing).unwrap();
        assert_eq!(fallback.resolve("你好").unwrap(), dictionary.resolve("你好").unwrap());
    }
}
