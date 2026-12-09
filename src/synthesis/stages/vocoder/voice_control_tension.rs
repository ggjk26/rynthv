//! Normalized glottal-source spectrum adjustment for vocal tension.

use crate::synthesis::voice::{Result, VoiceError};

pub(super) fn log_ratio(
    f0_hz: f32,
    old_shape: f32,
    new_shape: f32,
    nyquist_hz: f32,
    frequencies: &[f32],
) -> Result<Vec<f32>> {
    if [f0_hz, old_shape, new_shape, nyquist_hz]
        .iter()
        .any(|value| !value.is_finite() || *value <= 0.0)
        || frequencies
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
    {
        return Err(VoiceError::new("Invalid tension spectrum parameters"));
    }
    // Match the finite harmonic extent of the actual two-hop excitation.
    let count = (nyquist_hz / f0_hz) as usize;
    let count = if crate::synthesis::execution::reference_dsp() { count } else { count.min(2 * super::output::FRAME_SAMPLES - 1) };
    if (old_shape - new_shape).abs() <= 0.01 || count < 2 {
        return Ok(vec![0.0; frequencies.len()]);
    }
    if !crate::synthesis::execution::reference_dsp() {
        // As in Astra, derive Tension from the same pulse table used by the
        // actual excitation. Keep this branch's reference diagnostic solver intact.
        return excitation_ratio(old_shape,new_shape,f0_hz,count,frequencies);
    }
    let old = Pulse::new(old_shape, f0_hz)?;
    let new = Pulse::new(new_shape, f0_hz)?;
    let old_reference = old.magnitude(f0_hz);
    let new_reference = new.magnitude(f0_hz);
    if old_reference <= 0.0 || new_reference <= 0.0 {
        return Err(VoiceError::new("Invalid tension reference magnitude"));
    }
    let mut ratios = Vec::with_capacity(count);
    ratios.push(0.0); // The spectrum is normalized at the fundamental.
    for harmonic in 1..count {
        let multiple = (harmonic + 1) as f32;
        let frequency = multiple * f0_hz;
        let before = old.magnitude(frequency) / old_reference / multiple;
        let after = new.magnitude(frequency) / new_reference / multiple;
        let ratio = after / before;
        if !ratio.is_finite() || ratio <= 0.0 {
            return Err(VoiceError::new("Invalid tension harmonic magnitude"));
        }
        ratios.push(fast_ln(ratio));
    }
    // Entry zero is F0, entry one is 2*F0, and so on. Map FFT bins
    // onto that harmonic grid and hold the end values outside it.
    let result: Vec<_> = frequencies
        .iter()
        .map(|frequency| {
            let position = (*frequency / f0_hz - 1.0).max(0.0);
            if position >= (count - 1) as f32 {
                return ratios[count - 1];
            }
            let lower = position as usize;
            (ratios[lower + 1] - ratios[lower]) * (position - lower as f32) + ratios[lower]
        })
        .collect();
    if result.iter().any(|value| !value.is_finite()) {
        return Err(VoiceError::new("Tension spectrum is not finite"));
    }
    Ok(result)
}

fn excitation_ratio(old_shape:f32,new_shape:f32,f0_hz:f32,count:usize,frequencies:&[f32])->Result<Vec<f32>>{
    // excitation.rs evaluates its harmonic table at 100, 200, ... Hz
    // with a 100 Hz reference; the physical F0 controls harmonic spacing.
    let harmonics:Vec<f32>=(1..=count).map(|n|n as f32*100.0).collect();
    let mut old=vec![0.0;count];
    let mut new=vec![0.0;count];
    let mut phase=vec![0.0;count];
    super::excitation_spectrum::spectrum(old_shape,100.0,&harmonics,&mut old,&mut phase)?;
    super::excitation_spectrum::spectrum(new_shape,100.0,&harmonics,&mut new,&mut phase)?;
    if old[0]<=0.0 || new[0]<=0.0 {return Err(VoiceError::new("Invalid tension fundamental magnitude"));}
    let old_reference=old[0];
    let new_reference=new[0];
    let mut ratios=vec![0.0;count];
    for i in 1..count {
        let before=f64::from(old[i])/f64::from(old_reference);
        let after=f64::from(new[i])/f64::from(new_reference);
        let ratio=(after.max(1e-30).ln()-before.max(1e-30).ln()) as f32;
        if !ratio.is_finite(){return Err(VoiceError::new("Invalid excitation tension ratio"));}
        ratios[i]=ratio;
    }
    Ok(frequencies.iter().map(|&frequency|{
        let pos=(frequency/f0_hz-1.0).clamp(0.0,(count-1) as f32);
        let low=pos as usize;
        let high=(low+1).min(count-1);
        ratios[low]+(ratios[high]-ratios[low])*(pos-low as f32)
    }).collect())
}

struct Pulse {
    period: f32,
    te: f32,
    ta: f32,
    wp: f32,
    sin_te: f32,
    cos_te: f32,
    epsilon: f32,
    alpha: f32,
    e0: f32,
    frequency_scale: f32,
}

impl Pulse {
    fn new(shape: f32, f0_hz: f32) -> Result<Self> {
        let (ra, rk, rg) = if shape >= 2.7 {
            let relative_end = 2.0 * (-0.460_829_5 / shape + 1.0);
            let rg = 5.96 / (7.96 - relative_end) + 0.009_355_2;
            (0.323 / shape, rg * relative_end - 1.0428, rg)
        } else {
            let ra = if shape < 0.21 {
                1e-6
            } else {
                shape * 0.048 - 0.01
            };
            let rk = shape * 0.118 + 0.224;
            let rg = (rk * 0.25) / ((shape * 0.11) / (rk * 1.2 + 0.5) - ra);
            (ra, rk, rg)
        };
        let input_period = 1.0 / f0_hz;
        let period = input_period.max(0.00125);
        let frequency_scale = period / input_period;
        let tp = period * (0.5 / rg);
        let te = period * ((rk + 1.0) * (0.5 / rg));
        let ta = ra * period;
        if !period.is_finite()
            || tp <= 0.0
            || !tp.is_finite()
            || te <= tp
            || te >= period
            || !te.is_finite()
            || ta <= 0.0
            || !ta.is_finite()
        {
            return Err(VoiceError::new("Invalid tension pulse timing"));
        }
        let wp = std::f32::consts::PI / tp;
        let angle = te * wp;
        let sin_te = f64::from(angle).sin() as f32;
        let cos_te = f64::from(angle).cos() as f32;
        let delta = te - period;
        let epsilon = if crate::synthesis::execution::reference_dsp() {
            epsilon(ta, delta)?
        } else {
            stable_epsilon(ta, delta)?
        };
        let decay = f64::from(epsilon * delta).exp() as f32;
        let integral = delta * decay / (ta * epsilon) + (1.0 - decay) / (epsilon * epsilon * ta);
        let a = integral * sin_te;
        let b = wp * wp * a - cos_te * wp;
        let twice_a = (integral + integral) * sin_te;
        let mut alpha = (b + wp) / (te * wp - sin_te);
        for _ in 0..7 {
            let exponential = f64::from(alpha * -te).exp();
            let numerator = (exponential * f64::from(wp)
                + f64::from(b)
                + f64::from((alpha * a + sin_te) * alpha)) as f32;
            let denominator =
                (exponential * f64::from(angle) - f64::from(alpha * twice_a + sin_te)) as f32;
            alpha += numerator / denominator;
        }
        let e0 = (-1.0 / (f64::from(sin_te) * f64::from(alpha * te).exp())) as f32;
        if [period, te, ta, wp, epsilon, alpha, e0]
            .iter()
            .any(|value| !value.is_finite())
        {
            return Err(VoiceError::new("Invalid tension pulse coefficients"));
        }
        Ok(Self {
            period,
            te,
            ta,
            wp,
            sin_te,
            cos_te,
            epsilon,
            alpha,
            e0,
            frequency_scale,
        })
    }

    fn magnitude(&self, frequency: f32) -> f32 {
        let omega =
            (f64::from(frequency) * std::f64::consts::TAU / f64::from(self.frequency_scale)) as f32;
        let z = Complex(self.alpha, -omega);
        let square = z.mul(z);
        let scale = Complex(self.e0, 0.0).div(Complex(square.0 + self.wp * self.wp, square.1));
        let open_shape = Complex(
            self.alpha * self.sin_te - self.cos_te * self.wp,
            -omega * self.sin_te,
        );
        let open_exp = Complex::polar(fast_exp(self.alpha * self.te), -omega * self.te);
        let product = open_exp.mul(open_shape);
        let open = scale.mul(Complex(self.wp + product.0, product.1));
        let ta_epsilon = self.ta * self.epsilon;
        let return_coefficient = (1.0 - ta_epsilon) * self.epsilon;
        let return_scale = Complex::polar(1.0, -omega * self.te)
            .div(Complex(0.0, ta_epsilon * omega).mul(Complex(self.epsilon, omega)));
        let return_shape = if return_coefficient < 1.0 {
            Complex(0.0, -ta_epsilon * omega)
        } else {
            let angle = -omega * (self.period - self.te);
            Complex(
                (1.0 - fast_sin(angle + std::f32::consts::FRAC_PI_2)) * return_coefficient,
                -fast_sin(angle) * return_coefficient - ta_epsilon * omega,
            )
        };
        let returning = return_scale.mul(return_shape);
        let real = open.0 + returning.0;
        let imaginary = open.1 + returning.1;
        if crate::synthesis::execution::reference_dsp() {
            (real * real + imaginary * imaginary).sqrt()
        } else {
            real.hypot(imaginary)
        }
    }
}

/// Solve the nonzero LF return-phase root using x = epsilon * Ta.
/// The physical equation is x = 1 - exp(-x * (T - Te) / Ta).
/// Solving in dimensionless coordinates avoids a pitch-dependent tolerance
/// and excludes the trivial zero solution. Keep the reference solver intact.
fn stable_epsilon(ta: f32, delta: f32) -> Result<f32> {
    let ta = f64::from(ta);
    let ratio = -f64::from(delta) / ta;
    if !ta.is_finite() || ta <= 0.0 || !ratio.is_finite() || ratio <= 1.0 {
        return Err(VoiceError::new("Invalid LF return-phase interval"));
    }
    // Dividing by x removes the zero root. exp_m1 preserves precision
    // for a very short return interval or a root close to zero.
    let residual = |x: f64| -(-ratio * x).exp_m1() / x - 1.0;
    let mut low = 0.0_f64;
    let mut high = 1.0_f64;
    for _ in 0..64 {
        let mid = (low + high) * 0.5;
        if residual(mid) > 0.0 {
            low = mid;
        } else {
            high = mid;
        }
    }
    let result = ((low + high) * 0.5 / ta) as f32;
    if !result.is_finite() || result <= 0.0 {
        return Err(VoiceError::new("Invalid LF return-phase root"));
    }
    Ok(result)
}

fn epsilon(ta: f32, delta: f32) -> Result<f32> {
    let evaluate =
        |value: f32| (1.0 - (f64::from(value * ta) + f64::from(value * delta).exp())) as f32;
    let mut a = 1.0_f32;
    let mut b = (2.0 / (f64::from(ta) + 1e-9)) as f32;
    let mut fa = evaluate(a);
    let mut fb = evaluate(b);
    if fa * fb >= 0.0 {
        return Ok(b * 0.5 + 0.5);
    }
    if fa.abs() < fb.abs() {
        std::mem::swap(&mut a, &mut b);
        std::mem::swap(&mut fa, &mut fb);
    }
    let mut c = a;
    let mut fc = fa;
    let mut d = c;
    let mut bisected = true;
    for _ in 0..128 {
        if fb.abs() <= 1e-8 || (a - b).abs() <= 1e-8 {
            return Ok(b);
        }
        let mut s = if fa != fc && fb != fc {
            a * fb * fc / ((fa - fb) * (fa - fc))
                + b * fa * fc / ((fb - fa) * (fb - fc))
                + c * fa * fb / ((fc - fa) * (fc - fb))
        } else {
            ((a - b) * fb) / (fb - fa) + b
        };
        let previous_width = if bisected {
            (b - c).abs()
        } else {
            (c - d).abs()
        };
        if s < (b + 3.0 * a) * 0.25
            || s > b
            || (s - b).abs() >= previous_width * 0.5
            || previous_width < 1e-8
        {
            s = (a + b) * 0.5;
            if s == a || s == b {
                return Ok(b);
            }
            bisected = true;
        } else {
            bisected = false;
        }
        let fs = evaluate(s);
        d = c;
        c = b;
        fc = fb;
        if fa * fs < 0.0 {
            b = s;
            fb = fs;
        } else {
            a = s;
            fa = fs;
        }
        if fa.abs() < fb.abs() {
            std::mem::swap(&mut a, &mut b);
            std::mem::swap(&mut fa, &mut fb);
        }
    }
    Err(VoiceError::new("Tension pulse solver did not converge"))
}

#[derive(Clone, Copy)]
struct Complex(f32, f32);

impl Complex {
    fn polar(magnitude: f32, phase: f32) -> Self {
        Self(
            magnitude * fast_sin(phase + std::f32::consts::FRAC_PI_2),
            magnitude * fast_sin(phase),
        )
    }

    fn mul(self, other: Self) -> Self {
        Self(
            self.0 * other.0 - self.1 * other.1,
            self.0 * other.1 + self.1 * other.0,
        )
    }

    fn div(self, other: Self) -> Self {
        if crate::synthesis::execution::reference_dsp() {
            let norm = other.0 * other.0 + other.1 * other.1;
            return Self(
                (self.0 * other.0 + self.1 * other.1) / norm,
                (self.1 * other.0 - self.0 * other.1) / norm,
            );
        }
        // Widen before squaring; small/large complex denominators can
        // underflow/overflow even when the final quotient fits in f32.
        let (a, b, c, d) = (f64::from(self.0), f64::from(self.1),
            f64::from(other.0), f64::from(other.1));
        let norm = c * c + d * d;
        Self(((a * c + b * d) / norm) as f32, ((b * c - a * d) / norm) as f32)
    }
}

fn fast_ln(value: f32) -> f32 {
    let mantissa = f32::from_bits(value.to_bits() & 0x007f_ffff | 0x3f00_0000);
    let linear = mantissa * -1.498_030_3 + value.to_bits() as f32 * 1.192_092_9e-7 - 124.225_52;
    (-1.72588 / (mantissa + 0.352_088_72) + linear) * std::f32::consts::LN_2
}

fn fast_exp(value: f32) -> f32 {
    let exponent = value * std::f32::consts::LOG2_E;
    let negative = exponent < 0.0;
    let exponent = exponent.max(-126.0);
    let fraction = exponent - exponent.trunc() + if negative { 1.0 } else { 0.0 };
    f32::from_bits(
        ((fraction * -1.490_129_1 + exponent + 121.274_055 + 27.728_024 / (4.842_525_5 - fraction))
            * 8_388_608.0) as u32,
    )
}

fn fast_sin(angle: f32) -> f32 {
    let half = if angle < 0.0 { -0.5 } else { 0.5 };
    let reduced = (angle * std::f32::consts::FRAC_1_PI * 0.5).trunc();
    let reduced = (reduced + half) * std::f32::consts::TAU - angle;
    let parabola = reduced * -0.405_284_73 * reduced.abs() + reduced * 1.273_239_5;
    let square = parabola * parabola;
    let sign = reduced.to_bits() & 0x8000_0000;
    ((f32::from_bits(sign ^ 0xbb53_3217) * square + f32::from_bits(sign | 0x3c77_ce9a)) * square
        + f32::from_bits(sign | 0x3e50_86d7))
        * square
        + parabola * 0.784_444_87
}


#[cfg(test)]
mod stability_tests {
    use super::*;

    #[test]
    fn shared_excitation_tension_keeps_fundamental_and_reciprocal_response() {
        for f0 in [55.0_f32,220.0,880.0,2000.0] {
            let count=((24000.0/f0) as usize).min(2*super::super::output::FRAME_SAMPLES-1);
            let hz=[0.0,f0,2.0*f0,3.0*f0,24000.0];
            for (old,new) in [(0.3,1.5),(1.0,2.8)] {
                let a=excitation_ratio(old,new,f0,count,&hz).unwrap();
                let b=excitation_ratio(new,old,f0,count,&hz).unwrap();
                assert_eq!(a[0],0.0);
                assert_eq!(a[1],0.0);
                assert!(a.iter().zip(b).all(|(&x,y)|x.is_finite()&&(x+y).abs()<1e-5));
            }
        }
    }

    #[test]
    fn lf_return_root_is_positive_and_invariant_to_period_scaling() {
        for ratio in [1.0001_f32, 1.01, 1.5, 4.0, 20.0, 1e6] {
            let mut previous: Option<f64> = None;
            for ta in [1e-8_f32, 1e-5, 1e-3] {
                let delta = -ta * ratio;
                let e = stable_epsilon(ta, delta).unwrap();
                let x = f64::from(e) * f64::from(ta);
                let r = -f64::from(delta) / f64::from(ta);
                assert!(x > 0.0 && x <= 1.000001);
                assert!((x + (-r * x).exp_m1()).abs() < 1e-6);
                if let Some(old) = previous {
                    assert!((x - old).abs() < 1e-6);
                }
                previous = Some(x);
            }
        }
        assert!(stable_epsilon(0.001, -0.0005).is_err());
    }

    #[test]
    fn complex_division_survives_extreme_denominator_scales() {
        for value in [1e-25_f32, 1e25] {
            let result = Complex(value, value).div(Complex(value, -value));
            assert!((result.0).abs() < 1e-6);
            assert!((result.1 - 1.0).abs() < 1e-6);
        }
    }
}
