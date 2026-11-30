use crate::model::EqBand;

const RATE: f32 = 48_000.0;

#[derive(Clone, Copy, Default)]
pub(super) struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    delay: [[f32; 2]; 2],
}

impl Biquad {
    pub(super) fn new(band: EqBand, highpass: bool) -> Self {
        let (sin, cos) = (std::f32::consts::TAU * band.hz / RATE).sin_cos();
        let alpha = sin / (2.0 * band.q);
        let (b, a0, a2) = if highpass {
            let pass = (1.0 + cos) * 0.5;
            ([pass, -2.0 * pass, pass], 1.0 + alpha, 1.0 - alpha)
        } else {
            let gain = 10.0_f32.powf(band.db / 40.0);
            (
                [1.0 + alpha * gain, -2.0 * cos, 1.0 - alpha * gain],
                1.0 + alpha / gain,
                1.0 - alpha / gain,
            )
        };
        Self::normalized(b, cos, a0, a2)
    }

    pub(super) fn bandpass(hz: f32, q: f32) -> Self {
        let (sin, cos) = (std::f32::consts::TAU * hz / RATE).sin_cos();
        let alpha = sin / (2.0 * q);
        Self::normalized([alpha, 0.0, -alpha], cos, 1.0 + alpha, 1.0 - alpha)
    }

    fn normalized(b: [f32; 3], cos: f32, a0: f32, a2: f32) -> Self {
        Self {
            b: b.map(|v| v / a0),
            a: [-2.0 * cos / a0, a2 / a0],
            delay: [[0.0; 2]; 2],
        }
    }

    pub(super) fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        std::array::from_fn(|channel| {
            let x = input[channel];
            let [z1, z2] = self.delay[channel];
            let y = self.b[0] * x + z1;
            self.delay[channel] = [
                self.b[1] * x - self.a[0] * y + z2,
                self.b[2] * x - self.a[1] * y,
            ]
            .map(|sample| if sample.abs() < 1e-20 { 0.0 } else { sample });
            y
        })
    }

    pub(super) fn phase(hz: f32) -> [(f32, f32); 2] {
        let phase = std::f32::consts::TAU * hz / RATE;
        [phase.sin_cos(), (2.0 * phase).sin_cos()]
    }

    pub(super) fn magnitude(&self, [(s1, c1), (s2, c2)]: [(f32, f32); 2]) -> f32 {
        let [b0, b1, b2] = self.b;
        let [a1, a2] = self.a;
        let numerator = (b0 + b1 * c1 + b2 * c2).hypot(b1 * s1 + b2 * s2);
        let denominator = (1.0 + a1 * c1 + a2 * c2).hypot(a1 * s1 + a2 * s2);
        20.0 * (numerator / denominator.max(1e-10)).max(1e-10).log10()
    }

    pub(super) fn set(&mut self, band: EqBand, highpass: bool) {
        let next = Self::new(band, highpass);
        self.a = next.a;
        self.b = next.b;
    }

    pub(super) fn clear(&mut self) {
        self.delay = [[0.0; 2]; 2];
    }
}
