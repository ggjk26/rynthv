//! Immutable per-process tuning keeps full and incremental renders consistent.
use crate::synthesis::voice::VoiceFamily;
use std::sync::OnceLock;

#[derive(Clone, Copy, Default)]
pub(crate) struct Calibration {
    pub shape: f32,
    pub noise_db: f32,
    pub voicing: f32,
}

impl Calibration {
    pub fn for_family(family: VoiceFamily) -> Self {
        static PROFILES: [OnceLock<Calibration>; 3] = [const { OnceLock::new() }; 3];
        let (index, name) = match family {
            VoiceFamily::Sv1 => (0, "SV1"),
            VoiceFamily::Sv2Compatible => (1, "SV2_COMPAT"),
            VoiceFamily::Sv2 => (2, "SV2"),
        };
        *PROFILES[index].get_or_init(|| {
            let read = |key: &str, limit: f32| {
                std::env::var(format!("RYNTHV_{name}_{key}"))
                    .ok()
                    .and_then(|v| v.parse::<f32>().ok())
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0)
                    .clamp(-limit, limit)
            };
            Self {
                shape: read("SHAPE", 0.25),
                noise_db: read("NOISE_DB", 6.0),
                voicing: read("VOICING", 0.2),
            }
        })
    }
}
