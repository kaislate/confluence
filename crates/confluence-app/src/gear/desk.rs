//! The control language for the parts built from egui's own widgets (the
//! inspector, the Pairing screen, the tool windows): sections that fold, keys,
//! latches and a fader with its scale. They take the finish [`super::skin`]
//! hands them, so a skin restyles them with everything else.

use std::collections::BTreeMap;
use std::sync::Arc;

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Color32, Id, Pos2, Rect, Response, Sense, Slider, Stroke, Ui, Vec2, Widget, WidgetInfo, WidgetText,
    WidgetType,
};

use super::icons::{self, Icon};
use super::lit::{self, Batch, Material};
use super::{motion, paint, skins};

/// Size of section titles and scale figures.
pub const SMALL: f32 = 10.5;

/// The pictogram a section goes by.
fn icon_of(title: &str) -> Option<Icon> {
    Some(match title {
        "Gain" => Icon::Fader,
        "MIDI" | "MIDI monitor" => Icon::Midi,
        "Rigs" => Icon::Rack,
        "Widgets" => Icon::Pads,
        "Network" | "On this network" | "Paired" => Icon::Net,
        "Clock health" => Icon::Clock,
        "Colour" => Icon::Palette,
        "Slot" => Icon::Devices,
        "Route" => Icon::Flow,
        "Plugin" | "Effects" => Icon::Chip,
        _ => return None,
    })
}

/// The strip a section's title is on; `open` puts a chevron at its right end.
fn header(ui: &mut Ui, title: &str, sense: Sense, open: Option<bool>) -> Response {
    ui.add_space(8.0);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), sense);
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let s = super::skin(ui.ctx());
    let p = ui.painter();
    let hot = if open.is_some() { paint::touch(ui.ctx(), &resp).hover } else { 0.0 };
    let mut b = Batch::new();
    b.glow(r, 7.0, 9.0, s.accent, 0.30 * hot);
    let face = if s.light() { s.p2 } else { paint::mix(s.p2, Color32::BLACK, 0.25) };
    b.pane(r, 7.0, paint::mix(face, s.accent, 0.10 * hot), 0.80, s.accent, 0.80 * hot, hot);
    // A jewel at its left end says it is a title.
    let bar = Rect::from_min_size(r.min + Vec2::new(5.0, 6.0), Vec2::new(3.0, r.height() - 12.0));
    b.glow(bar, 1.5, 8.0, s.accent, 0.45 + 0.3 * hot);
    b.lamp(bar, 1.5, 1.0, 1.0, Material::plastic(s.accent), s.accent, 0.7, 1.0);
    b.paint(p);
    lit::light(ui.ctx(), Pos2::new(r.right() - 13.0, r.center().y), 16.0, s.accent, 0.35 * hot, 150.0);
    let ink = s.text(s.ground_ink, 0.78 + 0.22 * hot);
    let mut x = r.left() + 15.0;
    if let Some(icon) = icon_of(title) {
        let at = Rect::from_center_size(Pos2::new(x + 6.0, r.center().y), Vec2::splat(13.0));
        icons::draw(p, at, icon, if s.light() { ink } else { paint::mix(ink, s.accent, 0.55) });
        x += 20.0;
    }
    let mut job = LayoutJob::default();
    job.append(
        &title.to_uppercase(),
        0.0,
        TextFormat {
            font_id: paint::font(ui.ctx(), "label-bold", SMALL),
            color: ink,
            extra_letter_spacing: 0.14 * SMALL,
            ..Default::default()
        },
    );
    let g = p.layout_job(job);
    p.galley(Pos2::new(x, r.center().y - g.size().y / 2.0), g, ink);
    if let Some(open) = open {
        let c = Pos2::new(r.right() - 13.0, r.center().y);
        // The chevron turns as the section opens.
        let turn = motion::spring(ui.ctx(), resp.id.with("turn"), if open { 1.0 } else { 0.0 }, motion::POP);
        let rot = egui::emath::Rot2::from_angle(turn * std::f32::consts::FRAC_PI_2);
        let k = 3.6;
        let pts = [Vec2::new(-k * 0.5, -k), Vec2::new(k * 0.5, 0.0), Vec2::new(-k * 0.5, k)];
        p.add(egui::Shape::line(pts.map(|d| c + rot * d).to_vec(), Stroke::new(1.6, ink)));
    }
    resp
}

/// A section: its title in letterspaced capitals on a strip across the width.
/// Screen readers (and tests) get `title` as written.
pub fn section(ui: &mut Ui, title: &str) -> Response {
    let resp = header(ui, title, Sense::hover(), None);
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, title));
    resp
}

/// Which sections stand open, by title, where someone chose.
type Folds = Arc<BTreeMap<String, bool>>;

fn folds_id() -> Id {
    Id::new("desk-folds")
}

/// What [`fold`] goes by, as remembered.
pub fn set_folds(ctx: &egui::Context, folds: &BTreeMap<String, bool>) {
    if *self::folds(ctx) != *folds {
        ctx.data_mut(|d| d.insert_temp::<Folds>(folds_id(), Arc::new(folds.clone())));
    }
}

/// The sections folded or unfolded by hand.
pub fn folds(ctx: &egui::Context) -> Folds {
    ctx.data(|d| d.get_temp::<Folds>(folds_id())).unwrap_or_default()
}

/// A section that folds: its strip is a button, and `add` is drawn while it is
/// open. `open` is how it stands until someone chooses.
pub fn fold<R>(ui: &mut Ui, title: &str, open: bool, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let mut all = folds(ui.ctx());
    let mut is = all.get(title).copied().unwrap_or(open);
    let resp = header(ui, title, Sense::click(), Some(is));
    if resp.clicked() {
        is = !is;
        Arc::make_mut(&mut all).insert(title.to_string(), is);
        ui.ctx().data_mut(|d| d.insert_temp(folds_id(), all));
    }
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::selected(WidgetType::CollapsingHeader, enabled, is, title));
    is.then(|| {
        ui.add_space(2.0);
        // What is in it comes up as it opens.
        let t = motion::opening(ui.ctx(), resp.id.with("body"), 0.26);
        let id = ui.id().with(("fold", title));
        ui.scope_builder(egui::UiBuilder::new().id_salt(id), |ui| {
            ui.set_opacity(t);
            add(ui)
        })
        .inner
    })
}

/// A key: the desk's button, for `ui.add` and `ui.add_enabled`.
pub struct Key {
    text: WidgetText,
    small: bool,
    icon: Option<Icon>,
    lit: Option<Color32>,
    wide: f32,
}

/// A key saying `text`.
pub fn key(text: impl Into<WidgetText>) -> Key {
    Key { text: text.into(), small: false, icon: None, lit: None, wide: 0.0 }
}

/// A key for a crowded row.
pub fn small(text: impl Into<WidgetText>) -> Key {
    key(text).small()
}

impl Key {
    pub fn small(mut self) -> Key {
        self.small = true;
        self
    }

    /// With a pictogram before the text.
    pub fn icon(mut self, icon: Icon) -> Key {
        self.icon = Some(icon);
        self
    }

    /// Lit from within in `c`, while `on`.
    pub fn lit(mut self, c: Color32, on: bool) -> Key {
        self.lit = on.then_some(c);
        self
    }

    /// At least this wide.
    pub fn wide(mut self, w: f32) -> Key {
        self.wide = w;
        self
    }
}

impl Widget for Key {
    fn ui(self, ui: &mut Ui) -> Response {
        let s = super::skin(ui.ctx());
        let (size, pad, h) = if self.small { (11.0, 18.0, paint::PILL_H - 4.0) } else { (12.5, 24.0, paint::PILL_H) };
        let f = paint::font(ui.ctx(), "label-bold", size);
        let said = self.text.text().to_string();
        let g = ui.painter().layout_no_wrap(said.clone(), f, Color32::PLACEHOLDER);
        let icon_w = if self.icon.is_some() { 18.0 } else { 0.0 };
        let want = Vec2::new((g.size().x + pad + icon_w).max(self.wide), h);
        let (r, resp) = ui.allocate_exact_size(want, Sense::click());
        let enabled = ui.is_enabled();
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &said));
        if !ui.is_rect_visible(r) {
            return resp;
        }
        let p = ui.painter();
        let t = paint::touch(ui.ctx(), &resp);
        let hover = t.hover;
        let r = r.translate(Vec2::new(0.0, -0.8 * t.lift()));
        let glow = self.lit.filter(|_| enabled);
        let mut b = Batch::new();
        paint::glass_key(&mut b, r, 8.0, &s, t, glow);
        b.paint(p);
        // Lit, or under the pointer, it spills light on what is round it.
        let k = if glow.is_some() { 0.12 + 0.15 * hover } else { 0.30 * hover };
        lit::light(ui.ctx(), r.center(), 40.0, glow.unwrap_or(s.accent), k, r.width().max(70.0) * 1.3);
        let ink = match glow {
            Some(c) => skins::ink_on(c),
            None if !enabled => paint::alpha(s.ink, 0.40),
            None => s.text(s.ink, 0.86 + 0.14 * hover),
        };
        if resp.has_focus() {
            let ring = Stroke::new(1.5, paint::alpha(s.accent, 0.9));
            p.rect_stroke(r.expand(1.5), 9.0, ring, egui::StrokeKind::Outside);
        }
        let mut x = r.center().x - (g.size().x + icon_w) / 2.0;
        if let Some(icon) = self.icon {
            icons::draw(p, Rect::from_center_size(Pos2::new(x + 6.5, r.center().y), Vec2::splat(13.0)), icon, ink);
            x += icon_w;
        }
        p.galley(Pos2::new(x, r.center().y - g.size().y / 2.0), g, ink);
        resp
    }
}

/// A latching key (mute, phase): lit from within in `tone` (the accent when
/// `None`) while on. One accessible checkbox labelled `label`; the caller acts
/// on `clicked()`.
pub fn latch(ui: &mut Ui, label: &str, on: bool, tone: Option<Color32>) -> Response {
    let enabled = ui.is_enabled();
    let resp = ui.add(key(label).lit(tone.unwrap_or(super::skin(ui.ctx()).accent), on).wide(64.0));
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, on, label));
    resp
}

/// Round the text in a field.
pub const FIELD: egui::Margin = egui::Margin::symmetric(10, 4);

/// A one-line text field in the desk's metrics (the pill's height and radius,
/// the app's type). `hint` shows while it is empty.
pub fn field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    self::text(ui, egui::TextEdit::singleline(text).hint_text(hint).margin(FIELD).desired_width(width))
}

/// The fader's height, and half its cap's width.
const FADER_H: f32 = 34.0;
const CAP: f32 = 13.0;

/// A fader across the available width with a scale under it: `pos` is the
/// travel (0..1), `marks` the scale's figures as (travel, text).
/// Announced as a slider labelled `label`.
pub fn fader(ui: &mut Ui, pos: &mut f32, label: &str, marks: &[(f32, &str)]) -> Response {
    let enabled = ui.is_enabled();
    let width = ui.available_width();
    // egui's own slider does the moving; what shows is drawn over it.
    let (resp, inset) = ui
        .scope(|ui| {
            let sp = ui.spacing_mut();
            (sp.slider_width, sp.interact_size.y) = (width, FADER_H);
            let v = ui.visuals_mut();
            v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: CAP * 2.5 / FADER_H };
            v.selection.bg_fill = Color32::TRANSPARENT;
            for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
                (w.bg_fill, w.weak_bg_fill) = (Color32::TRANSPARENT, Color32::TRANSPARENT);
                (w.bg_stroke, w.fg_stroke) = (Stroke::NONE, Stroke::NONE);
            }
            let resp = ui.add(Slider::new(pos, 0.0..=1.0).show_value(false));
            let inset = cap_inset(resp.rect.height(), ui.visuals());
            (resp, inset)
        })
        .inner;
    let value = *pos as f64;
    resp.widget_info(|| WidgetInfo::slider(enabled, value, label));
    let (x0, x1) = (resp.rect.left() + inset, resp.rect.right() - inset);
    if ui.is_rect_visible(resp.rect) {
        fader_face(ui, &resp, x0, x1, *pos, marks);
    }
    // The scale: ticks where the cap's centre stands at each mark.
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 14.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let ink = ui.visuals().weak_text_color();
        let f = paint::font(ui.ctx(), "label", SMALL);
        let p = ui.painter();
        let mut clear_from = f32::NEG_INFINITY;
        for (at, text) in marks {
            let x = (x0 + (x1 - x0) * at.clamp(0.0, 1.0)).round() + 0.5;
            p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.top() + 3.0)], Stroke::new(1.0, ink));
            let g = p.layout_no_wrap((*text).to_string(), f.clone(), ink);
            let left = (x - g.size().x / 2.0).clamp(rect.left(), (rect.right() - g.size().x).max(rect.left()));
            // A figure that would run into the one before it is left out.
            if left >= clear_from {
                clear_from = left + g.size().x + 4.0;
                p.galley(Pos2::new(left, rect.top() + 3.0), g, ink);
            }
        }
    }
    resp
}

/// The slot, the light behind the cap, and the cap itself.
fn fader_face(ui: &Ui, resp: &Response, x0: f32, x1: f32, pos: f32, marks: &[(f32, &str)]) {
    let s = super::skin(ui.ctx());
    let p = ui.painter();
    let y = resp.rect.center().y;
    let x = x0 + (x1 - x0) * pos.clamp(0.0, 1.0);
    let slot = Rect::from_min_max(Pos2::new(x0 - 5.0, y - 4.0), Pos2::new(x1 + 5.0, y + 4.0));
    let run = Rect::from_min_max(Pos2::new(x0 - 3.0, y - 2.0), Pos2::new(x.max(x0 - 1.0), y + 2.0));
    let hot = paint::touch(ui.ctx(), resp).hover;
    let cap = Rect::from_center_size(Pos2::new(x, y), Vec2::new(CAP * 2.0, FADER_H - 5.0) * (1.0 + 0.05 * hot));
    let k = if ui.is_enabled() { 1.0 } else { 0.25 };
    // Ticks beside the slot, where the scale's figures stand.
    for (at, _) in marks {
        let tx = (x0 + (x1 - x0) * at).round() + 0.5;
        for (a, b) in [(-12.0, -7.0), (7.0, 12.0)] {
            let ink = Stroke::new(1.0, paint::alpha(s.ground_ink, 0.28));
            p.line_segment([Pos2::new(tx, y + a), Pos2::new(tx, y + b)], ink);
        }
    }
    if !lit::on(ui.ctx()) {
        p.rect_filled(slot, 4.0, skins::shift(s.bed, -0.3));
        p.rect_filled(run, 2.0, paint::alpha(s.accent, k));
        paint::raised(p, cap, Color32::from_rgb(0xc4, 0xc6, 0xcc), 4.0);
        p.line_segment([cap.center_top(), cap.center_bottom()], Stroke::new(2.0, Color32::from_gray(40)));
        return;
    }
    let mut b = Batch::new();
    b.recess(slot, 4.0, 4.0, Material { rough: 0.5, ..Material::coat(skins::shift(s.bed, -0.35)) });
    b.glow(run, 2.0, 11.0, s.accent, 0.55 * k);
    let tube = Material::plastic(paint::mix(s.accent, Color32::BLACK, 0.2));
    b.lamp(run, 2.0, 1.4, 1.2, tube, s.accent, 0.8 * k, 1.0);
    b.shadow(cap, 4.0, 11.0 + 4.0 * hot, Vec2::new(3.0, 7.0 + 2.0 * hot), 0.95);
    b.glow(cap, 4.0, 12.0, s.accent, 0.35 * hot * k);
    let metal = paint::mix(Color32::from_rgb(0xb8, 0xbb, 0xc4), Color32::from_rgb(0xe4, 0xe6, 0xec), hot);
    b.key(cap, 4.0, 4.0, 9.0, Material { rough: 0.3, ..Material::brushed(metal) }, 0.55);
    b.paint(p);
    let mut b = Batch::new();
    let line = Rect::from_center_size(cap.center(), Vec2::new(2.6, cap.height() - 6.0));
    b.recess(line.expand(1.0), 2.2, 1.6, Material::coat(Color32::from_gray(24)));
    b.lamp(line, 1.2, 0.8, 0.8, Material::plastic(s.accent), s.accent, 1.0 * k, 1.0);
    b.glow(line, 1.2, 7.0, s.accent, 0.5 * k);
    b.paint(p);
    lit::light(ui.ctx(), Pos2::new(x, y), 16.0, s.accent, (0.40 + 0.35 * hot) * k, 90.0 + 50.0 * hot);
}

/// How far in from a slider's ends its cap's centre stops (egui's own
/// geometry: a handle `height / 2.5` in radius, narrowed by its aspect).
pub fn cap_inset(slider_height: f32, v: &egui::Visuals) -> f32 {
    let radius = slider_height / 2.5;
    match v.handle_shape {
        egui::style::HandleShape::Circle => radius,
        egui::style::HandleShape::Rect { aspect_ratio } => radius * aspect_ratio,
    }
}

/// The plate anything that floats stands on: a menu, a tool window.
pub fn plate(p: &egui::Painter, r: Rect, radius: u8) {
    // Its shadow falls outside what it holds.
    let mut out = p.clone();
    out.set_clip_rect(r.expand(70.0));
    paint::floating(&out, r, &super::skin(p.ctx()), radius);
}

/// Text in the inks that read on a [`plate`], which may differ from the ground.
fn on_plate(ui: &mut Ui) {
    let s = super::skin(ui.ctx());
    let v = ui.visuals_mut();
    v.widgets.noninteractive.fg_stroke.color = s.text(s.ink, 0.92);
    v.weak_text_color = Some(s.text(s.ink, 0.72));
}

/// A tool's window: a plate with its pictogram and name along the top, moved
/// by any part that is not a control. `at` staggers the ones open together.
#[allow(clippy::too_many_arguments)]
pub fn window<R>(
    ctx: &egui::Context,
    title: &str,
    icon: Icon,
    open: &mut bool,
    at: usize,
    size: Vec2,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let id = Id::new(("tool-window", title));
    let room = ctx.content_rect();
    // Under the rail, and never taller than the window it floats in.
    let from = room.min + Vec2::new(28.0 + 26.0 * at as f32, 72.0 + 26.0 * at as f32);
    let most = Vec2::new(room.width() - 40.0, (room.height() - 150.0).max(160.0));
    let last = ctx.memory(|m| m.area_rect(id));
    let mut close = false;
    let shown = egui::Window::new(title)
        .id(id)
        .title_bar(false)
        .frame(egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 18, top: 12, bottom: 18 }))
        .default_pos(from)
        .default_size(size.min(most))
        .max_size(most)
        .show(ctx, |ui| {
            let s = super::skin(ui.ctx());
            let t = motion::opening(ui.ctx(), id, 0.42);
            if let Some(r) = last {
                plate(ui.painter(), r, 14);
                if t < 1.0 {
                    // A light runs along its top as it opens.
                    let k = (std::f32::consts::PI * t).sin();
                    let at = Pos2::new(r.left() + r.width() * t, r.top() + 20.0);
                    lit::light(ui.ctx(), at, 40.0, paint::mix(s.accent, Color32::WHITE, 0.5), 1.1 * k, 260.0);
                }
            }
            let (head, name) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::hover());
            name.widget_info(|| WidgetInfo::labeled(WidgetType::Window, true, title));
            let p = ui.painter();
            let y = head.center().y - 1.0;
            let ink = if s.light() { s.text(s.ink, 0.9) } else { s.accent };
            icons::draw(p, Rect::from_center_size(Pos2::new(head.left() + 9.0, y), Vec2::splat(17.0)), icon, ink);
            let left = Pos2::new(head.left() + 27.0, y);
            paint::etched_text(p, left, egui::Align2::LEFT_CENTER, title, &s, s.ink, 15.0, true, 0.03, 1.0);
            let shut = Rect::from_center_size(Pos2::new(head.right() - 11.0, y), Vec2::splat(22.0));
            close = paint::icon_key(ui, shut, Icon::Close, &format!("Close {title}"), &s, None).clicked();
            ui.add_space(4.0);
            on_plate(ui);
            add(ui)
        });
    if close {
        *open = false;
    }
    shown.and_then(|r| r.inner)
}

/// The frame a menu made with [`unfold`] is given: its plate is drawn there.
pub fn menu_frame() -> egui::Frame {
    egui::Frame::NONE.inner_margin(8)
}

/// What is in a menu, on a plate that unfolds from its top as it opens. Call
/// it first in a popup with [`menu_frame`].
pub fn unfold<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let id = ui.id().with("unfold");
    let t = motion::opening(ui.ctx(), id, 0.20);
    let size = ui.ctx().data(|d| d.get_temp::<Vec2>(id));
    let at = ui.max_rect().min;
    if let Some(size) = size {
        let whole = Rect::from_min_size(at, size).expand(8.0);
        let r = Rect::from_min_size(whole.min, Vec2::new(whole.width(), whole.height() * (0.25 + 0.75 * t)));
        plate(ui.painter(), r, 11);
        ui.set_min_width(size.x);
        if t < 1.0 {
            let s = super::skin(ui.ctx());
            let edge = Pos2::new(r.center().x, r.bottom());
            lit::light(ui.ctx(), edge, 26.0, s.accent, 0.9 * (1.0 - t), r.width());
            ui.set_clip_rect(ui.clip_rect().intersect(r));
        }
    }
    ui.spacing_mut().item_spacing.y = 2.0;
    on_plate(ui);
    let out = add(ui);
    let now = ui.min_rect().size();
    if size != Some(now) {
        ui.ctx().data_mut(|d| d.insert_temp(id, now));
        ui.ctx().request_repaint();
    }
    out
}

/// A row of a menu: under the pointer it lights and its words move over.
/// `on` marks what is chosen now.
pub fn item(ui: &mut Ui, icon: Option<Icon>, label: &str, on: bool) -> Response {
    let s = super::skin(ui.ctx());
    let g =
        ui.painter().layout_no_wrap(label.to_string(), paint::font(ui.ctx(), "label-bold", 12.5), Color32::PLACEHOLDER);
    let w = (g.size().x + 54.0).max(ui.min_rect().width()).max(140.0);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 27.0), Sense::click());
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, enabled, on, label));
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let t = paint::touch(ui.ctx(), &resp);
    let p = ui.painter();
    glow_row(p, r, &s, t.hover, if on { 1.0 } else { 0.0 });
    let r = r.translate(Vec2::new(3.0 * t.hover, t.press));
    let ink = if enabled { s.text(s.ink, 0.80 + 0.20 * t.hover) } else { paint::alpha(s.ink, 0.35) };
    if let Some(icon) = icon {
        let tint = if on || (t.hover > 0.5 && !s.light()) { paint::mix(s.accent, ink, 0.2) } else { ink };
        let at = Rect::from_center_size(Pos2::new(r.left() + 16.0, r.center().y), Vec2::splat(14.0));
        icons::draw(p, at, icon, tint);
    }
    p.galley(Pos2::new(r.left() + 32.0, r.center().y - g.size().y / 2.0), g, ink);
    resp
}

/// A row that opens a menu beside it.
pub fn sub<R>(ui: &mut Ui, icon: Option<Icon>, label: &str, add: impl FnOnce(&mut Ui) -> R) {
    let resp = item(ui, icon, label, false);
    let c = Pos2::new(ui.min_rect().right().max(resp.rect.right()) - 12.0, resp.rect.center().y);
    let ink = ui.visuals().text_color();
    let pts = [Vec2::new(-2.0, -3.6), Vec2::new(1.8, 0.0), Vec2::new(-2.0, 3.6)].map(|d| c + d);
    ui.painter().add(egui::Shape::line(pts.to_vec(), Stroke::new(1.6, ink)));
    egui::containers::menu::SubMenu::new().show(ui, &resp, add);
}

/// The body of a row in a list: raised and lit along its edge by `hover`, and
/// with a lamp at its left by `on`.
pub fn glow_row(p: &egui::Painter, r: Rect, s: &super::skins::GearSkin, hover: f32, on: f32) {
    let k = hover.max(on).clamp(0.0, 1.0);
    if k < 0.01 {
        return;
    }
    let bar = Rect::from_min_size(r.min + Vec2::new(4.0, 7.0), Vec2::new(3.0, r.height() - 14.0));
    let mut b = Batch::new();
    b.fade(k);
    b.shadow(r, 8.0, 6.0, Vec2::new(1.0, 3.0), 0.5);
    b.pane(r, 8.0, paint::mix(s.p2, s.accent, 0.10 + 0.08 * on), 0.92, s.accent, 0.22 + 0.16 * hover, hover);
    b.fade(1.0);
    b.glow(bar, 1.5, 12.0, s.accent, 0.6 * k);
    b.fade(k);
    b.lamp(bar, 1.5, 1.0, 1.0, Material::plastic(s.accent), s.accent, 0.9 * k, 1.0);
    b.paint(p);
    lit::light(p.ctx(), bar.center(), 40.0, s.accent, 0.14 * k, 130.0);
}

/// Adds one of egui's own controls with `draw`'s glass under it in place of
/// its flat fill. Without a GPU it stays as egui draws it.
fn under(
    ui: &mut Ui,
    add: impl FnOnce(&mut Ui) -> Response,
    draw: impl FnOnce(&mut Batch, Rect, &super::skins::GearSkin, paint::Touch),
) -> Response {
    let at = lit::on(ui.ctx()).then(|| ui.painter().add(egui::Shape::Noop));
    let resp = ui
        .scope(|ui| {
            if at.is_some() {
                let v = ui.visuals_mut();
                v.extreme_bg_color = Color32::TRANSPARENT;
                v.text_edit_bg_color = Some(Color32::TRANSPARENT);
                v.selection.stroke = Stroke::NONE;
                let w = &mut v.widgets;
                for w in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open, &mut w.noninteractive] {
                    (w.bg_fill, w.weak_bg_fill, w.bg_stroke) =
                        (Color32::TRANSPARENT, Color32::TRANSPARENT, Stroke::NONE);
                    w.expansion = 0.0;
                }
            }
            add(ui)
        })
        .inner;
    if let (Some(at), true) = (at, ui.is_rect_visible(resp.rect)) {
        let s = super::skin(ui.ctx());
        let t = paint::touch(ui.ctx(), &resp);
        let mut b = Batch::new();
        draw(&mut b, resp.rect, &s, t);
        if let Some(shape) = b.shape(ui.painter()) {
            ui.painter().set(at, shape);
        }
        lit::light(ui.ctx(), resp.rect.center(), 22.0, s.accent, 0.30 * t.hover, resp.rect.width().max(70.0));
    }
    resp
}

/// A text field: a slot cut in the glass, its edge lit while it is typed in.
pub fn text(ui: &mut Ui, edit: egui::TextEdit) -> Response {
    under(
        ui,
        |ui| ui.add(edit),
        |b, r, s, t| {
            let floor =
                Material { rough: 0.4, ..Material::coat(skins::shift(s.bed, if s.light() { 0.10 } else { -0.1 })) };
            b.glow(r, 9.0, 10.0, s.accent, 0.45 * t.hover);
            b.glowing_recess(r, 9.0, 3.5, floor, s.accent, 0.05 * t.hover);
        },
    )
}

/// The key a number is dragged or typed on, or a choice is opened from.
fn glass(b: &mut Batch, r: Rect, s: &super::skins::GearSkin, t: paint::Touch) {
    paint::glass_key(b, r.shrink(0.5), 8.0, s, t, None);
}

/// A number to drag or type.
pub fn drag(ui: &mut Ui, value: egui::DragValue) -> Response {
    under(ui, |ui| ui.add(value), glass)
}

/// A choice from a list: `add` shows the combo box and returns its response.
pub fn combo(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> Response) -> Response {
    under(ui, add, glass)
}

/// A lamp that latches with its label beside it: a checkbox.
pub fn check(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let s = super::skin(ui.ctx());
    let f = paint::font(ui.ctx(), "label-bold", 12.5);
    let g = ui.painter().layout_no_wrap(label.to_string(), f, Color32::PLACEHOLDER);
    let gap = if label.is_empty() { 0.0 } else { 8.0 };
    let (r, mut resp) = ui.allocate_exact_size(Vec2::new(22.0 + gap + g.size().x, paint::PILL_H), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let (enabled, is) = (ui.is_enabled(), *on);
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, is, label));
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let t = paint::touch(ui.ctx(), &resp);
    let k = motion::spring(ui.ctx(), resp.id.with("on"), if is { 1.0 } else { 0.0 }, motion::POP);
    let live = if enabled { 1.0 } else { 0.35 };
    let hole = Rect::from_center_size(Pos2::new(r.left() + 11.0, r.center().y), Vec2::splat(18.0));
    let mut b = Batch::new();
    b.fade(live);
    b.glow(hole, 5.0, 9.0, s.accent, 0.4 * t.hover * live);
    b.recess(hole, 5.0, 3.0, Material::coat(skins::shift(s.bed, -0.2)));
    let jewel = Rect::from_center_size(hole.center(), Vec2::splat(11.0 * (0.4 + 0.6 * k.max(0.0)) - t.press.max(0.0)));
    if k > 0.02 {
        b.glow(jewel, 3.0, 11.0, s.accent, 0.6 * k * live);
        b.lamp(jewel, 3.0, 2.5, 2.0, Material::plastic(s.accent), s.accent, 0.55 * k, 1.0);
    }
    b.paint(ui.painter());
    lit::light(ui.ctx(), hole.center(), 14.0, s.accent, (0.45 * k + 0.2 * t.hover) * live, 60.0);
    let ink = if enabled { s.text(s.ground_ink, 0.84 + 0.16 * t.hover) } else { paint::alpha(s.ground_ink, 0.4) };
    ui.painter().galley(Pos2::new(hole.right() + gap, r.center().y - g.size().y / 2.0), g, ink);
    resp
}

/// One of several choices side by side: lit while it is the one.
pub fn choice(ui: &mut Ui, on: bool, label: &str) -> Response {
    let accent = super::skin(ui.ctx()).accent;
    let enabled = ui.is_enabled();
    let resp = ui.add(small(label).lit(accent, on));
    resp.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, enabled, on, label));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::{NodeT, Queryable};
    use egui_kittest::Harness;

    #[test]
    fn a_section_is_announced_by_its_title() {
        let mut h = Harness::new_ui(|ui| {
            section(ui, "Clock health");
        });
        h.run();
        assert!(h.query_by_label("Clock health").is_some(), "as written, not in capitals");
    }

    #[test]
    fn a_latch_reports_its_state_and_takes_a_click() {
        use eframe::egui::accesskit::{Role, Toggled};
        let mut h = Harness::new_ui_state(
            |ui, on: &mut bool| {
                if latch(ui, "Mute", *on, None).clicked() {
                    *on = !*on;
                }
            },
            false,
        );
        h.run();
        let node = h.get_by_label("Mute");
        assert_eq!(node.accesskit_node().role(), Role::CheckBox);
        assert_eq!(node.accesskit_node().toggled(), Some(Toggled::False));
        node.click();
        h.run();
        assert_eq!(h.get_by_label("Mute").accesskit_node().toggled(), Some(Toggled::True));
        assert!(*h.state());
    }

    #[test]
    fn a_fader_is_a_labelled_slider_across_the_width() {
        use eframe::egui::accesskit::Role;
        let mut h = Harness::builder().with_size([300.0, 120.0]).build_ui_state(
            |ui, pos: &mut f32| {
                fader(ui, pos, "Gain (dB)", &[(0.0, "\u{2212}60"), (0.8, "0"), (1.0, "+12")]);
            },
            0.5f32,
        );
        h.run();
        let node = h.get_by_label("Gain (dB)");
        assert_eq!(node.accesskit_node().role(), Role::Slider);
        assert!(node.rect().width() > 240.0, "the fader takes the row: {:?}", node.rect());
    }

    #[test]
    fn a_field_is_a_text_input_of_the_asked_width() {
        use eframe::egui::accesskit::Role;
        let mut h = Harness::new_ui_state(
            |ui, text: &mut String| {
                field(ui, text, "Filter apps", 180.0);
            },
            String::new(),
        );
        h.run();
        let node = h.get_by_role(Role::TextInput);
        assert!((node.rect().width() - 180.0).abs() < 20.0, "{:?}", node.rect());
    }

    #[test]
    fn the_scale_stands_where_the_cap_stops() {
        let mut v = egui::Visuals::dark();
        v.handle_shape = egui::style::HandleShape::Circle;
        assert_eq!(cap_inset(20.0, &v), 8.0);
        v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.5 };
        assert_eq!(cap_inset(20.0, &v), 4.0);
    }

    #[test]
    fn a_section_folds_and_what_was_chosen_can_be_kept() {
        let mut h = Harness::new_ui(|ui| {
            fold(ui, "MIDI monitor", false, |ui| ui.label("the log"));
            fold(ui, "Gain", true, |ui| ui.label("a fader"));
        });
        h.run();
        assert!(h.query_by_label("the log").is_none(), "folded until asked for");
        assert!(h.query_by_label("a fader").is_some());
        assert!(folds(&h.ctx).is_empty(), "nothing chosen yet");
        h.get_by_label("MIDI monitor").click();
        h.run();
        assert!(h.query_by_label("the log").is_some());
        assert_eq!(folds(&h.ctx).get("MIDI monitor"), Some(&true));
        // As remembered from another day.
        set_folds(&h.ctx, &BTreeMap::from([("Gain".to_string(), false)]));
        h.run();
        assert!(h.query_by_label("a fader").is_none());
        assert!(h.query_by_label("the log").is_none());
    }

    #[test]
    fn a_tool_window_has_its_name_and_a_key_that_closes_it() {
        let mut h = Harness::builder().with_size([700.0, 500.0]).build_ui_state(
            |ui, open: &mut bool| {
                if *open {
                    window(ui.ctx(), "Scripts", Icon::Tools, open, 0, Vec2::new(300.0, 200.0), |ui| {
                        ui.label("inside");
                    });
                }
            },
            true,
        );
        h.run();
        assert!(h.get_by_label("inside").rect().top() > 72.0, "under the rail");
        h.get_by_label("Close Scripts").click();
        h.run();
        assert!(!*h.state());
        assert!(h.query_by_label("inside").is_none());
    }

    #[test]
    fn a_menu_unfolds_and_its_rows_take_clicks() {
        let mut h = Harness::builder().with_size([400.0, 300.0]).build_ui_state(
            |ui, picked: &mut Option<&'static str>| {
                let key = ui.add(key("More"));
                egui::Popup::menu(&key).frame(menu_frame()).show(|ui| {
                    unfold(ui, |ui| {
                        for name in ["Rename", "Clear"] {
                            if item(ui, None, name, false).clicked() {
                                *picked = Some(name);
                            }
                        }
                    })
                });
            },
            None,
        );
        h.run();
        h.get_by_label("More").click();
        h.run();
        let (a, b) = (h.get_by_label("Rename").rect(), h.get_by_label("Clear").rect());
        assert_eq!(a.width(), b.width(), "rows are as wide as the menu");
        h.get_by_label("Clear").click();
        h.run();
        assert_eq!(*h.state(), Some("Clear"));
        assert!(h.query_by_label("Rename").is_none(), "and it closes");
    }

    #[test]
    fn a_disabled_key_says_so_and_does_nothing() {
        let mut h = Harness::new_ui_state(
            |ui, n: &mut u32| {
                *n += ui.add_enabled(false, key("Save")).clicked() as u32;
                *n += 10 * ui.add(small("Add")).clicked() as u32;
            },
            0u32,
        );
        h.run();
        assert!(h.get_by_label("Save").accesskit_node().is_disabled());
        h.get_by_label("Save").click();
        h.get_by_label("Add").click();
        h.run();
        assert_eq!(*h.state(), 10);
    }
}
