use std::array;

pub(super) struct Delay {
    frames: Box<[f32]>,
    next: usize,
}

impl Delay {
    fn new(length: usize) -> Self {
        Self {
            frames: vec![0.0; length].into(),
            next: 0,
        }
    }
    fn oldest(&self) -> f32 {
        self.frames[self.next]
    }
    fn tap(&self, offset: usize) -> f32 {
        self.frames[(self.next + self.frames.len() - offset) % self.frames.len()]
    }
    fn push(&mut self, sample: f32) {
        self.frames[self.next] = if sample.abs() < 1e-20 { 0.0 } else { sample };
        self.next += 1;
        if self.next == self.frames.len() {
            self.next = 0;
        }
    }
    fn clear(&mut self) {
        self.frames.fill(0.0);
        self.next = 0;
    }
}

const FDN_LENGTHS: [usize; 4] = [1429, 1789, 2203, 2711];
const PRE_DELAY_FRAMES: usize = 4800;

pub(super) struct Space {
    room: [Delay; 2],
    fdn: [Delay; 4],
    feedback: [f32; 4],
    damped: [f32; 4],
    pre_delay: [Delay; 2],
    pre_delay_frames: f32,
    pre_delay_target: f32,
}

impl Space {
    pub(super) fn new(decay: f32, pre_delay_ms: f32) -> Self {
        let frames = pre_delay_ms * 48.0;
        let mut space = Self {
            room: array::from_fn(|_| Delay::new(1681)),
            fdn: FDN_LENGTHS.map(Delay::new),
            feedback: [0.0; 4],
            damped: [0.0; 4],
            pre_delay: array::from_fn(|_| Delay::new(PRE_DELAY_FRAMES + 2)),
            pre_delay_frames: frames,
            pre_delay_target: frames,
        };
        space.set_decay(decay);
        space
    }

    pub(super) fn set_decay(&mut self, seconds: f32) {
        self.feedback = FDN_LENGTHS.map(|n| 10.0_f32.powf(-3.0 * n as f32 / (48_000.0 * seconds)));
    }

    pub(super) fn set_pre_delay(&mut self, milliseconds: f32) {
        self.pre_delay_target = milliseconds * 48.0;
    }

    pub(super) fn room(&mut self, input: [f32; 2], amount: f32) -> [f32; 2] {
        let [left, right] = &mut self.room;
        let reflection = [
            0.32 * left.tap(317) + 0.22 * right.tap(593) - 0.11 * left.tap(1199),
            0.32 * right.tap(413) + 0.22 * left.tap(701) - 0.11 * right.tap(1680),
        ];
        left.push(input[0]);
        right.push(input[1]);
        array::from_fn(|i| input[i] + amount * reflection[i])
    }

    pub(super) fn reverb(&mut self, input: [f32; 2], mix: f32) -> [f32; 2] {
        // Slew the read head during live tweaks without delaying the dry vocal.
        let difference = self.pre_delay_target - self.pre_delay_frames;
        if difference.abs() < 0.01 {
            self.pre_delay_frames = self.pre_delay_target;
        } else {
            self.pre_delay_frames += difference.clamp(-0.25, 0.25);
        }
        let offset = self.pre_delay_frames as usize;
        let fraction = self.pre_delay_frames.fract();
        let wet_input = array::from_fn::<_, 2, _>(|ch| {
            let delay = &mut self.pre_delay[ch];
            let first = if offset == 0 {
                input[ch]
            } else {
                delay.tap(offset)
            };
            let delayed = first + (delay.tap(offset + 1) - first) * fraction;
            delay.push(input[ch]);
            delayed
        });
        let [a, b, c, d] = self.fdn.each_ref().map(Delay::oldest);
        let transform = [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d];
        for (i, delay) in self.fdn.iter_mut().enumerate() {
            self.damped[i] = 0.35 * transform[i] * self.feedback[i] + 0.3 * self.damped[i];
            delay.push(0.35 * wet_input[i % 2] + self.damped[i]);
        }
        [
            input[0] * (1.0 - 0.35 * mix) + mix * (a + b - c - d) * 0.48,
            input[1] * (1.0 - 0.35 * mix) + mix * (a - b - c + d) * 0.48,
        ]
    }

    pub(super) fn clear_room(&mut self) {
        for line in &mut self.room {
            line.clear();
        }
    }

    pub(super) fn clear_reverb(&mut self) {
        for line in &mut self.fdn {
            line.clear();
        }
        for line in &mut self.pre_delay {
            line.clear();
        }
        self.pre_delay_frames = self.pre_delay_target;
        self.damped = [0.0; 4];
    }

    pub(super) fn clear(&mut self) {
        self.clear_room();
        self.clear_reverb();
    }
}
