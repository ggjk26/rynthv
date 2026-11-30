use super::dictionary::{PhoneTable, Phones, WordReadings, longest_prefix, read, unknown};
use crate::synthesis::voice::{Result, VoiceError};
use std::{collections::HashMap, path::Path};

pub(super) struct Japanese {
    phones: PhoneTable,
    kana: HashMap<String, String>,
    max_kana_bytes: usize,
    words: Result<WordReadings>,
}

impl Japanese {
    pub(super) fn load(directory: &Path) -> Result<Self> {
        let mut dictionary = Self::builtin();
        let romaji_path = directory.join("japanese-romaji-dict.txt");
        if romaji_path.try_exists()? {
            dictionary
                .phones
                .overlay(PhoneTable::load(&romaji_path, false)?);
        }
        let phone_path = directory.join("japanese-romaji-phones.txt");
        if phone_path.try_exists()? {
            add_literal_consonants(&mut dictionary.phones, &phone_path)?;
        }
        for name in [
            "japanese-hira2romaji-dict.txt",
            "japanese-kata2romaji-dict.txt",
            "japanese-sute2romaji-dict.txt",
        ] {
            let path = directory.join(name);
            if !path.try_exists()? {
                continue;
            }
            for line in read(&path)?.lines() {
                let mut fields = line.trim_start_matches('\u{feff}').split_whitespace();
                if let Some(key) = fields.next()
                    && key.chars().all(is_kana)
                    && let Some(romaji) = fields.next()
                {
                    dictionary.max_kana_bytes = dictionary.max_kana_bytes.max(key.len());
                    dictionary
                        .kana
                        .insert(key.to_owned(), romaji.to_lowercase());
                }
            }
        }
        let words = directory.join("edict.txt");
        if words.try_exists()? {
            // A problem with the kanji dictionary must not disable kana.
            dictionary.words = WordReadings::load(&words);
        }
        Ok(dictionary)
    }

    /// Offline kana and romaji table. Kanji readings require an external EDICT
    /// or explicit phonemes; no unverified G2P guesses are made.
    pub(super) fn builtin() -> Self {
        let mut phones = PhoneTable::default();
        let mut kana = HashMap::new();
        for (character, romaji, phonemes) in [
            ("あ", "a", "a"),
            ("い", "i", "i"),
            ("う", "u", "u"),
            ("え", "e", "e"),
            ("お", "o", "o"),
            ("か", "ka", "k a"),
            ("き", "ki", "k i"),
            ("く", "ku", "k u"),
            ("け", "ke", "k e"),
            ("こ", "ko", "k o"),
            ("さ", "sa", "s a"),
            ("し", "shi", "sh i"),
            ("す", "su", "s u"),
            ("せ", "se", "s e"),
            ("そ", "so", "s o"),
            ("た", "ta", "t a"),
            ("ち", "chi", "ch i"),
            ("つ", "tsu", "ts u"),
            ("て", "te", "t e"),
            ("と", "to", "t o"),
            ("な", "na", "n a"),
            ("に", "ni", "n i"),
            ("ぬ", "nu", "n u"),
            ("ね", "ne", "n e"),
            ("の", "no", "n o"),
            ("は", "ha", "h a"),
            ("ひ", "hi", "h i"),
            ("ふ", "fu", "f u"),
            ("へ", "he", "h e"),
            ("ほ", "ho", "h o"),
            ("ま", "ma", "m a"),
            ("み", "mi", "m i"),
            ("む", "mu", "m u"),
            ("め", "me", "m e"),
            ("も", "mo", "m o"),
            ("や", "ya", "y a"),
            ("ゆ", "yu", "y u"),
            ("よ", "yo", "y o"),
            ("ら", "ra", "r a"),
            ("り", "ri", "r i"),
            ("る", "ru", "r u"),
            ("れ", "re", "r e"),
            ("ろ", "ro", "r o"),
            ("わ", "wa", "w a"),
            ("を", "wo", "o"),
            ("ん", "n", "N"),
            ("が", "ga", "g a"),
            ("ぎ", "gi", "g i"),
            ("ぐ", "gu", "g u"),
            ("げ", "ge", "g e"),
            ("ご", "go", "g o"),
            ("ざ", "za", "z a"),
            ("じ", "ji", "j i"),
            ("ず", "zu", "z u"),
            ("ぜ", "ze", "z e"),
            ("ぞ", "zo", "z o"),
            ("だ", "da", "d a"),
            ("ぢ", "ji", "j i"),
            ("づ", "zu", "z u"),
            ("で", "de", "d e"),
            ("ど", "do", "d o"),
            ("ば", "ba", "b a"),
            ("び", "bi", "b i"),
            ("ぶ", "bu", "b u"),
            ("べ", "be", "b e"),
            ("ぼ", "bo", "b o"),
            ("ぱ", "pa", "p a"),
            ("ぴ", "pi", "p i"),
            ("ぷ", "pu", "p u"),
            ("ぺ", "pe", "p e"),
            ("ぽ", "po", "p o"),
            ("ぁ", "a", "a"),
            ("ぃ", "i", "i"),
            ("ぅ", "u", "u"),
            ("ぇ", "e", "e"),
            ("ぉ", "o", "o"),
            ("ゃ", "ya", "y a"),
            ("ゅ", "yu", "y u"),
            ("ょ", "yo", "y o"),
            ("ゔ", "vu", "v u"),
        ] {
            phones.insert_reading(romaji, phonemes);
            if let Some(hiragana) = character.chars().next() {
                kana.insert(character.to_owned(), romaji.to_owned());
                let code = hiragana as u32;
                if (0x3041..=0x3096).contains(&code)
                    && let Some(katakana) = char::from_u32(code + 0x60)
                {
                    kana.insert(katakana.to_string(), romaji.to_owned());
                }
            }
        }
        for (romaji, phonemes) in [
            ("kya", "ky a"),
            ("kyu", "ky u"),
            ("kyo", "ky o"),
            ("gya", "gy a"),
            ("gyu", "gy u"),
            ("gyo", "gy o"),
            ("nya", "ny a"),
            ("nyu", "ny u"),
            ("nyo", "ny o"),
            ("hya", "hy a"),
            ("hyu", "hy u"),
            ("hyo", "hy o"),
            ("bya", "by a"),
            ("byu", "by u"),
            ("byo", "by o"),
            ("pya", "py a"),
            ("pyu", "py u"),
            ("pyo", "py o"),
            ("mya", "my a"),
            ("myu", "my u"),
            ("myo", "my o"),
            ("rya", "ry a"),
            ("ryu", "ry u"),
            ("ryo", "ry o"),
            ("sha", "sh a"),
            ("shu", "sh u"),
            ("sho", "sh o"),
            ("cha", "ch a"),
            ("chu", "ch u"),
            ("cho", "ch o"),
            ("ja", "j a"),
            ("ju", "j u"),
            ("jo", "j o"),
            ("wa", "w a"),
            ("wi", "w i"),
            ("we", "w e"),
            ("wo", "o"),
            ("she", "sh e"),
            ("che", "ch e"),
            ("je", "j e"),
            ("tsa", "ts a"),
            ("tsi", "ts i"),
            ("tse", "ts e"),
            ("tso", "ts o"),
            ("fa", "f a"),
            ("fi", "f i"),
            ("fe", "f e"),
            ("fo", "f o"),
            ("kwa", "k w a"),
            ("gwa", "g w a"),
        ] {
            phones.insert_reading(romaji, phonemes);
        }
        Self {
            phones,
            kana,
            max_kana_bytes: 'あ'.len_utf8(),
            words: Ok(WordReadings::default()),
        }
    }

    pub(super) fn resolve(&self, lyrics: &str) -> Result<Vec<Phones>> {
        let mut result = Vec::new();
        for token in lyrics
            .split(|ch: char| ch.is_whitespace() || ch == '\'' || ch == '’')
            .filter(|s| !s.is_empty())
        {
            if token.is_ascii() {
                result.extend(self.phones.segment(&token.to_lowercase())?);
            } else if token.chars().all(is_kana) {
                result.extend(self.resolve_kana(token)?);
            } else {
                for reading in self.words.as_ref().map_err(Clone::clone)?.resolve(token)? {
                    result.extend(self.resolve_kana(&reading)?);
                }
            }
        }
        if result.is_empty() {
            return Err(unknown(lyrics));
        }
        Ok(result)
    }

    fn resolve_kana(&self, mut text: &str) -> Result<Vec<Phones>> {
        let mut result: Vec<Phones> = Vec::new();
        let mut pending = Vec::new();
        while let Some(ch) = text.chars().next() {
            if matches!(ch, 'っ' | 'ッ') {
                pending.push("cl".to_owned());
                text = &text[ch.len_utf8()..];
                continue;
            }
            if ch == 'ー' {
                let vowel = result
                    .last()
                    .and_then(|phones| phones.last())
                    .filter(|phone| matches!(phone.as_str(), "a" | "i" | "u" | "e" | "o"))
                    .ok_or_else(|| VoiceError::new("日语长音前缺少元音，请填写罗马音或显式音素"))?;
                result.push(vec![vowel.clone()]);
                text = &text[ch.len_utf8()..];
                continue;
            }
            let key = longest_prefix(text, self.max_kana_bytes, |key| self.kana.contains_key(key))
                .ok_or_else(|| unknown(text))?;
            let romaji = &self.kana[key];
            text = &text[key.len()..];
            let combined;
            let romanized = if key.len() == ch.len_utf8()
                && let Some(next) = text.chars().next()
                && let Some(small) = small_kana(next)
            {
                let base = romaji.trim_end_matches(['a', 'i', 'u', 'e', 'o']);
                combined = if let Some(vowel) = small.strip_prefix('y') {
                    if matches!(base, "sh" | "ch" | "j") {
                        format!("{base}{vowel}")
                    } else {
                        format!("{base}{small}")
                    }
                } else if romaji == "u" {
                    format!("w{small}")
                } else if matches!(romaji.as_str(), "ku" | "gu") {
                    format!("{base}w{small}")
                } else {
                    format!("{base}{small}")
                };
                text = &text[next.len_utf8()..];
                combined.as_str()
            } else {
                romaji.as_str()
            };
            let mut syllables = self.phones.segment(romanized)?.into_iter();
            if let Some(first) = syllables.next() {
                pending.extend(first);
                result.push(std::mem::take(&mut pending));
                result.extend(syllables);
            }
        }
        if !pending.is_empty() {
            if let Some(last) = result.last_mut() {
                last.extend(pending);
            } else {
                result.push(pending);
            }
        }
        Ok(result)
    }
}

fn add_literal_consonants(table: &mut PhoneTable, path: &Path) -> Result<()> {
    for line in read(path)?.lines() {
        let mut fields = line.trim_start_matches('\u{feff}').split_whitespace();
        if let (Some(phone), Some(class)) = (fields.next(), fields.next())
            && matches!(
                class,
                "stop" | "fricative" | "affricate" | "aspirate" | "liquid" | "nasal" | "semivowel"
            )
        {
            // Syllable readings such as n -> N keep priority over literal consonants.
            table.include_literal(phone);
        }
    }
    Ok(())
}

fn is_kana(ch: char) -> bool {
    matches!(ch, '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}' | 'ー')
}

fn small_kana(ch: char) -> Option<&'static str> {
    match ch {
        'ゃ' | 'ャ' => Some("ya"),
        'ゅ' | 'ュ' => Some("yu"),
        'ょ' | 'ョ' => Some("yo"),
        'ぁ' | 'ァ' => Some("a"),
        'ぃ' | 'ィ' => Some("i"),
        'ぅ' | 'ゥ' => Some("u"),
        'ぇ' | 'ェ' => Some("e"),
        'ぉ' | 'ォ' => Some("o"),
        _ => None,
    }
}
