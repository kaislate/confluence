//! How a parameter lies along the way from its lowest value to its highest:
//! what a knob, a macro, a modulator and a MIDI control all go by, so that
//! they agree on where the middle is.

use crate::ParamState;

/// A range at least this many times its own bottom turns logarithmically:
/// frequencies, times and ratios, where doubling is a step the ear hears.
const LOG_RATIO: f64 = 10.0;

/// A parameter's range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Travel {
    pub min: f64,
    pub max: f64,
    /// Whole numbers only.
    pub stepped: bool,
}

impl Travel {
    pub fn of(p: &ParamState) -> Travel {
        Travel { min: p.min, max: p.max, stepped: p.stepped }
    }

    /// Whether it turns on a logarithmic way.
    pub fn is_log(&self) -> bool {
        !self.stepped && self.min > 0.0 && self.max / self.min >= LOG_RATIO
    }

    /// Whether there is any range to turn through (a plugin may report none).
    fn turns(&self) -> bool {
        self.max > self.min
    }

    /// Where `value` is along the way, 0..=1.
    pub fn position(&self, value: f64) -> f32 {
        if !self.turns() || !value.is_finite() {
            return 0.0;
        }
        let v = value.clamp(self.min, self.max);
        let t = if self.is_log() {
            (v / self.min).ln() / (self.max / self.min).ln()
        } else {
            (v - self.min) / (self.max - self.min)
        };
        t.clamp(0.0, 1.0) as f32
    }

    /// The value at `at` (0..=1); whole for a stepped one.
    pub fn value(&self, at: f32) -> f64 {
        if !self.turns() {
            return self.min;
        }
        let t = f64::from(at.clamp(0.0, 1.0));
        let v =
            if self.is_log() { self.min * (self.max / self.min).powf(t) } else { self.min + (self.max - self.min) * t };
        let v = if self.stepped { v.round() } else { v };
        v.clamp(self.min, self.max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_way_is_the_middle_the_ear_hears() {
        let hz = Travel { min: 20.0, max: 20_000.0, stepped: false };
        assert!((hz.value(0.5) - 632.46).abs() < 0.01);
        let db = Travel { min: -60.0, max: 0.0, stepped: false };
        assert_eq!(db.value(0.5), -30.0);
        let count = Travel { min: 1.0, max: 64.0, stepped: true };
        assert_eq!(count.value(0.5), 33.0, "a count steps evenly");
        for t in [hz, db, count] {
            for i in 0..=7 {
                let v = t.value(i as f32 / 7.0);
                assert!((t.value(t.position(v)) - v).abs() < 1e-2 * v.abs().max(1.0), "{v}");
            }
            assert_eq!((t.position(t.min), t.position(t.max)), (0.0, 1.0));
        }
    }

    #[test]
    fn a_broken_range_never_divides_by_zero() {
        let still = Travel { min: 5.0, max: 5.0, stepped: false };
        assert_eq!((still.position(5.0), still.value(0.7)), (0.0, 5.0));
        let odd = Travel { min: f64::NAN, max: 1.0, stepped: false };
        assert_eq!(odd.position(0.5), 0.0);
        assert!(odd.value(0.5).is_nan());
        assert_eq!(Travel { min: 0.0, max: 1.0, stepped: false }.position(f64::NAN), 0.0);
    }
}
