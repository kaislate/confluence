//! The canvas's keys: what each does, and the sheet that shows them.

use eframe::egui::{
    self, Align2, Color32, Id, InputState, Key, Modifiers, Pos2, Rect, Sense, Ui, Vec2, WidgetInfo, WidgetType,
};

use super::pen::Pen;
use crate::gear::lit::Batch;
use crate::gear::paint;
use crate::gear::skins::GearSkin;

/// What a key asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    Delete,
    Mute,
    Invert,
    Bypass,
    /// Moves the selected cables' gain.
    Gain(f32),
    /// To the next module that way.
    Walk(Vec2),
    Open,
    Cancel,
    All,
    Duplicate,
    Add,
    Fit,
    /// The selection only.
    FitPicked,
    Tidy,
    Help,
    Zoom(f32),
    Health,
    /// The list of things to add, beside the bench.
    List,
}

/// What `key` does. `cable`: a cable is selected; `over`: the pointer is over
/// the bench, so Tab is not needed to get there.
pub fn command(key: Key, m: Modifiers, cable: bool, over: bool) -> Option<Cmd> {
    let ctrl = m.command || m.ctrl;
    if m.alt {
        return None;
    }
    let fine = if m.shift { 0.1 } else { 1.0 };
    Some(match key {
        Key::A if ctrl => Cmd::All,
        Key::D if ctrl => Cmd::Duplicate,
        Key::Plus | Key::Equals if ctrl => Cmd::Zoom(1.2),
        Key::Minus if ctrl => Cmd::Zoom(1.0 / 1.2),
        _ if ctrl => return None,
        Key::Delete | Key::Backspace => Cmd::Delete,
        Key::M => Cmd::Mute,
        Key::I => Cmd::Invert,
        Key::B => Cmd::Bypass,
        Key::ArrowUp | Key::ArrowRight if cable => Cmd::Gain(fine),
        Key::ArrowDown | Key::ArrowLeft if cable => Cmd::Gain(-fine),
        Key::Plus | Key::Equals if cable => Cmd::Gain(1.0),
        Key::Minus if cable => Cmd::Gain(-1.0),
        Key::ArrowUp => Cmd::Walk(Vec2::new(0.0, -1.0)),
        Key::ArrowDown => Cmd::Walk(Vec2::new(0.0, 1.0)),
        Key::ArrowLeft => Cmd::Walk(Vec2::new(-1.0, 0.0)),
        Key::ArrowRight => Cmd::Walk(Vec2::new(1.0, 0.0)),
        Key::Plus | Key::Equals => Cmd::Zoom(1.2),
        Key::Minus => Cmd::Zoom(1.0 / 1.2),
        Key::Enter => Cmd::Open,
        Key::Escape => Cmd::Cancel,
        Key::A => Cmd::Add,
        Key::Tab if over && !m.shift => Cmd::Add,
        Key::F if m.shift => Cmd::FitPicked,
        Key::F => Cmd::Fit,
        Key::L => Cmd::Tidy,
        Key::H => Cmd::Health,
        Key::P => Cmd::List,
        Key::F1 | Key::Questionmark => Cmd::Help,
        Key::Slash if m.shift => Cmd::Help,
        _ => return None,
    })
}

/// The commands pressed this frame. Keys in `taken` belong to something else
/// (a soundboard pad).
pub fn pressed(i: &InputState, cable: bool, over: bool, taken: &[Key]) -> Vec<Cmd> {
    let one = |e: &egui::Event| match e {
        egui::Event::Key { key, pressed: true, modifiers, repeat, .. } if !taken.contains(key) => {
            let c = command(*key, *modifiers, cable, over)?;
            // A held key moves a gain, the view or the selection, nothing else.
            let runs = matches!(c, Cmd::Gain(_) | Cmd::Walk(_) | Cmd::Zoom(_));
            (!*repeat || runs).then_some(c)
        }
        _ => None,
    };
    i.events.iter().filter_map(one).collect()
}

type Line = (&'static [&'static str], &'static str);

/// The sheet: three columns of titled lines.
const SHEET: [(&str, &[Line]); 6] = [
    (
        "PATCH",
        &[
            (&["Drag"], "jack to jack: connect"),
            (&["Shift", "Drag"], "the stereo pair; again: disconnect"),
            (&["Alt", "Drag"], "keep the cable for more"),
            (&["Drag"], "a plug: move it, or drop it to delete"),
            (&["Drop"], "a cable on the bench: add and connect"),
        ],
    ),
    (
        "IN BETWEEN",
        &[
            (&["A"], "or Enter: put an effect into the cable"),
            (&["+"], "on a cable: the same with the mouse"),
            (&["Shift", "Drag"], "a bus onto a cable: insert it"),
            (&["Del"], "a bus: removed, its path closed"),
        ],
    ),
    (
        "SELECTED CABLE",
        &[
            (&["\u{2191}", "\u{2193}"], "gain by 1 dB, with Shift 0.1 dB"),
            (&["+", "\u{2212}"], "gain by 1 dB"),
            (&["M"], "mute"),
            (&["I"], "invert"),
            (&["Del"], "delete"),
        ],
    ),
    (
        "MODULES",
        &[
            (&["\u{2190}", "\u{2191}", "\u{2193}", "\u{2192}"], "walk between them"),
            (&["Enter"], "open"),
            (&["M"], "mute"),
            (&["B"], "bypass the effects"),
            (&["Ctrl", "D"], "duplicate a bus"),
            (&["Del"], "remove a bus, hide a device"),
        ],
    ),
    (
        "ADD AND SELECT",
        &[
            (&["A"], "or Tab, or double-click: add"),
            (&["P"], "keep the list of plugins open"),
            (&["Ctrl", "A"], "select everything"),
            (&["Drag"], "on the bench: select a box"),
            (&["Shift", "Click"], "add to the selection"),
            (&["Esc"], "cancel, clear"),
        ],
    ),
    (
        "VIEW",
        &[
            (&["Ctrl", "Wheel"], "or + and \u{2212}: zoom"),
            (&["Space", "Drag"], "or middle button: move"),
            (&["F"], "fit all; Shift+F: the selection"),
            (&["L"], "tidy up"),
            (&["H"], "health: issues and outputs"),
            (&["Ctrl", "Z"], "undo; Ctrl+Y: redo"),
        ],
    ),
];

/// A key cap with `text`, its top left at `at`; how wide it is.
pub fn cap(pen: &Pen, at: Pos2, text: &str) -> f32 {
    let f = paint::font(pen.p.ctx(), "label-bold", 11.0);
    let w = (pen.p.layout_no_wrap(text.to_string(), f.clone(), pen.s.ink).size().x + 14.0).max(22.0);
    let r = Rect::from_min_size(at, Vec2::new(w, 20.0));
    if pen.lit() {
        let mut b = Batch::new();
        paint::lit_key(&mut b, r, 5.0, pen.s, 0.0, None);
        b.paint(pen.p);
    } else {
        pen.p.rect_filled(r, 5.0, pen.s.p1);
    }
    pen.p.text(r.center(), Align2::CENTER_CENTER, text, f, pen.s.ink);
    w
}

/// Draws the sheet over `area`; true when it was clicked away.
pub fn sheet(ui: &mut Ui, area: Rect, s: &GearSkin, k: f32) -> bool {
    let back = ui.interact(area, Id::new("flow-sheet"), Sense::click());
    back.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Close shortcuts"));
    let p = ui.painter().with_clip_rect(area);
    p.rect_filled(area, 0.0, Color32::from_black_alpha((165.0 * k) as u8));
    crate::gear::lit::dim(ui.ctx(), area, 1.0 - k);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
    child.set_opacity(k);
    let p = child.painter().clone();
    let columns = if area.width() > 940.0 { 3 } else { 2 };
    let (w, row, head) = (302.0, 27.0, 30.0);
    let rows = SHEET.len().div_ceil(columns);
    let tall = |r: usize| {
        let of = SHEET.iter().skip(r * columns).take(columns);
        of.map(|(_, l)| l.len()).max().unwrap_or(0) as f32 * row + head + 16.0
    };
    let size = Vec2::new(columns as f32 * w + 44.0, 66.0 + (0..rows).map(tall).sum::<f32>());
    let r = Rect::from_center_size(area.center() + Vec2::new(0.0, (1.0 - k) * 18.0), size);
    paint::floating(&p, r, s, 14);
    let pen = Pen { p: &p, z: 1.0, s };
    pen.text(r.min + Vec2::new(26.0, 32.0), Align2::LEFT_CENTER, "Shortcuts", 20.0, true, s.ink, 300.0);
    let close = Pos2::new(r.right() - 26.0, r.top() + 32.0);
    pen.text(close, Align2::RIGHT_CENTER, "Esc or click to close", 11.0, false, s.text(s.ink, 0.7), 200.0);
    let mut y = r.top() + 60.0;
    for line in 0..rows {
        for (c, (title, lines)) in SHEET.iter().skip(line * columns).take(columns).enumerate() {
            let x = r.left() + 26.0 + c as f32 * w;
            let gold = crate::faces::controls::on_plate(s.accent, s);
            pen.text(Pos2::new(x, y + 11.0), Align2::LEFT_CENTER, title, 11.0, true, gold, w);
            for (i, (caps, what)) in lines.iter().enumerate() {
                let ly = y + head + i as f32 * row;
                let mut kx = x;
                for c in *caps {
                    kx += cap(&pen, Pos2::new(kx, ly), c) + 5.0;
                }
                let at = Pos2::new(kx + 5.0, ly + 10.0);
                pen.text(at, Align2::LEFT_CENTER, what, 11.5, false, s.text(s.ink, 0.9), x + w - kx - 12.0);
            }
        }
        y += tall(line);
    }
    back.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_do_what_the_sheet_says() {
        let none = Modifiers::NONE;
        let cmd = |k, m, cable| command(k, m, cable, true);
        assert_eq!(cmd(Key::Delete, none, true), Some(Cmd::Delete));
        assert_eq!(cmd(Key::Backspace, none, false), Some(Cmd::Delete));
        assert_eq!(cmd(Key::ArrowUp, none, true), Some(Cmd::Gain(1.0)));
        assert_eq!(cmd(Key::ArrowDown, Modifiers::SHIFT, true), Some(Cmd::Gain(-0.1)));
        assert_eq!(cmd(Key::ArrowUp, none, false), Some(Cmd::Walk(Vec2::new(0.0, -1.0))));
        assert_eq!(cmd(Key::Plus, none, true), Some(Cmd::Gain(1.0)));
        assert_eq!(cmd(Key::Plus, none, false), Some(Cmd::Zoom(1.2)));
        assert_eq!(cmd(Key::Plus, Modifiers::COMMAND, true), Some(Cmd::Zoom(1.2)));
        assert_eq!(cmd(Key::A, none, false), Some(Cmd::Add));
        assert_eq!(cmd(Key::A, Modifiers::COMMAND, false), Some(Cmd::All));
        assert_eq!(cmd(Key::Z, Modifiers::COMMAND, false), None, "undo is the window's");
        assert_eq!(command(Key::Tab, none, false, false), None, "Tab moves the focus when the pointer is elsewhere");
        assert_eq!(cmd(Key::Slash, Modifiers::SHIFT, false), Some(Cmd::Help));
    }
}
