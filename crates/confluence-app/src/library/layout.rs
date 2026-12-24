//! Where every tile stands on the wall: each group's tiles packed in a plot
//! of its own, and the plots packed together. In the wall's own units, about
//! a point each at a comfortable size.

use eframe::egui::{Pos2, Rect, Vec2};

use super::model::Group;

pub const TILE: Vec2 = Vec2::new(112.0, 46.0);
pub const GAP: f32 = 6.0;
/// The nameplate over a plot, and the room round its tiles.
pub const PLATE: f32 = 26.0;
pub const PAD: f32 = 10.0;
/// Between plots.
const STREET: f32 = 14.0;
/// Plots are placed on columns this far apart.
const STEP: f32 = 16.0;

const PITCH: Vec2 = Vec2::new(TILE.x + GAP, TILE.y + GAP);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    pub plugin: usize,
    /// Its group.
    pub plot: usize,
    pub rect: Rect,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wall {
    /// In the order of the groups, then of their plugins.
    pub tiles: Vec<Tile>,
    pub plots: Vec<Rect>,
    pub size: Vec2,
}

/// A tile's columns and rows for its size.
fn span(size: u8) -> (usize, usize) {
    match size {
        0 => (1, 1),
        1 => (2, 1),
        _ => (2, 2),
    }
}

/// Fits the groups' tiles in a wall about `width` wide.
pub fn pack(groups: &[Group], sizes: &[u8], width: f32) -> Wall {
    let plots: Vec<Plot> = groups.iter().map(|g| Plot::new(g, sizes, width)).collect();
    let widest = plots.iter().map(|p| p.size.x).fold(0.0, f32::max);
    let steps = ((width.max(widest) + STREET) / STEP).ceil() as usize;
    let mut skyline = vec![0.0f32; steps.max(1)];
    let mut out = Wall::default();
    for (n, plot) in plots.iter().enumerate() {
        let wide = (((plot.size.x + STREET) / STEP).ceil() as usize).min(skyline.len());
        // The highest place it fits; further left when equal.
        let (at, top) = (0..=skyline.len() - wide)
            .map(|i| (i, skyline[i..i + wide].iter().copied().fold(0.0, f32::max)))
            .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
            .unwrap_or((0, 0.0));
        let min = Pos2::new(at as f32 * STEP, top);
        skyline[at..at + wide].fill(top + plot.size.y + STREET);
        let r = Rect::from_min_size(min, plot.size);
        out.plots.push(r);
        let inner = min + Vec2::new(PAD, PLATE + PAD);
        out.tiles.extend(plot.tiles.iter().map(|(plugin, r)| Tile {
            plugin: *plugin,
            plot: n,
            rect: r.translate(inner.to_vec2()),
        }));
        out.size = out.size.max(r.max.to_vec2());
    }
    out
}

/// The width at which the packed wall has the proportions of `view`.
pub fn width_for(groups: &[Group], sizes: &[u8], view: Vec2) -> f32 {
    let aspect = (view.x / view.y.max(1.0)).clamp(0.4, 4.0);
    let area: f32 = groups.iter().map(|g| Plot::new(g, sizes, f32::INFINITY).size).map(|s| (s.x + STREET) * (s.y + STREET)).sum();
    let mut best = ((area * aspect).sqrt(), f32::INFINITY);
    for k in [0.85, 0.95, 1.05, 1.15, 1.3] {
        let w = (area * aspect).sqrt() * k;
        let size = pack(groups, sizes, w).size;
        // How far apart the two shapes are, and how much wall is wasted.
        let miss = (size.x / view.x.max(1.0)).max(size.y / view.y.max(1.0));
        if miss < best.1 {
            best = (w, miss);
        }
    }
    best.0
}

struct Plot {
    size: Vec2,
    tiles: Vec<(usize, Rect)>,
}

impl Plot {
    fn new(g: &Group, sizes: &[u8], width: f32) -> Plot {
        let size_of = |i: usize| sizes.get(i).copied().unwrap_or(0);
        let mut order = g.plugins.clone();
        // Large ones first: small ones fill what they leave.
        order.sort_by_key(|i| std::cmp::Reverse(size_of(*i)));
        let cells: usize = order.iter().map(|i| span(size_of(*i))).map(|(w, h)| w * h).sum();
        let least = order.iter().map(|i| span(size_of(*i)).0).max().unwrap_or(1);
        // About three times as wide as it is high in tiles, so squarish to see.
        let ideal = (cells as f32 * 0.75).sqrt().round() as usize;
        let most = (((width - 2.0 * PAD + GAP) / PITCH.x) as usize).max(1);
        let cols = ideal.min(most).clamp(least, cells.max(least));
        let mut taken: Vec<Vec<bool>> = Vec::new();
        let mut tiles = Vec::with_capacity(order.len());
        let mut from = 0;
        for i in order {
            let (w, h) = span(size_of(i));
            let mut row = from;
            let at = loop {
                while taken.len() < row + h {
                    taken.push(vec![false; cols]);
                }
                let free = |c: &usize| (row..row + h).all(|r| (*c..c + w).all(|c| !taken[r][c]));
                if let Some(c) = (0..=cols - w).find(free) {
                    break c;
                }
                row += 1;
            };
            for r in &mut taken[row..row + h] {
                r[at..at + w].fill(true);
            }
            while taken.get(from).is_some_and(|r| r.iter().all(|t| *t)) {
                from += 1;
            }
            let min = Pos2::new(at as f32 * PITCH.x, row as f32 * PITCH.y);
            let size = Vec2::new(w as f32 * PITCH.x - GAP, h as f32 * PITCH.y - GAP);
            tiles.push((i, Rect::from_min_size(min, size)));
        }
        let rows = taken.len().max(1);
        // The last tiles of a plot stretch over what is left of their row.
        for t in 0..tiles.len() {
            let r: Rect = tiles[t].1;
            let (col, row) = ((r.left() / PITCH.x).round() as usize, (r.top() / PITCH.y).round() as usize);
            let (w, h) = (((r.width() + GAP) / PITCH.x).round() as usize, ((r.height() + GAP) / PITCH.y).round() as usize);
            let mut end = col + w;
            while end < cols && end < col + w + 1 && (row..row + h).all(|r| !taken[r][end]) {
                (row..row + h).for_each(|r| taken[r][end] = true);
                end += 1;
            }
            tiles[t].1.max.x = end as f32 * PITCH.x - GAP;
        }
        let size = Vec2::new(cols as f32 * PITCH.x - GAP + 2.0 * PAD, rows as f32 * PITCH.y - GAP + PLATE + 2.0 * PAD);
        Plot { size, tiles }
    }
}

/// The tile nearest to `from` in a direction (one of the four), by index.
pub fn step(tiles: &[Tile], from: usize, dir: Vec2) -> Option<usize> {
    let at = tiles.get(from)?.rect;
    let ahead = |t: &Tile| {
        let d = t.rect.center() - at.center();
        let along = d.dot(dir);
        // Off the line counts double, unless the two overlap sideways.
        let overlap = if dir.x != 0.0 {
            t.rect.y_range().intersects(at.y_range())
        } else {
            t.rect.x_range().intersects(at.x_range())
        };
        let off = (d - dir * along).length();
        (along > 1.0).then_some(along + off * if overlap { 0.4 } else { 2.5 })
    };
    let best = tiles.iter().enumerate().filter(|(i, _)| *i != from).filter_map(|(i, t)| Some((i, ahead(t)?)));
    best.min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Color32;

    fn groups(sizes: &[usize]) -> Vec<Group> {
        let mut next = 0;
        sizes
            .iter()
            .map(|n| {
                let plugins = (next..next + n).collect();
                next += n;
                Group { title: format!("{n}"), color: Color32::RED, plugins }
            })
            .collect()
    }

    #[test]
    fn tiles_never_overlap_and_stay_in_their_plots() {
        let g = groups(&[120, 40, 40, 9, 5, 3, 2, 1, 1, 1, 1]);
        let sizes: Vec<u8> = (0..223).map(|i| (i % 7 == 0) as u8 + (i % 21 == 0) as u8).collect();
        for width in [150.0, 700.0, 2200.0, 6000.0] {
            let w = pack(&g, &sizes, width);
            assert_eq!(w.tiles.len(), 223);
            for (i, t) in w.tiles.iter().enumerate() {
                assert!(w.plots[t.plot].contains_rect(t.rect), "{t:?}");
                for u in &w.tiles[i + 1..] {
                    assert!(!t.rect.shrink(0.5).intersects(u.rect), "{t:?} {u:?}");
                }
            }
            for (i, a) in w.plots.iter().enumerate() {
                assert!(w.plots[i + 1..].iter().all(|b| !a.intersects(*b)));
            }
        }
        assert_eq!(pack(&[], &[], 500.0), Wall::default());
    }

    #[test]
    fn the_wall_takes_the_window_s_shape() {
        let g = groups(&[60, 40, 30, 30, 20, 12, 8, 8, 6, 5, 4, 4, 3, 2, 2, 1, 1, 1]);
        let sizes = vec![0; 300];
        for view in [Vec2::new(1600.0, 700.0), Vec2::new(900.0, 900.0)] {
            let w = pack(&g, &sizes, width_for(&g, &sizes, view)).size;
            let (a, b) = (w.x / w.y, view.x / view.y);
            assert!(a / b > 0.55 && a / b < 1.8, "{w:?} for {view:?}");
        }
    }

    #[test]
    fn arrows_go_to_the_neighbour() {
        let w = pack(&groups(&[9]), &[0; 9], 2000.0);
        let (right, down) = (step(&w.tiles, 0, Vec2::X).unwrap(), step(&w.tiles, 0, Vec2::Y).unwrap());
        assert_eq!(w.tiles[right].rect.top(), w.tiles[0].rect.top());
        assert_eq!(w.tiles[down].rect.left(), w.tiles[0].rect.left());
        assert_eq!(step(&w.tiles, right, -Vec2::X), Some(0));
        assert_eq!(step(&w.tiles, 0, -Vec2::X), None);
    }
}
