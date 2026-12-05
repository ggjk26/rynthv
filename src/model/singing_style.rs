use super::Language;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SingingStyle {
    #[default]
    Off,
    GuoyinTransition,
    ShanghaiShidaiqu,
    MandopopBallad,
    ClassicSoul,
    ContemporaryRnb,
}

impl SingingStyle {
    pub const ALL: [Self; 6] = [
        Self::Off,
        Self::GuoyinTransition,
        Self::ShanghaiShidaiqu,
        Self::MandopopBallad,
        Self::ClassicSoul,
        Self::ContemporaryRnb,
    ];

    pub fn language(self) -> Option<Language> {
        match self {
            Self::Off => None,
            Self::GuoyinTransition | Self::ShanghaiShidaiqu | Self::MandopopBallad => {
                Some(Language::Mandarin)
            }
            Self::ClassicSoul | Self::ContemporaryRnb => Some(Language::English),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SingingStyleSettings {
    pub preset: SingingStyle,
    pub strength: f32,
    pub retain_older_initials: bool,
}

impl Default for SingingStyleSettings {
    fn default() -> Self {
        Self {
            preset: SingingStyle::Off,
            strength: 0.75,
            retain_older_initials: true,
        }
    }
}

impl SingingStyleSettings {
    pub fn valid(self) -> bool {
        (0.0..=1.0).contains(&self.strength)
    }

    pub fn applies_to(self, language: Language) -> bool {
        self.strength > 0.0 && self.preset.language() == Some(language)
    }

    pub fn uses_older_initials(self) -> bool {
        self.applies_to(Language::Mandarin)
            && self.preset == SingingStyle::GuoyinTransition
            && self.retain_older_initials
    }
}
