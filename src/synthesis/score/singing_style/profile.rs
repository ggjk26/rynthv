use crate::model::SingingStyle;

#[derive(Clone, Copy, Debug)]
pub(super) struct Profile {
    // Pitch excursions in semitones; timing windows use seconds.
    pub(super) scoop: f64,
    pub(super) glide: f64,
    pub(super) fall: f64,
    pub(super) turn: f64,
    pub(super) vibrato: f64,
    pub(super) vibrato_hz: f64,
    pub(super) vibrato_delay: f64,
    pub(super) attack_db: f64,
    pub(super) release_db: f64,
    pub(super) tension: f64,
    pub(super) air: f64,
}

impl Profile {
    pub(super) fn get(style: SingingStyle) -> Option<Self> {
        Some(match style {
            SingingStyle::Off => return None,
            SingingStyle::GuoyinTransition => Self {
                scoop: 0.24,
                glide: 0.057,
                fall: 0.22,
                turn: 0.0,
                vibrato: 0.14,
                vibrato_hz: 5.1,
                vibrato_delay: 0.26,
                attack_db: 0.65,
                release_db: 1.65,
                tension: 0.07,
                air: -0.08,
            },
            SingingStyle::ShanghaiShidaiqu => Self {
                scoop: 0.52,
                glide: 0.084,
                fall: 0.42,
                turn: 0.38,
                vibrato: 0.24,
                vibrato_hz: 6.3,
                vibrato_delay: 0.19,
                attack_db: 0.47,
                release_db: 2.25,
                tension: 0.09,
                air: 0.04,
            },
            SingingStyle::MandopopBallad => Self {
                scoop: 0.29,
                glide: 0.096,
                fall: 0.27,
                turn: 0.0,
                vibrato: 0.2,
                vibrato_hz: 5.2,
                vibrato_delay: 0.33,
                attack_db: -0.65,
                release_db: 2.65,
                tension: -0.06,
                air: 0.11,
            },
            SingingStyle::ClassicSoul => Self {
                scoop: 0.66,
                glide: 0.078,
                fall: 0.55,
                turn: 0.57,
                vibrato: 0.36,
                vibrato_hz: 5.8,
                vibrato_delay: 0.22,
                attack_db: 1.30,
                release_db: 1.65,
                tension: 0.17,
                air: -0.10,
            },
            SingingStyle::ContemporaryRnb => Self {
                scoop: 0.76,
                glide: 0.112,
                fall: 0.62,
                turn: 0.88,
                vibrato: 0.24,
                vibrato_hz: 6.2,
                vibrato_delay: 0.32,
                attack_db: -0.80,
                release_db: 2.90,
                tension: 0.03,
                air: 0.17,
            },
        })
    }
}
