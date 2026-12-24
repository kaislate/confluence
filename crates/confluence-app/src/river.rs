//! The Flow screen's currents: how wide a route runs, which routes share one
//! ribbon, the course it takes between two devices, and its triangles. No
//! state and no widgets; `flow` decides what is on screen.
//!
//! Movement always means signal: a crest travels only on a course that has a
//! `phase`, and a route without signal has none.

use std::collections::HashMap;
use std::f32::consts::TAU;

use eframe::egui::{epaint::Mesh, Color32, Pos2, Rect, Vec2};

use crate::gear::paint;
use crate::gear::skins;

/// A route at rest: a thin still line.
pub const REST: f32 = 1.2;
/// The most one route's own ribbon adds to its width (ports sit 19 px apart).
const STRAND: f32 = 14.0;
/// The widest a merged ribbon runs.
pub const WIDEST: f32 = 30.0;
/// The distance between two crests of light. Every moving part repeats after
/// this far, so a phase can wrap here unseen.
pub const WAVE: f32 = 110.0;
/// Fall-off of a current's level; it rises at once, like a meter.
const FALL_TAU: f32 = 0.16;
/// How far a merged ribbon takes to reach its full width.
const MOUTH: f32 = 70.0;
/// Dash and gap of a muted route.
const DASH: f32 = 6.0;

// ---------------------------------------------------------------------------
// Merging and sizing
// ---------------------------------------------------------------------------

/// The routes from one device to another, by their index in the edge list.
#[derive(Clone, Debug, PartialEq)]
pub struct Pair {
    pub from: u32,
    pub to: u32,
    pub routes: Vec<usize>,
}

/// Groups routes by their two devices, in the order each pair first appears.
pub fn merge(ends: impl IntoIterator<Item = (u32, u32)>) -> Vec<Pair> {
    let mut pairs: Vec<Pair> = Vec::new();
    let mut at: HashMap<(u32, u32), usize> = HashMap::new();
    for (i, (from, to)) in ends.into_iter().enumerate() {
        let k = *at.entry((from, to)).or_insert_with(|| {
            pairs.push(Pair { from, to, routes: Vec::new() });
            pairs.len() - 1
        });
        pairs[k].routes.push(i);
    }
    pairs
}

/// How wide one route runs: its gain is the bed, its level (0..1, from
/// `grid_view::route_level`) how full it is.
pub fn strand_width(gain_db: f32, level: f32) -> f32 {
    if level <= 0.0 {
        return REST;
    }
    let bed = ((gain_db + 60.0) / 72.0).clamp(0.12, 1.0);
    2.0 + STRAND * bed * level.min(1.0)
}

/// How wide routes run together: their powers add, up to [`WIDEST`].
pub fn merged_width(live: impl IntoIterator<Item = f32>) -> f32 {
    live.into_iter().map(|w| w * w).sum::<f32>().sqrt().clamp(REST, WIDEST)
}

/// How fast light travels at a level, in points a second.
pub fn speed(level: f32) -> f32 {
    30.0 + 170.0 * level.clamp(0.0, 1.0)
}

/// A shown level `dt` later: up at once, down gently, and still at the end.
pub fn ease(shown: f32, target: f32, dt: f32) -> f32 {
    if target >= shown {
        return target;
    }
    let v = target + (shown - target) * (-dt / FALL_TAU).exp();
    if v - target < 0.004 {
        target
    } else {
        v
    }
}

// ---------------------------------------------------------------------------
// Courses
// ---------------------------------------------------------------------------

/// A point along a course: where, the unit normal there, and how far along.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bend {
    pub at: Pos2,
    pub normal: Vec2,
    pub dist: f32,
}

/// The path from a source's right edge to a destination's left edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Course {
    pub bends: Vec<Bend>,
}

impl Course {
    pub fn new(from: Pos2, to: Pos2, steps: usize) -> Course {
        let steps = steps.max(1);
        // It leaves rightwards and arrives rightwards, also when the
        // destination lies behind (one bus into another).
        let pull = if to.x > from.x { ((to.x - from.x) * 0.45).max(4.0) } else { 90.0 };
        let (c1, c2) = (from + Vec2::new(pull, 0.0), to - Vec2::new(pull, 0.0));
        let mut bends: Vec<Bend> = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let u = 1.0 - t;
            let at = (from.to_vec2() * (u * u * u)
                + c1.to_vec2() * (3.0 * u * u * t)
                + c2.to_vec2() * (3.0 * u * t * t)
                + to.to_vec2() * (t * t * t))
                .to_pos2();
            let along = (c1 - from) * (u * u) + (c2 - c1) * (2.0 * u * t) + (to - c2) * (t * t);
            let dist = bends.last().map_or(0.0, |b| b.dist + b.at.distance(at));
            bends.push(Bend { at, normal: along.normalized().rot90(), dist });
        }
        Course { bends }
    }

    pub fn length(&self) -> f32 {
        self.bends.last().map_or(0.0, |b| b.dist)
    }

    pub fn bounds(&self) -> Rect {
        self.bends.iter().fold(Rect::NOTHING, |r, b| r.union(Rect::from_min_max(b.at, b.at)))
    }

    /// How far `p` is from the middle of the stream.
    pub fn distance(&self, p: Pos2) -> f32 {
        let to_piece = |a: Pos2, b: Pos2| {
            let ab = b - a;
            let t = if ab.length_sq() > 0.0 { ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
            p.distance(a + ab * t)
        };
        self.bends.windows(2).map(|w| to_piece(w[0].at, w[1].at)).fold(f32::INFINITY, f32::min)
    }

    /// The height at which the course first crosses `x`.
    fn y_at(&self, x: f32) -> Option<f32> {
        self.bends.windows(2).find_map(|w| {
            let (a, b) = (w[0].at, w[1].at);
            let inside = (a.x.min(b.x)..=a.x.max(b.x)).contains(&x) && a.x != b.x;
            inside.then(|| a.y + (b.y - a.y) * (x - a.x) / (b.x - a.x))
        })
    }

    /// The bend `dist` along.
    fn bend_at(&self, dist: f32) -> Bend {
        let i = self.bends.partition_point(|b| b.dist < dist).clamp(1, self.bends.len() - 1);
        let (a, b) = (self.bends[i - 1], self.bends[i]);
        let t = if b.dist > a.dist { ((dist - a.dist) / (b.dist - a.dist)).clamp(0.0, 1.0) } else { 0.0 };
        Bend { at: a.at.lerp(b.at, t), normal: a.normal + (b.normal - a.normal) * t, dist }
    }
}

/// Whether `p` is among opened strands: between the outermost ones, or beside
/// any. The ribbon stays open there, so reaching for a strand never closes it.
pub fn among(strands: &[&Course], p: Pos2) -> bool {
    const REACH: f32 = 10.0;
    let (lo, hi) = strands
        .iter()
        .filter_map(|c| c.y_at(p.x))
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), y| (lo.min(y), hi.max(y)));
    (lo - REACH..=hi + REACH).contains(&p.y) || strands.iter().any(|c| c.distance(p) <= REACH)
}

// ---------------------------------------------------------------------------
// Triangles
// ---------------------------------------------------------------------------

/// A strip along `course`: at each bend a row of (offset, colour) across it.
fn strip<const N: usize>(mesh: &mut Mesh, course: &Course, mut across: impl FnMut(&Bend) -> [(f32, Color32); N]) {
    let first = mesh.vertices.len() as u32;
    let n = N as u32;
    mesh.reserve_vertices(course.bends.len() * N);
    mesh.reserve_triangles((course.bends.len() - 1) * (N - 1) * 2);
    for (i, b) in course.bends.iter().enumerate() {
        for (off, colour) in across(b) {
            mesh.colored_vertex(b.at + b.normal * off, colour);
        }
        if i > 0 {
            let row = first + i as u32 * n;
            for k in row..row + n - 1 {
                mesh.add_triangle(k - n, k - n + 1, k);
                mesh.add_triangle(k - n + 1, k, k + 1);
            }
        }
    }
}

/// A soft line `width` wide.
pub fn line(mesh: &mut Mesh, course: &Course, width: f32, colour: Color32) {
    if width <= 2.0 {
        // The feather is the line: one bright spine, clear at both sides.
        strip(mesh, course, |_| [(-width, Color32::TRANSPARENT), (0.0, colour), (width, Color32::TRANSPARENT)]);
    } else {
        let w = width / 2.0;
        let clear = Color32::TRANSPARENT;
        strip(mesh, course, |_| [(-w - 0.6, clear), (-w + 0.6, colour), (w - 0.6, colour), (w + 0.6, clear)]);
    }
}

/// A broken line: a muted route.
pub fn dashes(mesh: &mut Mesh, course: &Course, width: f32, colour: Color32) {
    let mut d = 0.0;
    while d < course.length() {
        let end = (d + DASH).min(course.length());
        let piece = Course { bends: vec![course.bend_at(d), course.bend_at(end)] };
        line(mesh, &piece, width, colour);
        d += DASH * 2.0;
    }
}

/// How a current looks.
#[derive(Clone, Copy, Debug)]
pub struct Current {
    pub width: f32,
    /// 0..1.
    pub level: f32,
    /// How far its light has come (0..[`WAVE`]); `None` holds it still.
    pub phase: Option<f32>,
    pub colour: Color32,
    /// It narrows to this at both ends, where its ports' lines join it.
    pub mouth: Option<f32>,
    /// The finish is light: the stream is deeper than the ground, not brighter.
    pub light: bool,
}

impl Current {
    /// How wide it runs `dist` along a course `length` long.
    pub fn width_at(&self, dist: f32, length: f32) -> f32 {
        let Some(mouth) = self.mouth.filter(|m| *m < self.width) else { return self.width };
        let t = (dist.min(length - dist) / MOUTH.min(length / 2.0).max(1.0)).clamp(0.0, 1.0);
        mouth + (self.width - mouth) * t * t * (3.0 - 2.0 * t)
    }
}

/// How bright the crest is `dist` along, 0..1.
pub fn crest(dist: f32, phase: f32) -> f32 {
    (0.5 + 0.5 * ((dist - phase) / WAVE * TAU).cos()).powi(4)
}

/// A route or merged ribbon with signal: a halo, a rounded body with light
/// travelling down it, and fine threads once it is wide enough to hold them.
pub fn current(mesh: &mut Mesh, course: &Course, c: &Current) {
    let (length, level) = (course.length(), c.level.clamp(0.0, 1.0));
    let half = |b: &Bend| c.width_at(b.dist, length) / 2.0;
    let tint = if c.light { skins::shift(c.colour, -0.22) } else { c.colour };
    let clear = Color32::TRANSPARENT;
    let halo = paint::alpha(tint, if c.light { 0.10 } else { 0.06 + 0.12 * level });
    strip(mesh, course, |b| {
        let w = half(b) * 1.7 + 2.0;
        [(-w, clear), (0.0, halo), (w, clear)]
    });
    let (edge_a, core_a) = if c.light { (0.62, 0.70 + 0.25 * level) } else { (0.30, 0.42 + 0.35 * level) };
    let lit = paint::mix(tint, Color32::WHITE, 0.10 + 0.25 * level);
    strip(mesh, course, |b| {
        let k = c.phase.map_or(0.0, |ph| crest(b.dist, ph)) * (0.35 + 0.65 * level);
        let core = paint::alpha(paint::mix(lit, Color32::WHITE, 0.75 * k), core_a + (1.0 - core_a) * k);
        let edge = paint::alpha(paint::mix(tint, Color32::WHITE, 0.25 * k), edge_a + 0.2 * k);
        let w = half(b);
        [(-w - 0.6, clear), (-w + 0.6, edge), (0.0, core), (w - 0.6, edge), (w + 0.6, clear)]
    });
    let threads = if c.width >= 14.0 {
        4
    } else if c.width >= 8.0 {
        2
    } else {
        0
    };
    let thread = paint::alpha(paint::mix(tint, Color32::WHITE, 0.7), 0.25 + 0.35 * level);
    for i in 0..threads {
        let lane = (i as f32 + 0.5) / threads as f32 - 0.5;
        strip(mesh, course, |b| {
            let sway = c.phase.map_or(0.0, |ph| ((b.dist - ph) / WAVE * TAU + i as f32 * 1.7).sin());
            let y = (lane * 0.8 + sway * 0.09) * half(b) * 2.0;
            [(y - 0.9, clear), (y, thread), (y + 0.9, clear)]
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn across() -> Course {
        Course::new(Pos2::new(0.0, 0.0), Pos2::new(300.0, 100.0), 24)
    }

    #[test]
    fn routes_between_the_same_two_devices_are_one_ribbon() {
        let pairs = merge([(1, 3), (1, 3), (2, 3), (1, 3), (3, 1)]);
        let seen: Vec<_> = pairs.iter().map(|p| ((p.from, p.to), p.routes.clone())).collect();
        assert_eq!(seen, [((1, 3), vec![0, 1, 3]), ((2, 3), vec![2]), ((3, 1), vec![4])]);
        assert!(merge([]).is_empty());
    }

    #[test]
    fn a_ribbon_is_as_wide_as_gain_and_level_allow() {
        assert_eq!(strand_width(12.0, 0.0), REST, "no signal: a thin line whatever the gain");
        assert!(strand_width(0.0, 0.8) > strand_width(0.0, 0.3), "louder is wider");
        assert!(strand_width(0.0, 0.8) > strand_width(-30.0, 0.8), "more gain is wider");
        assert!(strand_width(12.0, 1.0) <= 19.0 - 2.0, "neighbouring ports' ribbons do not touch");
    }

    #[test]
    fn merged_routes_run_wider_than_each_but_within_bounds() {
        let one = strand_width(0.0, 0.5);
        let two = merged_width([one, one]);
        assert!(two > one && two < 2.0 * one);
        assert_eq!(merged_width([]), REST, "all silent: a thin line");
        assert_eq!(merged_width(std::iter::repeat_n(one, 500)), WIDEST);
    }

    #[test]
    fn a_level_rises_at_once_falls_gently_and_comes_to_rest() {
        assert_eq!(ease(0.2, 0.9, 0.016), 0.9);
        let mut v = 0.9;
        v = ease(v, 0.0, 0.016);
        assert!(v > 0.7 && v < 0.9, "{v}");
        for _ in 0..120 {
            v = ease(v, 0.0, 0.016);
        }
        assert_eq!(v, 0.0, "exactly still, so frames stop");
        assert!(speed(1.0) > speed(0.1));
    }

    #[test]
    fn a_course_leaves_and_arrives_rightwards_also_backwards() {
        for (from, to) in [((0.0, 0.0), (300.0, 100.0)), ((200.0, 0.0), (0.0, 140.0)), ((0.0, 0.0), (0.0, 0.0))] {
            let c = Course::new(from.into(), to.into(), 24);
            assert_eq!(c.bends.len(), 25);
            assert!(c.bends[0].at.distance(from.into()) < 1e-3 && c.bends[24].at.distance(to.into()) < 1e-3);
            assert!(c.bends[1].at.x > c.bends[0].at.x && c.bends[23].at.x < c.bends[24].at.x);
            assert!(c.bends.iter().all(|b| b.normal.is_finite() && (b.normal.length() - 1.0).abs() < 1e-3));
            assert!(c.bends.windows(2).all(|w| w[1].dist >= w[0].dist));
        }
    }

    #[test]
    fn the_pointer_finds_the_stream() {
        let c = across();
        assert!(c.distance(Pos2::new(150.0, 50.0)) < 0.5, "its middle");
        assert!(c.distance(Pos2::new(150.0, 90.0)) > 20.0);
    }

    #[test]
    fn an_open_ribbon_stays_open_between_its_strands() {
        let (a, b) = (
            Course::new(Pos2::ZERO, Pos2::new(300.0, 0.0), 24),
            Course::new(Pos2::new(0.0, 90.0), Pos2::new(300.0, 90.0), 24),
        );
        assert!(among(&[&a, &b], Pos2::new(150.0, 45.0)), "between them, on neither");
        assert!(among(&[&a, &b], Pos2::new(150.0, 96.0)), "just beside one");
        assert!(!among(&[&a, &b], Pos2::new(150.0, 130.0)));
        assert!(!among(&[&a, &b], Pos2::new(400.0, 45.0)));
        assert!(!among(&[], Pos2::ZERO));
    }

    #[test]
    fn light_moves_with_the_phase_and_wraps_unseen() {
        assert!(crest(30.0, 30.0) > 0.99, "the crest is where the light has come");
        assert!(crest(30.0 + WAVE / 2.0, 30.0) < 0.01);
        assert!((crest(47.0, 0.0) - crest(47.0, WAVE)).abs() < 1e-4);
        let draw = |phase| {
            let mut m = Mesh::default();
            let c = Current {
                width: 20.0,
                level: 0.8,
                phase,
                colour: Color32::from_rgb(80, 140, 230),
                mouth: None,
                light: false,
            };
            current(&mut m, &across(), &c);
            m
        };
        assert_ne!(draw(Some(0.0)).vertices, draw(Some(20.0)).vertices);
        assert!(draw(None).is_valid() && draw(Some(5.0)).is_valid());
    }

    #[test]
    fn a_muted_route_is_broken_and_a_resting_one_is_whole() {
        let (mut broken, mut whole) = (Mesh::default(), Mesh::default());
        dashes(&mut broken, &across(), 1.4, Color32::GRAY);
        line(&mut whole, &across(), REST, Color32::GRAY);
        assert!(broken.is_valid() && whole.is_valid());
        let area = |m: &Mesh| -> f32 {
            m.indices
                .chunks(3)
                .map(|t| {
                    let p = |i: usize| m.vertices[t[i] as usize].pos;
                    let (a, b) = (p(1) - p(0), p(2) - p(0));
                    (a.x * b.y - a.y * b.x).abs() / 2.0
                })
                .sum::<f32>()
        };
        let share = (area(&broken) / 1.4) / (area(&whole) / REST);
        assert!((0.4..0.62).contains(&share), "about half of it is gaps: {share}");
    }

    #[test]
    fn a_ribbon_narrows_where_its_ports_join() {
        let c = Current { width: 20.0, level: 1.0, phase: None, colour: Color32::RED, mouth: Some(5.0), light: false };
        assert_eq!((c.width_at(0.0, 400.0), c.width_at(400.0, 400.0)), (5.0, 5.0));
        assert_eq!(c.width_at(200.0, 400.0), 20.0);
        assert_eq!(c.width_at(10.0, 20.0), 20.0, "a short one still fills");
        assert_eq!(Current { mouth: None, ..c }.width_at(0.0, 400.0), 20.0);
        assert_eq!(Current { mouth: Some(30.0), ..c }.width_at(0.0, 400.0), 20.0, "never wider than itself");
    }
}
