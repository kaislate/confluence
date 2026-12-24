//! How a parameter lies along its knob's travel, and how a typed value is
//! read. Pure: no painting, no input.

use confluence_api::ParamState;

/// A range at least this many times its own bottom turns logarithmically:
/// frequencies, times and ratios, where doubling is a step the ear hears.
const LOG_RATIO: f64 = 10.0;

/// The most stops drawn round a stepped knob.
const MAX_NOTCHES: usize = 24;

/// Whether `p` turns on a logarithmic travel.
pub fn is_log(p: &ParamState) -> bool {
    !p.stepped && p.min > 0.0 && p.max / p.min >= LOG_RATIO
}

/// Whether there is any range to turn through (a plugin may report none).
fn turns(p: &ParamState) -> bool {
    p.max > p.min
}

/// Where `value` is along the travel of `p`, 0..1.
pub fn position(p: &ParamState, value: f64) -> f32 {
    if !turns(p) || !value.is_finite() {
        return 0.0;
    }
    let v = value.clamp(p.min, p.max);
    let t = if is_log(p) { (v / p.min).ln() / (p.max / p.min).ln() } else { (v - p.min) / (p.max - p.min) };
    t.clamp(0.0, 1.0) as f32
}

/// The value at `at` (0..1) along the travel of `p`; whole for a stepped one.
pub fn value(p: &ParamState, at: f32) -> f64 {
    if !turns(p) {
        return p.min;
    }
    let t = at.clamp(0.0, 1.0) as f64;
    let v = if is_log(p) { p.min * (p.max / p.min).powf(t) } else { p.min + (p.max - p.min) * t };
    let v = if p.stepped { v.round() } else { v };
    v.clamp(p.min, p.max)
}

/// Where the value arc starts: at zero for a range with zero inside it, at
/// the left stop otherwise.
pub fn origin(p: &ParamState) -> f32 {
    if p.min < 0.0 && p.max > 0.0 && !p.stepped {
        position(p, 0.0)
    } else {
        0.0
    }
}

/// How many stops a stepped knob shows (0: it turns freely, or has too many
/// to tell apart).
pub fn notches(p: &ParamState) -> usize {
    let n = (p.max - p.min).round();
    if p.stepped && n >= 1.0 && n < MAX_NOTCHES as f64 {
        n as usize + 1
    } else {
        0
    }
}

/// How far one step (a wheel click, an arrow key) goes along the travel:
/// one value for a stepped parameter.
pub fn step(p: &ParamState) -> f32 {
    if p.stepped && p.max > p.min {
        (1.0 / (p.max - p.min)) as f32
    } else {
        0.02
    }
}

/// Reads a typed value: a number with or without its unit, "k" for
/// thousands, "Off" or a choice's name when `labels` has them. `None` when it
/// is none of those. The result is inside the range.
pub fn parse(p: &ParamState, labels: &[&str], off: Option<f64>, text: &str) -> Option<f64> {
    let t = text.trim().to_lowercase().replace('\u{2212}', "-").replace(',', ".");
    if t.is_empty() {
        return None;
    }
    if let Some(i) = labels.iter().position(|l| l.to_lowercase() == t) {
        return Some((p.min + i as f64).clamp(p.min, p.max));
    }
    if let (Some(off), "off") = (off, t.as_str()) {
        return Some(off);
    }
    let end = t.char_indices().find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || (*i == 0 && "+-".contains(*c))));
    let (number, rest) = t.split_at(end.map_or(t.len(), |(i, _)| i));
    let n: f64 = number.parse().ok()?;
    let n = if rest.trim_start().starts_with('k') { n * 1_000.0 } else { n };
    let n = if p.stepped { n.round() } else { n };
    n.is_finite().then(|| n.clamp(p.min, p.max))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(min: f64, max: f64, stepped: bool) -> ParamState {
        ParamState {
            id: 0,
            name: "P".into(),
            module: String::new(),
            min,
            max,
            default: min,
            value: min,
            text: String::new(),
            stepped,
            read_only: false,
        }
    }

    #[test]
    fn frequencies_and_times_turn_logarithmically_and_levels_do_not() {
        assert!(is_log(&p(20.0, 20_000.0, false)) && is_log(&p(0.1, 200.0, false)));
        for (min, max) in [(-18.0, 18.0), (0.0, 100.0), (430.0, 450.0), (0.0, 10.0)] {
            assert!(!is_log(&p(min, max, false)), "{min}..{max}");
        }
        assert!(!is_log(&p(1.0, 64.0, true)), "a count steps evenly");
        let hz = p(20.0, 20_000.0, false);
        assert!((value(&hz, 0.5) - 632.46).abs() < 0.01, "half way is the geometric middle");
    }

    #[test]
    fn position_and_value_undo_each_other() {
        for q in [p(20.0, 20_000.0, false), p(-60.0, 0.0, false), p(1.0, 8.0, true)] {
            for i in 0..=7 {
                let v = value(&q, i as f32 / 7.0);
                assert!((value(&q, position(&q, v)) - v).abs() < 1e-2 * v.abs().max(1.0), "{v}");
            }
            assert_eq!((position(&q, q.min), position(&q, q.max)), (0.0, 1.0));
            assert_eq!((value(&q, -3.0), value(&q, 9.0)), (q.min, q.max));
        }
    }

    #[test]
    fn a_broken_range_never_divides_by_zero() {
        let q = p(5.0, 5.0, false);
        assert_eq!((position(&q, 5.0), value(&q, 0.7), notches(&q)), (0.0, 5.0, 0));
        assert_eq!(position(&p(0.0, 1.0, false), f64::NAN), 0.0);
        assert_eq!(value(&p(f64::NAN, 1.0, false), 0.5).to_bits(), f64::NAN.to_bits());
    }

    #[test]
    fn gains_grow_from_the_middle_and_counts_have_stops() {
        assert_eq!(origin(&p(-18.0, 18.0, false)), 0.5);
        assert_eq!((origin(&p(0.0, 100.0, false)), origin(&p(-60.0, 0.0, false))), (0.0, 0.0));
        assert_eq!((notches(&p(1.0, 8.0, true)), notches(&p(0.0, 100.0, false))), (8, 0));
        assert_eq!(notches(&p(0.0, 127.0, true)), 0, "too many to draw");
    }

    #[test]
    fn typed_values_are_read_with_or_without_their_unit() {
        let hz = p(20.0, 20_000.0, false);
        let read = |t: &str| parse(&hz, &[], Some(20_000.0), t);
        assert_eq!(read("440"), Some(440.0));
        assert_eq!(read(" 440 Hz "), Some(440.0));
        assert_eq!((read("1.5k"), read("1,5 kHz")), (Some(1_500.0), Some(1_500.0)));
        assert_eq!(read("off"), Some(20_000.0));
        assert_eq!(read("90000"), Some(20_000.0), "held to the range");
        assert_eq!((read("loud"), read(""), read("-")), (None, None, None));
        let db = p(-60.0, 12.0, false);
        assert_eq!(parse(&db, &[], None, "\u{2212}6.5 dB"), Some(-6.5));
        assert_eq!(parse(&db, &[], None, "off"), None, "it has no Off");
        assert_eq!(parse(&p(0.0, 3.0, true), &["Midrange", "Tube", "Fuzz", "Fold"], None, "tube"), Some(1.0));
    }
}
