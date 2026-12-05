use crate::model::ReverbCharacter;

pub(super) const FRAMES_PER_MS: usize = 48;
pub(super) const MAX_REFLECTION_MS: usize = 211;
pub(super) const MAX_FDN_DELAY: usize = 4001;

#[derive(Clone, Copy)]
pub(super) struct Reflection {
    pub(super) offsets: [usize; 2],
    pub(super) gain: f32,
}

const fn tap(left_ms: usize, right_ms: usize, gain: f32) -> Reflection {
    Reflection {
        offsets: [left_ms * FRAMES_PER_MS, right_ms * FRAMES_PER_MS],
        gain,
    }
}

#[derive(Clone, Copy)]
pub(super) struct Profile {
    pub(super) delays: [usize; 4],
    pub(super) reflections: &'static [Reflection],
    pub(super) damping: f32,
    pub(super) late_gain: f32,
    pub(super) width: f32,
}

impl Profile {
    pub(super) fn for_character(character: ReverbCharacter) -> Self {
        match character {
            ReverbCharacter::Standard => Self {
                delays: [1429, 1789, 2203, 2711],
                reflections: &[],
                damping: 0.30,
                late_gain: 1.0,
                width: 1.0,
            },
            ReverbCharacter::Gramophone => Self {
                delays: [521, 673, 809, 1051],
                reflections: const { &[tap(9, 9, 0.15), tap(17, 17, -0.07)] },
                damping: 0.53,
                late_gain: 0.26,
                width: 0.0,
            },
            ReverbCharacter::Rooftop => Self {
                delays: [1429, 1789, 2203, 2711],
                reflections: const { &[tap(31, 47, 0.27), tap(81, 69, 0.11)] },
                damping: 0.48,
                late_gain: 0.18,
                width: 1.0,
            },
            ReverbCharacter::Plaza => Self {
                delays: [1867, 2371, 2917, 3433],
                reflections: const {
                    &[
                        tap(53, 73, 0.30),
                        tap(137, 113, 0.20),
                        tap(181, MAX_REFLECTION_MS, 0.13),
                    ]
                },
                damping: 0.52,
                late_gain: 0.24,
                width: 1.0,
            },
            ReverbCharacter::Auditorium => Self {
                delays: [1499, 1907, 2377, 2939],
                reflections: const {
                    &[
                        tap(11, 14, 0.14),
                        tap(18, 22, 0.10),
                        tap(31, 27, 0.08),
                        tap(39, 43, 0.06),
                    ]
                },
                damping: 0.41,
                late_gain: 1.0,
                width: 0.93,
            },
            ReverbCharacter::Stairwell => Self {
                delays: [857, 1193, 1483, 1831],
                reflections: const {
                    &[
                        tap(19, 27, 0.20),
                        tap(51, 40, 0.16),
                        tap(61, 74, 0.11),
                        tap(89, 77, 0.08),
                    ]
                },
                damping: 0.21,
                late_gain: 0.65,
                width: 0.83,
            },
            ReverbCharacter::Plate => Self {
                delays: [839, 1013, 1289, 1543],
                reflections: &[],
                damping: 0.15,
                late_gain: 0.92,
                width: 1.0,
            },
            ReverbCharacter::Cathedral => Self {
                delays: [1951, 2437, 3251, MAX_FDN_DELAY],
                reflections: const { &[tap(22, 31, 0.10), tap(61, 48, 0.08), tap(95, 112, 0.06)] },
                damping: 0.46,
                late_gain: 1.08,
                width: 1.0,
            },
        }
    }
}
