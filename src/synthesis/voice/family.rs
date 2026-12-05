use serde::Serialize;

/// Container generation and its matching native stage adapters are distinct.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum VoiceFamily {
    Sv1,
    Sv2Compatible,
    Sv2,
}

impl VoiceFamily {
    pub fn vocal_mode_components(self) -> [bool; 3] {
        match self {
            Self::Sv1 | Self::Sv2Compatible => [false, true, false],
            Self::Sv2 => [true; 3],
        }
    }

    pub fn model_version(self) -> u8 {
        match self {
            Self::Sv1 | Self::Sv2Compatible => 1,
            Self::Sv2 => 2,
        }
    }

    pub fn requires_identity(self) -> bool {
        self != Self::Sv1
    }
}
