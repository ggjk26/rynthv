mod profile;

use super::{filter::Biquad, space::Delay};
use crate::model::{ReverbCharacter, VocalEffects};
use profile::{FRAMES_PER_MS, MAX_FDN_DELAY, MAX_REFLECTION_MS, Profile};
use std::array;

const HISTORY_FRAMES: usize = (100 + MAX_REFLECTION_MS) * FRAMES_PER_MS + 1;

pub(super) struct Reverb {
    character: ReverbCharacter,
    profile: Profile,
    history: [Delay; 2],
    fdn: [Delay; 4],
    feedback: [f32; 4],
    damped: [f32; 4],
    pre_delay_frames: f32,
    pre_delay_target: f32,
    gramophone_filter: Biquad,
}

impl Reverb {
    pub(super) fn new(settings: VocalEffects) -> Self {
        let mut reverb = Self {
            character: settings.reverb_character,
            profile: Profile::for_character(settings.reverb_character),
            history: array::from_fn(|_| Delay::new(HISTORY_FRAMES)),
            fdn: array::from_fn(|_| Delay::new(MAX_FDN_DELAY)),
            feedback: [0.0; 4],
            damped: [0.0; 4],
            pre_delay_frames: delay_frames(settings.pre_delay_ms),
            pre_delay_target: delay_frames(settings.pre_delay_ms),
            gramophone_filter: Biquad::bandpass(1450.0, 0.58),
        };
        reverb.set_decay(settings.decay);
        reverb
    }

    pub(super) fn set(&mut self, previous: VocalEffects, next: VocalEffects) {
        self.pre_delay_target = delay_frames(next.pre_delay_ms);
        let character_changed = self.character != next.reverb_character;
        if character_changed {
            self.character = next.reverb_character;
            self.profile = Profile::for_character(self.character);
        }
        if character_changed || previous.decay != next.decay {
            self.set_decay(next.decay);
        }
        if character_changed || (previous.reverb == 0.0) != (next.reverb == 0.0) {
            self.clear();
        }
    }

    fn set_decay(&mut self, seconds: f32) {
        let gain = 0.5 * (1.0 - self.profile.damping);
        self.feedback = self
            .profile
            .delays
            .map(|frames| gain * 10.0_f32.powf(-3.0 * frames as f32 / (48_000.0 * seconds)));
    }

    pub(super) fn process(&mut self, input: [f32; 2], mix: f32) -> [f32; 2] {
        let (dry, send) = if self.character == ReverbCharacter::Gramophone {
            let mono = (input[0] + input[1]) * 0.5;
            let colored = self.gramophone_filter.process([mono; 2]);
            (
                array::from_fn(|ch| input[ch] + mix * (colored[ch] - input[ch])),
                colored,
            )
        } else {
            (input, input)
        };

        // Slew the read head during live tweaks without delaying the direct sound.
        let difference = self.pre_delay_target - self.pre_delay_frames;
        self.pre_delay_frames += difference.clamp(-0.25, 0.25);
        let base = self.pre_delay_frames as usize;
        let fraction = self.pre_delay_frames.fract();
        let mut early = [0.0; 2];
        let wet_input: [f32; 2] = array::from_fn(|ch| {
            let history = &mut self.history[ch];
            let read = |offset| {
                let first = if offset == 0 {
                    send[ch]
                } else {
                    history.tap(offset)
                };
                if fraction == 0.0 {
                    first
                } else {
                    first + fraction * (history.tap(offset + 1) - first)
                }
            };
            let delayed = read(base);
            early[ch] = self
                .profile
                .reflections
                .iter()
                .map(|tap| tap.gain * read(base + tap.offsets[ch]))
                .sum();
            history.push(send[ch]);
            delayed
        });

        let [a, b, c, d] = array::from_fn(|i| self.fdn[i].tap(self.profile.delays[i]));
        let transformed = [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d];
        for (i, delay) in self.fdn.iter_mut().enumerate() {
            let feedback =
                self.feedback[i] * transformed[i] + self.profile.damping * self.damped[i];
            self.damped[i] = if feedback.abs() < 1e-20 {
                0.0
            } else {
                feedback
            };
            delay.push(0.35 * wet_input[i % 2] + self.damped[i]);
        }
        let late_gain = 0.48 * self.profile.late_gain;
        let left = early[0] + late_gain * (a + b - c - d);
        let right = early[1] + late_gain * (a - b - c + d);
        let mid = (left + right) * 0.5;
        let side = (left - right) * (0.5 * self.profile.width);
        [
            dry[0] * (1.0 - 0.35 * mix) + mix * (mid + side),
            dry[1] * (1.0 - 0.35 * mix) + mix * (mid - side),
        ]
    }

    pub(super) fn clear(&mut self) {
        for line in self.fdn.iter_mut().chain(&mut self.history) {
            line.clear();
        }
        self.pre_delay_frames = self.pre_delay_target;
        self.damped = [0.0; 4];
        self.gramophone_filter.clear();
    }
}

fn delay_frames(milliseconds: f32) -> f32 {
    milliseconds * FRAMES_PER_MS as f32
}

pub(super) fn tail(settings: VocalEffects) -> usize {
    let profile = Profile::for_character(settings.reverb_character);
    let early = profile
        .reflections
        .iter()
        .flat_map(|tap| tap.offsets)
        .max()
        .unwrap_or(0);
    let late =
        profile.delays.into_iter().max().unwrap_or(0) + (settings.decay * 48_000.0).ceil() as usize;
    delay_frames(settings.pre_delay_ms).ceil() as usize + early.max(late)
}
