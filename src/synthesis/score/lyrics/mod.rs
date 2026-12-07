mod dictionary;
mod alphabet;
mod cache;
pub(super) use alphabet::Alphabet;
pub(in crate::synthesis) mod english;
mod japanese;
mod mandarin;
mod european_onset;
mod spanish;
#[path="korean/phonology.rs"]
mod korean_phonology;

use crate::{
    model::{Language, PronunciationDictionary},
    synthesis::{
        plan::{NoteInput, OwnerInput},
        voice::{Result, VoiceError},
    },
};
use dictionary::Dictionary;
use mandarin::MandarinLexicon;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

/// Immutable resource dictionaries are loaded on first use of a language, not
/// on each edit and not all at application startup. They never cache rendered audio.
pub struct LyricFrontend {
    directory: Option<PathBuf>,
    default_language: Language,
    phoneme_catalog: OnceLock<Result<Option<alphabet::Catalog>>>,
    lexical_cache:std::sync::Mutex<cache::LexicalCache>,
    dictionaries: HashMap<Language, OnceLock<Result<Lexicon>>>,
}

enum Lexicon {
    Mandarin(Arc<MandarinLexicon>),
    Japanese(Arc<japanese::Japanese>),
    Dictionary(Arc<Dictionary>),
}

static BUILTIN_MANDARIN: OnceLock<Arc<MandarinLexicon>> = OnceLock::new();
static BUILTIN_JAPANESE: OnceLock<Arc<japanese::Japanese>> = OnceLock::new();
static BUILTIN_ENGLISH: OnceLock<Arc<Dictionary>> = OnceLock::new();

impl LyricFrontend {
    pub fn new(
        directory: Option<&Path>,
        default_language: &str,
        supported: &[String],
    ) -> Result<Self> {
        let parse = |id: &str| {
            Language::parse(id).ok_or_else(|| VoiceError::new(format!("无法识别声库语言：{id}")))
        };
        let default_language = parse(default_language)?;
        let dictionaries = supported
            .iter()
            .map(|id| Ok((parse(id)?, OnceLock::new())))
            .collect::<Result<HashMap<_, _>>>()?;
        if !dictionaries.contains_key(&default_language) {
            return Err(VoiceError::new("声库未声明支持其默认语言"));
        }
        Ok(Self {
            directory: directory.map(Path::to_owned),
            default_language,
            phoneme_catalog:OnceLock::new(),
            lexical_cache:Default::default(),
            dictionaries,
        })
    }

    pub(super) fn language(&self, input: &OwnerInput) -> Result<Language> {
        let language = super::options::language(input, self.default_language)?;
        if !self.dictionaries.contains_key(&language) {
            return Err(VoiceError::new(format!(
                "当前声库不支持{}",
                language.label()
            )));
        }
        Ok(language)
    }

    pub(super) fn note_language(
        &self,
        note: &NoteInput,
        inherited: Language,
        dictionary: Option<&PronunciationDictionary>,
        joined: bool,
    ) -> Result<Language> {
        let language = super::options::note_language(note, inherited)?;
        if !self.dictionaries.contains_key(&language) {
            return Err(VoiceError::new(format!("当前声库不支持{}", language.label())));
        }
        let lyric = note.lyrics.trim();
        // Latin-language defaults must not send Hanzi through an English
        // dictionary/G2P fallback (e.g. ting -> t ih n). Preserve deliberate
        // per-note language overrides and a matching project dictionary.
        // A phonetic alphabet tag is not a language selection. In particular,
        // imported System-alphabet notes still need script-aware language routing.
        let explicit_language = note.attributes.get("languageOverride")
            .and_then(serde_json::Value::as_str).is_some_and(|v| !v.is_empty());
        let project_reading = dictionary.is_some_and(|dict|
            dict.language == language && dict.entries.contains_key(lyric));
        // Kana (including mixed kanji/kana words) is unambiguous Japanese
        // evidence. Do this before the Hanzi fallback on English defaults.
        // The prolonged sound mark alone is not a language selector.
        if !explicit_language && !project_reading && !lyric.starts_with('.')
            && !crate::model::is_sustain_lyric(lyric)
            && lyric.chars().any(|ch| matches!(ch, '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}'))
            && self.dictionaries.contains_key(&Language::Japanese)
        {
            return Ok(Language::Japanese);
        }
        if language==Language::English && !explicit_language
            && lyric.chars().any(mandarin::is_han)
            && self.dictionaries.contains_key(&Language::Mandarin)
            && !dictionary.is_some_and(|dict|dict.language==language&&dict.entries.contains_key(lyric))
        {
            return Ok(Language::Mandarin);
        }
        if lyric.is_empty()
            || matches!(lyric.to_ascii_lowercase().as_str(), "-" | "+" | "sil" | "pau" | "br")
            || lyric.starts_with('.')
            || (!note.automatic_phonemes && !note.phonemes.trim().is_empty())
            || explicit_language
            || dictionary.is_some_and(|dict| {
                dict.language == language && dict.entries.contains_key(lyric)
            })
        {
            return Ok(language);
        }

        if language != Language::English
            && self.dictionaries.contains_key(&Language::English)
            && english::word(lyric).is_some()
            && (joined || lyric.starts_with('-') || lyric.ends_with('-'))
        {
            return Ok(Language::English);
        }
        // Han characters are shared with Japanese and Cantonese. Keep the
        // inherited reading if it works, including valid rōmaji or pinyin.
        let candidate = if lyric.chars().any(|ch| matches!(ch as u32,0xac00..=0xd7a3|0x1100..=0x11ff)) {
            Language::Korean
        } else if lyric.chars().any(mandarin::is_han) {
            Language::Mandarin
        } else if lyric.is_ascii() && lyric.bytes().any(|ch| ch.is_ascii_alphabetic()) {
            Language::English
        } else {
            return Ok(language);
        };
        // Do not silently reinterpret a missing European word/dictionary
        // as English. Explicit language selection and local vocabulary win.
        if matches!(language,Language::Spanish|Language::French|Language::German|Language::Portuguese|Language::Italian)
            && candidate==Language::English{return Ok(language);}
        if language != candidate
            && self.dictionaries.contains_key(&candidate)
            && self.resolve(language, lyric).is_err()
            && self.resolve(candidate, lyric).is_ok()
        {
            return Ok(candidate);
        }
        Ok(language)
    }

    /// Load the optional alphabet table once per immutable voice frontend.
    /// Malformed resources do not disable legacy native lookup.
    fn phoneme_catalog(&self)->Result<Option<&alphabet::Catalog>>{
        self.phoneme_catalog.get_or_init(||{
            let Some(path)=self.directory.as_ref().map(|d|d.join("phoneme-table.tsv")) else{return Ok(None);};
            if !path.is_file(){return Ok(None);}
            alphabet::Catalog::load(&path).map(Some)
        }).as_ref().map(|value|value.as_ref()).map_err(Clone::clone)
    }

    pub(in crate::synthesis::score) fn input_phone(&self,language:Language,token:&str,source:Alphabet,tree:&crate::synthesis::voice::PreparedTree)->Result<Option<String>>{
        if source==Alphabet::Native || matches!(token,"sil"|"pau"|"br"|"cl"|"vf"){
            return Ok(Some(token.to_owned()));
        }
        // Explicit original spelling: preserve the exact native token when
        // present. For explicitly System input, require a catalogue row;
        // a spelling collision alone does not identify the intended sound.
        if source==Alphabet::Original && alphabet::native(tree,language,token)?{
            return Ok(Some(token.to_owned()));
        }
        match self.phoneme_catalog(){
            Ok(Some(catalog))=>alphabet::choose(tree,language,catalog.candidates(language,token,source)),
            Ok(None)=>Ok(None),
            Err(error)=>{eprintln!("RynthV: phoneme alphabet conversion unavailable: {error}");Ok(None)}
        }
    }

    pub(super) fn english_reading(&self, word: &str) -> Option<Vec<Vec<String>>> {
        match self.lexicon(Language::English).ok()? {
            Lexicon::Dictionary(dictionary) => dictionary.english_reading(word),
            _ => None,
        }
    }

    pub(super) fn mandarin_word_reading(&self,word:&str)->Option<Vec<Vec<String>>> {
        match self.lexicon(Language::Mandarin).ok()? {
            Lexicon::Mandarin(dictionary)=>dictionary.exact_word(word),
            _=>None,
        }
    }

    fn lexicon(&self, language: Language) -> Result<&Lexicon> {
        self
            .dictionaries
            .get(&language)
            .ok_or_else(|| VoiceError::new(format!("当前声库不支持{}", language.label())))?
            .get_or_init(|| match (self.directory.as_deref(), language) {
                (Some(directory), Language::Mandarin) =>
                    MandarinLexicon::load(directory).map(Arc::new).map(Lexicon::Mandarin),
                (Some(directory), Language::Japanese) => {
                    let dictionary = match japanese::Japanese::load(directory) {
                        Ok(dictionary) => Arc::new(dictionary),
                        Err(error) => {
                            eprintln!("RynthV: Japanese dictionary fallback: {error}");
                            Arc::clone(BUILTIN_JAPANESE.get_or_init(|| Arc::new(japanese::Japanese::builtin())))
                        }
                    };
                    Ok(Lexicon::Japanese(dictionary))
                },
                (Some(directory), Language::English) => Ok(Lexicon::Dictionary(Arc::new(
                    self.english_dictionary(directory)
                ))),
                (Some(directory), Language::Spanish) => {
                    let dictionary=match Dictionary::load(directory,Language::Spanish){
                        Ok(value)=>value,
                        Err(error)=>{
                            eprintln!("RynthV: Spanish dictionary fallback: {error}");
                            Dictionary::builtin_spanish()
                        }
                    };
                    Ok(Lexicon::Dictionary(Arc::new(dictionary)))
                },
                (None, Language::Spanish) => Ok(Lexicon::Dictionary(Arc::new(Dictionary::builtin_spanish()))),
                (Some(directory), language) =>
                    Dictionary::load(directory, language).map(Arc::new).map(Lexicon::Dictionary),
                (None, Language::Mandarin) => Ok(Lexicon::Mandarin(Arc::clone(
                    BUILTIN_MANDARIN.get_or_init(|| Arc::new(MandarinLexicon::builtin()))
                ))),
                (None, Language::Japanese) => Ok(Lexicon::Japanese(Arc::clone(
                    BUILTIN_JAPANESE.get_or_init(|| Arc::new(japanese::Japanese::builtin()))
                ))),
                (None, Language::English) => Ok(Lexicon::Dictionary(Arc::clone(
                    BUILTIN_ENGLISH.get_or_init(|| Arc::new(Dictionary::builtin_english()))
                ))),
                (None, language) => Err(VoiceError::new(format!(
                    "{}尚无内置字词词典，请指定 clf-data 词典目录或为音符输入显式音素",
                    language.label()
                ))),
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    fn english_dictionary(&self, directory: &Path) -> Dictionary {
        // Retain bundled pronunciations even when the external directory is
        // missing its English dictionary or only supplies a few overrides.
        let mut dictionary = Dictionary::builtin_english();
        if let Err(error) = dictionary.overlay_english(directory) {
            eprintln!("RynthV: English dictionary: {error}");
        }
        dictionary
    }

    pub(super) fn resolve_builtin_mandarin(&self,lyrics:&str)->Result<Vec<Vec<String>>>{
        BUILTIN_MANDARIN.get_or_init(||Arc::new(MandarinLexicon::builtin())).resolve(lyrics)
    }

    pub(crate) fn resolve(&self, language: Language, lyrics: &str) -> Result<Vec<Vec<String>>> {
        if let Some(reading)=self.lexical_cache.lock().ok().and_then(|cache|cache.get(language,lyrics)){return Ok(reading);}
        let result = match self.lexicon(language)? {
            Lexicon::Mandarin(dictionary) => dictionary.resolve(lyrics),
            Lexicon::Japanese(dictionary) => dictionary.resolve(lyrics),
            Lexicon::Dictionary(dictionary) => dictionary.resolve(lyrics),
        }?;
        if result.is_empty() || result.iter().any(Vec::is_empty) {
            return Err(VoiceError::new(format!(
                "{}歌词没有可合成的音素",
                language.label()
            )));
        }
        // Only successful raw dictionary/G2P output; validation, aliases,
        // source timing and per-note overrides remain outside this cache.
        if let Ok(mut cache)=self.lexical_cache.lock(){cache.insert(language,lyrics,&result);}
        Ok(result)
    }
}


#[cfg(test)]
mod alphabet_integration_tests{
    use super::*;
    #[test]
    fn kana_routes_before_hanzi_and_alphabet_is_not_language() {
        use crate::{model::{Note, QUARTER}, synthesis::plan::NoteInput};
        let frontend = LyricFrontend::new(None, "english", &[
            "english".into(), "japanese".into(), "mandarin".into(),
        ]).unwrap();
        for (lyric, inherited, expected) in [
            ("歌う", Language::English, Language::Japanese),
            ("しょう", Language::Mandarin, Language::Japanese),
            ("スーパー", Language::English, Language::Japanese),
            ("亭", Language::English, Language::Mandarin),
            ("ー", Language::Mandarin, Language::Mandarin),
        ] {
            let mut note = Note::new(0, QUARTER, 60);
            note.lyrics = lyric.into();
            note.attributes.insert("phonesetOverride".into(), "system".into());
            assert_eq!(frontend.note_language(&NoteInput::from(&note), inherited, None, false).unwrap(), expected, "{lyric}");
        }
        let mut note = Note::new(0, QUARTER, 60);
        note.lyrics = "歌う".into();
        note.attributes.insert("languageOverride".into(), "english".into());
        assert_eq!(frontend.note_language(&NoteInput::from(&note), Language::English, None, false).unwrap(), Language::English);
        let no_japanese = LyricFrontend::new(None, "english", &["english".into()]).unwrap();
        note.attributes.clear();
        assert_eq!(no_japanese.note_language(&NoteInput::from(&note), Language::English, None, false).unwrap(), Language::English);
    }
    #[test]
    fn tagged_system_reading_uses_model_local_spelling_without_changing_input(){
        let frontend=LyricFrontend::new(None,"japanese",&["japanese".into()]).unwrap();
        let catalogue=alphabet::Catalog::parse("Language\tPhoneme (System)\tPhoneme (XSAMPA)\tSys. Category\nJapanese\tA\ta\tvowel\n").unwrap();
        assert!(frontend.phoneme_catalog.set(Ok(Some(catalogue))).is_ok());
        let tree=crate::synthesis::voice::test_sustain_phone_tree().unwrap();
        let input=".A";
        let rows=super::super::pronunciation::split_input_phones(input,Language::Japanese,&frontend,Alphabet::System,&tree).unwrap();
        assert_eq!(rows,Some(vec![vec!["a".to_owned()]]));
        assert_eq!(input,".A");
        assert!(super::super::pronunciation::split_input_phones(".unknown",Language::Japanese,&frontend,Alphabet::System,&tree).unwrap().is_none());
        assert_eq!(super::super::pronunciation::split_input_phones(".a",Language::Japanese,&frontend,Alphabet::Original,&tree).unwrap(),Some(vec![vec!["a".to_owned()]]));
    }
}
