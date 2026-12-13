//! Small shared helpers for the built-in effects: gain conversions,
//! interpolation, soft clipping, one-pole coefficients and fractional reads
//! from a delay line.

use confluence_core::dsp::DelayLine;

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

#[cfg(test)]
mod tests {
    use super::*;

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
