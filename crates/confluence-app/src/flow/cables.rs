//! The cables on the bench: how they hang, how loud each is, and the light
//! in them. Movement always means signal: light travels only in a cable that
//! has a phase, and one without signal has none.

use std::collections::{HashMap, HashSet};

use confluence_api::MeterFrame;
use eframe::egui::{epaint::Mesh, Color32, Pos2, Rect, Shape, Vec2};

use super::model::input_byte;
use super::panel::Key;
use super::patch::{Cable, CableId};
use crate::gear::lit::{self, Batch};
use crate::gear::paint;
use crate::gear::skins::GearSkin;
use crate::grid_view::route_level;
use crate::river::{self, Bend, Course};

/// Half the way between two crests at zoom 1.
const WAVE: f32 = 150.0;
/// With more cables than this on the bench, those between the same two
/// modules are bound together.
const BIND_FROM: usize = 90;
/// And only when there are more than this many of them.
const BUNDLE: usize = 4;

/// How a cable hangs from `a` to `b`: it leaves each jack level and sags.
pub fn hang(a: Pos2, b: Pos2, z: f32, most: usize) -> Course {
    let d = a.distance(b);
    let back = (a.x - b.x).max(0.0);
    let pull = (d * 0.34).clamp(20.0 * z, 210.0 * z) + (back * 0.25).min(160.0 * z);
    let sag = (d * 0.09).clamp(2.0 * z, 64.0 * z);
    let c1 = a + Vec2::new(pull, sag);
    let c2 = b + Vec2::new(-pull, sag);
    let steps = ((d + back) / 13.0).round().clamp(8.0, most.max(8) as f32) as usize;
    let mut bends: Vec<Bend> = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let u = 1.0 - t;
        let at = (a.to_vec2() * (u * u * u)
            + c1.to_vec2() * (3.0 * u * u * t)
            + c2.to_vec2() * (3.0 * u * t * t)
            + b.to_vec2() * (t * t * t))
            .to_pos2();
        let along = (c1 - a) * (u * u) + (c2 - c1) * (2.0 * u * t) + (b - c2) * (t * t);
        let dist = bends.last().map_or(0.0, |l| l.dist + l.at.distance(at));
        bends.push(Bend { at, normal: along.normalized().rot90(), dist });
    }
    Course { bends }
}

/// One cable this frame.
pub struct Strand {
    pub id: CableId,
    /// Its modules: where it comes from and goes to.
    pub ends: (Key, Key),
    pub colour: Color32,
    pub level: f32,
    pub phase: Option<f32>,
    pub mute: bool,
    pub invert: bool,
    /// Empty while it is bound together with others.
    pub course: Course,
    /// 0..1: selected, under the pointer, connected to something selected.
    pub gold: f32,
    pub hot: bool,
    pub near: bool,
}

/// Cables between two modules bound together.
pub struct Loom {
    pub ends: (Key, Key),
    pub strands: Vec<usize>,
    pub course: Course,
    /// Where the leads from the jacks meet it.
    leads: Vec<(Course, usize)>,
}

/// The levels and the light, kept from frame to frame.
#[derive(Default)]
pub struct Current {
    pub levels: HashMap<CableId, f32>,
    pub phases: HashMap<CableId, f32>,
    at: f64,
}

impl Current {
    /// Moves every cable's level on to `now`; the levels by cable.
    pub fn step(&mut self, cables: &[Cable], meters: Option<&MeterFrame>, now: f64, still: bool, z: f32) {
        let dt = ((now - self.at) as f32).clamp(0.0, 0.05);
        self.at = now;
        let mut levels = HashMap::with_capacity(self.levels.len());
        let mut phases = HashMap::new();
        for c in cables {
            let heard = c.routes.iter().map(|p| route_level(input_byte(meters, p.input), p)).fold(0.0, f32::max);
            if heard <= 0.0 && self.levels.is_empty() {
                continue;
            }
            let id = c.id();
            let shown = self.levels.get(&id).copied().unwrap_or(0.0);
            let level = if still || c.mute() { heard } else { river::ease(shown, heard, dt) };
            if level <= 0.0 {
                continue;
            }
            levels.insert(id, level);
            if !still {
                let was = self.phases.get(&id).copied().unwrap_or(0.0);
                phases.insert(id, (was + river::speed(level) * 1.5 * dt / z.max(0.3)).rem_euclid(WAVE));
            }
        }
        self.levels = levels;
        self.phases = phases;
    }
}

/// Binds cables together where there are very many; those in `open` stay on
/// their own. Bound ones lose their course.
pub fn bind(strands: &mut [Strand], open: &HashSet<(Key, Key)>, z: f32) -> Vec<Loom> {
    if strands.len() < BIND_FROM {
        return Vec::new();
    }
    let mut out: Vec<Loom> = Vec::new();
    let mut at: HashMap<(Key, Key), usize> = HashMap::new();
    for (i, s) in strands.iter().enumerate() {
        let k = *at.entry(s.ends).or_insert_with(|| {
            out.push(Loom { ends: s.ends, strands: Vec::new(), course: Course { bends: vec![] }, leads: vec![] });
            out.len() - 1
        });
        out[k].strands.push(i);
    }
    out.retain(|l| l.strands.len() > BUNDLE && !open.contains(&l.ends));
    for l in &mut out {
        let ends = |s: &Strand| Some((s.course.bends.first()?.at, s.course.bends.last()?.at));
        let all: Vec<(Pos2, Pos2)> = l.strands.iter().filter_map(|i| ends(&strands[*i])).collect();
        let n = all.len().max(1) as f32;
        let mean = |f: &dyn Fn(&(Pos2, Pos2)) -> Pos2| {
            (all.iter().map(|e| f(e).to_vec2()).fold(Vec2::ZERO, |a, b| a + b) / n).to_pos2()
        };
        let (a, b) = (mean(&|e| e.0) + Vec2::new(54.0 * z, 0.0), mean(&|e| e.1) - Vec2::new(54.0 * z, 0.0));
        l.course = hang(a, b, z, 14);
        let mut jacks = HashSet::new();
        for i in &l.strands {
            let Some((from, to)) = ends(&strands[*i]) else { continue };
            for (p, q, first) in [(from, a, true), (b, to, false)] {
                let own = if first { p } else { q };
                if jacks.insert((first, own.y.to_bits())) {
                    l.leads.push((river::Course::new(p, q, 5), *i));
                }
            }
        }
        for i in &l.strands {
            strands[*i].course.bends.clear();
        }
    }
    out
}

/// How thick a cable is on screen.
pub fn width(stereo: bool, z: f32) -> f32 {
    if stereo { 5.4 * z } else { 5.0 * z }.max(1.3)
}

fn course_of(c: &Course, from: f32, to: f32, side: f32) -> Vec<(Pos2, Vec2)> {
    let within = |d: f32| d >= from - 0.01 && d <= to + 0.01;
    c.bends.iter().filter(|b| within(b.dist)).map(|b| (b.at + b.normal * side, b.normal)).collect()
}

/// Lays one cable, from `from` to `to` along it, into a batch.
fn lay(b: &mut Batch, s: &Strand, z: f32, light: bool, (from, to): (f32, f32), top: bool) {
    let w = width(s.id.stereo, z);
    let quiet = if s.mute { 0.55 } else { 1.0 };
    let jacket = match (s.mute, light) {
        (true, _) => paint::mix(Color32::from_gray(if light { 130 } else { 62 }), s.colour, 0.12),
        (_, true) => paint::mix(s.colour, Color32::BLACK, 0.22),
        _ => paint::mix(s.colour, Color32::BLACK, 0.42),
    };
    let level = if s.mute { 0.0 } else { (s.level * 1.1).min(1.0) + if s.hot { 0.12 } else { 0.0 } };
    let cable = lit::Cable {
        color: jacket,
        width: w * if s.gold > 0.0 || s.hot { 1.12 } else { 1.0 },
        glow: s.colour,
        level,
        phase: s.phase.unwrap_or(0.0) * z - from,
        wave: if s.phase.is_some() { WAVE * z } else { 1.0e6 },
        selected: s.gold,
        opacity: quiet,
        lift: if top { 0.0 } else { (10.0 * z).min(16.0) },
    };
    if s.id.stereo {
        for side in [-0.5, 0.5] {
            b.cable(&course_of(&s.course, from, to, side * w * 1.04), &cable);
        }
    } else {
        b.cable(&course_of(&s.course, from, to, 0.0), &cable);
    }
}

/// Every cable in `strands` that `which` holds for, whole.
pub fn draw(
    p: &eframe::egui::Painter,
    strands: &[Strand],
    looms: &[Loom],
    z: f32,
    s: &GearSkin,
    which: impl Fn(&Strand) -> bool,
) {
    let clip = p.clip_rect().expand(30.0);
    let seen = |c: &Course| c.bends.len() > 1 && clip.intersects(c.bounds());
    if !lit::on(p.ctx()) {
        let mut mesh = Mesh::default();
        for t in strands.iter().filter(|t| which(t) && seen(&t.course)) {
            let w = width(t.id.stereo, z) * if t.id.stereo { 2.0 } else { 1.0 };
            if t.gold > 0.0 {
                river::line(&mut mesh, &t.course, w + 4.0, s.accent);
            }
            if t.mute {
                river::dashes(&mut mesh, &t.course, w, Color32::GRAY);
            } else {
                river::line(&mut mesh, &t.course, w, paint::mix(t.colour, Color32::WHITE, 0.5 * t.level));
            }
        }
        for l in looms {
            river::line(&mut mesh, &l.course, 12.0 * z, strands[l.strands[0]].colour);
        }
        if !mesh.is_empty() {
            p.add(Shape::mesh(mesh));
        }
        return;
    }
    let mut b = Batch::new();
    for t in strands.iter().filter(|t| which(t) && seen(&t.course)) {
        lay(&mut b, t, z, s.light(), (0.0, f32::MAX), false);
    }
    for l in looms.iter().filter(|l| seen(&l.course)) {
        // The loudest few stand for all of them.
        let mut by: Vec<usize> = l.strands.clone();
        by.sort_by(|a, b| strands[*b].level.total_cmp(&strands[*a].level));
        let of = |i: usize| {
            let t = &strands[by[i % by.len()]];
            Strand { course: Course { bends: vec![] }, id: CableId { stereo: false, ..t.id }, ..copy(t) }
        };
        for (lead, i) in &l.leads {
            let t =
                Strand { course: lead.clone(), id: CableId { stereo: false, ..strands[*i].id }, ..copy(&strands[*i]) };
            lay(&mut b, &t, z * 0.6, s.light(), (0.0, f32::MAX), true);
        }
        let w = width(false, z);
        for k in 0..5 {
            let side = (k as f32 - 2.0) * w * 0.92;
            let mut t = of(k);
            t.course =
                Course { bends: l.course.bends.iter().map(|b| Bend { at: b.at + b.normal * side, ..*b }).collect() };
            lay(&mut b, &t, z, s.light(), (0.0, f32::MAX), false);
        }
    }
    b.paint(p);
}

fn copy(s: &Strand) -> Strand {
    Strand {
        id: s.id,
        ends: s.ends,
        colour: s.colour,
        level: s.level,
        phase: s.phase,
        mute: s.mute,
        invert: s.invert,
        course: Course { bends: vec![] },
        gold: s.gold,
        hot: s.hot,
        near: s.near,
    }
}

/// The two ends of a cable that lie on its modules, over the panels.
pub fn ends(b: &mut Batch, s: &Strand, from: Rect, to: Rect, z: f32, light: bool) {
    let n = s.course.length();
    let inside = |r: Rect, d: &Bend| r.expand(2.0).contains(d.at);
    let lead = s.course.bends.iter().take_while(|d| inside(from, d)).last().map(|d| d.dist);
    let tail = s.course.bends.iter().rev().take_while(|d| inside(to, d)).last().map(|d| d.dist);
    // One bend further, so that nothing gapes at the edge.
    let step = n / (s.course.bends.len().max(2) - 1) as f32 * 1.6;
    if let Some(d) = lead {
        lay(b, s, z, light, (0.0, d + step), true);
    }
    if let Some(d) = tail {
        lay(b, s, z, light, ((d - step).max(0.0), f32::MAX), true);
    }
}

/// The cable nearest to `p` within reach.
pub fn hit(strands: &[Strand], p: Pos2, z: f32) -> Option<usize> {
    let reach = |s: &Strand| width(s.id.stereo, z) * if s.id.stereo { 1.0 } else { 0.5 } + 6.0;
    let near = strands.iter().enumerate().filter(|(_, s)| s.course.bends.len() > 1).filter_map(|(i, s)| {
        let r = reach(s);
        let d = s.course.bounds().expand(r).contains(p).then(|| s.course.distance(p) - r)?;
        (d <= 0.0).then_some((i, d))
    });
    near.min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
}

/// Where `t` (0..1) along a course is.
pub fn at(c: &Course, t: f32) -> Option<Pos2> {
    let i = ((c.bends.len().checked_sub(1)?) as f32 * t).round() as usize;
    c.bends.get(i).map(|b| b.at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cable_hangs_below_its_jacks_and_joins_them() {
        let (a, b) = (Pos2::new(0.0, 100.0), Pos2::new(400.0, 100.0));
        let c = hang(a, b, 1.0, 28);
        assert_eq!((c.bends[0].at, c.bends.last().unwrap().at), (a, b));
        assert!(at(&c, 0.5).unwrap().y > 110.0, "it sags");
        assert!(c.bends[1].at.x > a.x, "it leaves outwards");
        let back = hang(b, a, 1.0, 28);
        assert!(back.bends[1].at.x > b.x && back.bounds().right() > b.x + 20.0, "also when it goes back");
    }
}
