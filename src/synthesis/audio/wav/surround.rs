use std::f32::consts::TAU;

pub(super) struct Surround {
    delayed: Box<[[f32; 2]]>,
    cursor: usize,
    offsets: [usize; 4],
    lfe: [f32; 2],
    lfe_step: f32,
    virtual_ears: VirtualEars,
}

impl Surround {
    pub(super) fn new(rate: u32) -> Self {
        let offsets = [17, 23, 9, 13].map(|ms| (rate as usize * ms).div_ceil(1000));
        Self {
            delayed: vec![[0.0; 2]; offsets[1]].into(),
            cursor: 0,
            offsets,
            lfe: [0.0; 2],
            lfe_step: filter_step(rate, 120.0),
            virtual_ears: VirtualEars::new(rate),
        }
    }

    pub(super) fn frame(
        &mut self,
        [left, right]: [f32; 2],
        sides: bool,
        virtualized: bool,
    ) -> [f32; 8] {
        let mid = 0.5 * left + 0.5 * right;
        let side = 0.5 * left - 0.5 * right;
        let pair = |offset, mid_gain, side_gain| {
            let index = (self.cursor + self.delayed.len() - offset) % self.delayed.len();
            let [mid, side] = self.delayed[index];
            mid_gain * mid + side_gain * side
        };
        let [bl, br, sl, sr] = [
            pair(self.offsets[0], 0.21, 0.45),
            pair(self.offsets[1], 0.21, -0.45),
            pair(self.offsets[2], 0.14, 0.34),
            pair(self.offsets[3], 0.14, -0.34),
        ];
        self.delayed[self.cursor] = [mid, side];
        self.cursor = (self.cursor + 1) % self.delayed.len();
        self.lfe[0] += self.lfe_step * (mid - self.lfe[0]);
        self.lfe[1] += self.lfe_step * (self.lfe[0] - self.lfe[1]);

        let fl = 0.82 * left - 0.14 * mid;
        let fr = 0.82 * right - 0.14 * mid;
        let center = std::f32::consts::FRAC_1_SQRT_2 * mid;
        let lfe = 0.32 * self.lfe[1];
        // WAVEFORMATEXTENSIBLE speaker-mask order.
        let mut frame = [fl, fr, center, lfe, bl, br, sl, sr];
        if virtualized {
            let ambience = self
                .virtual_ears
                .fold([bl, br], if sides { [sl, sr] } else { [0.0; 2] });
            let common = 0.32 * center + 0.08 * lfe;
            frame[0] = 0.86 * fl + common + ambience[0];
            frame[1] = 0.86 * fr + common + ambience[1];
        }
        frame
    }
}

struct VirtualEars {
    rear: [f32; 2],
    far: Box<[[f32; 2]]>,
    cursor: usize,
    rear_step: f32,
    far_step: f32,
}

impl VirtualEars {
    fn new(rate: u32) -> Self {
        // Short interaural delay and stronger attenuation at the far ear.
        Self {
            rear: [0.0; 2],
            far: vec![[0.0; 2]; (rate as f32 * 0.000_65).round() as usize].into(),
            cursor: 0,
            rear_step: filter_step(rate, 3300.0),
            far_step: filter_step(rate, 1500.0),
        }
    }

    fn fold(&mut self, back: [f32; 2], side: [f32; 2]) -> [f32; 2] {
        let far = self.far[self.cursor];
        let previous = self.far[(self.cursor + self.far.len() - 1) % self.far.len()];
        let near = std::array::from_fn::<_, 2, _>(|ch| {
            self.rear[ch] += self.rear_step * (back[ch] - self.rear[ch]);
            let near = 0.30 * self.rear[ch] + 0.26 * side[ch];
            self.far[self.cursor][ch] = previous[ch] + self.far_step * (near - previous[ch]);
            near
        });
        self.cursor = (self.cursor + 1) % self.far.len();
        [near[0] + 0.48 * far[1], near[1] + 0.48 * far[0]]
    }
}

fn filter_step(rate: u32, cutoff: f32) -> f32 {
    1.0 - (-TAU * cutoff / rate as f32).exp()
}
