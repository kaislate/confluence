//! What happens in a moment on the bench: modules arriving, a cable growing
//! into its jack and the sparks when it is in, a cut cable snapping back.
//! It follows what is there, so an undo shows it as a hand does. With reduced
//! motion nothing here moves, and at rest nothing here asks for frames.

use std::collections::{HashMap, HashSet};

use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2};

use super::cables::Strand;
use super::layout::Camera;
use super::panel::Key;
use super::patch::CableId;
use super::pen;
use crate::gear::lit::{self, Batch};
use crate::gear::paint;
use crate::river::{Bend, Course};

const ARRIVE: f64 = 0.42;
const GROW: f64 = 0.30;
const SPARK: f64 = 0.55;
const SNAP: f64 = 0.30;
const FADE: f64 = 0.32;
/// With more modules or cables than this they are simply there.
const MANY: usize = 160;

struct Spark {
    /// On the bench.
    at: Pos2,
    colour: Color32,
    since: f64,
    big: f32,
}

/// A cable that is gone, as it hung (on the bench).
struct Ghost {
    course: Course,
    colour: Color32,
    since: f64,
}

struct Shade {
    r: Rect,
    colour: Color32,
    since: f64,
}

#[derive(Default)]
pub struct Moments {
    cables: HashMap<CableId, f64>,
    /// Cables whose end has reached its jack.
    landed: HashSet<CableId>,
    modules: HashMap<Key, f64>,
    last: HashMap<CableId, (Course, Color32)>,
    stood: HashMap<Key, (Rect, Color32)>,
    sparks: Vec<Spark>,
    ghosts: Vec<Ghost>,
    shades: Vec<Shade>,
    begun: bool,
}

/// Out fast, a little too far, and back.
fn over(t: f32) -> f32 {
    let u = t - 1.0;
    1.0 + 2.4 * u * u * u + 1.4 * u * u
}

impl Moments {
    /// Takes note of the modules there are, on the bench. True while one is
    /// still arriving.
    pub fn modules(&mut self, there: &[(Key, Rect, Color32)], now: f64, still: bool) {
        let skip = still || there.len() > MANY;
        let mut by: Vec<&(Key, Rect, Color32)> = there.iter().filter(|m| !self.modules.contains_key(&m.0)).collect();
        by.sort_by(|a, b| (a.1.left() + a.1.top() * 0.3).total_cmp(&(b.1.left() + b.1.top() * 0.3)));
        for (i, (k, r, c)) in by.into_iter().enumerate() {
            // The first time they come in one after the other, from the left.
            let wait = if self.begun { 0.0 } else { 0.05 * i.min(12) as f64 };
            self.modules.insert(*k, if skip { f64::MIN } else { now + wait });
            if self.begun && !skip {
                self.sparks.push(Spark { at: r.center(), colour: *c, since: now, big: 2.4 });
            }
        }
        let has: HashSet<Key> = there.iter().map(|m| m.0).collect();
        let gone: Vec<Key> = self.modules.keys().copied().filter(|k| !has.contains(k)).collect();
        for k in gone {
            self.modules.remove(&k);
            if let Some((r, colour)) = self.stood.remove(&k).filter(|_| !skip) {
                self.shades.push(Shade { r, colour, since: now });
            }
        }
        self.stood = there.iter().map(|(k, r, c)| (*k, (*r, *c))).collect();
    }

    /// How far a module has arrived: its size and how solid it is.
    pub fn arrival(&self, k: Key, now: f64) -> (f32, f32) {
        let t = self.modules.get(&k).map_or(1.0, |s| ((now - s) / ARRIVE).clamp(0.0, 1.0)) as f32;
        (0.82 + 0.18 * over(t), (t * 2.6).min(1.0))
    }

    /// Shortens the cables that are still on their way, and takes note of new
    /// ones and of those that are gone.
    pub fn cables(&mut self, strands: &mut [Strand], cam: &Camera, view: Rect, now: f64, still: bool) {
        let skip = still || strands.len() > MANY;
        let bench = |c: &Course| Course {
            bends: c.bends.iter().map(|b| Bend { at: cam.to_bench(view, b.at), ..*b }).collect(),
        };
        if skip {
            self.last.clear();
            self.landed = strands.iter().map(|s| s.id).collect();
            self.cables = strands.iter().map(|s| (s.id, f64::MIN)).collect();
            self.begun = true;
            return;
        }
        let ready = |st: &Self, s: &Strand| {
            let at = |k: Key| st.modules.get(&k).copied().unwrap_or(f64::MIN);
            at(s.ends.0).max(at(s.ends.1)) + 0.22
        };
        for s in strands.iter() {
            if !self.cables.contains_key(&s.id) {
                let from = if self.begun { now } else { now.max(ready(self, s)) };
                self.cables.insert(s.id, from);
            }
        }
        let has: HashSet<CableId> = strands.iter().map(|s| s.id).collect();
        let gone: Vec<CableId> = self.cables.keys().copied().filter(|k| !has.contains(k)).collect();
        for id in gone {
            self.cables.remove(&id);
            self.landed.remove(&id);
            let Some((course, colour)) = self.last.remove(&id) else { continue };
            // A pair that parts into its channels, or the other way round, is
            // still there.
            let other = strands.iter().any(|s| s.id.input == id.input && s.id.output == id.output);
            if other {
                continue;
            }
            if let Some(b) = course.bends.get(course.bends.len() / 2) {
                self.sparks.push(Spark { at: b.at, colour, since: now, big: 1.0 });
            }
            self.ghosts.push(Ghost { course, colour, since: now });
        }
        self.last.clear();
        for s in strands.iter_mut() {
            if s.course.bends.len() < 2 {
                continue;
            }
            let t = self.cables.get(&s.id).map_or(1.0, |b| ((now - b) / GROW).clamp(0.0, 1.0)) as f32;
            if t >= 1.0 {
                if self.landed.insert(s.id) {
                    let at = s.course.bends.last().map_or(Pos2::ZERO, |b| b.at);
                    let at = cam.to_bench(view, at);
                    self.sparks.push(Spark {
                        at,
                        colour: s.colour,
                        since: now,
                        big: if self.begun { 1.0 } else { 0.7 },
                    });
                }
                self.last.insert(s.id, (bench(&s.course), s.colour));
                continue;
            }
            let t = t * t * (3.0 - 2.0 * t);
            s.course = part(&s.course, 0.0, t);
        }
        self.begun = true;
    }

    /// This cable is in the hand: when it goes, it was not cut.
    pub fn forget(&mut self, id: CableId) {
        self.last.remove(&id);
        self.cables.remove(&id);
        self.landed.remove(&id);
    }

    /// A hand has just put this cable in: it is there at once.
    pub fn plug(&mut self, id: CableId, now: f64) {
        self.cables.insert(id, now - GROW);
    }

    /// True while something still moves.
    pub fn busy(&self, now: f64) -> bool {
        !self.sparks.is_empty()
            || !self.ghosts.is_empty()
            || !self.shades.is_empty()
            || self.modules.values().any(|s| now - s < ARRIVE)
            || self.cables.values().any(|s| now - s < GROW)
    }

    /// The sparks, the cut cables and the light of what is gone.
    pub fn draw(&mut self, p: &Painter, cam: &Camera, view: Rect, now: f64) {
        self.sparks.retain(|s| now - s.since < SPARK);
        self.ghosts.retain(|g| now - g.since < SNAP);
        self.shades.retain(|g| now - g.since < FADE);
        let z = cam.zoom.max(0.35);
        let mut b = Batch::new();
        for g in &self.shades {
            let t = ((now - g.since) / FADE) as f32;
            let r = cam.rect(view, g.r).expand(18.0 * t * z);
            let left = (1.0 - t) * (1.0 - t);
            b.pane(r, 12.0 * z, paint::mix(g.colour, Color32::BLACK, 0.7), 0.7 * left, g.colour, 2.0 * left, t);
            b.glow(r, 12.0 * z, 60.0 * z, g.colour, 0.7 * left);
        }
        for g in &self.ghosts {
            let t = ((now - g.since) / SNAP) as f32;
            let t = t * t;
            let course =
                Course { bends: g.course.bends.iter().map(|b| Bend { at: cam.to_screen(view, b.at), ..*b }).collect() };
            for (from, to) in [(0.0, 0.5 * (1.0 - t)), (0.5 * (1.0 + t), 1.0)] {
                let bit = part(&course, from, to);
                let run: Vec<(Pos2, Vec2)> = bit.bends.iter().map(|b| (b.at, b.normal)).collect();
                b.cable(
                    &run,
                    &lit::Cable {
                        color: g.colour,
                        width: 9.0 * z * (1.0 - 0.5 * t),
                        glow: g.colour,
                        level: 1.0 - t,
                        phase: 0.0,
                        wave: 1.0e6,
                        selected: 0.0,
                        opacity: 1.0 - t,
                        lift: 0.0,
                    },
                );
            }
        }
        b.paint(p);
        let mut mesh = Mesh::default();
        let mut flash = Batch::new();
        for s in &self.sparks {
            let t = ((now - s.since) / SPARK) as f32;
            let left = (1.0 - t).powi(3);
            let c = cam.to_screen(view, s.at);
            let core = Rect::from_center_size(c, Vec2::splat(16.0 * z * s.big));
            flash.glow(core, core.width() / 2.0, 46.0 * z * s.big, s.colour, 1.3 * left);
        }
        flash.paint(p);
        for (i, s) in self.sparks.iter().enumerate() {
            let t = ((now - s.since) / SPARK) as f32;
            let c = cam.to_screen(view, s.at);
            let left = (1.0 - t).powi(2);
            pen::light(p.ctx(), c, 24.0, s.colour, 1.8 * left * s.big.min(1.6), 240.0 * z * s.big.sqrt());
            let ring = (10.0 + 64.0 * (1.0 - left)) * z * s.big;
            p.circle_stroke(c, ring, Stroke::new((5.0 * left * z).max(0.6), air(s.colour, 0.85 * left)));
            let n = if s.big > 1.5 { 34 } else { 24 };
            for k in 0..n {
                // Spread evenly, then a little off, by the spark's own number.
                let h = |m: f32| ((k as f32 + 1.0) * m + i as f32 * 3.7).sin() * 0.5 + 0.5;
                let way = Vec2::angled((k as f32 + 0.8 * h(12.99)) / n as f32 * std::f32::consts::TAU);
                let speed = (50.0 + 190.0 * h(78.23)) * z * s.big;
                let to = |t: f32| c + way * speed * (1.0 - (1.0 - t).powi(3)) + Vec2::new(0.0, 46.0 * t * t * z);
                let (head, tail) = (to(t), to((t - 0.14).max(0.0)));
                let bright = left * (0.5 + 0.5 * h(37.7));
                let across = (head - tail).normalized().rot90() * (2.6 * z.max(0.6)) * (0.35 + left);
                let hot = air(paint::mix(s.colour, Color32::WHITE, 0.55), (bright * 1.6).min(1.0));
                let first = mesh.vertices.len() as u32;
                mesh.colored_vertex(head + across, hot);
                mesh.colored_vertex(head - across, hot);
                mesh.colored_vertex(tail, Color32::TRANSPARENT);
                mesh.add_triangle(first, first + 1, first + 2);
            }
        }
        if !mesh.is_empty() {
            p.add(Shape::mesh(mesh));
        }
    }
}

/// `c` as light alone: it adds to what is below and hides nothing.
fn air(c: Color32, k: f32) -> Color32 {
    let f = |v: u8| (v as f32 * k.clamp(0.0, 1.0)) as u8;
    Color32::from_rgba_premultiplied(f(c.r()), f(c.g()), f(c.b()), 0)
}

/// The part of a course from `from` to `to` (0..1 of its length).
pub fn part(c: &Course, from: f32, to: f32) -> Course {
    let n = c.bends.last().map_or(0.0, |b| b.dist);
    let (a, z) = (n * from, n * to);
    let mut bends = Vec::new();
    for w in c.bends.windows(2) {
        let (p, q) = (&w[0], &w[1]);
        if q.dist < a || p.dist > z {
            continue;
        }
        let long = (q.dist - p.dist).max(1e-4);
        let cut = |d: f32| {
            let t = ((d - p.dist) / long).clamp(0.0, 1.0);
            Bend { at: p.at.lerp(q.at, t), normal: (p.normal + (q.normal - p.normal) * t).normalized(), dist: d - a }
        };
        if bends.is_empty() {
            bends.push(cut(p.dist.max(a)));
        }
        bends.push(cut(q.dist.min(z)));
    }
    Course { bends }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_of_a_course_has_its_length() {
        let c = Course::new(Pos2::ZERO, Pos2::new(300.0, 80.0), 24);
        let n = c.length();
        for (a, b) in [(0.0, 1.0), (0.0, 0.31), (0.4, 0.9)] {
            let p = part(&c, a, b);
            assert!((p.length() - n * (b - a)).abs() < 0.5, "{a}..{b}: {} of {n}", p.length());
        }
        assert!((over(1.0) - 1.0).abs() < 1e-6 && over(0.7) > 1.0);
    }
}
