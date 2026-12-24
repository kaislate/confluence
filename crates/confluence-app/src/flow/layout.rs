//! Where the modules stand: the automatic arrangement, making room for a new
//! one, snapping while one is dragged, and the view's pan and zoom. Pure.

use std::collections::{BTreeMap, HashMap, HashSet};

use eframe::egui::{Pos2, Rect, Vec2};

use super::panel::{Key, SideKey};

/// Between two columns, and between two modules of a column.
const ACROSS: f32 = 170.0;
const DOWN: f32 = 44.0;
/// A column taller than this goes on beside itself.
const TALL: f32 = 1_500.0;
/// Modules closer than this overlap as far as making room goes.
const ROOM: f32 = 26.0;
/// The bench's own grid.
pub const STEP: f32 = 20.0;

pub type Places = BTreeMap<Key, Pos2>;
pub type Sizes = BTreeMap<Key, Vec2>;

pub fn rect(places: &Places, sizes: &Sizes, k: Key) -> Option<Rect> {
    Some(Rect::from_min_size(*places.get(&k)?, *sizes.get(&k)?))
}

pub fn bounds(places: &Places, sizes: &Sizes) -> Option<Rect> {
    places.keys().filter_map(|k| rect(places, sizes, *k)).reduce(|a, b| a.union(b))
}

/// Arranges the modules from left to right along the signal: sources, the
/// buses in the order sound passes them, destinations. Within a column each
/// stands near what it is connected to.
pub fn tidy(sizes: &Sizes, links: &[(Key, Key)]) -> Places {
    // How deep each bus is. A loop of buses stops counting at their number.
    let buses: Vec<Key> = sizes.keys().copied().filter(|k| k.side == SideKey::Bus).collect();
    let mut depth: HashMap<Key, usize> = buses.iter().map(|k| (*k, 1)).collect();
    for _ in 0..buses.len() {
        let mut still = true;
        for (a, b) in links.iter().filter(|(a, b)| a.side == SideKey::Bus && b.side == SideKey::Bus && a != b) {
            let want = (depth.get(a).copied().unwrap_or(1) + 1).min(buses.len());
            if depth.get(b).is_some_and(|d| *d < want) {
                depth.insert(*b, want);
                still = false;
            }
        }
        if still {
            break;
        }
    }
    let last = depth.values().max().copied().unwrap_or(0) + 1;
    let column = |k: &Key| match k.side {
        SideKey::Input => 0,
        SideKey::Bus => depth.get(k).copied().unwrap_or(1),
        SideKey::Output => last,
    };
    let mut columns: Vec<Vec<Key>> = vec![Vec::new(); last + 1];
    for k in sizes.keys() {
        columns[column(k)].push(*k);
    }
    // A few sweeps: each module moves to the mean height of its neighbours.
    let mut rank: HashMap<Key, f32> = HashMap::new();
    for c in &columns {
        for (i, k) in c.iter().enumerate() {
            rank.insert(*k, (i as f32 + 0.5) / c.len() as f32);
        }
    }
    let mut near: HashMap<Key, Vec<Key>> = HashMap::new();
    for (a, b) in links.iter().collect::<HashSet<_>>() {
        near.entry(*a).or_default().push(*b);
        near.entry(*b).or_default().push(*a);
    }
    for _ in 0..4 {
        for c in columns.iter_mut() {
            let mean = |k: &Key| {
                let n = near.get(k).filter(|n| !n.is_empty());
                n.map_or(rank[k], |n| n.iter().map(|o| rank[o]).sum::<f32>() / n.len() as f32)
            };
            let want: HashMap<Key, f32> = c.iter().map(|k| (*k, mean(k))).collect();
            c.sort_by(|a, b| want[a].total_cmp(&want[b]).then(a.cmp(b)));
            for (i, k) in c.iter().enumerate() {
                rank.insert(*k, (i as f32 + 0.5) / c.len() as f32);
            }
        }
    }
    let mut out = Places::new();
    let mut x = 0.0;
    for c in columns.iter().filter(|c| !c.is_empty()) {
        // Very many stand in several files, as even as they get.
        let total: f32 = c.iter().map(|k| sizes[k].y + DOWN).sum();
        let files = (total / TALL).ceil().max(1.0);
        let each = total / files;
        let mut file: Vec<Key> = Vec::new();
        let mut h = 0.0;
        let mut put = |file: &mut Vec<Key>, x: &mut f32| {
            let tall: f32 = file.iter().map(|k| sizes[k].y).sum::<f32>() + DOWN * (file.len().max(1) - 1) as f32;
            let wide = file.iter().map(|k| sizes[k].x).fold(0.0, f32::max);
            let mut y = -tall / 2.0;
            for k in file.drain(..) {
                out.insert(k, snap(Pos2::new(*x + (wide - sizes[&k].x) / 2.0, y)));
                y += sizes[&k].y + DOWN;
            }
            *x += wide + ACROSS;
        };
        for k in c {
            if h > 0.0 && h + sizes[k].y / 2.0 > each {
                put(&mut file, &mut x);
                h = 0.0;
            }
            file.push(*k);
            h += sizes[k].y + DOWN;
        }
        put(&mut file, &mut x);
    }
    out
}

/// The nearest place on the bench's grid.
pub fn snap(p: Pos2) -> Pos2 {
    Pos2::new((p.x / STEP).round() * STEP, (p.y / STEP).round() * STEP)
}

/// The nearest free place for something `size` big at `at`, looking down.
pub fn free(places: &Places, sizes: &Sizes, at: Pos2, size: Vec2) -> Pos2 {
    let mut at = snap(at);
    for _ in 0..200 {
        let r = Rect::from_min_size(at, size).expand(ROOM / 2.0);
        let hit = places.keys().filter_map(|k| rect(places, sizes, *k)).find(|o| o.intersects(r));
        let Some(o) = hit else { break };
        at.y = ((o.bottom() + ROOM) / STEP).ceil() * STEP;
    }
    at
}

/// Moves what stands right of `new` aside, and below it down, until nothing
/// overlaps it.
pub fn make_room(places: &mut Places, sizes: &Sizes, new: Key) {
    let Some(r) = rect(places, sizes, new) else { return };
    let right: Vec<Key> = places
        .keys()
        .copied()
        .filter(|k| *k != new)
        .filter(|k| rect(places, sizes, *k).is_some_and(|o| o.center().x > r.center().x))
        .collect();
    let nearest = right
        .iter()
        .filter_map(|k| rect(places, sizes, *k))
        .filter(|o| o.top() < r.bottom() + ROOM && o.bottom() > r.top() - ROOM)
        .map(|o| o.left())
        .fold(f32::INFINITY, f32::min);
    let by = r.right() + ACROSS * 0.6 - nearest;
    if by.is_finite() && by > 0.0 {
        let by = (by / STEP).ceil() * STEP;
        for k in right {
            if let Some(p) = places.get_mut(&k) {
                p.x += by;
            }
        }
    }
    push_down(places, sizes, new);
}

/// Moves what `k` overlaps out of its way, downwards, and what that overlaps.
pub fn push_down(places: &mut Places, sizes: &Sizes, k: Key) {
    let mut settled = vec![k];
    for _ in 0..places.len() {
        let hit = places.keys().copied().filter(|o| !settled.contains(o)).find_map(|o| {
            let r = rect(places, sizes, o)?;
            let by =
                settled.iter().filter_map(|s| rect(places, sizes, *s)).find(|s| s.expand(ROOM * 0.5).intersects(r))?;
            Some((o, by.bottom() + ROOM))
        });
        let Some((o, y)) = hit else { break };
        if let Some(p) = places.get_mut(&o) {
            p.y = (y / STEP).ceil() * STEP;
        }
        settled.push(o);
    }
}

/// Lines a dragged module up with the others: how far to move it, and the
/// guides to draw (an x to stand at, a y).
pub fn guides(moving: Rect, others: &[Rect], reach: f32) -> (Vec2, Option<f32>, Option<f32>) {
    let best = |edges: [f32; 3], theirs: &dyn Fn(&Rect) -> [f32; 3]| {
        let mut best: Option<(f32, f32)> = None;
        for o in others {
            for a in edges {
                for b in theirs(o) {
                    let d = b - a;
                    if d.abs() <= reach && best.is_none_or(|(e, _)| d.abs() < e.abs()) {
                        best = Some((d, b));
                    }
                }
            }
        }
        best
    };
    let x = best([moving.left(), moving.center().x, moving.right()], &|r| [r.left(), r.center().x, r.right()]);
    let y = best([moving.top(), moving.center().y, moving.bottom()], &|r| [r.top(), r.center().y, r.bottom()]);
    (Vec2::new(x.map_or(0.0, |v| v.0), y.map_or(0.0, |v| v.0)), x.map(|v| v.1), y.map(|v| v.1))
}

/// The module an arrow key goes to from `at`: the nearest one that way.
pub fn step_to(rects: &[(Key, Rect)], from: Option<Key>, way: Vec2) -> Option<Key> {
    let Some(r) = from.and_then(|k| rects.iter().find(|(o, _)| *o == k)).map(|(_, r)| *r) else {
        // Nothing yet: the first one, top left.
        return rects
            .iter()
            .min_by(|a, b| (a.1.left() + a.1.top()).total_cmp(&(b.1.left() + b.1.top())))
            .map(|(k, _)| *k);
    };
    let cost = |o: &Rect| {
        let d = o.center() - r.center();
        let along = d.dot(way);
        let aside = (d - way * along).length();
        (along > 1.0 && aside < along * 3.0 + 200.0).then_some(along + aside * 2.0)
    };
    let all = rects.iter().filter(|(k, _)| Some(*k) != from).filter_map(|(k, o)| Some((*k, cost(o)?)));
    all.min_by(|a, b| a.1.total_cmp(&b.1)).map(|(k, _)| k)
}

/// The least and most the view zooms.
pub const ZOOM: (f32, f32) = (0.12, 2.0);

/// The view: which point of the bench is in the window's middle, how close.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub at: Pos2,
    pub zoom: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Camera { at: Pos2::ZERO, zoom: 1.0 }
    }
}

impl Camera {
    pub fn to_screen(&self, view: Rect, p: Pos2) -> Pos2 {
        view.center() + (p - self.at) * self.zoom
    }

    pub fn to_bench(&self, view: Rect, p: Pos2) -> Pos2 {
        self.at + (p - view.center()) / self.zoom
    }

    pub fn rect(&self, view: Rect, r: Rect) -> Rect {
        Rect::from_min_max(self.to_screen(view, r.min), self.to_screen(view, r.max))
    }

    /// Zooms by `by`, holding what is under `about` still.
    pub fn zoomed(&self, view: Rect, about: Pos2, by: f32) -> Camera {
        let zoom = (self.zoom * by).clamp(ZOOM.0, ZOOM.1);
        let held = self.to_bench(view, about);
        Camera { at: held - (about - view.center()) / zoom, zoom }
    }

    /// All of `r` in `view`, never closer than life size.
    pub fn fit(view: Rect, r: Rect) -> Camera {
        let room = (view.size() - Vec2::new(120.0, 110.0)).max(Vec2::splat(80.0));
        let zoom = (room.x / r.width().max(1.0)).min(room.y / r.height().max(1.0)).clamp(ZOOM.0, 1.0);
        Camera { at: r.center(), zoom }
    }
}
