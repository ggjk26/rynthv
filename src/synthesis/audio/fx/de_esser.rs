use super::filter::Biquad;

pub(super) struct DeEsser {
    band: Biquad,
    wide_power: f32,
    band_power: f32,
    reduction: f32,
    max_reduction: f32,
}

impl DeEsser {
    pub(super) fn new(db: f32) -> Self {
        let mut state = Self {
            band: Biquad::bandpass(6200.0, 0.9),
            wide_power: 0.0,
            band_power: 0.0,
            reduction: 0.0,
            max_reduction: 0.0,
        };
        state.set(db);
        state
    }

    pub(super) fn set(&mut self, db: f32) {
        self.max_reduction = 1.0 - 10.0_f32.powf(-db / 20.0);
        if db == 0.0 {
            self.clear();
        }
    }

    pub(super) fn clear(&mut self) {
        self.band.clear();
        self.wide_power = 0.0;
        self.band_power = 0.0;
        self.reduction = 0.0;
    }

    pub(super) fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        let power = |[left, right]: [f32; 2]| left.abs().max(right.abs()).min(64.0).powi(2);
        let wide = power(input);
        if wide < 1e-12 && self.wide_power < 1e-12 {
            self.clear();
            return input;
        }
        let band = self.band.process(input);
        // Compare time-averaged band power to the whole signal. Stereo
        // linking preserves the pan of both consonants and vowels.
        self.wide_power += 0.012 * (wide - self.wide_power);
        self.band_power += 0.012 * (power(band) - self.band_power);
        let relative = ((self.band_power / self.wide_power.max(1e-8) - 0.14) * 2.5).clamp(0.0, 1.0);
        let level = self.band_power / (self.band_power + 0.000_05);
        let target = relative * level * self.max_reduction;
        let step = if target > self.reduction {
            0.02
        } else {
            0.0007
        };
        self.reduction += step * (target - self.reduction);
        std::array::from_fn(|i| input[i] - self.reduction * band[i])
    }
}
