use std::array;

pub(super) struct Delay {
    frames: Box<[f32]>,
    next: usize,
}

impl Delay {
    pub(super) fn new(length: usize) -> Self {
        Self {
            frames: vec![0.0; length].into(),
            next: 0,
        }
    }
    pub(super) fn tap(&self, offset: usize) -> f32 {
        let index = if offset <= self.next {
            self.next - offset
        } else {
            self.next + (self.frames.len() - offset)
        };
        self.frames[index]
    }
    pub(super) fn push(&mut self, sample: f32) {
        self.frames[self.next] = if sample.abs() < 1e-20 { 0.0 } else { sample };
        self.next += 1;
        if self.next == self.frames.len() {
            self.next = 0;
        }
    }
    pub(super) fn clear(&mut self) {
        self.frames.fill(0.0);
        self.next = 0;
    }
}

pub(super) const ROOM_TAIL_FRAMES: usize = 1680;

pub(super) struct Room([Delay; 2]);

impl Room {
    pub(super) fn new() -> Self {
        Self(array::from_fn(|_| Delay::new(ROOM_TAIL_FRAMES)))
    }

    pub(super) fn process(&mut self, input: [f32; 2], amount: f32) -> [f32; 2] {
        let [left, right] = &mut self.0;
        let reflection = [
            0.32 * left.tap(317) + 0.22 * right.tap(593) - 0.11 * left.tap(1199),
            0.32 * right.tap(413) + 0.22 * left.tap(701) - 0.11 * right.tap(ROOM_TAIL_FRAMES),
        ];
        left.push(input[0]);
        right.push(input[1]);
        array::from_fn(|i| input[i] + amount * reflection[i])
    }

    pub(super) fn clear(&mut self) {
        for line in &mut self.0 {
            line.clear();
        }
    }
}
