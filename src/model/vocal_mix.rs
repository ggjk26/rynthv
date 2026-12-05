use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VocalEffects {
    pub room: f32,
    pub de_ess_db: f32,
    pub eq_enabled: bool,
    pub eq: [EqBand; 4],
    pub compressor: bool,
    pub threshold: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub reverb: f32,
    pub decay: f32,
    pub pre_delay_ms: f32,
    pub reverb_character: ReverbCharacter,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReverbCharacter {
    #[default]
    Standard,
    Gramophone,
    Rooftop,
    Plaza,
    Auditorium,
    Stairwell,
    Plate,
    Cathedral,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub hz: f32,
    pub db: f32,
    pub q: f32,
}

impl Default for VocalEffects {
    fn default() -> Self {
        Self {
            room: 0.0,
            // New tracks and imported scores should reproduce the model's
            // dry voice, not silently apply a mastering effect.
            de_ess_db: 0.0,
            eq_enabled: false,
            eq: [
                EqBand {
                    hz: 80.0,
                    db: 0.0,
                    q: 0.707,
                },
                EqBand {
                    hz: 240.0,
                    db: 0.0,
                    q: 0.9,
                },
                EqBand {
                    hz: 1600.0,
                    db: 0.0,
                    q: 1.0,
                },
                EqBand {
                    hz: 6500.0,
                    db: 0.0,
                    q: 0.9,
                },
            ],
            compressor: false,
            threshold: -18.0,
            ratio: 3.0,
            attack_ms: 10.0,
            release_ms: 100.0,
            reverb: 0.0,
            decay: 1.2,
            pre_delay_ms: 0.0,
            reverb_character: ReverbCharacter::Standard,
        }
    }
}

impl VocalEffects {
    pub fn bypassed() -> Self {
        Self {
            de_ess_db: 0.0,
            ..Self::default()
        }
    }

    pub fn active(self) -> bool {
        self.eq_enabled
            || self.compressor
            || self.room > 0.0
            || self.reverb > 0.0
            || self.de_ess_db > 0.0
    }

    pub fn valid(self) -> bool {
        (0.0..=1.0).contains(&self.room)
            && (0.0..=9.0).contains(&self.de_ess_db)
            && (0.0..=1.0).contains(&self.reverb)
            && (-60.0..=0.0).contains(&self.threshold)
            && (1.0..=20.0).contains(&self.ratio)
            && (1.0..=100.0).contains(&self.attack_ms)
            && (20.0..=500.0).contains(&self.release_ms)
            && (0.2..=5.0).contains(&self.decay)
            && (0.0..=100.0).contains(&self.pre_delay_ms)
            && self.eq.iter().all(|band| {
                (20.0..=20_000.0).contains(&band.hz)
                    && (-18.0..=18.0).contains(&band.db)
                    && (0.2..=12.0).contains(&band.q)
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Unison {
    pub members: u8,
    pub spacing: f32,
    pub pitch_cents: f32,
    pub timing_ms: f32,
    pub gender: f32,
    pub depth: f32,
    pub seed: u32,
    pub positions: [[f32; 2]; 10],
}

impl Default for Unison {
    fn default() -> Self {
        Self {
            members: 1,
            spacing: 0.8,
            pitch_cents: 10.0,
            timing_ms: 22.0,
            gender: 0.15,
            depth: 0.35,
            seed: 1,
            positions: Self::arc_positions(1),
        }
    }
}

impl Unison {
    pub fn set_members(&mut self, members: u8) {
        if self.members == members || !(1..=10).contains(&members) {
            return;
        }
        if self.positions == Self::arc_positions(self.members) {
            self.positions = Self::arc_positions(members);
        }
        self.members = members;
    }

    pub fn arrange_arc(&mut self) {
        self.positions = Self::arc_positions(self.members);
    }

    fn arc_positions(members: u8) -> [[f32; 2]; 10] {
        let active = usize::from(members);
        std::array::from_fn(|index| {
            // Keep spare seats spread out when a manually edited group grows.
            let count = if index < active { active } else { 10 };
            if count == 1 {
                return [0.0, 0.0];
            }

            // The lead gets the innermost seat. Odd groups have a center seat;
            // even groups place their innermost pair equally far from center.
            let (distance, right) = if count.is_multiple_of(2) {
                (2 * (index / 2) + 1, !index.is_multiple_of(2))
            } else {
                (2 * index.div_ceil(2), index.is_multiple_of(2))
            };
            let normalized = distance as f32 / (count - 1) as f32;
            let half_width = (0.45 + 0.12 * (count - 2) as f32).min(0.92);
            let pan = normalized * half_width * if right { 1.0 } else { -1.0 };
            let depth = 0.16 + 0.43 * normalized * normalized;
            [pan, depth]
        })
    }

    pub fn valid(self) -> bool {
        (1..=10).contains(&self.members)
            && (0.0..=1.0).contains(&self.spacing)
            && (0.0..=50.0).contains(&self.pitch_cents)
            && (0.0..=80.0).contains(&self.timing_ms)
            && (0.0..=1.0).contains(&self.gender)
            && (0.0..=1.0).contains(&self.depth)
            && self
                .positions
                .iter()
                .all(|&[x, y]| (-1.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y))
    }

    pub fn random(self, member: usize, stream: u32) -> f32 {
        (member_seed(self.seed ^ stream, member) >> 8) as f32 / 16_777_216.0
    }

    pub fn placement(self, member: usize) -> (f32, f32, f32) {
        let [x, y] = self.positions[member];
        let depth = y * self.depth;
        let delay = if member == 0 {
            0.0
        } else {
            self.timing_ms * self.random(member, 2) / 1000.0 + depth * 0.024
        };
        // Preserve the existing gain law where possible, but cap the
        // coherent sum on either channel. Identical singers can otherwise
        // add constructively even with an equal-power pan law.
        let mut sum = [0.0_f32; 2];
        for &[seat_x, seat_y] in &self.positions[..usize::from(self.members.clamp(1, 10))] {
            let pan = seat_x * self.spacing;
            let weight = 1.0 / (1.0 + seat_y * self.depth * 0.7);
            sum[0] += (1.0 - pan).sqrt() * weight;
            sum[1] += (1.0 + pan).sqrt() * weight;
        }
        let scale = f32::from(self.members.max(1)).powf(0.75)
            .max(sum[0]).max(sum[1]);
        let gain = 1.0 / (scale * (1.0 + depth * 0.7));
        (x * self.spacing, delay, gain)
    }
}

pub fn member_seed(seed: u32, member: usize) -> u32 {
    let mut value = seed.wrapping_add((member as u32 + 1).wrapping_mul(0x9e37_79b9));
    value = (value ^ (value >> 16)).wrapping_mul(0x85eb_ca6b);
    value = (value ^ (value >> 13)).wrapping_mul(0xc2b2_ae35);
    value ^ (value >> 16)
}

#[cfg(test)]
mod unison_tests {
    use super::*;

    #[test]
    fn coherent_ensemble_does_not_amplify_either_channel() {
        for count in 2..=10 {
            for spacing in [0.0, 0.5, 1.0] {
                for depth in [0.0, 0.35, 1.0] {
                    let mut settings = Unison { spacing, depth, ..Unison::default() };
                    settings.set_members(count);
                    // Test both a symmetric arc and extreme asymmetric seats.
                    for custom in [false, true] {
                        if custom {
                            settings.positions = [[1.0, 0.0]; 10];
                        }
                        let mut sum = [0.0_f32; 2];
                        for i in 0..usize::from(count) {
                            let (pan, _, gain) = settings.placement(i);
                            sum[0] += gain * (1.0 - pan).sqrt();
                            sum[1] += gain * (1.0 + pan).sqrt();
                        }
                        assert!(sum.iter().all(|s| *s <= 1.00001), "{sum:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn zero_spread_centered_members_sum_to_unity() {
        for count in 2..=10 {
            let mut settings = Unison { spacing: 0.0, depth: 0.0, ..Unison::default() };
            settings.set_members(count);
            let sum: f32 = (0..usize::from(count)).map(|i| settings.placement(i).2).sum();
            assert!((sum - 1.0).abs() < 1e-6);
        }
    }
}

#[cfg(test)]
mod dry_effect_tests {
    use super::*;

    #[test]
    fn absent_effect_settings_are_dry_but_explicit_deessing_is_preserved() {
        assert!(!VocalEffects::default().active());
        let missing: VocalEffects = serde_json::from_str("{}").unwrap();
        assert!(!missing.active());
        let saved: VocalEffects = serde_json::from_str(r#"{"deEssDb":3.0}"#).unwrap();
        assert_eq!(saved.de_ess_db, 3.0);
        assert!(saved.active());
    }
}
