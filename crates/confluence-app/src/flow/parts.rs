//! The controls on a module: small keys and knobs, drawn at any zoom. Each
//! is worked with the mouse, the wheel, the keyboard or a screen reader.

use eframe::egui::accesskit::{Action, ActionData};
use eframe::egui::{
    Align2, Color32, CursorIcon, EventFilter, Id, Key, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, WidgetType,
};

use super::pen::{self, Pen};
use crate::faces::controls::cap;
use crate::gear::lit::Batch;
use crate::gear::paint::{self, KnobLook};
use crate::gear::skins;

/// Points of drag for a knob's whole travel, and how much slower Shift is.
const TRAVEL: f32 = 170.0;
const FINE: f32 = 0.12;
/// Points of wheel for one step.
const WHEEL: f32 = 40.0;

/// A key with a letter or a sign on it, lit in `glow` while it is on.
#[allow(clippy::too_many_arguments)]
pub fn key(ui: &mut Ui, pen: &Pen, r: Rect, id: Id, sign: &str, accessible: &str, on: bool, glow: Color32) -> Response {
    let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), on, accessible));
    let t = paint::touch(ui.ctx(), &resp);
    let radius = 5.0 * pen.z;
    let r = r.translate(Vec2::new(0.0, -t.lift() * 0.6 * pen.z));
    if pen.z > 0.42 {
        let mut b = Batch::new();
        if on {
            b.glow(r, radius, 14.0 * pen.z, glow, 0.5 + 0.3 * t.hover);
        }
        paint::glass_key(&mut b, r, radius, pen.s, t, on.then_some(glow));
        b.paint(pen.p);
        let (c, k) = if on { (glow, 0.35 + 0.3 * t.hover) } else { (pen.s.accent, 0.25 * t.hover) };
        if k > 0.0 {
            pen::light(ui.ctx(), r.center(), 14.0 * pen.z, c, k, 70.0 * pen.z);
        }
    }
    let ink = if on { skins::ink_on(glow) } else { pen.s.ink };
    pen.text(r.center(), Align2::CENTER_CENTER, sign, 11.5, true, ink, 60.0);
    if resp.has_focus() {
        pen.p.rect_stroke(r, radius, Stroke::new(1.2, pen.s.accent), StrokeKind::Outside);
    }
    resp
}

/// What a knob shows and how it moves.
pub struct Turn<'a> {
    /// Where it stands, 0..1, and where its arc starts.
    pub at: f32,
    pub from: f32,
    pub arc: Color32,
    /// One click of the wheel or an arrow key.
    pub step: f32,
    pub notches: usize,
    pub accessible: &'a str,
    /// Its value in words.
    pub value: &'a str,
    pub enabled: bool,
}

/// What was done to a knob.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Turned {
    To(f32),
    /// Double-clicked: back to its default.
    Reset,
}

/// A knob centred on `c`, `size` across with its arc.
pub fn knob(ui: &mut Ui, pen: &Pen, c: Pos2, size: f32, id: Id, t: &Turn) -> (Response, Option<Turned>) {
    let hit = Rect::from_center_size(c, Vec2::splat(size));
    let sense = if t.enabled { Sense::click_and_drag() } else { Sense::hover() };
    let resp = ui.interact(hit, id, sense).on_hover_cursor(CursorIcon::ResizeVertical);
    // Counted here while it is held, so a stepped value collects small moves.
    let mut held: Option<f32> = ui.data(|d| d.get_temp(id));
    let mut out = None;
    if resp.drag_started() {
        held = Some(t.at);
    }
    if resp.dragged() {
        let (d, fine) = (resp.drag_delta(), ui.input(|i| i.modifiers.shift));
        let k = if fine { FINE } else { 1.0 };
        let to = (held.unwrap_or(t.at) + (d.x - d.y) / TRAVEL * k).clamp(0.0, 1.0);
        if held != Some(to) {
            out = Some(Turned::To(to));
        }
        held = Some(to);
    } else {
        held = None;
    }
    if t.enabled && resp.hovered() && !resp.dragged() {
        // The wheel turns it; with Ctrl it is the bench's zoom.
        let turned = ui.input_mut(|i| {
            let y = if i.modifiers.command { 0.0 } else { i.smooth_scroll_delta.y };
            if y != 0.0 {
                i.smooth_scroll_delta = Vec2::ZERO;
            }
            y
        });
        if turned != 0.0 {
            let owed = id.with("wheel");
            let sum = ui.data(|d| d.get_temp::<f32>(owed)).unwrap_or(0.0) + turned / WHEEL;
            let whole = sum.trunc();
            ui.data_mut(|d| d.insert_temp(owed, sum - whole));
            if whole != 0.0 {
                out = Some(Turned::To((t.at + whole * t.step).clamp(0.0, 1.0)));
            }
        }
    }
    if resp.has_focus() {
        let filter =
            EventFilter { horizontal_arrows: true, vertical_arrows: true, escape: false, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        let by = ui.input(|i| {
            let n = |k: Key| i.num_presses(k) as f32;
            n(Key::ArrowUp) + n(Key::ArrowRight) - n(Key::ArrowDown) - n(Key::ArrowLeft)
        });
        if by != 0.0 {
            out = Some(Turned::To((t.at + by * t.step).clamp(0.0, 1.0)));
        }
    }
    ui.input(|i| {
        for (action, way) in [(Action::Increment, 1.0), (Action::Decrement, -1.0)] {
            if i.has_accesskit_action_request(id, action) {
                out = Some(Turned::To((t.at + way * t.step).clamp(0.0, 1.0)));
            }
        }
        for r in i.accesskit_action_requests(id, Action::SetValue) {
            if let Some(ActionData::NumericValue(v)) = r.data {
                out = Some(Turned::To((v as f32).clamp(0.0, 1.0)));
            }
        }
    });
    if resp.double_clicked() {
        held = None;
        out = Some(Turned::Reset);
    }
    ui.data_mut(|d| match held {
        Some(h) => {
            d.insert_temp(id, h);
        }
        None => d.remove::<f32>(id),
    });
    resp.widget_info(|| {
        let mut i = WidgetInfo::slider(t.enabled, t.at as f64, t.accessible);
        i.current_text_value = Some(t.value.to_string());
        i
    });
    ui.ctx().accesskit_node_builder(id, |n| {
        n.add_action(Action::Increment);
        n.add_action(Action::Decrement);
        n.add_action(Action::SetValue);
        n.set_min_numeric_value(0.0);
        n.set_max_numeric_value(1.0);
    });
    if ui.is_rect_visible(hit) {
        let touch = paint::touch(ui.ctx(), &resp);
        let k = touch.hover.max(touch.press);
        if k > 0.0 {
            // Its colour under it, on the glass.
            let mut b = Batch::new();
            let body = Rect::from_center_size(c, Vec2::splat(size * 0.62));
            b.glow(body, size * 0.31, 12.0 * pen.z, t.arc, 0.75 * k);
            b.paint(pen.p);
            pen::light(ui.ctx(), c, 20.0 * pen.z, t.arc, 0.5 * k, 110.0 * pen.z);
        }
        let look = KnobLook {
            at: held.unwrap_or(t.at),
            from: t.from,
            arc: t.arc,
            cap: cap(pen.s),
            panel: pen.s.p2,
            grabbed: resp.dragged() || resp.has_focus(),
            notches: if pen.z > 0.7 { t.notches } else { 0 },
        };
        // The face's square is wider than what is seen of the knob.
        let side = size / (crate::gear::knob_maps::CAP_FRACTION * 1.62);
        paint::knob_face(pen.p, Rect::from_center_size(c, Vec2::splat(side)), &look, pen.s);
    }
    (resp, out)
}

/// A gain on a knob: 0 dB three quarters of the way up.
pub fn gain_at(db: f32) -> f32 {
    crate::theme::fader_pos(db)
}

pub fn gain_of(at: f32) -> f32 {
    (crate::theme::fader_db(at) * 10.0).round() / 10.0
}

pub fn gain_text(db: f32) -> String {
    if db <= crate::theme::GAIN_MIN_DB + 0.05 {
        "\u{2212}\u{221e} dB".into()
    } else {
        format!("{db:+.1} dB").replace('-', "\u{2212}")
    }
}
