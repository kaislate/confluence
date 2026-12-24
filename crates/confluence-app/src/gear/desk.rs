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
use super::{paint, skins};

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
    let hot = open.is_some() && (resp.hovered() || resp.has_focus());
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        let face = paint::mix(s.ground, s.p2, if hot { 0.75 } else { 0.45 });
        b.slab(r, 7.0, 2.0, 1.6, Material { grain: 0.4, ..Material::coat(face) });
        b.paint(p);
    } else {
        p.rect_filled(r, 7.0, paint::alpha(s.ground_ink, if hot { 0.10 } else { 0.05 }));
    }
    let ink = s.text(s.ground_ink, if hot { 1.0 } else { 0.78 });
    let mut x = r.left() + 9.0;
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
        let k = 3.6;
        let pts = if open {
            [Vec2::new(-k, -k * 0.5), Vec2::new(0.0, k * 0.5), Vec2::new(k, -k * 0.5)]
        } else {
            [Vec2::new(-k * 0.5, -k), Vec2::new(k * 0.5, 0.0), Vec2::new(-k * 0.5, k)]
        };
        p.add(egui::Shape::line(pts.map(|d| c + d).to_vec(), Stroke::new(1.6, ink)));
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
        add(ui)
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
        let down = if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 };
        let press = ui.ctx().animate_value_with_time(resp.id.with("press"), down, 0.08);
        let r = r.translate(Vec2::new(0.0, press));
        let glow = self.lit.filter(|_| enabled);
        if lit::on(ui.ctx()) {
            let mut b = Batch::new();
            paint::lit_key(&mut b, r, 8.0, &s, press, glow);
            b.paint(p);
            if let Some(c) = glow {
                lit::light(ui.ctx(), r.center(), 22.0, c, 0.5, r.width().max(70.0) * 1.3);
            }
        } else {
            let k = if resp.hovered() { 0.18 } else { 0.10 };
            p.rect_filled(r, 8.0, glow.unwrap_or(paint::alpha(s.ink, k)));
            p.rect_stroke(r, 8.0, Stroke::new(1.0, paint::alpha(s.ink, 0.25)), egui::StrokeKind::Inside);
        }
        let ink = match glow {
            Some(c) => skins::ink_on(c),
            None if !enabled => paint::alpha(s.ink, 0.40),
            None => s.text(s.ink, if resp.hovered() { 1.0 } else { 0.86 }),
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

/// A one-line text field in the desk's metrics (the pill's height and radius,
/// the app's type). `hint` shows while it is empty.
pub fn field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    ui.add(egui::TextEdit::singleline(text).hint_text(hint).margin(egui::Margin::symmetric(10, 4)).desired_width(width))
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
    let hot = resp.hovered() || resp.dragged() || resp.has_focus();
    let cap = Rect::from_center_size(Pos2::new(x, y), Vec2::new(CAP * 2.0, FADER_H - 5.0));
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
    b.shadow(cap, 4.0, 11.0, Vec2::new(3.0, 7.0), 0.95);
    let metal = if hot { Color32::from_rgb(0xdc, 0xde, 0xe4) } else { Color32::from_rgb(0xb8, 0xbb, 0xc4) };
    b.key(cap, 4.0, 4.0, 9.0, Material { rough: 0.3, ..Material::brushed(metal) }, 0.55);
    b.paint(p);
    let mut b = Batch::new();
    let line = Rect::from_center_size(cap.center(), Vec2::new(2.6, cap.height() - 6.0));
    b.recess(line.expand(1.0), 2.2, 1.6, Material::coat(Color32::from_gray(24)));
    b.lamp(line, 1.2, 0.8, 0.8, Material::plastic(s.accent), s.accent, 1.0 * k, 1.0);
    b.glow(line, 1.2, 7.0, s.accent, 0.5 * k);
    b.paint(p);
    lit::light(ui.ctx(), Pos2::new(x, y), 16.0, s.accent, 0.40 * k, 90.0);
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

/// The plate under a floating window's contents: call it first in the window
/// titled `title`. It has the window's size as of the last frame.
pub fn window_plate(ui: &Ui, title: &str) {
    if !lit::on(ui.ctx()) {
        return;
    }
    let Some(r) = ui.ctx().memory(|m| m.area_rect(Id::new(title))) else { return };
    let p = ui.painter().with_clip_rect(r.expand(60.0));
    let s = super::skin(ui.ctx());
    paint::floating(&p, r, &s, 12);
    let mut b = Batch::new();
    for c in [r.left_bottom() + Vec2::new(9.0, -9.0), r.right_bottom() + Vec2::new(-9.0, -9.0)] {
        b.screw(c, 3.2, 0.6 + c.x * 0.01);
    }
    b.paint(&p);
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
