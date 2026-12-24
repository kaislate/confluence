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

/// How many cells a group's tiles take, and how many columns at least.
fn cells(g: &Group, sizes: &[u8]) -> (usize, usize) {
    let spans = g.plugins.iter().map(|i| span(sizes.get(*i).copied().unwrap_or(0)));
    spans.fold((0, 1), |(n, least), (w, h)| (n + w * h, least.max(w)))
}

fn plot_width(cols: usize) -> f32 {
    cols as f32 * PITCH.x - GAP + 2.0 * PAD
}

/// Fits the groups' tiles in a wall `width` wide: shelves of plots about
/// equally high, each shelf stretched to the wall's whole width.
pub fn pack(groups: &[Group], sizes: &[u8], width: f32) -> Wall {
    let need: Vec<(usize, usize)> = groups.iter().map(|g| cells(g, sizes)).collect();
    let most = (((width - 2.0 * PAD + GAP) / PITCH.x) as usize).max(1);
    let mut out = Wall::default();
    let (mut from, mut top) = (0, 0.0);
    while from < groups.len() {
        // The shelf height that wastes the least, not too flat nor too tall.
        let lowest = need[from].0.div_ceil(most.max(need[from].1));
        let mut best = (f32::INFINITY, Vec::new());
        for high in lowest..=lowest.max(9) {
            let (mut cols, mut used, mut full) = (Vec::new(), 0.0, 0);
            for (n, least) in &need[from..] {
                let c = n.div_ceil(high).max(*least);
                let w = plot_width(c) + if cols.is_empty() { 0.0 } else { STREET };
                if !cols.is_empty() && used + w > width {
                    break;
                }
                used += w;
                full += n;
                cols.push(c);
            }
            let last = from + cols.len() == groups.len();
            let empty = 1.0 - full as f32 * PITCH.x / (width.max(used) * high as f32);
            let odd = (high as f32 - 4.5).abs() * 0.03 + if last { 0.0 } else { (width - used).max(0.0) / width };
            if empty + odd < best.0 {
                best = (empty + odd, cols);
            }
        }
        let cols = best.1;
        let used: f32 = cols.iter().map(|c| plot_width(*c)).sum::<f32>() + STREET * (cols.len() - 1) as f32;
        let wider = (width - used).max(0.0) / cols.iter().sum::<usize>() as f32;
        let wide = PITCH.x + wider.min(PITCH.x * 0.6);
        let plots: Vec<Plot> = cols.iter().enumerate().map(|(k, c)| Plot::new(&groups[from + k], sizes, *c)).collect();
        let rows = plots.iter().map(|p| p.rows).max().unwrap_or(1);
        let high = rows as f32 * PITCH.y - GAP;
        let mut left = 0.0;
        for (k, plot) in plots.iter().enumerate() {
            // Plots with fewer rows have somewhat higher tiles.
            let tall = ((high + GAP) / plot.rows as f32).min(PITCH.y * 1.4);
            let min = Pos2::new(left, top);
            let size = Vec2::new(cols[k] as f32 * wide - GAP + 2.0 * PAD, high + PLATE + 2.0 * PAD);
            out.plots.push(Rect::from_min_size(min, size));
            let inner = min + Vec2::new(PAD, PLATE + PAD);
            out.tiles.extend(plot.tiles.iter().map(|(plugin, r)| Tile {
                plugin: *plugin,
                plot: from + k,
                rect: Rect::from_min_max(
                    inner + Vec2::new(r.min.x * wide, r.min.y * tall),
                    inner + Vec2::new(r.max.x * wide - GAP, r.max.y * tall - GAP),
                ),
            }));
            left += size.x + STREET;
            out.size = out.size.max((min + size).to_vec2());
        }
        top += high + PLATE + 2.0 * PAD + STREET;
        from += cols.len();
    }
    out
}

/// The width at which the packed wall has the proportions of `view`.
pub fn width_for(groups: &[Group], sizes: &[u8], view: Vec2) -> f32 {
    let aspect = (view.x / view.y.max(1.0)).clamp(0.4, 4.0);
    let area: f32 = groups.iter().map(|g| cells(g, sizes).0 as f32 * PITCH.x * PITCH.y * 1.25).sum();
    let mut best = ((area * aspect).sqrt(), f32::INFINITY);
    for k in [0.8, 0.9, 1.0, 1.1, 1.2, 1.35] {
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

/// One group's tiles, in cells.
struct Plot {
    rows: usize,
    tiles: Vec<(usize, Rect)>,
}

impl Plot {
    fn new(g: &Group, sizes: &[u8], cols: usize) -> Plot {
        let size_of = |i: usize| sizes.get(i).copied().unwrap_or(0);
        let mut order = g.plugins.clone();
        // Large ones first: small ones fill what they leave.
        order.sort_by_key(|i| std::cmp::Reverse(size_of(*i)));
        let mut taken: Vec<Vec<bool>> = Vec::new();
        let mut placed: Vec<(usize, usize, usize, usize, usize)> = Vec::with_capacity(order.len());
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
            placed.push((i, at, row, w, h));
        }
        let cell =
            |x: f32, y: usize, w: f32, h: usize| Rect::from_min_size(Pos2::new(x, y as f32), Vec2::new(w, h as f32));
        let mut tiles: Vec<(usize, Rect)> =
            placed.iter().map(|(i, x, y, w, h)| (*i, cell(*x as f32, *y, *w as f32, *h))).collect();
        // What is left at the end of a row is shared by the tiles before it.
        for (row, taken) in taken.iter().enumerate() {
            let end = cols - taken.iter().rev().take_while(|t| !**t).count();
            if end == cols {
                continue;
            }
            let mut run: Vec<usize> = Vec::new();
            let mut left = end;
            while let Some(t) = placed.iter().position(|p| p.2 == row && p.4 == 1 && p.1 + p.3 == left) {
                run.push(t);
                left = placed[t].1;
            }
            let k = ((cols - left) as f32 / (end - left).max(1) as f32).min(2.4);
            for t in run {
                let (_, x, y, w, h) = placed[t];
                tiles[t].1 = cell(left as f32 + (x - left) as f32 * k, y, w as f32 * k, h);
            }
        }
        Plot { rows: taken.len().max(1), tiles }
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
    fn shelves_leave_little_of_the_wall_empty() {
        let g = groups(&[42, 31, 27, 24, 21, 18, 16, 14, 13, 12, 11, 10, 9, 8, 7, 6, 6, 5, 5, 4, 4, 3, 3, 2, 1, 1]);
        let sizes: Vec<u8> = (0..310).map(|i| (i % 6 == 0) as u8 + (i % 24 == 0) as u8).collect();
        for width in [760.0, 1280.0, 2060.0] {
            let w = pack(&g, &sizes, width);
            let used: f32 = w.plots.iter().map(|p| p.area()).sum();
            let whole = w.size.x * w.size.y;
            assert!(used / whole > 0.84, "{width}: {} of {whole}", used);
        }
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
        let w = pack(&groups(&[9]), &[0; 9], 400.0);
        let (right, down) = (step(&w.tiles, 0, Vec2::X).unwrap(), step(&w.tiles, 0, Vec2::Y).unwrap());
        assert_eq!(w.tiles[right].rect.top(), w.tiles[0].rect.top());
        assert_eq!(w.tiles[down].rect.left(), w.tiles[0].rect.left());
        assert_eq!(step(&w.tiles, right, -Vec2::X), Some(0));
        assert_eq!(step(&w.tiles, 0, -Vec2::X), None);
    }
}
