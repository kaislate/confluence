//! What every live screen is drawn with: the glass it is on, the levels and
//! clocks that may move it, and curves worked out only when they change.
//!
//! The clocks run only while there is signal, and stand still when motion is
//! reduced: on a faceplate movement always means signal.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use confluence_api::ParamState;
use eframe::egui::{Align2, Color32, CornerRadius, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2};

use crate::gear::paint;

/// Below this (dBFS) a unit is idle and its screen stands still.
pub const PRESENT_DB: f32 = -66.0;
/// How many moments a scrolling screen remembers, and how far apart they are.
pub const HISTORY: usize = 180;
const MOMENT: f64 = 1.0 / 60.0;

/// The levels and clocks of one unit, kept from frame to frame.
#[derive(Default)]
pub struct Pulse {
    last: Option<f64>,
    /// Seconds with signal so far.
    pub seconds: f64,
    /// Cycles of the effect's own LFO so far, with signal.
    pub turns: f64,
    /// The latest input and output levels (dB), oldest first.
    pub history: VecDeque<(f32, f32)>,
    owed: f64,
}

impl Pulse {
    /// Moves the clocks on to `now` for a unit with this much signal, its
    /// LFO running at `rate` Hz. Returns whether anything moved.
    pub fn step(&mut self, now: f64, levels: (f32, f32), rate: f64, still: bool) -> bool {
        let dt = self.last.map_or(0.0, |t| (now - t).clamp(0.0, 0.1));
        self.last = Some(now);
        if still || !present(levels) {
            return false;
        }
        self.seconds += dt;
        self.turns += dt * rate.max(0.0);
        self.owed += dt;
        while self.owed >= MOMENT {
            self.owed -= MOMENT;
            if self.history.len() >= HISTORY {
                self.history.pop_front();
            }
            self.history.push_back(levels);
        }
        true
    }
}

/// Whether there is anything to hear going in or coming out.
pub fn present((input, output): (f32, f32)) -> bool {
    input > PRESENT_DB || output > PRESENT_DB
}

/// Curves kept until what they were made from changes.
#[derive(Default)]
pub struct Curves {
    kept: HashMap<&'static str, (u64, Arc<Vec<f32>>)>,
    /// How many have been worked out (for tests).
    pub made: usize,
}

impl Curves {
    /// The curve `slot`, `n` values from `f(0..1)`, made again only when a
    /// number in `from` has changed.
    pub fn get(&mut self, slot: &'static str, from: &[f64], n: usize, f: impl Fn(f32) -> f32) -> Arc<Vec<f32>> {
        let mut key = 0xcbf2_9ce4_8422_2325u64 ^ n as u64;
        for x in from {
            key = (key ^ x.to_bits()).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23);
        }
        if let Some((k, curve)) = self.kept.get(slot) {
            if *k == key {
                return curve.clone();
            }
        }
        self.made += 1;
        let last = (n.max(2) - 1) as f32;
        let curve = Arc::new((0..n).map(|i| f(i as f32 / last)).collect::<Vec<_>>());
        self.kept.insert(slot, (key, curve.clone()));
        curve
    }
}

/// One frame of a unit's screen.
pub struct Glass<'a> {
    pub p: Painter,
    /// The part that is drawn on, inside the well's edge.
    pub r: Rect,
    pub accent: Color32,
    pub params: &'a [ParamState],
    /// Every value in id order.
    pub v: &'a [f64],
    pub sample_rate: f32,
    /// The ballistic levels going in and coming out, in dB.
    pub input: f32,
    pub output: f32,
    /// 1 with signal, 0 idle, fading between.
    pub glow: f32,
    pub pulse: &'a Pulse,
    pub curves: &'a mut Curves,
    /// Too small for lettering: the picture only.
    pub plain: bool,
}

/// `hz` along a 20 Hz to 20 kHz scale, 0..1.
pub fn along(hz: f32) -> f32 {
    (hz.max(1.0) / 20.0).ln() / 1_000f32.ln()
}

/// The frequency at `t` (0..1) along a 20 Hz to 20 kHz scale.
pub fn hz_at(t: f32) -> f32 {
    20.0 * 1_000f32.powf(t)
}

/// A frequency as a short label.
pub fn hz_text(hz: f32) -> String {
    if hz >= 9_950.0 {
        format!("{:.0} kHz", hz / 1_000.0)
    } else if hz >= 1_000.0 {
        format!("{:.1} kHz", hz / 1_000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

/// The amplitude of a level in dB.
pub fn amplitude(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

impl Glass<'_> {
    /// The value of parameter `id` (zero when the effect does not have it).
    pub fn at(&self, id: usize) -> f32 {
        self.v.get(id).copied().unwrap_or(0.0) as f32
    }

    pub fn param(&self, id: u32) -> Option<&ParamState> {
        self.params.iter().find(|p| p.id == id)
    }

    pub fn dim(&self, a: f32) -> Color32 {
        paint::alpha(self.accent, a)
    }

    /// The ink of scales and captions: the accent, greyed.
    pub fn ink(&self, a: f32) -> Color32 {
        paint::alpha(paint::mix(self.accent, Color32::from_gray(200), 0.6), a)
    }

    /// A glowing line through `points`.
    pub fn trace(&self, points: Vec<Pos2>, color: Color32, width: f32) {
        if points.len() < 2 {
            return;
        }
        self.p.add(Shape::line(points.clone(), Stroke::new(width * 3.2, paint::alpha(color, 0.16))));
        self.p.add(Shape::line(points, Stroke::new(width, color)));
    }

    pub fn line(&self, a: Pos2, b: Pos2, color: Color32, width: f32) {
        self.p.line_segment([a, b], Stroke::new(width, color));
    }

    pub fn dashed(&self, a: Pos2, b: Pos2, color: Color32) {
        self.p.extend(Shape::dashed_line(&[a, b], Stroke::new(1.0, color), 4.0, 4.0));
    }

    /// Light between `points` and the line `base`, brightest at the points.
    pub fn fill(&self, points: &[Pos2], base: f32, color: Color32, strength: f32) {
        let mut m = Mesh::default();
        for (i, q) in points.iter().enumerate() {
            m.colored_vertex(*q, paint::alpha(color, strength));
            m.colored_vertex(Pos2::new(q.x, base), paint::alpha(color, strength * 0.12));
            if i > 0 {
                let k = i as u32 * 2;
                m.add_triangle(k - 2, k - 1, k);
                m.add_triangle(k - 1, k, k + 1);
            }
        }
        self.p.add(Shape::mesh(m));
    }

    /// A small caption in the plate's own lettering.
    pub fn small(&self, at: Pos2, align: Align2, text: &str, color: Color32) -> Rect {
        if self.plain {
            return Rect::from_min_size(at, Vec2::ZERO);
        }
        self.p.text(at, align, text, paint::font(self.p.ctx(), "label-bold", 9.5), color)
    }

    /// Text in the display's pixel face.
    pub fn text(&self, at: Pos2, align: Align2, text: &str, size: f32, color: Color32) -> Rect {
        if self.plain {
            return Rect::from_min_size(at, Vec2::ZERO);
        }
        let f = paint::font(self.p.ctx(), "oled", size);
        let at = at.round();
        for d in [Vec2::new(-1.0, 0.0), Vec2::new(1.0, 0.0), Vec2::new(0.0, 1.0)] {
            self.p.text(at + d, align, text, f.clone(), paint::alpha(color, 0.18));
        }
        self.p.text(at, align, text, f, color)
    }

    /// Text on a dark patch, for where the picture runs under it.
    pub fn patch(&self, at: Pos2, align: Align2, text: &str, size: f32, color: Color32) -> Rect {
        if self.plain {
            return Rect::from_min_size(at, Vec2::ZERO);
        }
        let f = paint::font(self.p.ctx(), "oled", size);
        let g = self.p.layout_no_wrap(text.to_string(), f, color);
        let under = align.anchor_size(at.round(), g.size()).expand2(Vec2::new(6.0, 1.0));
        self.p.rect_filled(under, CornerRadius::same(4), Color32::from_black_alpha(205));
        self.text(at, align, text, size, color)
    }

    /// A spot of light.
    pub fn spot(&self, at: Pos2, radius: f32, color: Color32, k: f32) {
        self.p.circle_filled(at, radius * 2.6, paint::alpha(color, 0.10 * k));
        self.p.circle_filled(at, radius * 1.7, paint::alpha(color, 0.20 * k));
        self.p.circle_filled(at, radius, paint::alpha(color, 0.35 + 0.65 * k));
    }

    /// The scale of a frequency plot, with its figures along the bottom.
    pub fn hz_scale(&self, r: Rect) {
        let marks: &[(f32, &str)] = &[
            (50.0, "50"),
            (100.0, "100"),
            (200.0, "200"),
            (500.0, "500"),
            (1_000.0, "1k"),
            (2_000.0, "2k"),
            (5_000.0, "5k"),
            (10_000.0, "10k"),
        ];
        let sparse = r.width() < 260.0;
        for (hz, text) in marks {
            let x = r.left() + r.width() * along(*hz);
            let decade = matches!(*text, "100" | "1k" | "10k");
            self.line(Pos2::new(x, r.top()), Pos2::new(x, r.bottom()), self.ink(if decade { 0.16 } else { 0.07 }), 1.0);
            if decade || !sparse {
                self.small(Pos2::new(x + 3.0, r.bottom() - 1.0), Align2::LEFT_BOTTOM, text, self.ink(0.42));
            }
        }
    }

    /// The points of a curve of dB values across `r`, `top` dB at its top
    /// edge and `bottom` at its bottom one.
    pub fn plot(&self, r: Rect, curve: &[f32], top: f32, bottom: f32) -> Vec<Pos2> {
        let last = (curve.len().max(2) - 1) as f32;
        let y = |db: f32| r.top() + r.height() * ((top - db) / (top - bottom)).clamp(-0.05, 1.05);
        curve.iter().enumerate().map(|(i, db)| Pos2::new(r.left() + r.width() * i as f32 / last, y(*db))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clocks_run_only_with_signal() {
        let mut p = Pulse::default();
        for i in 0..60 {
            p.step(i as f64 / 60.0, (-90.0, -90.0), 2.0, false);
        }
        assert_eq!((p.turns, p.history.len()), (0.0, 0), "silence stands still");
        for i in 60..=120 {
            p.step(i as f64 / 60.0, (-20.0, -90.0), 2.0, false);
        }
        assert!((p.turns - 2.0).abs() < 0.05, "two turns a second: {}", p.turns);
        assert!(p.history.len() > 55);
        let before = p.turns;
        assert!(!p.step(2.1, (-20.0, -20.0), 2.0, true), "reduced motion holds it");
        assert_eq!(p.turns, before);
        for i in 0..1_000 {
            p.step(3.0 + i as f64 / 60.0, (-20.0, -20.0), 2.0, false);
        }
        assert_eq!(p.history.len(), HISTORY, "it forgets the oldest");
    }

    #[test]
    fn a_long_pause_is_not_caught_up() {
        let mut p = Pulse::default();
        p.step(0.0, (-10.0, -10.0), 1.0, false);
        p.step(500.0, (-10.0, -10.0), 1.0, false);
        assert!(p.turns <= 0.1 + 1e-9, "a hidden window does not spin on: {}", p.turns);
    }

    #[test]
    fn a_curve_is_made_once_until_its_numbers_change() {
        let mut c = Curves::default();
        let a = c.get("a", &[1.0, 2.0], 8, |t| t);
        let again = c.get("a", &[1.0, 2.0], 8, |_| panic!("kept"));
        assert!(Arc::ptr_eq(&a, &again));
        assert_eq!((a[0], a[7], c.made), (0.0, 1.0, 1));
        c.get("a", &[2.0, 1.0], 8, |t| t);
        assert_eq!(c.made, 2, "another order is another curve");
    }

    #[test]
    fn frequencies_run_from_edge_to_edge() {
        assert!((along(20.0), (along(20_000.0) - 1.0).abs() < 1e-5) == (0.0, true));
        assert!((hz_at(along(440.0)) - 440.0).abs() < 0.1);
        assert_eq!(
            (hz_text(80.0), hz_text(1_500.0), hz_text(12_000.0)),
            ("80 Hz".into(), "1.5 kHz".into(), "12 kHz".into())
        );
    }
}
