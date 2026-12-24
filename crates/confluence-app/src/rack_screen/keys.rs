//! The Rack screen's keys, and the sheet that lists them.

use eframe::egui::{self, Align2, Color32, Event, FocusDirection, Id, Key, Pos2, Rect, Sense, Vec2};

use super::card::ink;
use crate::gear::lit::{self, Batch, Material};
use crate::gear::motion::{Curve, Motion};
use crate::gear::paint;

/// What a key asks for. Those about a unit act on the selected one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// The gallery; `true` with the cursor in its search.
    Open(bool),
    /// The unit this many further down.
    Go(i32),
    /// Moves the unit this many places down.
    Shift(i32),
    Remove,
    Duplicate,
    Bypass,
    Fold,
    FoldAll,
    Replace,
    Copy,
    Paste,
    /// The bus this many to the right.
    Bus(i32),
    /// No unit.
    Drop,
    Help,
}

/// The keys pressed for the rack in this frame. `had_focus`: something had the
/// keyboard in the last one.
pub fn asked(ctx: &egui::Context, had_focus: bool) -> Vec<Ask> {
    let modal = ctx.memory(|m| m.top_modal_layer().is_some());
    if modal || had_focus && ctx.text_edit_focused() || egui::Popup::is_any_open(ctx) {
        return Vec::new();
    }
    let (m, pressed) = ctx.input(|i| {
        let keys: Vec<Key> = i
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Key { key, pressed: true, .. } => Some(*key),
                _ => None,
            })
            .collect();
        (i.modifiers, keys)
    });
    let mut out = Vec::new();
    if !had_focus && !m.any() && pressed.contains(&Key::Tab) {
        // Nothing had the keyboard: Tab is the gallery's, and egui must not
        // hand the focus to some key on the screen as well.
        ctx.memory_mut(|m| {
            m.move_focus(FocusDirection::None);
            m.stop_text_input();
        });
        return vec![Ask::Open(false)];
    }
    if ctx.memory(|m| m.focused().is_some()) {
        // A knob or a key has the keyboard: arrows and Enter are its own.
        return out;
    }
    let plain = !m.any();
    for key in pressed {
        out.extend(match key {
            Key::Questionmark => Some(Ask::Help),
            Key::Slash if m.shift => Some(Ask::Help),
            Key::Slash if plain => Some(Ask::Open(true)),
            Key::Plus | Key::Insert if !m.command && !m.alt => Some(Ask::Open(false)),
            Key::ArrowDown if m.alt => Some(Ask::Shift(1)),
            Key::ArrowUp if m.alt => Some(Ask::Shift(-1)),
            Key::ArrowRight if m.command => Some(Ask::Bus(1)),
            Key::ArrowLeft if m.command => Some(Ask::Bus(-1)),
            Key::ArrowDown if plain => Some(Ask::Go(1)),
            Key::ArrowUp if plain => Some(Ask::Go(-1)),
            Key::D if m.command => Some(Ask::Duplicate),
            Key::Delete | Key::Backspace if plain => Some(Ask::Remove),
            Key::B | Key::Num0 if plain => Some(Ask::Bypass),
            Key::F if m.shift && !m.command => Some(Ask::FoldAll),
            Key::Enter | Key::F if plain => Some(Ask::Fold),
            Key::R if plain => Some(Ask::Replace),
            Key::Escape => Some(Ask::Drop),
            _ => None,
        });
    }
    ctx.input(|i| {
        out.extend(i.events.iter().filter_map(|e| match e {
            Event::Copy => Some(Ask::Copy),
            Event::Paste(_) => Some(Ask::Paste),
            _ => None,
        }));
    });
    out
}

/// Every key and what it does.
pub const SHEET: [(&str, &str); 16] = [
    ("Tab  or  +", "Open the gallery"),
    ("/", "Search the gallery"),
    ("\u{2191}  \u{2193}", "Select a unit"),
    ("Alt + \u{2191} \u{2193}", "Move it"),
    ("B  or  0", "Bypass it, or switch it on"),
    ("Enter  or  F", "Fold it"),
    ("Shift + F", "Fold the whole chain"),
    ("R", "Put another in its place"),
    ("Delete", "Remove it"),
    ("Ctrl + D", "Duplicate it"),
    ("Ctrl + C  V", "Copy and paste it"),
    ("Ctrl + \u{2190} \u{2192}", "Next bus"),
    ("1 \u{2013} 9", "Gallery: add one of the first"),
    ("Shift + Enter", "Gallery: add and stay open"),
    ("Double-click a knob", "Its default"),
    ("Esc", "Close, or select nothing"),
];

/// The sheet over the window; false once it is to go.
pub fn sheet(ctx: &egui::Context, motion: &mut Motion, opened: f64) -> bool {
    let come = if motion.reduce { 1.0 } else { Curve::Enter.at(motion.since(opened, 0.22)) };
    let screen = ctx.content_rect();
    let area = egui::Modal::default_area(Id::new("rack-keys")).fade_in(false);
    let dim = Color32::from_black_alpha((150.0 * come) as u8);
    let columns = if screen.width() >= 640.0 { 2 } else { 1 };
    let rows = SHEET.len().div_ceil(columns);
    let step = ((screen.height() - 90.0) / rows as f32).clamp(17.0, 30.0);
    let size = Vec2::new((columns as f32 * 330.0 + 40.0).min(screen.width() - 20.0), rows as f32 * step + 66.0);
    let mut close = false;
    lit::douse(ctx);
    let modal = egui::Modal::new(Id::new("rack-keys")).area(area).frame(egui::Frame::NONE).backdrop_color(dim);
    let shown = modal.show(ctx, |ui| {
        let (r, resp) = ui.allocate_exact_size(size, Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Window, true, "Keys on the Rack screen"));
        close = resp.clicked();
        ui.set_opacity(come);
        let p = ui.painter();
        let accent = Color32::from_rgb(0x4a, 0xc8, 0xff);
        if lit::on(ctx) {
            let mut b = Batch::new();
            b.shadow(r, 16.0, 36.0, Vec2::new(5.0, 16.0), 0.9);
            b.pane(r, 16.0, Color32::from_rgb(0x0d, 0x0e, 0x15), 0.95, accent, 0.8, 1.0 - come);
            b.paint(p);
        } else {
            p.rect_filled(r, egui::CornerRadius::same(16), Color32::from_rgb(0x10, 0x11, 0x17));
        }
        let f = paint::font(ctx, "label-bold", 17.0);
        p.text(r.min + Vec2::new(22.0, 26.0), Align2::LEFT_CENTER, "Keys", f, ink(1.0));
        let wide = (size.x - 40.0) / columns as f32;
        let mut b = Batch::new();
        let mut texts = Vec::new();
        for (i, (key, what)) in SHEET.iter().enumerate() {
            let at = Pos2::new(
                r.left() + 20.0 + (i / rows) as f32 * wide,
                r.top() + 50.0 + ((i % rows) as f32 + 0.5) * step,
            );
            let cap = Rect::from_min_size(at - Vec2::new(0.0, step * 0.4), Vec2::new(132.0, step * 0.8));
            b.slab(cap, 5.0, 2.5, 2.0, Material::plastic(Color32::from_rgb(0x2c, 0x2f, 0x3a)));
            texts.push((cap, at, *key, *what));
        }
        b.paint(p);
        let small = (step * 0.45).clamp(10.0, 12.0).round();
        for (cap, at, key, what) in texts {
            p.text(cap.center(), Align2::CENTER_CENTER, key, paint::font(ctx, "label-bold", small), ink(1.0));
            let f = paint::font(ctx, "label", small + 1.0);
            let from = Pos2::new(cap.right() + 10.0, at.y);
            paint::truncated(p, from, Align2::LEFT_CENTER, what, f, ink(0.86), wide - 150.0);
        }
    });
    let again = ctx.input(|i| i.key_pressed(Key::Questionmark) || i.key_pressed(Key::Escape));
    // The press that opened it is not one that closes it.
    !(close || shown.should_close() || again && motion.now() > opened)
}
