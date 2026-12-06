use super::dictionary::{PhoneTable, Phones, WordReadings, longest_prefix, read, unknown};
use crate::synthesis::voice::{Result, VoiceError};
use std::{collections::HashMap, path::Path};

pub(super) struct Japanese {
    phones: PhoneTable,
    kana: HashMap<String, String>,
    max_kana_bytes: usize,
    words: WordReadings,
    fricatives: std::collections::HashSet<String>,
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
            add_literal_consonants(&mut dictionary.phones, &mut dictionary.fricatives, &phone_path)?;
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
            match read(&words) {
                Ok(source) => dictionary.overlay_words(&source),
                Err(error) => eprintln!("RynthV: Japanese dictionary overlay unavailable: {error}"),
            }
        }
        Ok(dictionary)
    }

    /// Offline kana, romaji and cost-ranked Mozc kanji readings.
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
        let mut words = WordReadings::default();
        for source in [
            include_str!("japanese/reading0.tsv"),
            include_str!("japanese/reading1.tsv"),
            include_str!("japanese/reading2.tsv"),
            include_str!("japanese/reading3.tsv"),
            include_str!("japanese/reading4.tsv"),
        ] {
            for line in source.lines() {
                if let Some((word, reading)) = line.split_once('\t') {
                    words.insert_preferred(word, reading);
                }
            }
        }
        for (word, reading) in [("私", "わたし"), ("君", "きみ"), ("今日", "きょう"),
            ("明日", "あした"), ("愛", "あい"), ("生きる", "いきる"), ("心", "こころ")] {
            words.insert_preferred(word, reading);
        }
        // Bundled native symbols; installed class tables override these when available.
        let fricatives = ["s", "sh", "f", "h", "hy", "z"].into_iter().map(str::to_owned).collect();
        Self { phones, kana, max_kana_bytes: 'あ'.len_utf8(), words, fricatives }
    }

    pub(super) fn resolve(&self, lyrics: &str) -> Result<Vec<Phones>> {
        let mut result = Vec::new();
        for token in lyrics
            .split(|ch: char| ch.is_whitespace() || ch == '\'' || ch == '’')
            .filter(|s| !s.is_empty())
        {
            if token.is_ascii() {
                result.extend(self.resolve_romaji(&token.to_ascii_lowercase())?);
            } else if token.chars().all(is_kana) {
                result.extend(self.resolve_kana(token)?);
            } else {
                result.extend(self.resolve_mixed(token)?);
            }
        }
        if result.is_empty() {
            return Err(unknown(lyrics));
        }
        Ok(result)
    }

    /// Hepburn doubled consonants denote the same mora as small っ.
    /// Exact installed whole-token readings always win.
    fn resolve_romaji(&self, token: &str) -> Result<Vec<Phones>> {
        if self.phones.contains(token) {
            return self.phones.segment(token);
        }
        let bytes = token.as_bytes();
        let mut result: Vec<Phones> = Vec::new();
        let mut start = 0;
        let mut geminate = false;
        let mut index = 0;
        while index + 2 < bytes.len() {
            let doubled = bytes[index] == bytes[index + 1]
                && matches!(bytes[index], b'k' | b's' | b't' | b'p' | b'f');
            let tch = bytes[index..].starts_with(b"tch");
            if !doubled && !tch {
                index += 1;
                continue;
            }
            // Resolve the preceding complete syllable(s). If an installed
            // spelling uses the same letters differently, retain its parser.
            let Ok(mut rows) = self.phones.segment(&token[start..index]) else {
                return self.phones.segment(token);
            };
            if geminate && !self.prepend_gemination(&mut rows) {
                return self.phones.segment(token);
            }
            result.extend(rows);
            geminate = true;
            start = index + 1;
            index = start + 1;
        }
        let mut rows = self.phones.segment(&token[start..])?;
        if geminate && !self.prepend_gemination(&mut rows) {
            return self.phones.segment(token);
        }
        result.extend(rows);
        Ok(result)
    }

    fn prepend_gemination(&self, rows: &mut [Phones]) -> bool {
        let Some(first) = rows.first_mut() else { return false; };
        let Some(onset) = first.first() else { return false; };
        if !matches!(onset.as_str(), "k" | "ky" | "t" | "p" | "py" | "ch" | "ts")
            && !self.fricatives.contains(onset)
        {
            return false;
        }
        let closure = if self.fricatives.contains(onset) { onset.clone() } else { "cl".to_owned() };
        first.insert(0, closure);
        true
    }

    fn overlay_words(&mut self, source: &str) {
        let mut seen = std::collections::HashSet::new();
        for line in source.lines() {
            let Some((words, tail)) = line.trim_start_matches('\u{feff}').split_once('[') else { continue; };
            let Some((reading, _)) = tail.split_once(']') else { continue; };
            let reading = reading.trim();
            if reading.is_empty() || !reading.chars().all(is_kana) { continue; }
            for word in words.split_whitespace().flat_map(|word| word.split(';')) {
                let word = word.split('(').next().unwrap_or("");
                if !word.is_empty() && seen.insert(word) {
                    self.words.insert_preferred(word, reading);
                }
            }
        }
    }

    fn resolve_mixed(&self, mut text: &str) -> Result<Vec<Phones>> {
        let mut kana = String::new();
        while !text.is_empty() {
            if let Some((key, reading)) = self.words.preferred_prefix(text) {
                kana.push_str(reading);
                text = &text[key.len()..];
                continue;
            }
            let ch = text.chars().next().unwrap();
            if !is_kana(ch) { return Err(unknown(text)); }
            kana.push(ch);
            text = &text[ch.len_utf8()..];
        }
        self.resolve_kana(&kana)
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
                // Geminated fricatives sustain the following consonant instead
                // of inserting a silent stop closure (e.g. まっしろ).
                if let Some(onset) = first.first().filter(|p| self.fricatives.contains(*p)) {
                    for closure in &mut pending {
                        if closure == "cl" {
                            closure.clone_from(onset);
                        }
                    }
                }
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

fn add_literal_consonants(
    table: &mut PhoneTable,
    fricatives: &mut std::collections::HashSet<String>,
    path: &Path,
) -> Result<()> {
    let source = read(path)?;
    for line in source.lines() {
        let mut fields = line.trim_start_matches('\u{feff}').split_whitespace();
        if let (Some(phone), Some(class)) = (fields.next(), fields.next())
            && matches!(
                class,
                "stop" | "fricative" | "affricate" | "aspirate" | "liquid" | "nasal" | "semivowel"
            )
        {
            // Syllable readings such as n -> N keep priority over literal consonants.
            table.include_literal(phone);
            if class == "fricative" {
                fricatives.insert(phone.to_owned());
            } else {
                fricatives.remove(phone);
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn romaji_sokuon_matches_kana() {
        let dictionary = Japanese::builtin();
        for (romaji, kana) in [
            ("gakkou", "がっこう"),
            ("kitte", "きって"),
            ("masshiro", "まっしろ"),
            ("kissaten", "きっさてん"),
            ("matcha", "まっちゃ"),
            ("kippu", "きっぷ"),
            ("sshi", "っし"),
            ("kakkokki", "かっこっき"),
        ] {
            assert_eq!(dictionary.resolve(romaji).unwrap(), dictionary.resolve(kana).unwrap(), "{romaji}");
        }
        assert_eq!(dictionary.resolve("konnichi").unwrap(), dictionary.resolve("こんにち").unwrap());
    }

    #[test]
    fn sokuon_uses_fricative_onset_but_preserves_stop_closure() {
        let dictionary = Japanese::builtin();
        for (word, expected) in [
            ("まっしろ", vec!["sh", "sh", "i"]),
            ("きっさてん", vec!["s", "s", "a"]),
            ("きって", vec!["cl", "t", "e"]),
            ("がっこう", vec!["cl", "k", "o"]),
            ("マッシロ", vec!["sh", "sh", "i"]),
            ("いっち", vec!["cl", "ch", "i"]),
        ] {
            assert_eq!(dictionary.resolve(word).unwrap()[1], expected, "{word}");
        }
        assert_eq!(dictionary.resolve("っ").unwrap(), vec![vec!["cl".to_owned()]]);
        assert_eq!(dictionary.resolve("まっ").unwrap(), vec![vec!["m".to_owned(), "a".to_owned(), "cl".to_owned()]]);
    }

    #[test]
    fn offline_kanji_and_mixed_kana() {
        let dictionary = Japanese::builtin();
        for (word, reading) in [("愛", "あい"), ("君", "きみ"), ("世界", "せかい"),
            ("今日", "きょう"), ("明日", "あした"), ("歌う", "うたう")] {
            assert_eq!(dictionary.resolve(word).unwrap(), dictionary.resolve(reading).unwrap(), "{word}");
        }
        assert!(dictionary.resolve("君と世界").is_ok());
        assert!(dictionary.resolve("愛して").is_ok());
    }

    #[test]
    fn edict_overlay_preserves_bundled_words() {
        let mut dictionary = Japanese::builtin();
        dictionary.overlay_words("明日 [あす] /tomorrow/\n明日 [あした] /tomorrow/\ninvalid line");
        assert_eq!(dictionary.resolve("明日").unwrap(), dictionary.resolve("あす").unwrap());
        assert_eq!(dictionary.resolve("世界").unwrap(), dictionary.resolve("せかい").unwrap());
    }
}
