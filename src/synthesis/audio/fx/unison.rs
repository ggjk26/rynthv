use crate::model::Unison;

const CAPACITY: usize = 8192;
const WINDOW: f32 = 1536.0;

#[derive(Clone, Copy, Default)]
struct Member {
    delay: f32,
    slope: f32,
    phase: f32,
    pan: [f32; 2],
    color: f32,
}

pub(super) struct Choir {
    settings: Unison,
    members: [Member; 10],
    history: Box<[[f32; 2]]>,
    cursor: usize,
    frame: usize,
}

impl Choir {
    pub(super) fn new(settings: Unison) -> Self {
        let mut choir = Self {
            settings: Unison::default(),
            members: [Member::default(); 10],
            history: vec![[0.0; 2]; CAPACITY].into(),
            cursor: 0,
            frame: 0,
        };
        choir.set(settings);
        choir
    }

    pub(super) fn set(&mut self, settings: Unison) {
        if self.settings == settings {
            return;
        }
        self.settings = settings;
        for (i, member) in self.members.iter_mut().enumerate() {
            let (pan, delay, gain) = settings.placement(i);
            let cents = settings.pitch_cents * (settings.random(i, 1) * 2.0 - 1.0);
            *member = Member {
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
            };
        }
    }

    pub(super) fn seek(&mut self, frame: usize) {
        self.history.fill([0.0; 2]);
        self.cursor = 0;
        self.frame = frame;
    }

    pub(super) fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        self.history[self.cursor] = input;
        let mut output = input;
        if self.settings.members > 1 {
            output = [0.0; 2];
            for member in &self.members[..usize::from(self.settings.members)] {
                let signal = if member.slope.abs() < 1e-6 {
                    self.tap(member.delay)
                } else {
                    let phase = (self.frame as f64 * f64::from(member.slope) / f64::from(WINDOW)
                        + f64::from(member.phase))
                    .rem_euclid(1.0) as f32;
                    let weight = 0.5 - 0.5 * (std::f32::consts::TAU * phase).cos();
                    let a = self.tap(member.delay + phase * WINDOW);
                    let b = self.tap(member.delay + (phase + 0.5).fract() * WINDOW);
                    [
                        a[0] * weight + b[0] * (1.0 - weight),
                        a[1] * weight + b[1] * (1.0 - weight),
                    ]
                };
                let past = self.tap(member.delay + 12.0);
                for i in 0..2 {
                    output[i] += (signal[i] + member.color * (signal[i] - past[i])) * member.pan[i];
                }
            }
        }
        self.cursor = (self.cursor + 1) & (CAPACITY - 1);
        self.frame += 1;
        output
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
