use serde_json::Value;

/// SVP language IDs and the corresponding voice configuration phone sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    English,
    Mandarin,
    Japanese,
    Spanish,
    Cantonese,
    Korean,
    French,
    German,
    Portuguese,
    Italian,
}

impl Language {
    pub const ALL: [Self; 10] = [
        Self::English,
        Self::Mandarin,
        Self::Japanese,
        Self::Spanish,
        Self::Cantonese,
        Self::Korean,
        Self::French,
        Self::German,
        Self::Portuguese,
        Self::Italian,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::English => "english",
            Self::Mandarin => "mandarin",
            Self::Japanese => "japanese",
            Self::Spanish => "spanish",
            Self::Cantonese => "cantonese",
            Self::Korean => "korean",
            Self::French => "french",
            Self::German => "german",
            Self::Portuguese => "portuguese",
            Self::Italian => "italian",
        }
    }

    pub fn phone_set(self) -> &'static str {
        match self {
            Self::English => "english-arpabet",
            Self::Mandarin => "mandarin-xsampa",
            Self::Japanese => "japanese-romaji",
            Self::Spanish => "spanish-xsampa",
            Self::Cantonese => "cantonese-xsampa",
            Self::Korean => "korean-xsampa",
            Self::French => "french-xsampa",
            Self::German => "german-xsampa",
            Self::Portuguese => "portuguese-xsampa",
            Self::Italian => "italian-xsampa",
        }
    }

    /// SVP stores the phonetic alphabet separately from the language ID.
    pub fn phoneme_alphabet(self) -> &'static str {
        match self {
            Self::English => "arpabet",
            Self::Japanese => "romaji",
            _ => "xsampa",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::English => "英语",
            Self::Mandarin => "汉语普通话",
            Self::Japanese => "日语",
            Self::Spanish => "西班牙语",
            Self::Cantonese => "汉语广东话",
            Self::Korean => "韩语",
            Self::French => "法语",
            Self::German => "德语",
            Self::Portuguese => "葡萄牙语",
            Self::Italian => "意大利语",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|language| value.trim().eq_ignore_ascii_case(language.id()) || value.trim().eq_ignore_ascii_case(language.phone_set()))
    }
}

/// Explicitly tagged labels use the project's input alphabet, which may
/// differ from the model-native rendered label. Avoid freezing or opening an
/// editor with a native label under an incompatible inherited input tag.
pub fn has_phoneme_alphabet(attributes:&super::Extra,database:&Value,track:&Value)->bool{
    [attributes.get("phoneset"),attributes.get("phonesetOverride"),
        database.get("phonesetOverride"),track.get("phonesetOverride")]
        .into_iter().flatten().any(|value|value.as_str().is_some_and(|s|!s.is_empty()))
}

/// Apply one database scope over its inherited language. Both fields are SVP
/// fields: `language` describes the bank, `languageOverride` selects cross-language singing.
pub fn database_language(database: &Value, inherited: Language) -> Result<Language, String> {
    if !database.is_object() {
        return Err("歌声的 database 字段必须是对象".into());
    }
    let mut selected = inherited;
    for field in ["language", "languageOverride"] {
        if let Some(value) = database.get(field) {
            let value = value
                .as_str()
                .ok_or_else(|| format!("database.{field} 必须是字符串"))?;
            if !value.is_empty() {
                selected =
                    Language::parse(value).ok_or_else(|| format!("不支持的歌声语言：{value}"))?;
            }
        }
    }
    Ok(selected)
}

#[cfg(test)]
mod extended_language_tests {
    use super::*;
    #[test]
    fn all_language_ids_roundtrip(){
        for language in Language::ALL{
            assert_eq!(Language::parse(language.id()),Some(language));
            assert_eq!(Language::parse(language.phone_set()),Some(language));
            let value=serde_json::to_value(language).unwrap();
            assert_eq!(serde_json::from_value::<Language>(value).unwrap(),language);
        }
    }
}
