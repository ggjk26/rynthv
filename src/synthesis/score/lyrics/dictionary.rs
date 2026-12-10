//! Pronunciation tables, lexical lookup and English fragment syllabification.

use crate::{
    model::Language,
    synthesis::voice::{Result, VoiceError},
};
use std::{collections::HashMap, fs, path::Path};

pub(super) type Phones = Vec<String>;

#[derive(Default)]
pub(super) struct PhoneTable {
    entries: HashMap<String, Vec<Phones>>,
    max_key_bytes: usize,
}

impl PhoneTable {
    pub(super) fn load(path: &Path, english: bool) -> Result<Self> {
        let source = read(path)?;
        let mut table = Self::default();
        for line in source
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with(['#', ';']))
        {
            let mut fields = line.trim_start_matches('\u{feff}').split_whitespace();
            let Some(key) = fields.next() else {
                continue;
            };
            let key = if english {
                key.split('(').next().unwrap_or(key)
            } else {
                key
            };
            let phones: Phones = fields
                .map(|phone| {
                    if english {
                        phone.trim_end_matches(['0', '1', '2']).to_lowercase()
                    } else {
                        phone.to_owned()
                    }
                })
                .collect();
            let key = key.to_lowercase();
            table.max_key_bytes = table.max_key_bytes.max(key.len());
            let alternatives = table.entries.entry(key).or_default();
            if !alternatives.contains(&phones) {
                alternatives.push(phones);
            }
        }
        if table.entries.is_empty() {
            return Err(VoiceError::new(format!("词典为空：{}", path.display())));
        }
        Ok(table)
    }

    /// Insert a bundled phonetic syllable (not a user override).
    pub(super) fn insert_reading(&mut self, key: &str, phones: &str) {
        let key = key.to_lowercase();
        let tokens = phones.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        if tokens.is_empty() {
            return;
        }
        self.max_key_bytes = self.max_key_bytes.max(key.len());
        let alternatives = self.entries.entry(key).or_default();
        if !alternatives.contains(&tokens) {
            alternatives.push(tokens);
        }
    }

    pub(super) fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub(super) fn overlay(&mut self, installed: Self) {
        self.entries.extend(installed.entries);
        self.max_key_bytes = self.max_key_bytes.max(installed.max_key_bytes);
    }

    pub(super) fn include_literal(&mut self, phone: &str) {
        let key = phone.to_lowercase();
        self.max_key_bytes = self.max_key_bytes.max(key.len());
        self.entries
            .entry(key)
            .or_insert_with(|| vec![vec![phone.to_owned()]]);
    }

    pub(super) fn get(&self, key: &str) -> Result<Phones> {
        let alternatives = self.entries.get(key).ok_or_else(|| unknown(key))?;
        if alternatives.len() != 1 {
            return Err(VoiceError::new(format!(
                "{key:?} 有多个词典读音，请填写显式音素"
            )));
        }
        Ok(alternatives[0].clone())
    }

    /// Longest literal key matching, used by the supplied romanized syllable
    /// tables. Unknown spans are errors, never replaced with guessed phones.
    pub(super) fn segment(&self, token: &str) -> Result<Vec<Phones>> {
        let mut rest = token;
        let mut output = Vec::new();
        while !rest.is_empty() {
            let key = longest_prefix(rest, self.max_key_bytes, |key| self.contains(key))
                .ok_or_else(|| unknown(rest))?;
            let phones = self.get(key)?;
            if !phones.is_empty() {
                output.push(phones);
            }
            rest = &rest[key.len()..];
        }
        Ok(output)
    }
}

pub(super) fn longest_prefix(
    text: &str,
    max_bytes: usize,
    contains: impl Fn(&str) -> bool,
) -> Option<&str> {
    text.char_indices()
        .skip(1)
        .map(|(end, _)| end)
        .chain(std::iter::once(text.len()))
        .take_while(|&end| end <= max_bytes)
        .map(|end| &text[..end])
        .filter(|key| !key.is_empty() && contains(key))
        .last()
}

pub(super) struct Dictionary {
    language: Language,
    phones: PhoneTable,
    words: WordReadings,
    nuclei: Vec<String>,
}

impl Dictionary {
    /// Bundled CMU Pronouncing Dictionary; the unnumbered base pronunciation
    /// is kept, and numbered alternative pronunciations are omitted in the
    /// packaged data. Explicit note phonemes can override any reading.
    pub(super) fn builtin_english() -> Self {
        let mut phones = PhoneTable::default();
        for line in include_str!("cmudict.dict").lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            let Some(key) = parts.next() else {
                continue;
            };
            let reading = parts.map(|phone| {
                phone.trim_end_matches(['0', '1', '2']).to_lowercase()
            }).collect::<Vec<_>>().join(" ");
            phones.insert_reading(key, &reading);
        }
        let nuclei = [
            "aa", "ae", "ah", "ao", "aw", "ax", "ay", "eh",
            "er", "ey", "ih", "iy", "ow", "oy", "uh", "uw",
        ].into_iter().map(str::to_owned).collect();
        Self {
            language: Language::English,
            phones,
            words: WordReadings::default(),
            nuclei,
        }
    }

    pub(super) fn builtin_spanish()->Self{
        Self{language:Language::Spanish,phones:PhoneTable::default(),words:WordReadings::default(),
            nuclei:["a","e","i","o","u"].into_iter().map(str::to_owned).collect()}
    }

    pub(super) fn overlay_english(&mut self, directory: &Path) -> Result<()> {
        self.phones.overlay(PhoneTable::load(&directory.join("cmudict-07b.txt"), true)?);
        Ok(())
    }

    pub(super) fn english_reading(&self, word: &str) -> Option<Vec<Phones>> {
        let word = word.to_ascii_lowercase();
        let phones = self.phones.entries.get(&word)?.first()?.clone();
        Some(split_nuclei(phones, &self.nuclei))
    }

    pub(super) fn load(directory: &Path, language: Language) -> Result<Self> {
        let name = format!("{}-dict.txt", language.phone_set());
        let path=directory.join(&name);
        // The reference names the Brazilian Portuguese legacy dictionary
        // separately. Do not substitute system-alphabet files for X-SAMPA.
        let path=if language==Language::Portuguese && !path.exists(){
            directory.join("portuguese-brazil-xsampa-dict.txt")
        }else{path};
        let phones = PhoneTable::load(&path, false)?;
        let words = if language == Language::Cantonese {
            WordReadings::load(&directory.join("cedict-canto.txt"))?
        } else {
            WordReadings::default()
        };
        let classes_path=directory.join(format!("{}-phones.txt",language.phone_set()));
        let classes_path=if language==Language::Portuguese && !classes_path.exists(){
            directory.join("portuguese-brazil-xsampa-phones.txt")
        }else{classes_path};
        let nuclei = read(&classes_path)?
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let phone = fields.next()?;
                matches!(fields.next()?, "vowel" | "diphthong").then(|| phone.to_owned())
            })
            .collect();
        Ok(Self {
            language,
            phones,
            words,
            nuclei,
        })
    }

    pub(super) fn resolve(&self, lyrics: &str) -> Result<Vec<Phones>> {
        let mut result = Vec::new();
        for token in lyrics.split_whitespace() {
            if self.language == Language::Cantonese && !token.is_ascii() {
                for reading in self.words.resolve(token)? {
                    result.extend(self.romanized(&reading)?);
                }
            } else {
                result.extend(self.romanized(token)?);
            }
        }
        if result.is_empty() {
            return Err(unknown(lyrics));
        }
        Ok(result)
    }

    fn romanized(&self, token: &str) -> Result<Vec<Phones>> {
        let token = token.to_lowercase();
        match self.language {
            Language::English => {
                let normalized = token.replace('’', "'");
                let trimmed = normalized.trim_matches(|ch: char| {
                    (ch.is_ascii_punctuation() && ch != '\'' && ch != '-')
                        || "，。！？；：、…（）「」“”".contains(ch)
                });
                // Marked fragments can be consonant-only (e.g. "s-").
                if !trimmed.starts_with('-') && !trimmed.ends_with('-')
                    && let Some(syllables) = self.english_reading(trimmed)
                {
                    return Ok(syllables);
                }
                let word = super::english::word(trimmed).ok_or_else(|| unknown(&token))?;
                Ok(split_nuclei(super::english::approximate(word), &self.nuclei))
            }
            Language::Cantonese => {
                Ok(vec![self.phones.get(
                    token.trim_end_matches(['1', '2', '3', '4', '5', '6']),
                )?])
            }
            Language::Korean => {
                if token.is_ascii(){
                    if self.phones.contains(&token){Ok(vec![self.phones.get(&token)?])}
                    else{self.phones.segment(&token)}
                }else{
                    let parts=super::korean_phonology::syllables(&token).ok_or_else(||unknown(&token))?;
                    super::korean_phonology::rewrite(parts).into_iter()
                        .map(|part|self.phones.get(&part)).collect()
                }
            }
            Language::French|Language::German|Language::Portuguese|Language::Italian=>{
                let phones=self.phones.get(&token)?;
                let positions=phones.iter().enumerate().filter_map(|(i,p)|self.nuclei.contains(p).then_some(i)).collect::<Vec<_>>();
                Ok(super::european_onset::split(phones,&positions,self.language))
            }
            Language::Spanish => {
                // Explicit installed whole-word readings take precedence.
                // Otherwise use a contextual orthographic transducer rather
                // than independent letter substitutions.
                let phones=if self.phones.contains(&token){self.phones.get(&token)?}
                    else{super::spanish::reading(&token)?};
                let positions=phones.iter().enumerate().filter_map(|(i,p)|self.nuclei.contains(p).then_some(i)).collect::<Vec<_>>();
                Ok(super::european_onset::split(phones,&positions,self.language))
            }
            _ => unreachable!("dedicated language adapters"),
        }
    }
}

// Keep illegal onset prefixes with the preceding vowel. ARPABET only;
// a heuristic, not a stress-aware or morphological syllabifier.
fn english_onset(phones: &[String]) -> bool {
    let p = |i: usize| phones[i].as_str();
    match phones.len() {
        0 => true,
        1 => matches!(p(0), "b" | "ch" | "d" | "dh" | "f" | "g" | "hh" |
            "jh" | "k" | "l" | "m" | "n" | "p" | "r" | "s" | "sh" |
            "t" | "th" | "v" | "w" | "y" | "z" | "zh"),
        2 => matches!((p(0), p(1)),
            ("s", "p" | "t" | "k" | "m" | "n" | "l" | "w" | "f" | "y") |
            ("p" | "b" | "k" | "g" | "f", "l" | "r") |
            ("t" | "d" | "th" | "sh", "r") |
            ("t" | "d" | "k" | "g" | "th" | "hh", "w") |
            ("p" | "b" | "t" | "d" | "k" | "g" | "f" | "v" | "m" | "n" | "hh", "y")),
        3 => matches!((p(0), p(1), p(2)),
            ("s", "p" | "k", "l" | "r" | "y") | ("s", "t", "r" | "w" | "y") |
            ("s", "k", "w")),
        _ => false,
    }
}

fn split_nuclei(phones: Phones, nuclei: &[String]) -> Vec<Phones> {
    let positions: Vec<_> = phones.iter().enumerate()
        .filter_map(|(i, phone)| nuclei.contains(phone).then_some(i)).collect();
    let mut start = 0;
    let mut result = Vec::new();
    for pair in positions.windows(2) {
        let next = pair[1];
        let boundary = (pair[0]+1..=next)
            .find(|&i| english_onset(&phones[i..next])).unwrap_or(next);
        result.push(phones[start..boundary].to_vec());
        start = boundary;
    }
    if start < phones.len() {
        result.push(phones[start..].to_vec());
    }
    result
}

#[cfg(test)]
mod english_onset_tests {
    use super::*;
    #[test]
    fn illegal_onsets_keep_coda_without_dropping_phones() {
        let nuclei = ["ih", "ae", "ah", "ow"].map(str::to_owned);
        for expected in [
            vec![vec!["s","ih","ng"],vec!["ih","ng"]],
            vec![vec!["ae","t"],vec!["l","ah","s"]],
            vec![vec!["hh","ah"],vec!["l","ow"]],
            vec![vec!["ae","k"],vec!["s","t","r","ah"]],
        ] {
            let expected: Vec<Phones> = expected.into_iter()
                .map(|row| row.into_iter().map(str::to_owned).collect()).collect();
            let input: Phones = expected.iter().flatten().cloned().collect();
            assert_eq!(split_nuclei(input, &nuclei), expected);
        }
    }
}

#[derive(Default)]
pub(super) struct WordReadings {
    entries: HashMap<String, Vec<String>>,
    max_key_bytes: usize,
}

impl WordReadings {
    pub(super) fn insert_preferred(&mut self, word: &str, reading: &str) {
        if word.is_empty() || reading.is_empty() { return; }
        self.max_key_bytes = self.max_key_bytes.max(word.len());
        self.entries.insert(word.to_owned(), vec![reading.to_owned()]);
    }

    pub(super) fn preferred_prefix<'a, 'b>(&'b self, text: &'a str) -> Option<(&'a str, &'b str)> {
        let key = longest_prefix(text, self.max_key_bytes, |key| self.entries.contains_key(key))?;
        Some((key, self.entries.get(key)?.first()?.as_str()))
    }

    pub(super) fn load(path: &Path) -> Result<Self> {
        let mut result = Self::default();
        for (index, line) in read(path)?.lines().enumerate() {
            let line = line.trim().trim_start_matches('\u{feff}');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (keys, reading) = line
                .split_once('[')
                .and_then(|(keys, rest)| Some((keys, rest.strip_suffix(']')?)))
                .ok_or_else(|| {
                    VoiceError::new(format!(
                        "{}:{}: 词典读音格式错误",
                        path.display(),
                        index + 1
                    ))
                })?;
            for key in keys.split_whitespace() {
                let values = result.entries.entry(key.to_owned()).or_default();
                // Ignore Cantonese tone-only alternatives in a sung score.
                let reading = reading
                    .split_whitespace()
                    .map(|s| s.trim_end_matches(['1', '2', '3', '4', '5', '6']))
                    .collect::<Vec<_>>()
                    .join(" ");
                if !values.contains(&reading) {
                    values.push(reading);
                }
                result.max_key_bytes = result.max_key_bytes.max(key.len());
            }
        }
        Ok(result)
    }

    pub(super) fn resolve(&self, text: &str) -> Result<Vec<String>> {
        let mut rest = text;
        let mut result = Vec::new();
        while !rest.is_empty() {
            let end = rest
                .char_indices()
                .map(|(index, _)| index)
                .chain(std::iter::once(rest.len()))
                .take_while(|&end| end <= self.max_key_bytes)
                .filter(|&end| end > 0 && self.entries.contains_key(&rest[..end]))
                .max()
                .ok_or_else(|| unknown(rest))?;
            let readings = &self.entries[&rest[..end]];
            if readings.len() != 1 {
                return Err(VoiceError::new(format!(
                    "{:?} 有多个读音，请使用注音或显式音素",
                    &rest[..end]
                )));
            }
            result.extend(readings[0].split_whitespace().map(str::to_owned));
            rest = &rest[end..];
        }
        Ok(result)
    }
}

pub(super) fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path)
        .map_err(|error| VoiceError::new(format!("无法读取发音词典 {}：{error}", path.display())))
}

pub(super) fn unknown(text: &str) -> VoiceError {
    VoiceError::new(format!(
        "词典未覆盖歌词 {text:?}，请使用对应语言的注音或显式音素"
    ))
}


#[cfg(test)]
mod extended_language_tests {
    use super::*;
    fn fixture(language:Language,rows:&[(&str,&str)])->Dictionary{
        let mut phones=PhoneTable::default();
        for (key,reading) in rows{phones.insert_reading(key,reading);}
        Dictionary{language,phones,words:WordReadings::default(),nuclei:vec!["a".into(),"e".into(),"u".into()]}
    }
    #[test]
    fn korean_hangul_uses_rewritten_syllables_not_english_g2p(){
        let dictionary=fixture(Language::Korean,&[("gung","k u N"),("mul","m u l")]);
        assert_eq!(dictionary.resolve("국물").unwrap(),vec![vec!["k","u","N"],vec!["m","u","l"]]);
        assert!(dictionary.resolve("한").is_err());
    }
    #[test]
    fn european_whole_word_lookup_preserves_clusters_and_rejects_unknown_words(){
        for language in [Language::French,Language::German,Language::Portuguese,Language::Italian]{
            let dictionary=fixture(language,&[("abra","a b r a"),("a","a")]);
            let reading=dictionary.resolve("abra").unwrap();
            assert_eq!(reading.len(),2);
            assert_eq!(reading.into_iter().flatten().collect::<Vec<_>>(),["a","b","r","a"]);
            assert!(dictionary.resolve("aaaa").is_err());
        }
    }
}


#[cfg(test)]
mod spanish_builtin_tests{
    use super::*;
    #[test]
    fn builtin_spanish_and_installed_word_override(){
        let mut dict=Dictionary::builtin_spanish();
        assert_eq!(dict.resolve("hola").unwrap(),vec![vec!["o"],vec!["l","a"]]);
        assert_eq!(dict.resolve("queso").unwrap(),vec![vec!["k","e"],vec!["s","o"]]);
        dict.phones.insert_reading("hola","o l o");
        assert_eq!(dict.resolve("hola").unwrap(),vec![vec!["o"],vec!["l","o"]]);
        assert!(dict.resolve("hola123").is_err());
    }
}
