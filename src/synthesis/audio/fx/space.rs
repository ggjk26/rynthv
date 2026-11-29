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

pub(super) struct Space {
    room: [Delay; 2],
    fdn: [Delay; 4],
    feedback: [f32; 4],
    damped: [f32; 4],
}

impl Space {
    pub(super) fn new() -> Self {
        Self {
            room: array::from_fn(|_| Delay::new(1681)),
            fdn: FDN_LENGTHS.map(Delay::new),
            feedback: [0.0; 4],
            damped: [0.0; 4],
        }
    }

    pub(super) fn set_decay(&mut self, seconds: f32) {
        self.feedback = FDN_LENGTHS.map(|n| 10.0_f32.powf(-3.0 * n as f32 / (48_000.0 * seconds)));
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
        let [a, b, c, d] = self.fdn.each_ref().map(Delay::oldest);
        let transform = [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d];
        for (i, delay) in self.fdn.iter_mut().enumerate() {
            self.damped[i] = 0.35 * transform[i] * self.feedback[i] + 0.3 * self.damped[i];
            delay.push(0.35 * input[i % 2] + self.damped[i]);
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
        self.damped = [0.0; 4];
    }

    pub(super) fn clear(&mut self) {
        self.clear_room();
        self.clear_reverb();
    }
}
