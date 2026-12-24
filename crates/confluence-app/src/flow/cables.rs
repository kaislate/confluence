//! The cables on the bench: how they hang, how loud each is, and the light
//! in them. Movement always means signal: light travels only in a cable that
//! has a phase, and one without signal has none.

use std::collections::{HashMap, HashSet};

use confluence_api::MeterFrame;
use eframe::egui::{Color32, Pos2, Rect, Vec2};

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
/// More bundles than this are drawn plainer.
const MANY: usize = 24;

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
    pub hot: f32,
    pub near: bool,
}

/// Cables between two modules bound together.
pub struct Loom {
    pub ends: (Key, Key),
    pub strands: Vec<usize>,
    pub course: Course,
}

/// The bundles, and the leads from the jacks to where a module's bundles
/// begin: one from each jack, whatever number of cables is in it.
#[derive(Default)]
pub struct Harness {
    pub looms: Vec<Loom>,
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
pub fn bind(strands: &mut [Strand], open: &HashSet<(Key, Key)>, z: f32) -> Harness {
    if !binds(strands.len()) {
        return Harness::default();
    }
    let mut out: Vec<Loom> = Vec::new();
    let mut at: HashMap<(Key, Key), usize> = HashMap::new();
    for (i, s) in strands.iter().enumerate() {
        let k = *at.entry(s.ends).or_insert_with(|| {
            out.push(Loom { ends: s.ends, strands: Vec::new(), course: Course { bends: vec![] } });
            out.len() - 1
        });
        out[k].strands.push(i);
    }
    out.retain(|l| l.strands.len() > BUNDLE && !open.contains(&l.ends));
    // Every jack in use once, by module and side, with its loudest cable.
    let mut jacks: HashMap<(Key, bool), HashMap<u32, (Pos2, usize)>> = HashMap::new();
    for i in out.iter().flat_map(|l| &l.strands) {
        let s = &strands[*i];
        let (Some(a), Some(b)) = (s.course.bends.first(), s.course.bends.last()) else { continue };
        for (k, first, p) in [(s.ends.0, true, a.at), (s.ends.1, false, b.at)] {
            let e = jacks.entry((k, first)).or_default().entry(p.y.to_bits()).or_insert((p, *i));
            if s.level > strands[e.1].level {
                e.1 = *i;
            }
        }
    }
    let mut leads = Vec::new();
    let mut gathered: HashMap<(Key, bool), Pos2> = HashMap::new();
    let many = out.len() > MANY;
    for ((k, first), all) in jacks {
        let mid = all.values().map(|j| j.0.to_vec2()).fold(Vec2::ZERO, |a, b| a + b) / all.len().max(1) as f32;
        let mid = mid.to_pos2() + Vec2::new(if first { 54.0 } else { -54.0 } * z, 0.0);
        gathered.insert((k, first), mid);
        for (p, i) in all.into_values() {
            let (from, to) = if first { (p, mid) } else { (mid, p) };
            leads.push((river::Course::new(from, to, if many { 3 } else { 5 }), i));
        }
    }
    for l in &mut out {
        if let (Some(a), Some(b)) = (gathered.get(&(l.ends.0, true)), gathered.get(&(l.ends.1, false))) {
            l.course = hang(*a, *b, z, if many { 10 } else { 16 });
        }
        for i in &l.strands {
            strands[*i].course.bends.clear();
        }
    }
    Harness { looms: out, leads }
}

/// Whether so many cables are bound together.
pub fn binds(cables: usize) -> bool {
    cables >= BIND_FROM
}

/// How thick a cable is on screen.
pub fn width(stereo: bool, z: f32) -> f32 {
    if stereo { 5.4 * z } else { 5.0 * z }.max(1.3)
}

/// The part of a course from `from` to `to` along it, `side` off its middle.
fn course_of(c: &Course, from: f32, to: f32, side: f32) -> Vec<(Pos2, Vec2)> {
    let mut out = Vec::with_capacity(c.bends.len());
    let mut put = |at: Pos2, normal: Vec2| out.push((at + normal * side, normal));
    for (i, b) in c.bends.iter().enumerate() {
        // Where it is cut between two bends.
        if let Some(a) = i.checked_sub(1).map(|i| &c.bends[i]) {
            for d in [from, to] {
                if a.dist < d && d < b.dist {
                    let t = (d - a.dist) / (b.dist - a.dist);
                    put(a.at.lerp(b.at, t), (a.normal + (b.normal - a.normal) * t).normalized());
                }
            }
        }
        if b.dist >= from && b.dist <= to {
            put(b.at, b.normal);
        }
    }
    out
}

/// How far along the course, going through `bends`, it leaves `r`.
fn leaves<'a>(mut bends: impl Iterator<Item = &'a Bend>, r: Rect) -> Option<f32> {
    let mut last = bends.next().filter(|b| r.contains(b.at))?;
    for b in bends {
        if !r.contains(b.at) {
            let (mut t, mut step) = (0.5, 0.25);
            for _ in 0..6 {
                t += if r.contains(last.at.lerp(b.at, t)) { step } else { -step };
                step /= 2.0;
            }
            return Some(last.dist + (b.dist - last.dist) * t);
        }
        last = b;
    }
    Some(last.dist)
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
    let level = if s.mute { 0.0 } else { (s.level * 1.1).min(1.0) + 0.45 * s.hot };
    let cable = lit::Cable {
        color: jacket,
        width: w * (1.0 + 0.12 * s.gold.max(s.hot) + 0.10 * s.hot),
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
    harness: &Harness,
    z: f32,
    s: &GearSkin,
    which: impl Fn(&Strand) -> bool,
) {
    let clip = p.clip_rect().expand(30.0);
    let seen = |c: &Course| c.bends.len() > 1 && clip.intersects(c.bounds());
    let mut b = Batch::new();
    b.room(harness.looms.len() * 40 + harness.leads.len() * 5);
    for t in strands.iter().filter(|t| which(t) && seen(&t.course)) {
        if t.hot > 0.0 {
            // Its light in the air round it.
            let run = course_of(&t.course, 0.0, f32::MAX, 0.0);
            let wide = width(t.id.stereo, z) * 3.4;
            b.cable(
                &run,
                &lit::Cable {
                    color: Color32::TRANSPARENT,
                    width: wide,
                    glow: t.colour,
                    level: 0.55 * t.hot,
                    phase: 0.0,
                    wave: 1.0e6,
                    selected: 0.0,
                    opacity: 0.0,
                    lift: 0.0,
                },
            );
        }
        lay(&mut b, t, z, s.light(), (0.0, f32::MAX), false);
    }
    for (lead, i) in harness.leads.iter().filter(|l| seen(&l.0)) {
        let s_ = &strands[*i];
        let t = Strand { course: lead.clone(), id: CableId { stereo: false, ..s_.id }, ..copy(s_) };
        lay(&mut b, &t, z * 0.6, s.light(), (0.0, f32::MAX), true);
    }
    // The loudest few stand for all of a bundle.
    let plain = harness.looms.len() > MANY;
    let few = if plain { 3 } else { 5 };
    for l in harness.looms.iter().filter(|l| seen(&l.course)) {
        let mut by: Vec<usize> = l.strands.clone();
        by.sort_by(|a, b| strands[*b].level.total_cmp(&strands[*a].level));
        let gold = l.strands.iter().map(|i| strands[*i].gold).fold(0.0, f32::max);
        let w = width(false, z);
        for k in 0..few {
            let side = (k as f32 - (few - 1) as f32 / 2.0) * w * 0.92;
            let of = &strands[by[k % by.len()]];
            let bends = l.course.bends.iter().map(|b| Bend { at: b.at + b.normal * side, ..*b }).collect();
            let t = Strand { course: Course { bends }, id: CableId { stereo: false, ..of.id }, gold, ..copy(of) };
            // One shadow for the lot.
            lay(&mut b, &t, z, s.light(), (0.0, f32::MAX), plain || k != few / 2);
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
    // A little further, so that nothing gapes at the edge.
    let more = 2.0 * z;
    if let Some(d) = leaves(s.course.bends.iter(), from.expand(2.0)) {
        lay(b, s, z, light, (0.0, d + more), true);
    }
    if let Some(d) = leaves(s.course.bends.iter().rev(), to.expand(2.0)) {
        lay(b, s, z, light, ((d - more).max(0.0), f32::MAX), true);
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
    fn a_cable_is_cut_where_it_leaves_its_module() {
        // Two bends 100 apart, and the edge at 30.
        let c = Course::new(Pos2::ZERO, Pos2::new(200.0, 0.0), 2);
        let module = Rect::from_min_max(Pos2::new(-50.0, -10.0), Pos2::new(30.0, 10.0));
        let d = leaves(c.bends.iter(), module).unwrap();
        assert!((d - 30.0).abs() < 2.0, "{d}");
        let part = course_of(&c, 0.0, d, 0.0);
        assert!((part.last().unwrap().0.x - 30.0).abs() < 2.0 && part.len() == 2, "{part:?}");
        assert_eq!(leaves(c.bends.iter().rev(), module), None, "its other end is not on it");
    }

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
