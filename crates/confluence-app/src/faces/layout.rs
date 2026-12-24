//! Where everything on a faceplate goes: the screen, the groups of controls
//! and their cells, for whatever width the rack has. Pure geometry, measured
//! from the body's top-left corner.

use eframe::egui::{Pos2, Rect, Vec2};

/// Where a faceplate's screen stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Form {
    /// Across the whole plate, the controls under it.
    Top,
    /// On the left, taking this much of the width.
    Left(f32),
    /// On the right, taking this much of the width.
    Right(f32),
}

/// Between the screen and the controls, and between rows of controls.
pub const GAP: f32 = 10.0;
/// The room a group's engraved title takes.
pub const TITLE_H: f32 = 16.0;
/// A group's own margin left and right of its controls.
const GROUP_PAD: f32 = 5.0;
/// Between groups in a row.
const GROUP_GAP: f32 = 6.0;
/// A body narrower than this always has its screen on top.
const SIDE_BY_SIDE: f32 = 520.0;
/// The narrowest a screen beside the controls gets.
const SCREEN_MIN: f32 = 200.0;

/// Controls that belong together, before they are placed.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// The engraved title; empty for none.
    pub title: &'static str,
    /// Each control's parameter id and the size of its cell.
    pub cells: Vec<(u32, Vec2)>,
}

/// A placed group: its title's strip and its controls' cells.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub title: &'static str,
    /// The strip the title is engraved in (empty when there is none).
    pub head: Rect,
    pub cells: Vec<(u32, Rect)>,
}

/// A laid-out faceplate body.
#[derive(Clone, Debug, PartialEq)]
pub struct Arranged {
    pub height: f32,
    pub screen: Rect,
    pub groups: Vec<Placed>,
}

/// Lays a body out over `width`: the screen at least `screen_h` high where
/// `form` puts it, the groups in as many rows as they need.
pub fn arrange(form: Form, screen_h: f32, blocks: &[Block], width: f32) -> Arranged {
    let share = match form {
        Form::Left(f) | Form::Right(f) if width >= SIDE_BY_SIDE => f,
        _ => {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, screen_h));
            let (groups, h) = flow(blocks, width);
            let down = Vec2::new(0.0, screen_h + GAP);
            let height = if h > 0.0 { screen_h + GAP + h } else { screen_h };
            return Arranged { height, screen, groups: moved(groups, down) };
        }
    };
    // Give the controls a little more room if that saves them a row.
    let try_share = |f: f32| {
        let screen_w = (width * f).max(SCREEN_MIN);
        let room = width - screen_w - GAP;
        (screen_w, room, flow(blocks, room))
    };
    let mut best = try_share(share);
    for less in [0.05, 0.10, 0.15] {
        let next = try_share(share - less);
        if best.2 .1 > screen_h && next.2 .1 < best.2 .1 {
            best = next;
        }
    }
    let (screen_w, room, (groups, controls_h)) = best;
    let height = controls_h.max(screen_h);
    let (screen_x, controls_x) = if matches!(form, Form::Left(_)) { (0.0, screen_w + GAP) } else { (room + GAP, 0.0) };
    let screen = Rect::from_min_size(Pos2::new(screen_x, 0.0), Vec2::new(screen_w, height));
    let down = Vec2::new(controls_x, (height - controls_h) / 2.0);
    Arranged { height, screen, groups: moved(groups, down) }
}

fn moved(groups: Vec<Placed>, by: Vec2) -> Vec<Placed> {
    let cell = |(id, r): (u32, Rect)| (id, r.translate(by));
    groups
        .into_iter()
        .map(|g| Placed { head: g.head.translate(by), cells: g.cells.into_iter().map(cell).collect(), ..g })
        .collect()
}

/// A block's cells broken into lines no wider than `room`.
fn lines(block: &Block, room: f32) -> Vec<Vec<(u32, Vec2)>> {
    let mut out: Vec<Vec<(u32, Vec2)>> = vec![Vec::new()];
    let mut x = 0.0;
    for (id, size) in &block.cells {
        if x > 0.0 && x + size.x > room {
            out.push(Vec::new());
            x = 0.0;
        }
        x += size.x;
        if let Some(line) = out.last_mut() {
            line.push((*id, *size));
        }
    }
    out
}

fn line_width(line: &[(u32, Vec2)]) -> f32 {
    line.iter().map(|c| c.1.x).sum()
}

fn line_height(line: &[(u32, Vec2)]) -> f32 {
    line.iter().fold(0.0, |m, c| m.max(c.1.y))
}

/// Places `blocks` left to right in rows across `width`, sharing out what is
/// left of each row between them; returns them with the height they take.
fn flow(blocks: &[Block], width: f32) -> (Vec<Placed>, f32) {
    struct Measured {
        title: &'static str,
        lines: Vec<Vec<(u32, Vec2)>>,
        width: f32,
    }
    let measure = |b: &Block| {
        let lines = lines(b, width - 2.0 * GROUP_PAD);
        let w = lines.iter().map(|l| line_width(l)).fold(0.0, f32::max) + 2.0 * GROUP_PAD;
        Measured { title: b.title, lines, width: w }
    };
    let mut rows: Vec<Vec<Measured>> = Vec::new();
    let mut x = f32::INFINITY;
    for m in blocks.iter().filter(|b| !b.cells.is_empty()).map(measure) {
        if x + GROUP_GAP + m.width > width {
            rows.push(Vec::new());
            x = -GROUP_GAP;
        }
        x += GROUP_GAP + m.width;
        if let Some(row) = rows.last_mut() {
            row.push(m);
        }
    }
    let mut out = Vec::new();
    let mut top = 0.0;
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            top += GAP;
        }
        let head = if row.iter().any(|m| !m.title.is_empty()) { TITLE_H } else { 0.0 };
        let taken: f32 = row.iter().map(|m| m.width).sum::<f32>() + GROUP_GAP * (row.len() - 1) as f32;
        let spare = ((width - taken) / row.len() as f32).max(0.0);
        let body = row.iter().map(|m| m.lines.iter().map(|l| line_height(l)).sum::<f32>()).fold(0.0, f32::max);
        let mut left = 0.0;
        for m in row {
            let w = m.width + spare;
            let own: f32 = m.lines.iter().map(|l| line_height(l)).sum();
            let mut y = top + head + (body - own) / 2.0;
            let mut cells = Vec::new();
            for line in &m.lines {
                let h = line_height(line);
                // Controls keep close: only so much of the spare room goes
                // between them, the rest stands at the sides.
                let free = w - 2.0 * GROUP_PAD - line_width(line);
                let between = (free / (line.len() + 1) as f32).min(14.0);
                let mut cx = left + (w - line_width(line) - between * (line.len() - 1) as f32) / 2.0;
                for (id, size) in line {
                    let at = Pos2::new(cx, y + (h - size.y) / 2.0);
                    cells.push((*id, Rect::from_min_size(at, *size)));
                    cx += size.x + between;
                }
                y += h;
            }
            let title_h = if m.title.is_empty() { 0.0 } else { TITLE_H };
            let strip = Rect::from_min_size(Pos2::new(left, top), Vec2::new(w, title_h));
            out.push(Placed { title: m.title, head: strip, cells });
            left += w + GROUP_GAP;
        }
        top += head + body;
    }
    (out, top)
}

/// Whether nothing in `a` overlaps anything else or leaves the body.
#[cfg(test)]
pub fn is_tidy(a: &Arranged, width: f32) -> Result<(), String> {
    let body = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, a.height)).expand(0.01);
    let mut rects = vec![("screen".to_string(), a.screen)];
    for g in &a.groups {
        rects.push((format!("title {}", g.title), g.head));
        rects.extend(g.cells.iter().map(|(id, r)| (format!("control {id}"), *r)));
    }
    for (i, (what, r)) in rects.iter().enumerate() {
        if !body.contains_rect(*r) {
            return Err(format!("{what} leaves the plate: {r:?} in {body:?}"));
        }
        for (other, o) in &rects[i + 1..] {
            let shared = r.intersect(*o);
            if shared.width() > 0.01 && shared.height() > 0.01 {
                return Err(format!("{what} overlaps {other}: {r:?}, {o:?}"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(n: &[usize]) -> Vec<Block> {
        let mut id = 0;
        n.iter()
            .map(|n| Block {
                title: "Group",
                cells: (0..*n)
                    .map(|_| {
                        id += 1;
                        (id, Vec2::new(78.0, 96.0))
                    })
                    .collect(),
            })
            .collect()
    }

    #[test]
    fn nothing_overlaps_at_any_width() {
        for form in [Form::Top, Form::Left(0.5), Form::Right(0.45)] {
            for n in [&[1][..], &[4], &[3, 3, 2], &[2, 3, 3, 3, 2, 1, 1], &[14]] {
                for w in (300..1_500).step_by(37) {
                    let w = w as f32;
                    let a = arrange(form, 120.0, &blocks(n), w);
                    is_tidy(&a, w).unwrap_or_else(|e| panic!("{form:?} {n:?} at {w}: {e}"));
                    assert_eq!(a.groups.iter().map(|g| g.cells.len()).sum::<usize>(), n.iter().sum::<usize>());
                }
            }
        }
    }

    #[test]
    fn a_narrow_plate_puts_its_screen_on_top() {
        let wide = arrange(Form::Left(0.5), 120.0, &blocks(&[4]), 800.0);
        assert!(wide.screen.width() < 450.0 && wide.groups[0].cells[0].1.left() > wide.screen.right());
        let narrow = arrange(Form::Left(0.5), 120.0, &blocks(&[4]), 420.0);
        assert_eq!(narrow.screen.width(), 420.0);
        assert!(narrow.groups[0].cells[0].1.top() >= narrow.screen.bottom());
        let right = arrange(Form::Right(0.5), 120.0, &blocks(&[4]), 800.0);
        assert!(right.groups[0].cells[0].1.right() < right.screen.left());
    }

    #[test]
    fn the_screen_grows_to_its_controls() {
        let a = arrange(Form::Left(0.5), 100.0, &blocks(&[4, 4]), 700.0);
        assert_eq!(a.screen.height(), a.height, "no step between the two");
        assert!(a.height > 200.0, "two rows of knobs");
    }

    #[test]
    fn a_plate_without_controls_is_all_screen() {
        let a = arrange(Form::Top, 100.0, &[], 700.0);
        assert_eq!((a.height, a.screen.size()), (100.0, Vec2::new(700.0, 100.0)));
    }
}
