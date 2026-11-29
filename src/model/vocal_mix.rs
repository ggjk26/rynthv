use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VocalEffects {
    pub room: f32,
    pub eq_enabled: bool,
    pub eq: [EqBand; 4],
    pub compressor: bool,
    pub threshold: f32,
    pub ratio: f32,
    pub reverb: f32,
    pub decay: f32,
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
            reverb: 0.0,
            decay: 1.2,
        }
    }
}

impl VocalEffects {
    pub fn active(self) -> bool {
        self.eq_enabled || self.compressor || self.room > 0.0 || self.reverb > 0.0
    }

    pub fn valid(self) -> bool {
        (0.0..=1.0).contains(&self.room)
            && (0.0..=1.0).contains(&self.reverb)
            && (-60.0..=0.0).contains(&self.threshold)
            && (1.0..=20.0).contains(&self.ratio)
            && (0.2..=5.0).contains(&self.decay)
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
            positions: [
                [0.0, 0.0],
                [-0.55, 0.15],
                [0.55, 0.15],
                [-0.28, 0.45],
                [0.28, 0.45],
                [-0.85, 0.45],
                [0.85, 0.45],
                [0.0, 0.65],
                [-0.68, 0.8],
                [0.68, 0.8],
            ],
        }
    }
}

impl Unison {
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
        let gain = f32::from(self.members).powf(-0.75) / (1.0 + depth * 0.7);
        (x * self.spacing, delay, gain)
    }
}

pub fn member_seed(seed: u32, member: usize) -> u32 {
    let mut value = seed.wrapping_add((member as u32 + 1).wrapping_mul(0x9e37_79b9));
    value = (value ^ (value >> 16)).wrapping_mul(0x85eb_ca6b);
    value = (value ^ (value >> 13)).wrapping_mul(0xc2b2_ae35);
    value ^ (value >> 16)
}
