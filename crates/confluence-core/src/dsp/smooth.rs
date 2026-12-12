//! One-pole parameter smoothing: a control value changes in steps, a DSP
//! parameter must not (a step is a click). Preallocated and branch-light, for
//! use on the audio thread.

use super::denormal::flush_denormal;

/// A value that follows its target with a one-pole curve.
#[derive(Clone, Copy, Debug)]
pub struct Smoothed {
    value: f32,
    target: f32,
    /// Per-sample pole: 0 jumps at once, near 1 is slow.
    coeff: f32,
}

impl Smoothed {
    /// A value that starts (and stays, until a target is set) at `value`.
    pub fn new(value: f32) -> Self {
        Smoothed { value, target: value, coeff: 0.0 }
    }

    /// Sets the smoothing time: about `ms` to cover 63% of a step, at `rate`.
    /// Zero (or less) makes it jump to its target.
    pub fn set_time(&mut self, ms: f32, rate: f32) {
        self.coeff = if ms <= 0.0 || rate <= 0.0 { 0.0 } else { (-1.0 / (ms * 0.001 * rate)).exp() };
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    /// Jumps to `value` (at load, or after a state change).
    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    /// True once the value has settled on its target (to within an f32 ulp
    /// at audio scale).
    pub fn settled(&self) -> bool {
        (self.value - self.target).abs() < 1.0e-5
    }

    /// The next sample.
    #[inline]
    pub fn step(&mut self) -> f32 {
        self.value = flush_denormal(self.target + (self.value - self.target) * self.coeff);
        self.value
    }

    /// The value after `n` samples, advancing the state by them (cheaper than
    /// calling [`step`](Self::step) in a loop when only frame boundaries
    /// matter).
    pub fn advance(&mut self, n: usize) -> f32 {
        if n > 0 {
            // coeff^n by repeated squaring.
            let mut power = 1.0f32;
            let mut base = self.coeff;
            let mut e = n as u32;
            while e > 0 {
                if e & 1 == 1 {
                    power *= base;
                }
                base *= base;
                e >>= 1;
            }
            self.value = flush_denormal(self.target + (self.value - self.target) * power);
        }
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_reaches_its_target_and_settles() {
        let mut s = Smoothed::new(0.0);
        s.set_time(1.0, 48_000.0);
        s.set_target(1.0);
        for _ in 0..1000 {
            s.step();
        }
        assert!((s.value() - 1.0).abs() < 0.01, "{}", s.value());
        assert!(s.settled(), "value {} target {}", s.value(), s.target());
    }

    #[test]
    fn a_zero_time_jumps_and_advance_matches_next() {
        let mut jump = Smoothed::new(0.0);
        jump.set_target(4.0);
        assert_eq!(jump.step(), 4.0);

        let mut a = Smoothed::new(0.0);
        let mut b = Smoothed::new(0.0);
        for s in [&mut a, &mut b] {
            s.set_time(5.0, 48_000.0);
            s.set_target(1.0);
        }
        for _ in 0..37 {
            a.step();
        }
        let advanced = b.advance(37);
        assert!((advanced - a.value()).abs() < 1.0e-6, "{advanced} vs {}", a.value());
    }

    #[test]
    fn snap_skips_the_glide() {
        let mut s = Smoothed::new(0.0);
        s.set_time(100.0, 48_000.0);
        s.set_target(1.0);
        s.step();
        s.snap(2.0);
        assert_eq!((s.value(), s.target()), (2.0, 2.0));
    }
}
