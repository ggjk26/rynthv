mod de_esser;
mod filter;
mod space;
mod unison;

use crate::model::{Unison, VocalEffects};
use de_esser::DeEsser;
use filter::Biquad;
use space::Space;
use std::sync::{
    RwLock,
    atomic::{AtomicU64, Ordering},
};
use unison::Choir;

pub(crate) struct MixControl {
    settings: RwLock<(VocalEffects, Unison)>,
    meter: AtomicU64,
}

impl MixControl {
    pub(crate) fn new(effects: VocalEffects, unison: Unison) -> Self {
        Self {
            settings: RwLock::new((effects, unison)),
            meter: AtomicU64::new(0),
        }
    }

    pub(crate) fn set(&self, effects: VocalEffects, unison: Unison) {
        if effects.valid()
            && unison.valid()
            && let Ok(mut settings) = self.settings.write()
        {
            *settings = (effects, unison);
        }
    }

    pub(crate) fn settings(&self) -> Option<(VocalEffects, Unison)> {
        self.settings.try_read().ok().map(|value| *value)
    }

    pub(crate) fn meter(&self) -> [f32; 2] {
        let word = self.meter.load(Ordering::Relaxed);
        [
            f32::from_bits((word >> 32) as u32),
            f32::from_bits(word as u32),
        ]
    }

    pub(crate) fn publish(&self, [peak, reduction]: [f32; 2]) {
        self.meter.store(
            (u64::from(peak.to_bits()) << 32) | u64::from(reduction.to_bits()),
            Ordering::Relaxed,
        );
    }
}

pub(crate) struct VocalChain {
    settings: VocalEffects,
    choir: Choir,
    de_esser: DeEsser,
    eq: [Biquad; 4],
    space: Space,
    envelope: f32,
    compressor: Compressor,
    reduction: f32,
    peak: f32,
}

impl VocalChain {
    pub(crate) fn new(settings: VocalEffects, unison: Unison) -> Self {
        Self {
            settings,
            space: Space::new(settings.decay, settings.pre_delay_ms),
            choir: Choir::new(unison),
            de_esser: DeEsser::new(settings.de_ess_db),
            eq: std::array::from_fn(|i| Biquad::new(settings.eq[i], i == 0)),
            envelope: 0.0,
            compressor: Compressor::new(settings),
            reduction: 0.0,
            peak: 0.0,
        }
    }

    pub(crate) fn set(&mut self, effects: VocalEffects, unison: Unison) {
        self.choir.set(unison);
        if effects == self.settings {
            return;
        }
        if effects.de_ess_db != self.settings.de_ess_db {
            self.de_esser.set(effects.de_ess_db);
        }
        for (i, band) in self.eq.iter_mut().enumerate() {
            if effects.eq[i] != self.settings.eq[i] {
                band.set(effects.eq[i], i == 0);
            }
            if !effects.eq_enabled {
                band.clear();
            }
        }
        if (effects.room == 0.0) != (self.settings.room == 0.0) {
            self.space.clear_room();
        }
        self.space.set_pre_delay(effects.pre_delay_ms);
        if (effects.reverb == 0.0) != (self.settings.reverb == 0.0) {
            self.space.clear_reverb();
        }
        if effects.decay != self.settings.decay {
            self.space.set_decay(effects.decay);
        }
        if effects.compressor
            && (!self.settings.compressor
                || effects.threshold != self.settings.threshold
                || effects.ratio != self.settings.ratio
                || effects.attack_ms != self.settings.attack_ms
                || effects.release_ms != self.settings.release_ms)
        {
            self.compressor = Compressor::new(effects);
        } else if !effects.compressor {
            self.envelope = 0.0;
        }
        self.settings = effects;
    }

    pub(crate) fn seek(&mut self, frame: usize) {
        self.choir.seek(frame);
        self.de_esser.clear();
        for band in &mut self.eq {
            band.clear();
        }
        self.space.clear();
        (self.envelope, self.reduction, self.peak) = (0.0, 0.0, 0.0);
    }

    pub(crate) fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        let settings = self.settings;
        let mut frame = self.choir.process(input);
        if settings.de_ess_db > 0.0 {
            frame = self.de_esser.process(frame);
        }
        if settings.room > 0.0 {
            frame = self.space.room(frame, settings.room);
        }
        if settings.eq_enabled {
            for filter in &mut self.eq {
                frame = filter.process(frame);
            }
        }
        let peak = frame[0].abs().max(frame[1].abs());
        self.peak = peak.max(self.peak * 0.9998);
        if settings.compressor {
            let smooth = if peak > self.envelope {
                self.compressor.attack
            } else {
                self.compressor.release
            };
            self.envelope += smooth * (peak - self.envelope);
            if self.envelope > self.compressor.knee_start && settings.ratio > 1.0 {
                let over = 20.0 * self.envelope.log10() - settings.threshold;
                let knee = if over >= 3.0 {
                    over
                } else {
                    (over + 3.0).powi(2) / 12.0
                };
                self.reduction = knee * self.compressor.slope;
                let gain = 10.0_f32.powf(-self.reduction / 20.0);
                frame = frame.map(|sample| sample * gain);
            } else {
                self.reduction = 0.0;
            }
        } else {
            self.reduction = 0.0;
        }
        if settings.reverb > 0.0 {
            frame = self.space.reverb(frame, settings.reverb);
        }
        frame
    }

    pub(crate) fn meter(&self) -> [f32; 2] {
        [self.peak, self.reduction]
    }
}

struct Compressor {
    attack: f32,
    release: f32,
    knee_start: f32,
    slope: f32,
}

impl Compressor {
    fn new(settings: VocalEffects) -> Self {
        let coefficient = |ms: f32| -(-1.0 / (48.0 * ms)).exp_m1();
        Self {
            attack: coefficient(settings.attack_ms),
            release: coefficient(settings.release_ms),
            knee_start: 10.0_f32.powf((settings.threshold - 3.0) / 20.0),
            slope: 1.0 - 1.0 / settings.ratio,
        }
    }
}

pub(crate) fn tail(effects: VocalEffects, voices: Unison) -> usize {
    let fx = if effects.reverb > 0.0 {
        (effects.decay * 48_000.0 + effects.pre_delay_ms * 48.0).ceil() as usize
    } else if effects.eq_enabled || effects.room > 0.0 {
        9_600
    } else if effects.de_ess_db > 0.0 {
        96
    } else {
        0
    };
    fx + unison::tail(voices)
}

pub fn eq_response<const N: usize>(effects: VocalEffects, frequencies: [f32; N]) -> [f32; N] {
    let filters: [Biquad; 4] = std::array::from_fn(|i| Biquad::new(effects.eq[i], i == 0));
    frequencies.map(|hz| {
        let phase = Biquad::phase(hz);
        filters.iter().map(|filter| filter.magnitude(phase)).sum()
    })
}
