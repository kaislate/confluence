//! The state-variable filter the everyday effects share: one trapezoidal
//! two-pole core whose output mix makes it a cut, a shelf or a bell. Its
//! response is the usual bilinear biquad's, but its states are the circuit's
//! own, so it stays quiet and stable while its coefficients move every sample.

use std::f64::consts::PI;

use confluence_core::dsp::Complex;

/// The Q of a maximally flat two-pole.
pub(crate) const FLAT_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// States below this are flushed to zero (inaudible, and slow as subnormals).
const FLOOR: f64 = 1.0e-30;

/// A filter's coefficients, shared by every channel it runs on.
#[derive(Clone, Copy)]
pub(crate) struct Coeffs {
    a1: f64,
    a2: f64,
    a3: f64,
    /// How much of the input, the band and the low output is heard.
    mix: [f64; 3],
}

impl Coeffs {
    fn new(g: f64, k: f64, mix: [f64; 3]) -> Self {
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        Coeffs { a1, a2, a3: g * a2, mix }
    }

    /// A two-pole lowpass (12 dB per octave).
    pub(crate) fn low_pass(hz: f64, q: f64, rate: f32) -> Self {
        Coeffs::new(warp(hz, rate), 1.0 / q, [0.0, 0.0, 1.0])
    }

    /// A two-pole highpass (12 dB per octave).
    pub(crate) fn high_pass(hz: f64, q: f64, rate: f32) -> Self {
        let k = 1.0 / q;
        Coeffs::new(warp(hz, rate), k, [1.0, -k, -1.0])
    }

    /// A bell of `db` at `hz`.
    pub(crate) fn bell(hz: f64, db: f64, q: f64, rate: f32) -> Self {
        let a = 10f64.powf(db / 40.0);
        let k = 1.0 / (q * a);
        Coeffs::new(warp(hz, rate), k, [1.0, k * (a * a - 1.0), 0.0])
    }

    /// A shelf of `db` below `hz` (half of it at `hz`).
    pub(crate) fn low_shelf(hz: f64, db: f64, rate: f32) -> Self {
        let a = 10f64.powf(db / 40.0);
        let k = 1.0 / FLAT_Q;
        Coeffs::new(warp(hz, rate) / a.sqrt(), k, [1.0, k * (a - 1.0), a * a - 1.0])
    }

    /// A shelf of `db` above `hz` (half of it at `hz`).
    pub(crate) fn high_shelf(hz: f64, db: f64, rate: f32) -> Self {
        let a = 10f64.powf(db / 40.0);
        let k = 1.0 / FLAT_Q;
        Coeffs::new(warp(hz, rate) * a.sqrt(), k, [a * a, k * (1.0 - a) * a, 1.0 - a * a])
    }

    /// The filter's answer to a steady tone at `hz`: how much louder and how far
    /// turned it comes out.
    pub(crate) fn response(&self, hz: f64, rate: f32) -> Complex<f64> {
        // The circuit's own g and k, back out of the solved coefficients.
        let g = self.a2 / self.a1;
        let k = (1.0 / self.a1 - 1.0) / g - g;
        let s = Complex::new(0.0, warp(hz, rate));
        let below = s * s + s * (g * k) + g * g;
        s * (self.mix[1] * g) / below + self.mix[0] + self.mix[2] * g * g / below
    }
}

/// The prewarped frequency, held between 1 Hz and just under Nyquist.
fn warp(hz: f64, rate: f32) -> f64 {
    let rate = (rate as f64).max(8.0);
    (PI * hz.clamp(1.0, rate * 0.49) / rate).tan()
}

/// One channel's state for one filter.
#[derive(Clone, Copy, Default)]
pub(crate) struct Svf {
    s1: f64,
    s2: f64,
}

impl Svf {
    /// One sample through the filter.
    #[inline]
    pub(crate) fn tick(&mut self, x: f64, c: &Coeffs) -> f64 {
        let v3 = x - self.s2;
        let band = c.a1 * self.s1 + c.a2 * v3;
        let low = self.s2 + c.a2 * self.s1 + c.a3 * v3;
        self.s1 = settle(2.0 * band - self.s1);
        self.s2 = settle(2.0 * low - self.s2);
        c.mix[0] * x + c.mix[1] * band + c.mix[2] * low
    }
}

/// A state as it is kept: tiny and non-finite values become zero.
#[inline]
fn settle(x: f64) -> f64 {
    if x.is_finite() && x.abs() > FLOOR {
        x
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The gain in dB at `hz`, from the filter's impulse response.
    fn gain(c: Coeffs, hz: f64) -> f64 {
        let mut f = Svf::default();
        let (mut re, mut im) = (0.0, 0.0);
        for n in 0..48_000 {
            let y = f.tick(if n == 0 { 1.0 } else { 0.0 }, &c);
            let w = std::f64::consts::TAU * hz * n as f64 / 48_000.0;
            re += y * w.cos();
            im -= y * w.sin();
        }
        20.0 * re.hypot(im).log10()
    }

    #[test]
    fn each_shape_has_its_textbook_gain() {
        for (what, c, hz, want) in [
            ("bell centre", Coeffs::bell(1_000.0, 12.0, 2.0, 48_000.0), 1_000.0, 12.0),
            ("bell cut", Coeffs::bell(1_000.0, -9.0, 0.7, 48_000.0), 1_000.0, -9.0),
            ("bell far", Coeffs::bell(1_000.0, 12.0, 4.0, 48_000.0), 50.0, 0.0),
            ("low shelf below", Coeffs::low_shelf(500.0, 6.0, 48_000.0), 20.0, 6.0),
            ("low shelf corner", Coeffs::low_shelf(500.0, 6.0, 48_000.0), 500.0, 3.0),
            ("high shelf above", Coeffs::high_shelf(2_000.0, -8.0, 48_000.0), 20_000.0, -8.0),
            ("high shelf corner", Coeffs::high_shelf(2_000.0, -8.0, 48_000.0), 2_000.0, -4.0),
            ("lowpass corner", Coeffs::low_pass(1_000.0, FLAT_Q, 48_000.0), 1_000.0, -3.01),
            ("highpass corner", Coeffs::high_pass(100.0, FLAT_Q, 48_000.0), 100.0, -3.01),
            ("highpass octave", Coeffs::high_pass(100.0, FLAT_Q, 48_000.0), 50.0, -12.30),
        ] {
            let got = gain(c, hz);
            assert!((got - want).abs() < 0.05, "{what}: {got:.3} dB, want {want}");
        }
    }

    /// The drawn response is the filter's own, measured.
    #[test]
    fn the_response_matches_the_impulse_response() {
        for c in [
            Coeffs::bell(1_000.0, 9.0, 3.0, 48_000.0),
            Coeffs::low_shelf(300.0, -7.0, 48_000.0),
            Coeffs::high_shelf(6_000.0, 12.0, 48_000.0),
            Coeffs::low_pass(9_000.0, FLAT_Q, 48_000.0),
            Coeffs::high_pass(80.0, 2.0, 48_000.0),
        ] {
            for hz in [40.0, 300.0, 1_100.0, 7_000.0, 15_000.0] {
                let drawn = 20.0 * c.response(hz, 48_000.0).norm().log10();
                assert!((drawn - gain(c, hz)).abs() < 0.05, "{hz} Hz: {drawn:.2} dB, measured {:.2}", gain(c, hz));
            }
        }
    }

    #[test]
    fn a_silent_filter_settles_to_exactly_zero() {
        let c = Coeffs::low_pass(1_000.0, 5.0, 48_000.0);
        let mut f = Svf::default();
        f.tick(1.0, &c);
        for _ in 0..48_000 {
            f.tick(0.0, &c);
        }
        assert_eq!((f.s1, f.s2), (0.0, 0.0));
        f.tick(f64::NAN, &c);
        assert_eq!((f.s1, f.s2), (0.0, 0.0), "a NaN never stays in the state");
    }
}
