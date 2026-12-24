//! Small shared helpers for the built-in effects: gain conversions,
//! interpolation, soft clipping, one-pole coefficients, fractional reads from
//! a delay line, glides, choice crossfades and a peak detector.

use confluence_core::dsp::{flush_denormal, DelayLine};

/// Decibels to a linear gain.
pub(crate) fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Linear interpolation from `a` (t = 0) to `b` (t = 1).
pub(crate) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// A smooth saturator: linear for small signals, bounded by ±1.
pub(crate) fn soft_clip(x: f32) -> f32 {
    x.tanh()
}

/// The one-pole lowpass coefficient for `cutoff_hz` at `rate`.
pub(crate) fn one_pole(cutoff_hz: f32, rate: f32) -> f32 {
    if rate <= 0.0 {
        return 1.0;
    }
    // Below Nyquist, but with a lower bound that cannot exceed the upper one:
    // at sample rates under ~2 Hz there is no room for a 1 Hz cutoff.
    let max = (rate * 0.45).max(1.0);
    let cutoff = cutoff_hz.clamp(1.0f32.min(max), max);
    let c = (-std::f32::consts::TAU * cutoff / rate).exp();
    (1.0 - c).clamp(0.0, 1.0)
}

/// A fractional read `delay` samples back from the newest sample of a full
/// line (linear interpolation). A short or empty line reads as silence.
pub(crate) fn read_frac(line: &DelayLine, delay: f32) -> f32 {
    let len = line.len();
    if len < 2 {
        return line.last().unwrap_or(0.0);
    }
    if !delay.is_finite() {
        return 0.0;
    }
    let max = (len - 1) as f32;
    let d = delay.clamp(0.0, max);
    if d >= max {
        return line.get(0).unwrap_or(0.0);
    }
    let i = d as usize;
    let f = d - i as f32;
    let a = line.get(len - 1 - i).unwrap_or(0.0);
    let b = line.get(len - 2 - i).unwrap_or(0.0);
    a + (b - a) * f
}

/// A linear gain in decibels, floored at -120 dB.
pub(crate) fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1.0e-6).log10()
}

/// An input sample made safe: a non-finite one is silence, and a finite one is
/// held within +120 dBFS so no later product can overflow.
pub(crate) fn clean(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-1.0e6, 1.0e6)
    } else {
        0.0
    }
}

/// A cheap rational tanh: unit slope at zero, exactly ±1 from ±3 on.
pub(crate) fn saturate(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    let x2 = x * x;
    x * (27.0 + x2) / (27.0 + 9.0 * x2)
}

/// How much of a one-pole's distance is covered per sample, for a time
/// constant of `ms` at `rate` (1 for a time of zero).
pub(crate) fn time_coeff(ms: f32, rate: f32) -> f32 {
    if ms <= 0.0 || rate <= 0.0 {
        return 1.0;
    }
    1.0 - (-1.0 / (ms * 0.001 * rate)).exp()
}

/// A fractional read `delay` samples back from the newest sample of a full
/// line, by cubic interpolation: a moving read keeps its treble. It needs a
/// neighbour on both sides, so `delay` is held at one sample or more.
pub(crate) fn read_cubic(line: &DelayLine, delay: f32) -> f32 {
    let len = line.len();
    if len < 4 || !delay.is_finite() {
        return 0.0;
    }
    let d = delay.clamp(1.0, (len - 3) as f32);
    let i = (d as usize).min(len - 3);
    let f = d - i as f32;
    let at = |back: usize| line.get(len - 1 - back).unwrap_or(0.0);
    let (a, b, c, d) = (at(i - 1), at(i), at(i + 1), at(i + 2));
    let slope = 0.5 * (c - a);
    let curve = a - 2.5 * b + 2.0 * c - 0.5 * d;
    let twist = 0.5 * (d - a) + 1.5 * (b - c);
    ((twist * f + curve) * f + slope) * f + b
}

/// `N` control values that glide to their targets together and say when they
/// have arrived, so coefficients derived from them are only worked out while
/// something moves. In `f64`: a slow `f32` one-pole stalls short of its target.
pub(crate) struct Glides<const N: usize> {
    value: [f64; N],
    target: [f64; N],
    coeff: f64,
}

impl<const N: usize> Glides<N> {
    /// Resting at `value`, moving with a time constant of `ms` at `rate`.
    pub(crate) fn new(value: [f64; N], ms: f32, rate: f32) -> Self {
        Glides { value, target: value, coeff: time_coeff(ms, rate) as f64 }
    }

    pub(crate) fn set_target(&mut self, target: [f64; N]) {
        self.target = target;
    }

    /// One sample further; true if any value moved.
    pub(crate) fn step(&mut self) -> bool {
        let mut moved = false;
        for (v, t) in self.value.iter_mut().zip(self.target) {
            if *v == t {
                continue;
            }
            moved = true;
            *v += (t - *v) * self.coeff;
            if (t - *v).abs() <= 1.0e-6 * (1.0 + t.abs()) {
                *v = t;
            }
        }
        moved
    }

    pub(crate) fn get(&self) -> &[f64; N] {
        &self.value
    }
}

/// A stepped choice that crossfades: `from` fades into `to` instead of the
/// sound switching in one sample. A change during a fade waits for its end.
pub(crate) struct Choice {
    from: usize,
    to: usize,
    t: f32,
    step: f32,
}

impl Choice {
    /// Resting on `index`, fading over `ms` at `rate`.
    pub(crate) fn new(index: usize, ms: f32, rate: f32) -> Self {
        Choice { from: index, to: index, t: 0.0, step: 1.0 / (ms * 0.001 * rate).max(1.0) }
    }

    /// One sample toward `target`: the two choices and how far the second has
    /// come in. At rest both are the same.
    pub(crate) fn step(&mut self, target: usize) -> (usize, usize, f32) {
        if self.from == self.to {
            self.to = target;
            self.t = 0.0;
        }
        if self.from != self.to {
            self.t += self.step;
            if self.t >= 1.0 {
                self.from = self.to;
                self.t = 0.0;
            }
        }
        (self.from, self.to, self.t)
    }
}

/// How long the peak detector holds a peak: half a cycle of 50 Hz, so the
/// level of a tone reads flat instead of rippling with its waveform.
const PEAK_HOLD_MS: f32 = 10.0;
/// How fast it lets go after the hold.
const PEAK_FALL_MS: f32 = 5.0;

/// A peak detector: instant to rise, held, then quick to fall. The user's
/// attack and release act after it, on a level without ripple.
pub(crate) struct PeakHold {
    env: f32,
    held: u32,
    hold: u32,
    fall: f32,
}

impl PeakHold {
    pub(crate) fn new(rate: f32) -> Self {
        let hold = (PEAK_HOLD_MS * 0.001 * rate) as u32;
        PeakHold { env: 0.0, held: 0, hold, fall: time_coeff(PEAK_FALL_MS, rate) }
    }

    /// The envelope after a sample of magnitude `level`.
    pub(crate) fn step(&mut self, level: f32) -> f32 {
        if level >= self.env {
            self.env = level;
            self.held = self.hold;
        } else if self.held > 0 {
            self.held -= 1;
        } else {
            self.env = flush_denormal(self.env + (level - self.env) * self.fall);
        }
        self.env
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cubic_read_is_exact_on_samples_and_ramps() {
        let mut line = DelayLine::new(16);
        for x in 0..16 {
            line.push(x as f32);
        }
        assert_eq!(read_cubic(&line, 3.0), 12.0);
        assert!((read_cubic(&line, 3.25) - 11.75).abs() < 1.0e-5);
        assert!(read_cubic(&line, 0.0).is_finite() && read_cubic(&line, 1.0e9).is_finite());
        assert_eq!(read_cubic(&line, f32::NAN), 0.0);
    }

    #[test]
    fn a_glide_arrives_exactly_and_then_rests() {
        let mut g = Glides::new([1_000.0, 0.0], 20.0, 192_000.0);
        assert!(!g.step(), "at rest");
        g.set_target([12_345.0, -1.0]);
        assert!(g.step());
        for _ in 0..192_000 {
            g.step();
        }
        assert!(!g.step());
        assert_eq!(*g.get(), [12_345.0, -1.0]);
    }

    #[test]
    fn a_choice_fades_and_a_late_change_waits() {
        let mut c = Choice::new(0, 1.0, 4_000.0);
        assert_eq!(c.step(0), (0, 0, 0.0));
        assert_eq!(c.step(2), (0, 2, 0.25));
        assert_eq!(c.step(1), (0, 2, 0.5), "the running fade ends first");
        c.step(1);
        assert_eq!(c.step(1), (2, 2, 0.0));
        assert_eq!(c.step(1), (2, 1, 0.25));
    }

    #[test]
    fn saturate_is_linear_small_and_bounded_large() {
        assert!((saturate(0.01) - 0.01).abs() < 1.0e-5);
        for x in [-1.0e9f32, -3.0, 3.0, 1.0e9] {
            assert_eq!(saturate(x), x.signum());
        }
    }

    #[test]
    fn a_fractional_read_interpolates() {
        let mut line = DelayLine::new(4);
        for x in [1.0, 2.0, 3.0, 4.0] {
            line.push(x);
        }
        // 4 is newest; one sample back is 3; half way is 3.5.
        assert_eq!(read_frac(&line, 0.0), 4.0);
        assert_eq!(read_frac(&line, 1.0), 3.0);
        assert_eq!(read_frac(&line, 1.5), 2.5);
        assert_eq!(read_frac(&line, 100.0), 1.0, "clamped to the oldest");
    }

    #[test]
    fn a_one_pole_coefficient_is_in_range() {
        let a = one_pole(1000.0, 48_000.0);
        assert!(a > 0.0 && a < 1.0, "{a}");
        assert_eq!(one_pole(1000.0, 0.0), 1.0);
    }

    #[test]
    fn a_one_pole_coefficient_survives_tiny_sample_rates() {
        // Under ~2.2 Hz the 1 Hz floor is above Nyquist: the clamp must not
        // panic, and the coefficient stays a usable fraction.
        for rate in [0.001, 1.0, 2.0, 2.22, 8_000.0, 48_000.0] {
            let a = one_pole(1000.0, rate);
            assert!(a.is_finite() && (0.0..=1.0).contains(&a), "rate {rate}: {a}");
        }
    }
}
