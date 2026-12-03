//! One inference configuration per process, shared by preview and export.
use super::voice::VoiceFamily;
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::OnceLock};

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Calibration {
    pub shape: f32,
    pub noise_db: f32,
    pub voicing: f32,
}

impl Calibration {
    pub(crate) fn for_family(family: VoiceFamily) -> Self {
        active().profiles[match family {
            VoiceFamily::Sv1 => 0,
            VoiceFamily::Sv2Compatible => 1,
            VoiceFamily::Sv2 => 2,
        }]
    }
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum Backend {
    #[default]
    Cpu,
    Cuda,
    DirectMl,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Cuda => "CUDA",
            Self::DirectMl => "DirectML",
        }
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tuning {
    pub backend: Backend,
    pub python: PathBuf,
    pub profiles: [Calibration; 3],
}

impl Tuning {
    pub fn resolved(&self) -> Self {
        let mut config = self.clone();
        if let Ok(value) = std::env::var("RYNTHV_INFERENCE") {
            config.backend = match value.to_ascii_lowercase().as_str() {
                "cuda" => Backend::Cuda,
                "directml" => Backend::DirectMl,
                _ => Backend::Cpu,
            };
        }
        if let Some(path) = std::env::var_os("RYNTHV_PYTHON") {
            config.python = path.into();
        }
        for (profile, name) in config.profiles.iter_mut().zip(["SV1", "SV2_COMPAT", "SV2"]) {
            for (value, key, limit) in [
                (&mut profile.shape, "SHAPE", 0.25),
                (&mut profile.noise_db, "NOISE_DB", 6.0),
                (&mut profile.voicing, "VOICING", 0.2),
            ] {
                if let Some(v) = std::env::var(format!("RYNTHV_{name}_{key}"))
                    .ok()
                    .and_then(|s| s.parse::<f32>().ok())
                    .filter(|v| v.is_finite())
                {
                    *value = v;
                }
                *value = if value.is_finite() {
                    value.clamp(-limit, limit)
                } else {
                    0.0
                };
            }
        }
        config
    }
}

static ACTIVE: OnceLock<Tuning> = OnceLock::new();

pub fn configure(settings: &Tuning) {
    ACTIVE.get_or_init(|| settings.resolved());
}

pub fn active() -> &'static Tuning {
    ACTIVE.get_or_init(|| Tuning::default().resolved())
}
