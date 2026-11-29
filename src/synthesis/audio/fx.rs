mod filter;
mod space;
mod unison;

use crate::model::{Unison, VocalEffects};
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
    eq: [Biquad; 4],
    space: Space,
    envelope: f32,
    reduction: f32,
    peak: f32,
}

impl VocalChain {
    pub(crate) fn new(settings: VocalEffects, unison: Unison) -> Self {
        let mut space = Space::new();
        space.set_decay(settings.decay);
        Self {
            settings,
            space,
            choir: Choir::new(unison),
            eq: std::array::from_fn(|i| Biquad::new(settings.eq[i], i == 0)),
            envelope: 0.0,
            reduction: 0.0,
            peak: 0.0,
        }
    }

    pub(crate) fn set(&mut self, effects: VocalEffects, unison: Unison) {
        self.choir.set(unison);
        if effects == self.settings {
            return;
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
        if (effects.reverb == 0.0) != (self.settings.reverb == 0.0) {
            self.space.clear_reverb();
        }
        if effects.decay != self.settings.decay {
            self.space.set_decay(effects.decay);
        }
        if !effects.compressor {
            self.envelope = 0.0;
        }
        self.settings = effects;
    }

    pub(crate) fn seek(&mut self, frame: usize) {
        self.choir.seek(frame);
        for band in &mut self.eq {
            band.clear();
        }
        self.space.clear();
        (self.envelope, self.reduction, self.peak) = (0.0, 0.0, 0.0);
    }

    pub(crate) fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        let settings = self.settings;
        let mut frame = self.choir.process(input);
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
                0.002_081_16
            } else {
                0.000_208_312
            };
            self.envelope += smooth * (peak - self.envelope);
            let over = 20.0 * self.envelope.max(1e-8).log10() - settings.threshold;
            let knee = if over <= -3.0 {
                0.0
            } else if over >= 3.0 {
                over
            } else {
                (over + 3.0).powi(2) / 12.0
            };
            self.reduction = knee * (1.0 - 1.0 / settings.ratio);
            let gain = 10.0_f32.powf(-self.reduction / 20.0);
            frame = frame.map(|sample| sample * gain);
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

pub(crate) fn tail(effects: VocalEffects, voices: Unison) -> usize {
    let fx = if effects.reverb > 0.0 {
        (effects.decay * 48_000.0).ceil() as usize
    } else if effects.eq_enabled || effects.room > 0.0 {
        9_600
    } else {
        0
    };
    fx + unison::tail(voices)
}

pub fn eq_response(effects: VocalEffects, hz: f32) -> f32 {
    effects
        .eq
        .into_iter()
        .enumerate()
        .map(|(i, band)| Biquad::new(band, i == 0).magnitude(hz))
        .sum()
}
