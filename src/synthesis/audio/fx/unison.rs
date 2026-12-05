use crate::model::Unison;

const CAPACITY: usize = 8192;
const WINDOW: f32 = 1536.0;
// 20 ms at the native 48 kHz mixer rate. Crossfade delay taps rather than
// sweeping them, which would introduce an unintended pitch bend.
const FADE_FRAMES: usize = 960;

#[derive(Clone, Copy, Default)]
struct Member {
    delay: f32,
    slope: f32,
    phase: f32,
    pan: [f32; 2],
    color: f32,
}

#[derive(Clone, Copy)]
struct Mix {
    settings: Unison,
    members: [Member; 10],
}

impl Mix {
    fn new(settings: Unison) -> Self {
        let members = std::array::from_fn(|i| {
            let (pan, delay, gain) = settings.placement(i);
            let cents = settings.pitch_cents * (settings.random(i, 1) * 2.0 - 1.0);
            Member {
                delay: delay * 48_000.0,
                slope: if i == 0 {
                    0.0
                } else {
                    1.0 - 2.0_f32.powf(cents / 1200.0)
                },
                phase: settings.random(i, 3),
                pan: [(1.0 - pan).sqrt() * gain, (1.0 + pan).sqrt() * gain],
                color: if i == 0 {
                    0.0
                } else {
                    (settings.random(i, 4) * 2.0 - 1.0) * settings.gender * 0.25
                },
            }
        });
        Self { settings, members }
    }
}

pub(super) struct Choir {
    requested: Unison,
    current: Mix,
    previous: Option<Mix>,
    fade: usize,
    history: Box<[[f32; 2]]>,
    cursor: usize,
    frame: usize,
}

impl Choir {
    pub(super) fn new(settings: Unison) -> Self {
        let settings = if settings.valid() { settings } else { Unison::default() };
        Self {
            requested: settings,
            current: Mix::new(settings),
            previous: None,
            fade: 0,
            history: vec![[0.0; 2]; CAPACITY].into(),
            cursor: 0,
            frame: 0,
        }
    }

    pub(super) fn set(&mut self, settings: Unison) {
        if !settings.valid() || self.requested == settings {
            return;
        }
        self.requested = settings;
        // Coalesce slider updates while a fade is in progress. Restarting
        // each fade from the old endpoint creates a discontinuity.
        if self.previous.is_none() {
            self.start_fade();
        }
    }

    fn start_fade(&mut self) {
        if self.current.settings != self.requested {
            self.previous = Some(self.current);
            self.current = Mix::new(self.requested);
            self.fade = 0;
        }
    }

    pub(super) fn seek(&mut self, frame: usize) {
        self.history.fill([0.0; 2]);
        self.cursor = 0;
        self.frame = frame;
        // A new playback position has no prior continuous audio to fade from.
        self.current = Mix::new(self.requested);
        self.previous = None;
        self.fade = 0;
    }

    pub(super) fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        self.history[self.cursor] = input;
        let mut output = self.render(&self.current, input);
        if let Some(previous) = self.previous {
            let old = self.render(&previous, input);
            self.fade += 1;
            let t = self.fade as f32 / FADE_FRAMES as f32;
            for i in 0..2 {
                output[i] = old[i] + (output[i] - old[i]) * t;
            }
            if self.fade == FADE_FRAMES {
                self.previous = None;
                self.start_fade();
            }
        }
        self.cursor = (self.cursor + 1) & (CAPACITY - 1);
        self.frame = self.frame.wrapping_add(1);
        output
    }

    fn render(&self, mix: &Mix, input: [f32; 2]) -> [f32; 2] {
        if mix.settings.members == 1 {
            return input;
        }
        let mut output = [0.0; 2];
        for member in &mix.members[..usize::from(mix.settings.members)] {
            let (a, b, weight) = if member.slope.abs() < 1e-6 {
                (member.delay, member.delay, 1.0)
            } else {
                let phase = (self.frame as f64 * f64::from(member.slope) / f64::from(WINDOW)
                    + f64::from(member.phase))
                .rem_euclid(1.0) as f32;
                let weight = 0.5 - 0.5 * (std::f32::consts::TAU * phase).cos();
                (member.delay + phase * WINDOW,
                 member.delay + (phase + 0.5).fract() * WINDOW,
                 weight)
            };
            let signal = self.blend_taps(a, b, weight);
            // Filter the pitch-shifted signal itself. Subtracting a fixed,
            // unshifted tap here leaks the original voice into every singer.
            let signal = if member.color == 0.0 {
                signal
            } else {
                let past = self.blend_taps(a + 12.0, b + 12.0, weight);
                std::array::from_fn(|i| signal[i] + member.color * (signal[i] - past[i]))
            };
            for i in 0..2 {
                output[i] += signal[i] * member.pan[i];
            }
        }
        output
    }

    fn blend_taps(&self, a: f32, b: f32, weight: f32) -> [f32; 2] {
        let a = self.tap(a);
        if weight == 1.0 {
            return a;
        }
        let b = self.tap(b);
        std::array::from_fn(|i| a[i] * weight + b[i] * (1.0 - weight))
    }

    fn tap(&self, delay: f32) -> [f32; 2] {
        let whole = delay as usize;
        let index = self.cursor.wrapping_sub(whole) & (CAPACITY - 1);
        let [a, b] = [
            self.history[index],
            self.history[index.wrapping_sub(1) & (CAPACITY - 1)],
        ];
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) * delay.fract())
    }
}

pub(super) fn tail(settings: Unison) -> usize {
    if settings.members < 2 {
        0
    } else {
        (settings.timing_ms * 48.0 + 1152.0 * settings.depth + WINDOW + 12.0).ceil() as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_singer_is_bit_exact_and_invalid_counts_are_ignored() {
        let mut choir = Choir::new(Unison::default());
        let input = [0.123, -0.456];
        assert_eq!(choir.process(input), input);
        choir.set(Unison { members: 255, ..Unison::default() });
        assert_eq!(choir.process(input), input);
    }

    #[test]
    fn slider_updates_are_coalesced_and_fade_to_latest_settings() {
        let mut choir = Choir::new(Unison::default());
        let mut settings = Unison::default();
        settings.set_members(4);
        choir.set(settings);
        let first = choir.process([0.5; 2]);
        assert!((first[0] - 0.5).abs() < 0.005);
        settings.set_members(8);
        choir.set(settings);
        for _ in 0..(FADE_FRAMES * 2) {
            assert!(choir.process([0.5; 2]).iter().all(|s| s.is_finite()));
        }
        assert!(choir.previous.is_none());
        assert_eq!(choir.current.settings, settings);
    }

    #[test]
    fn seek_clears_delay_and_commits_latest_settings() {
        let mut settings = Unison::default();
        settings.set_members(10);
        let mut choir = Choir::new(settings);
        for _ in 0..CAPACITY {
            choir.process([1.0; 2]);
        }
        settings.seed = 321;
        choir.set(settings);
        choir.seek(12_345);
        assert_eq!(choir.current.settings, settings);
        assert!(choir.previous.is_none());
        for _ in 0..CAPACITY {
            assert_eq!(choir.process([0.0; 2]), [0.0; 2]);
        }
    }

    #[test]
    fn maximum_delay_fits_history_and_export_tail_covers_impulse() {
        let mut settings = Unison {
            timing_ms: 80.0, depth: 1.0, pitch_cents: 50.0, gender: 1.0,
            ..Unison::default()
        };
        settings.set_members(10);
        let tail = tail(settings);
        assert!(tail + 1 < CAPACITY);
        let mut choir = Choir::new(settings);
        choir.process([1.0; 2]);
        for _ in 0..tail {
            assert!(choir.process([0.0; 2]).iter().all(|s| s.is_finite()));
        }
        for _ in tail..CAPACITY {
            assert_eq!(choir.process([0.0; 2]), [0.0; 2]);
        }
    }
}
