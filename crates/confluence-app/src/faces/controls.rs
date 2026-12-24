//! The controls on a faceplate: knobs, keys, latches and readouts. Each is
//! worked with the mouse, the wheel, the keyboard or a screen reader, types
//! its value when the figure under it is clicked, and is announced by its
//! parameter's whole name.

use confluence_api::ParamState;
use confluence_builtin::ParamSpec;
use eframe::egui::accesskit::{Action, ActionData};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, EventFilter, Id, Key, PointerButton, Pos2, Rect, Response, Sense,
    Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, WidgetType,
};

use super::plan::{Kind, Size, KEY_H, LABEL_H};
use super::{plan, travel, Change};
use crate::gear::lit::{self, Batch, Material};
use crate::gear::motion::{Motion, SETTLE};
use crate::gear::paint::{self, KnobLook};
use crate::gear::skins::{self, Finish, GearSkin};
use crate::wires::{self, Marks, On, Wires};

/// Points of drag for a knob's whole travel, and how much slower Shift is.
const DRAG_TRAVEL: f32 = 190.0;
const FINE: f32 = 0.1;
/// Points of wheel for one step along the travel (a mouse wheel's click).
const WHEEL_STEP: f32 = 40.0;

/// What the hands are doing on one unit: kept from frame to frame.
#[derive(Default)]
pub struct Hands {
    /// The knob held or wheeled, and where it has got to. The travel is
    /// counted here, so a stepped knob collects small movements.
    grip: Option<(u32, f32)>,
    /// Wheel movement not yet worth a step.
    wheel: (u32, f32),
    /// The value being typed, and whether its box has had focus yet.
    typing: Option<(u32, String, bool)>,
    /// The parameter last pointed at this frame (the header reads it out).
    pub touched: Option<u32>,
}

/// What every control on a plate is drawn with.
pub struct Desk<'a> {
    pub skin: &'a GearSkin,
    pub accent: Color32,
    pub motion: &'a mut Motion,
    pub hands: &'a mut Hands,
    pub out: &'a mut Vec<Change>,
    /// The unit's own id: two of the same effect do not share their knobs.
    pub id: Id,
    /// What else can move these controls.
    pub wires: Option<(Wires<'a>, On)>,
}

/// `accent` as it is drawn on the plate itself: darkened on a light finish
/// until it is a readable mark, and the plate's ink on one moulded in it.
pub fn on_plate(accent: Color32, s: &GearSkin) -> Color32 {
    if s.mould {
        return s.ink;
    }
    let mut c = accent;
    for _ in 0..12 {
        if skins::contrast(c, s.p2) >= skins::MARK_FLOOR {
            break;
        }
        c = if s.light() { paint::mix(c, Color32::BLACK, 0.12) } else { paint::mix(c, Color32::WHITE, 0.12) };
    }
    c
}

/// What the knobs' caps are made of in this finish.
pub fn cap(s: &GearSkin) -> Color32 {
    match s.finish {
        Finish::Graphite => Color32::from_rgb(0x2c, 0x2e, 0x34),
        Finish::Silver => Color32::from_rgb(0xd6, 0xd8, 0xda),
        Finish::Candy => Color32::from_rgb(0xf4, 0xf0, 0xe8),
        Finish::Broadcast => Color32::from_rgb(0x3a, 0x37, 0x2f),
        Finish::Slate => Color32::from_rgb(0x36, 0x39, 0x3b),
    }
}

impl Desk<'_> {
    fn set(&mut self, p: &ParamState, value: f64) {
        if value.is_finite() && value != p.value {
            self.out.push(Change::Set { param: p.id, value });
        }
    }

    fn id(&self, p: &ParamState, part: &str) -> Id {
        self.id.with((part, p.id))
    }

    /// Draws `p`'s control in its cell with `label` under it.
    pub fn control(
        &mut self,
        ui: &mut Ui,
        cell: Rect,
        p: &ParamState,
        spec: Option<&ParamSpec>,
        label: &str,
        size: Size,
    ) {
        let labels = plan::labels(spec);
        match plan::kind(p, labels) {
            Kind::Knob => {
                let resp = self.knob(ui, cell, p, spec, label, size);
                self.menu(&resp, p);
            }
            Kind::Keys => self.keys(ui, cell, p, labels, label),
            Kind::Latch => self.latch(ui, cell, p, label),
            Kind::Readout => self.readout(ui, cell, p, label),
        }
    }

    fn marks(&self, p: &ParamState) -> Marks {
        self.wires.map_or_else(Marks::default, |(w, on)| w.marks(on, p.id))
    }

    /// The menu that ties a control of an effect to a macro, a modulator or a
    /// MIDI control.
    fn menu(&mut self, resp: &Response, p: &ParamState) {
        if let Some((w, On::Effect(key))) = self.wires {
            let mut done = Vec::new();
            resp.context_menu(|ui| wires::param_menu(ui, &w, key, p, &mut done));
            self.out.extend(done.into_iter().map(Change::Wire));
        }
    }

    /// The marks beside a control: the number of the macro that moves it at
    /// `right`, and a dot for a MIDI control at `left`, blinking while one is
    /// waited for.
    fn mark(&mut self, ui: &Ui, left: Pos2, right: Pos2, m: Marks) {
        let ink = on_plate(self.accent, self.skin);
        if let Some(i) = m.by_macro {
            let p = ui.painter();
            p.circle_filled(right, 6.0, ink);
            let f = paint::font(ui.ctx(), "label-bold", 9.5);
            p.text(right, Align2::CENTER_CENTER, (i + 1).to_string(), f, skins::ink_on(ink));
        }
        if m.midi || m.learning {
            let lit = if m.learning { 0.35 + 0.65 * self.motion.pulse(1.2) } else { 1.0 };
            let p = ui.painter();
            p.circle_stroke(left, 5.0, Stroke::new(1.3, paint::alpha(ink, lit)));
            p.circle_filled(left, 2.0, paint::alpha(ink, lit));
        }
    }

    fn label(&self, ui: &Ui, cell: Rect, y: f32, label: &str) {
        let f = paint::font(ui.ctx(), "label-bold", 11.0);
        let ink = self.skin.text(self.skin.ink, 0.72);
        paint::truncated(
            ui.painter(),
            Pos2::new(cell.center().x, y),
            Align2::CENTER_CENTER,
            label,
            f,
            ink,
            cell.width() - 2.0,
        );
    }

    /// Drags, wheels, arrow keys and screen readers turn it; returns the new
    /// position when it moved.
    fn turned(&mut self, ui: &Ui, resp: &Response, p: &ParamState) -> Option<f32> {
        let at = travel::position(p, p.value);
        let held = |hands: &Hands| hands.grip.filter(|(id, _)| *id == p.id).map(|(_, x)| x);
        let mut new = None;
        let fine = ui.input(|i| i.modifiers.shift);
        if resp.dragged_by(PointerButton::Primary) {
            let d = resp.drag_delta();
            let by = (d.x * 0.35 - d.y) / DRAG_TRAVEL * if fine { FINE } else { 1.0 };
            let to = (held(self.hands).unwrap_or(at) + by).clamp(0.0, 1.0);
            self.hands.grip = Some((p.id, to));
            if by != 0.0 {
                new = Some(to);
            }
        } else if held(self.hands).is_some() {
            self.hands.grip = None;
        }
        if resp.hovered() && !resp.dragged() {
            // Shift turns a wheel sideways: both axes count. The knob keeps
            // the wheel, so the rack does not scroll away under it.
            let wheel = ui.input_mut(|i| {
                let d = i.smooth_scroll_delta;
                i.smooth_scroll_delta = Vec2::ZERO;
                d.x + d.y
            });
            if wheel != 0.0 {
                let kept = if self.hands.wheel.0 == p.id { self.hands.wheel.1 } else { 0.0 };
                let sum = kept + wheel / WHEEL_STEP;
                let steps = if p.stepped { sum.trunc() } else { sum };
                self.hands.wheel = (p.id, sum - steps);
                if steps != 0.0 {
                    let by = steps * travel::step(p) * if fine && !p.stepped { FINE } else { 1.0 };
                    new = Some((at + by).clamp(0.0, 1.0));
                }
            }
        }
        let mut steps = ui.input(|i| {
            i.num_accesskit_action_requests(resp.id, Action::Increment) as f32
                - i.num_accesskit_action_requests(resp.id, Action::Decrement) as f32
        });
        if resp.has_focus() {
            let filter = EventFilter { vertical_arrows: true, horizontal_arrows: true, ..Default::default() };
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
            steps += ui.input(|i| {
                let n = |k| i.num_presses(k) as f32;
                n(Key::ArrowUp) + n(Key::ArrowRight) - n(Key::ArrowDown) - n(Key::ArrowLeft)
            });
        }
        if steps != 0.0 {
            new = Some((at + steps * travel::step(p) * if fine && !p.stepped { FINE } else { 1.0 }).clamp(0.0, 1.0));
        }
        new
    }

    /// Announces `resp` as a slider over `p`'s range and answers a screen
    /// reader that sets it.
    pub fn announce(&mut self, ui: &Ui, resp: &Response, p: &ParamState) {
        let enabled = ui.is_enabled();
        resp.widget_info(|| WidgetInfo::slider(enabled, p.value, &p.name));
        ui.ctx().accesskit_node_builder(resp.id, |b| {
            b.set_min_numeric_value(p.min);
            b.set_max_numeric_value(p.max);
            b.set_value(p.text.clone());
            for a in [Action::SetValue, Action::Increment, Action::Decrement] {
                b.add_action(a);
            }
        });
        let asked = ui.input(|i| {
            i.accesskit_action_requests(resp.id, Action::SetValue)
                .filter_map(|r| match r.data {
                    Some(ActionData::NumericValue(v)) => Some(v),
                    _ => None,
                })
                .last()
        });
        if let Some(v) = asked {
            let v = v.clamp(p.min, p.max);
            self.set(p, if p.stepped { v.round() } else { v });
        }
    }

    /// A knob with its label and its value under it.
    pub fn knob(
        &mut self,
        ui: &mut Ui,
        cell: Rect,
        p: &ParamState,
        spec: Option<&ParamSpec>,
        label: &str,
        size: Size,
    ) -> Response {
        let side = size.knob();
        let cap_r = side * crate::gear::knob_maps::CAP_FRACTION / 2.0;
        let arc_r = cap_r * 1.62;
        let c = Pos2::new(cell.center().x, cell.top() + arc_r + 5.0);
        let face = Rect::from_center_size(c, Vec2::splat(side));
        let grab = Rect::from_center_size(c, Vec2::splat((arc_r + 4.0) * 2.0)).intersect(cell);
        let resp = ui.interact(grab, self.id(p, "knob"), Sense::click_and_drag());
        let resp = resp.on_hover_cursor(CursorIcon::ResizeVertical);
        if let Some(at) = self.turned(ui, &resp, p) {
            self.set(p, travel::value(p, at));
        }
        self.announce(ui, &resp, p);
        if resp.double_clicked() {
            self.hands.grip = None;
            self.set(p, p.default);
        }
        if resp.hovered() || resp.dragged() || resp.has_focus() {
            self.hands.touched = Some(p.id);
        }
        let at = match self.hands.grip {
            // Under the hand it goes where the hand is.
            Some((id, at)) if id == p.id => {
                let at = travel::position(p, travel::value(p, at));
                self.motion.snap(self.id(p, "shown"), at, SETTLE);
                at
            }
            _ => self.motion.spring(self.id(p, "shown"), travel::position(p, p.value), SETTLE).clamp(0.0, 1.0),
        };
        let look = KnobLook {
            at,
            from: travel::origin(p),
            arc: on_plate(self.accent, self.skin),
            cap: cap(self.skin),
            panel: self.skin.p2,
            grabbed: resp.dragged(),
            notches: travel::notches(p),
        };
        let t = paint::touch(ui.ctx(), &resp);
        if ui.is_rect_visible(cell) {
            let near = t.hover.max(if resp.dragged() { 1.0 } else { 0.0 });
            if near > 0.01 {
                // The ring of light comes up under the pointer.
                let mut b = Batch::new();
                let ring = Rect::from_center_size(c, Vec2::splat(arc_r * 1.8));
                b.glow(ring, arc_r, arc_r * 0.95, look.arc, 0.55 * near);
                b.paint(ui.painter());
                lit::light(ui.ctx(), c, 60.0, look.arc, 0.18 * near, arc_r * 4.0);
            }
            paint::knob_face(ui.painter(), face, &look, self.skin);
            if near > 0.01 {
                let (from, to) = (look.from.min(at), look.from.max(at));
                let r = if lit::on(ui.ctx()) { cap_r * 1.42 } else { arc_r };
                let hot = paint::mix(look.arc, Color32::WHITE, 0.45);
                paint::arc(ui.painter(), c, r, from, to, Stroke::new(3.2, paint::alpha(hot, near)));
                paint::arc(ui.painter(), c, r, 0.0, 1.0, Stroke::new(1.4, paint::alpha(look.arc, 0.45 * near)));
            }
            if resp.has_focus() {
                let ring = Stroke::new(1.5, on_plate(self.skin.accent, self.skin));
                ui.painter().circle_stroke(c, cap_r + 2.5, ring);
            }
            let marks = self.marks(p);
            if let Some(v) = marks.modulated {
                // Where it is heard now: a dot on the arc, tied to the pointer.
                let now = travel::position(p, v);
                let ink = paint::mix(look.arc, self.skin.ink, 0.45);
                let r = arc_r + 3.5;
                paint::arc(ui.painter(), c, r, at.min(now), at.max(now), Stroke::new(1.5, paint::alpha(ink, 0.6)));
                let dot = paint::arc_point(c, r, now);
                ui.painter().circle_filled(dot, 4.0, Color32::from_black_alpha(140));
                ui.painter().circle_filled(dot, 2.8, ink);
            }
            let side = arc_r * 0.82 + 3.0;
            self.mark(ui, c + Vec2::new(-side, -side), c + Vec2::new(side, -side), marks);
        }
        let y = c.y + arc_r * 0.78 + if lit::on(ui.ctx()) { 11.0 } else { 9.0 };
        self.label(ui, cell, y, label);
        let value = Rect::from_min_max(Pos2::new(cell.left(), y + 7.0), Pos2::new(cell.right(), y + 22.0));
        self.figure(ui, value, p, spec, t.hover);
        resp
    }

    /// The value as text: click it to type another. `near`: how close the
    /// pointer is to its knob; the figure stands out for it.
    fn figure(&mut self, ui: &mut Ui, r: Rect, p: &ParamState, spec: Option<&ParamSpec>, near: f32) {
        if self.hands.typing.as_ref().is_some_and(|t| t.0 == p.id) {
            self.typed(ui, r, p, spec);
            return;
        }
        let resp = ui.interact(r.shrink2(Vec2::new(4.0, 0.0)), self.id(p, "figure"), Sense::click());
        let resp = resp.on_hover_cursor(CursorIcon::Text);
        let enabled = ui.is_enabled();
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, format!("Type {}", p.name)));
        if resp.clicked() {
            let text = p.text.split_whitespace().next().unwrap_or("").trim_start_matches('+').to_string();
            self.hands.typing = Some((p.id, text, false));
        }
        if resp.hovered() {
            self.hands.touched = Some(p.id);
            ui.painter().rect_filled(
                r.shrink2(Vec2::new(4.0, 0.0)),
                CornerRadius::same(4),
                paint::alpha(self.skin.ink, 0.10),
            );
        }
        // In half points, so that growing makes few sizes of glyphs.
        let f = paint::font(ui.ctx(), "label-bold", 11.5 + (near * 5.0).round() * 0.5);
        let ink = paint::mix(self.skin.text(self.skin.ink, 1.0), on_plate(self.accent, self.skin), near * 0.8);
        if near > 0.01 && lit::on(ui.ctx()) {
            let g = ui.painter().layout_no_wrap(p.text.clone(), f.clone(), ink);
            let w = (g.size().x + 14.0).min(r.width() + 8.0);
            let tag = Rect::from_center_size(r.center(), Vec2::new(w, 17.0));
            let mut b = Batch::new();
            let dark = if self.skin.light() { self.skin.p1 } else { Color32::from_rgb(0x08, 0x09, 0x0e) };
            b.fade(near).pane(tag, 6.0, dark, 0.95, self.accent, 0.30, 0.0);
            b.paint(ui.painter());
        }
        paint::truncated(ui.painter(), r.center(), Align2::CENTER_CENTER, &p.text, f, ink, r.width() + 4.0);
    }

    fn typed(&mut self, ui: &mut Ui, r: Rect, p: &ParamState, spec: Option<&ParamSpec>) {
        let Some((_, text, focused)) = &mut self.hands.typing else { return };
        ui.painter().rect_filled(r, CornerRadius::same(4), Color32::from_rgb(8, 8, 10));
        ui.painter().rect_stroke(r, CornerRadius::same(4), Stroke::new(1.0, self.accent), StrokeKind::Inside);
        let edit = TextEdit::singleline(text)
            .id(self.id.with(("typing", p.id)))
            .font(paint::font(ui.ctx(), "label-bold", 11.5))
            .text_color(self.accent)
            .horizontal_align(egui::Align::Center)
            .vertical_align(egui::Align::Center)
            .margin(egui::Margin::symmetric(3, 0))
            .frame(egui::Frame::NONE);
        let resp = ui.put(r, edit);
        if !*focused {
            *focused = true;
            resp.request_focus();
            let id = resp.id;
            let all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(text.chars().count()),
            );
            let mut state = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), id);
            return;
        }
        if resp.lost_focus() {
            let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
            let read = travel::parse(p, plan::labels(spec), spec.and_then(|s| s.off), text);
            self.hands.typing = None;
            if let (false, Some(v)) = (cancelled, read) {
                self.set(p, v);
            }
        }
    }

    /// One key per choice, in a column; the chosen one is lit.
    fn keys(&mut self, ui: &mut Ui, cell: Rect, p: &ParamState, labels: &[&str], label: &str) {
        let h = labels.len() as f32 * KEY_H;
        let bed = Rect::from_min_size(cell.min + Vec2::new(4.0, 0.0), Vec2::new(cell.width() - 8.0, h));
        paint::tray(ui.painter(), bed, self.skin);
        let chosen = (p.value - p.min).round().max(0.0) as usize;
        let lit = self.accent;
        for (i, name) in labels.iter().enumerate() {
            let r = Rect::from_min_size(bed.min + Vec2::new(0.0, i as f32 * KEY_H), Vec2::new(bed.width(), KEY_H));
            let resp = ui.interact(r, self.id(p, "key").with(i), Sense::click());
            let (enabled, on) = (ui.is_enabled(), i == chosen);
            let what = format!("{}: {name}", p.name);
            resp.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, enabled, on, &what));
            self.menu(&resp, p);
            if resp.clicked() {
                self.set(p, p.min + i as f64);
            }
            if resp.hovered() {
                self.hands.touched = Some(p.id);
            }
            let key = r.shrink2(Vec2::new(2.0, 1.0));
            let glow = self.motion.phosphor(self.id(p, "lit").with(i), if on { 1.0 } else { 0.0 }, 0.09);
            let s = self.skin;
            let painter = ui.painter();
            let f = paint::font(ui.ctx(), "label-bold", 11.0);
            if lit::on(ui.ctx()) {
                let near = paint::touch(ui.ctx(), &resp).hover;
                let mut b = Batch::new();
                let body = paint::mix(paint::mix(s.p1, s.p2, 0.7), lit, 0.12 * near);
                b.pane(key, 4.0, body, 0.95, lit, 0.6 * near, near);
                if glow > 0.01 {
                    let deep = Material::plastic(paint::mix(lit, Color32::BLACK, 0.50));
                    b.fade(glow).lamp(key, 4.0, 2.0, 1.6, deep, lit, 0.30 + 0.2 * near, 1.0);
                    b.glow(key, 4.0, 9.0, lit, 0.35);
                }
                b.paint(painter);
                let ink = paint::mix(s.text(s.ink, 0.62 + 0.38 * near), Color32::WHITE, glow);
                paint::truncated(painter, key.center(), Align2::CENTER_CENTER, name, f, ink, key.width() - 6.0);
                continue;
            }
            let face = if resp.hovered() { s.p1 } else { paint::mix(s.p1, s.p2, 0.6) };
            painter.rect_filled(key, CornerRadius::same(4), paint::mix(face, s.p3, 0.55 * glow));
            let edge = [key.left_top() + Vec2::new(4.0, 0.5), key.right_top() + Vec2::new(-4.0, 0.5)];
            painter.line_segment(edge, Stroke::new(1.0, Color32::from_white_alpha((20.0 + 90.0 * s.hl) as u8)));
            let lamp = Rect::from_center_size(Pos2::new(key.left() + 8.0, key.center().y), Vec2::new(4.0, 8.0));
            painter.rect_filled(lamp, CornerRadius::same(2), Color32::from_black_alpha(130));
            if glow > 0.01 {
                painter.rect_filled(lamp.expand(2.5), CornerRadius::same(4), paint::alpha(lit, 0.25 * glow));
                painter.rect_filled(lamp, CornerRadius::same(2), paint::alpha(lit, glow));
            }
            let ink = s.text(s.ink, if on { 1.0 } else { 0.62 });
            let at = Pos2::new(key.left() + 16.0, key.center().y);
            paint::truncated(painter, at, Align2::LEFT_CENTER, name, f, ink, key.right() - at.x - 3.0);
        }
        let marks = self.marks(p);
        self.mark(ui, bed.left_top() + Vec2::new(1.0, 1.0), bed.right_top() + Vec2::new(-1.0, 1.0), marks);
        self.label(ui, cell, cell.bottom() - LABEL_H / 2.0 + 2.0, label);
    }

    /// A key that latches, with a lamp in it.
    fn latch(&mut self, ui: &mut Ui, cell: Rect, p: &ParamState, label: &str) {
        let r = Rect::from_center_size(Pos2::new(cell.center().x, cell.top() + 26.0), Vec2::new(46.0, 40.0));
        let resp = ui.interact(r, self.id(p, "latch"), Sense::click());
        let on = p.value > (p.min + p.max) / 2.0;
        let enabled = ui.is_enabled();
        resp.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, on, &p.name));
        self.menu(&resp, p);
        if resp.clicked() {
            self.set(p, if on { p.min } else { p.max });
        }
        if resp.hovered() || resp.has_focus() {
            self.hands.touched = Some(p.id);
        }
        let glow = self.motion.phosphor(self.id(p, "glow"), if on { 1.0 } else { 0.0 }, 0.09);
        let s = self.skin;
        let painter = ui.painter();
        paint::tray(painter, r, s);
        let down = if resp.is_pointer_button_down_on() || on { 1.0 } else { 0.0 };
        let key = r.shrink(3.0).translate(Vec2::new(0.0, down));
        let lit = lit::on(ui.ctx());
        if lit {
            let mut b = Batch::new();
            paint::glass_key(&mut b, key, 7.0, s, paint::touch(ui.ctx(), &resp), None);
            if glow > 0.01 {
                b.fade(glow).lamp(key, 7.0, 4.0, 2.6, Material::plastic(self.accent), self.accent, 0.30, 1.0);
                b.glow(key, 7.0, 13.0, self.accent, 0.35).glass(key, 7.0, 0.8);
            }
            b.paint(painter);
            lit::light(ui.ctx(), key.center(), 20.0, self.accent, 0.4 * glow, 100.0);
        }
        let painter = if lit { &painter.with_clip_rect(Rect::NOTHING) } else { painter };
        paint::rounded_shade(painter, key, 6.0, |q, _, _| {
            let k = ((q.y - key.top()) / key.height()).clamp(0.0, 1.0);
            let plain = paint::mix(paint::mix(s.p1, Color32::WHITE, 0.10 * s.hl), s.p3, k);
            paint::mix(plain, paint::mix(self.accent, Color32::WHITE, 0.25 * (1.0 - k)), 0.85 * glow)
        });
        painter.rect_stroke(
            key,
            CornerRadius::same(6),
            Stroke::new(1.0, Color32::from_black_alpha(70)),
            StrokeKind::Inside,
        );
        let painter = ui.painter();
        let ink = if on { skins::ink_on(self.accent) } else { s.text(s.ink, 0.6) };
        let f = paint::font(ui.ctx(), "label-bold", 11.0);
        painter.text(key.center(), Align2::CENTER_CENTER, if on { "ON" } else { "OFF" }, f, ink);
        let marks = self.marks(p);
        self.mark(ui, r.left_top() + Vec2::new(1.0, 1.0), r.right_top() + Vec2::new(-1.0, 1.0), marks);
        self.label(ui, cell, cell.top() + 58.0, label);
    }

    /// A value the effect reports, on a small display.
    fn readout(&mut self, ui: &mut Ui, cell: Rect, p: &ParamState, label: &str) {
        let r = Rect::from_min_size(cell.min + Vec2::new(5.0, 6.0), Vec2::new(cell.width() - 10.0, 28.0));
        let resp = ui.interact(r, self.id(p, "readout"), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("{} {}", p.name, p.text)));
        paint::oled_line(ui.painter(), r, self.skin, &p.text, paint::OLED_S, self.accent);
        self.label(ui, cell, cell.top() + 46.0, label);
    }

    /// A crosspoint on a screen: dragged and wheeled like a knob, without
    /// one. Returns whether it is under the hand.
    pub fn pad(&mut self, ui: &Ui, r: Rect, p: &ParamState) -> bool {
        let resp =
            ui.interact(r, self.id(p, "pad"), Sense::click_and_drag()).on_hover_cursor(CursorIcon::ResizeVertical);
        if let Some(at) = self.turned(ui, &resp, p) {
            self.set(p, travel::value(p, at));
        }
        self.announce(ui, &resp, p);
        self.menu(&resp, p);
        if resp.double_clicked() {
            self.hands.grip = None;
            self.set(p, p.default);
        }
        let hot = resp.hovered() || resp.dragged() || resp.has_focus();
        if hot {
            self.hands.touched = Some(p.id);
        }
        hot
    }

    /// Something on a screen that is dragged: a band, a threshold. Returns
    /// the response, already announced as `p`.
    pub fn grab(&mut self, ui: &Ui, r: Rect, p: &ParamState, what: &str) -> Response {
        let resp = ui.interact(r, self.id(p, what), Sense::click_and_drag());
        if resp.hovered() || resp.dragged() {
            self.hands.touched = Some(p.id);
        }
        resp
    }

    /// Sets `p` to where `at` (0..1) is along its travel.
    pub fn put(&mut self, p: &ParamState, at: f32) {
        self.set(p, travel::value(p, at));
    }

    /// Puts `p` back to its default.
    pub fn reset(&mut self, p: &ParamState) {
        self.set(p, p.default);
    }
}
