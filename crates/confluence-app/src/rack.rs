//! The Devices screen's layout: a section's devices as units side by side, its
//! free positions as a block of small bays beside or under them, blanking
//! plates over what is left, the order a dragged unit would land in, and
//! section sizes. Pure, so it can be tested without a window.

use eframe::egui::{Pos2, Rect, Vec2};
use serde::{Deserialize, Serialize};

/// Between units and between bays, both ways.
pub const GAP: f32 = 8.0;
const BAY_GAP: f32 = 6.0;
/// A bay is at least this wide, and at most [`BAY_MAX_W`].
pub const BAY_W: f32 = 92.0;
const BAY_MAX_W: f32 = 148.0;
/// A unit is stretched by at most this much to fill its row.
const STRETCH: f32 = 1.6;
/// A hole narrower than this stays a hole: no plate goes over it.
const LEAST_PLATE: f32 = 56.0;

/// Where everything in a section's bed goes, from its top-left corner.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// One per unit, in order.
    pub units: Vec<Rect>,
    /// One per free position, in order.
    pub bays: Vec<Rect>,
    /// Plates over the rest.
    pub plates: Vec<Rect>,
    pub height: f32,
}

/// Units of `widths` in rows across `room`, each row stretched to fill it as
/// far as it may; and how many rows.
fn rows_of(widths: &[f32], room: f32, unit_h: f32) -> (Vec<Rect>, usize) {
    let mut out = Vec::with_capacity(widths.len());
    let (mut at, mut row) = (0, 0);
    while at < widths.len() {
        let (mut n, mut used) = (0, 0.0);
        while at + n < widths.len() {
            let w = widths[at + n].min(room);
            let need = if n == 0 { w } else { used + GAP + w };
            if n > 0 && need > room + 0.01 {
                break;
            }
            used = need;
            n += 1;
        }
        let gaps = GAP * (n - 1) as f32;
        let k = ((room - gaps) / (used - gaps).max(1.0)).clamp(1.0, STRETCH);
        let mut x = 0.0;
        for w in &widths[at..at + n] {
            let w = w.min(room) * k;
            out.push(Rect::from_min_size(Pos2::new(x, row as f32 * (unit_h + GAP)), Vec2::new(w, unit_h)));
            x += w + GAP;
        }
        at += n;
        row += 1;
    }
    (out, row)
}

/// Lays out a section `room` wide: units of `widths` (their least) and
/// `unit_h`, and `bays` free positions of `bay_h`. The bays stand beside the
/// units where they fit there without making the section taller.
pub fn plan(room: f32, widths: &[f32], unit_h: f32, bays: usize, bay_h: f32) -> Plan {
    let height_of = |rows: usize| rows as f32 * unit_h + rows.saturating_sub(1) as f32 * GAP;
    let widest = widths.iter().copied().fold(0.0, f32::max);
    if !widths.is_empty() && bays > 0 {
        for cols in 1..=bays {
            let block = cols as f32 * (BAY_W + BAY_GAP) - BAY_GAP;
            let left = room - block - GAP;
            if left < widest || left < room * 0.45 {
                break;
            }
            let (units, rows) = rows_of(widths, left, unit_h);
            let height = height_of(rows);
            let fit = ((height + BAY_GAP) / (bay_h + BAY_GAP)).floor() as usize;
            if fit * cols < bays {
                continue;
            }
            // The block fills the height it stands beside.
            let deep = bays.div_ceil(cols);
            let h = ((height + BAY_GAP) / fit.max(1) as f32 - BAY_GAP).max(bay_h);
            let used = units.iter().map(|r| r.right()).fold(0.0, f32::max);
            let wide = ((room - used - GAP + BAY_GAP) / cols as f32 - BAY_GAP).min(BAY_MAX_W);
            let x0 = room - cols as f32 * (wide + BAY_GAP) + BAY_GAP;
            let at: Vec<Rect> = (0..bays)
                .map(|i| {
                    let p = Pos2::new(x0 + (i % cols) as f32 * (wide + BAY_GAP), (i / cols) as f32 * (h + BAY_GAP));
                    Rect::from_min_size(p, Vec2::new(wide, h))
                })
                .collect();
            let mut plates = holes(&units, x0 - GAP, rows, unit_h);
            let foot = deep as f32 * (h + BAY_GAP);
            if height - foot > LEAST_PLATE * 0.5 {
                plates.push(Rect::from_min_max(Pos2::new(x0, foot), Pos2::new(room, height)));
            }
            return Plan { units, bays: at, plates, height };
        }
    }
    let (units, rows) = rows_of(widths, room, unit_h);
    let top = if rows > 0 { height_of(rows) + if bays > 0 { GAP } else { 0.0 } } else { 0.0 };
    let most = (((room + BAY_GAP) / (BAY_W + BAY_GAP)).floor() as usize).clamp(1, bays.max(1));
    // As many rows as that takes, all as full as each other.
    let cols = bays.div_ceil(bays.div_ceil(most).max(1)).max(1);
    let wide = ((room + BAY_GAP) / cols as f32 - BAY_GAP).min(BAY_MAX_W);
    let at: Vec<Rect> = (0..bays)
        .map(|i| {
            let p = Pos2::new((i % cols) as f32 * (wide + BAY_GAP), top + (i / cols) as f32 * (bay_h + BAY_GAP));
            Rect::from_min_size(p, Vec2::new(wide, bay_h))
        })
        .collect();
    let height = at.last().map_or(top, |r| r.bottom()).max(if rows > 0 { top } else { bay_h });
    Plan { plates: holes(&units, room, rows, unit_h), units, bays: at, height }
}

/// What each row of `units` leaves open before `right`.
fn holes(units: &[Rect], right: f32, rows: usize, unit_h: f32) -> Vec<Rect> {
    (0..rows)
        .filter_map(|row| {
            let y = row as f32 * (unit_h + GAP);
            let end = units.iter().filter(|r| (r.top() - y).abs() < 0.5).map(|r| r.right()).fold(0.0, f32::max);
            let hole = Rect::from_min_max(Pos2::new(end + GAP, y), Pos2::new(right, y + unit_h));
            (hole.width() >= LEAST_PLATE).then_some(hole)
        })
        .collect()
}

/// The order with `dragged` moved to where the pointer `at` is over the
/// trays as shown (`rects`, one per key of `order`): before the tray under
/// (or nearest) it when left of that tray's centre, else after it. Over its
/// own slot, in a gap or off the trays, nothing moves, so nothing flickers.
pub fn drop_order(order: &[String], dragged: &str, rects: &[Rect], at: Pos2) -> Vec<String> {
    let Some(from) = order.iter().position(|k| k == dragged) else { return order.to_vec() };
    if rects.get(from).is_some_and(|r| r.contains(at)) {
        return order.to_vec();
    }
    let mut others: Vec<String> = Vec::with_capacity(order.len());
    let mut shown: Vec<Rect> = Vec::with_capacity(order.len());
    for (i, k) in order.iter().enumerate() {
        if i != from {
            others.push(k.clone());
            shown.push(rects.get(i).copied().unwrap_or(Rect::NOTHING));
        }
    }
    // Only over another tray, or below them all (the end): in a hole, a gap
    // or off the bed the nearest tray would change with every reflow.
    let over = shown.iter().any(|r| r.contains(at));
    let below = shown.iter().all(|r| at.y > r.bottom());
    if !over && !below {
        return order.to_vec();
    }
    let to = crate::arrange::drop_index(&shown, at).min(others.len());
    others.insert(to, order[from].clone());
    others
}

/// How big a section's trays are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SectionSize {
    #[default]
    Full,
    Compact,
    Collapsed,
}

impl SectionSize {
    /// Full, then compact, then collapsed, then full again.
    pub fn next(self) -> SectionSize {
        match self {
            SectionSize::Full => SectionSize::Compact,
            SectionSize::Compact => SectionSize::Collapsed,
            SectionSize::Collapsed => SectionSize::Full,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            SectionSize::Full => "full",
            SectionSize::Compact => "compact",
            SectionSize::Collapsed => "collapsed",
        }
    }

    /// The height of a unit, and of a bay (`None`: the section shows none).
    pub fn heights(self) -> Option<(f32, f32)> {
        match self {
            SectionSize::Full => Some((148.0, 32.0)),
            SectionSize::Compact => Some((44.0, 22.0)),
            SectionSize::Collapsed => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;

    /// Nothing overlaps, and nothing leaves the bed.
    fn sound(p: &Plan, room: f32) {
        let all: Vec<Rect> = p.units.iter().chain(&p.bays).chain(&p.plates).copied().collect();
        let bed = Rect::from_min_size(Pos2::ZERO, Vec2::new(room, p.height)).expand(0.1);
        for (i, a) in all.iter().enumerate() {
            assert!(bed.contains_rect(*a), "{a:?} is outside {bed:?}");
            for b in &all[i + 1..] {
                assert!(!a.shrink(0.2).intersects(b.shrink(0.2)), "{a:?} over {b:?}");
            }
        }
    }

    #[test]
    fn free_positions_take_one_compact_block_and_never_make_a_section_taller_than_its_units() {
        // One interface and seven free ASIO positions.
        let p = plan(1500.0, &[380.0], 148.0, 7, 32.0);
        sound(&p, 1500.0);
        assert_eq!(p.height, 148.0, "the bays stand beside the unit");
        assert!(p.bays.iter().all(|b| b.left() > p.units[0].right()));
        assert_eq!(p.plates.len(), 1, "and a plate covers the rest: {p:?}");
        // Nothing in it: a row or two of bays, not a wall.
        let p = plan(1000.0, &[], 148.0, 16, 32.0);
        sound(&p, 1000.0);
        assert!(p.height <= 80.0, "{}", p.height);
        // The narrowest window: they go under.
        let p = plan(420.0, &[380.0, 300.0], 148.0, 6, 32.0);
        sound(&p, 420.0);
        assert!(p.bays.iter().all(|b| b.top() > p.units[1].bottom()));
        for room in [420.0, 640.0, 1000.0, 1500.0, 1760.0] {
            for units in 0..6 {
                for bays in [0, 1, 4, 13] {
                    let widths: Vec<f32> = (0..units).map(|i| 280.0 + 90.0 * (i % 3) as f32).collect();
                    let p = plan(room, &widths, 148.0, bays, 32.0);
                    sound(&p, room);
                    assert_eq!((p.units.len(), p.bays.len()), (units, bays));
                }
            }
        }
    }

    #[test]
    fn units_stretch_to_fill_their_row_but_not_past_reason() {
        let p = plan(1000.0, &[300.0, 300.0, 300.0], 148.0, 0, 32.0);
        assert!((p.units[2].right() - 1000.0).abs() < 0.1, "the row is full");
        let p = plan(1700.0, &[300.0], 148.0, 0, 32.0);
        assert!((p.units[0].width() - 480.0).abs() < 0.1, "one small device is not a metre wide");
        let p = plan(400.0, &[900.0], 148.0, 0, 32.0);
        assert_eq!(p.units[0].width(), 400.0, "never wider than the bed");
    }

    #[test]
    fn a_dragged_tray_drops_beside_the_tray_under_the_pointer_wide_or_not() {
        let order: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        // a: 0..100, b (two columns): 110..320, c: 330..430.
        let rects = [
            Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 50.0)),
            Rect::from_min_max(pos2(110.0, 0.0), pos2(320.0, 50.0)),
            Rect::from_min_max(pos2(330.0, 0.0), pos2(430.0, 50.0)),
        ];
        let keys = |v: Vec<String>| v.join("");
        assert_eq!(keys(drop_order(&order, "a", &rects, pos2(40.0, 20.0))), "abc", "over its own slot");
        assert_eq!(keys(drop_order(&order, "a", &rects, pos2(150.0, 20.0))), "abc", "left half of the wide tray");
        assert_eq!(keys(drop_order(&order, "a", &rects, pos2(280.0, 20.0))), "bac", "right half of the wide tray");
        assert_eq!(keys(drop_order(&order, "a", &rects, pos2(420.0, 20.0))), "bca", "past the last");
        assert_eq!(keys(drop_order(&order, "c", &rects, pos2(30.0, 20.0))), "cab", "left half of the first");
        assert_eq!(keys(drop_order(&order, "c", &rects, pos2(200.0, 20.0))), "acb", "left half of the wide tray");
        assert_eq!(keys(drop_order(&order, "x", &rects, pos2(0.0, 0.0))), "abc", "an unknown tray");
    }

    #[test]
    fn a_drag_over_an_empty_cell_or_a_gap_moves_nothing() {
        // Two columns: a b / c _ / d d (d is two wide and wraps, leaving a hole).
        let order: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        let rects: Vec<Rect> = [(0, 0, 100.0), (0, 1, 100.0), (1, 0, 100.0), (2, 0, 208.0)]
            .iter()
            .map(|&(r, c, w)| Rect::from_min_size(pos2(c as f32 * 108.0, r as f32 * 58.0), Vec2::new(w, 50.0)))
            .collect();
        let keys = |v: Vec<String>| v.join("");
        assert_eq!(keys(drop_order(&order, "a", &rects, pos2(150.0, 80.0))), "abcd", "the hole beside c");
        assert_eq!(keys(drop_order(&order, "a", &rects, pos2(104.0, 20.0))), "abcd", "the gap between a and b");
        assert_eq!(keys(drop_order(&order, "a", &rects, pos2(-30.0, 80.0))), "abcd", "left of the bed");
        assert_eq!(keys(drop_order(&order, "a", &rects, pos2(150.0, 200.0))), "bcda", "below every tray: the end");
        assert_eq!(keys(drop_order(&order, "a", &rects, pos2(160.0, 20.0))), "bacd", "over b's right half");
    }

    #[test]
    fn sections_cycle_full_compact_collapsed() {
        assert_eq!(SectionSize::default(), SectionSize::Full);
        assert_eq!(SectionSize::Full.next(), SectionSize::Compact);
        assert_eq!(SectionSize::Compact.next(), SectionSize::Collapsed);
        assert_eq!(SectionSize::Collapsed.next(), SectionSize::Full);
        assert_eq!(SectionSize::Compact.word(), "compact");
        let (full, compact) = (SectionSize::Full.heights().unwrap(), SectionSize::Compact.heights().unwrap());
        assert!(compact.0 < full.0 && compact.1 < full.1);
        assert_eq!(SectionSize::Collapsed.heights(), None);
    }
}
