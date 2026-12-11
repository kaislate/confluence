//! The control language for the parts built from egui's own widgets (the
//! inspector, the Pairing screen): section rules, latching buttons and a
//! fader with its scale. They take every colour from the `Ui`'s visuals,
//! which the active finish (or a skin folder) has styled, so a skin
//! restyles them with everything else.

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Button, Color32, Pos2, Response, RichText, Sense, Slider, Stroke, Ui, Vec2, WidgetInfo, WidgetType,
};

use super::paint;
use super::skins;

/// Size of section titles and scale figures.
pub const SMALL: f32 = 10.5;

/// A section: its title in letterspaced capitals with a rule running to the
/// right edge. Screen readers (and tests) get `title` as written.
pub fn section(ui: &mut Ui, title: &str) -> Response {
    ui.add_space(6.0);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 18.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, title));
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let v = ui.visuals();
    let ink = v.weak_text_color();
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
    let g = ui.painter().layout_job(job);
    let at = Pos2::new(r.left(), r.center().y - g.size().y / 2.0);
    let from = at.x + g.size().x + 8.0;
    ui.painter().galley(at, g, ink);
    if from < r.right() {
        let y = r.center().y.round() + 0.5;
        ui.painter().line_segment([Pos2::new(from, y), Pos2::new(r.right(), y)], v.widgets.noninteractive.bg_stroke);
    }
    resp
}

/// A latching button (mute, phase): unlit glass while off, filled with
/// `tone` (the accent when `None`) while on. One accessible checkbox
/// labelled `label`; the caller acts on `clicked()`.
pub fn latch(ui: &mut Ui, label: &str, on: bool, tone: Option<Color32>) -> Response {
    let enabled = ui.is_enabled();
    let fill = tone.unwrap_or(ui.visuals().selection.bg_fill);
    let mut button =
        Button::new(if on { RichText::new(label).color(skins::ink_on(fill)) } else { RichText::new(label) })
            .min_size(Vec2::new(64.0, paint::PILL_H));
    if on {
        button = button.fill(fill);
    }
    let resp = ui.add(button);
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, on, label));
    resp
}

/// A one-line text field in the desk's metrics (the pill's height and radius,
/// the app's type). `hint` shows while it is empty.
pub fn field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(width))
}

/// A fader across the available width with a scale under it: `pos` is the
/// travel (0..1), `marks` the scale's figures as (travel, text).
/// Announced as a slider labelled `label`.
pub fn fader(ui: &mut Ui, pos: &mut f32, label: &str, marks: &[(f32, &str)]) -> Response {
    let enabled = ui.is_enabled();
    let width = ui.available_width();
    let resp = ui
        .scope(|ui| {
            ui.spacing_mut().slider_width = width;
            ui.add(Slider::new(pos, 0.0..=1.0).show_value(false))
        })
        .inner;
    let value = *pos as f64;
    resp.widget_info(|| WidgetInfo::slider(enabled, value, label));
    // The scale: ticks where the cap's centre stands at each mark.
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 14.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let ink = v.weak_text_color();
        let inset = cap_inset(resp.rect.height(), v);
        let (x0, x1) = (resp.rect.left() + inset, resp.rect.right() - inset);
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

/// How far in from a slider's ends its cap's centre stops (egui's own
/// geometry: a handle `height / 2.5` in radius, narrowed by its aspect).
pub fn cap_inset(slider_height: f32, v: &egui::Visuals) -> f32 {
    let radius = slider_height / 2.5;
    match v.handle_shape {
        egui::style::HandleShape::Circle => radius,
        egui::style::HandleShape::Rect { aspect_ratio } => radius * aspect_ratio,
    }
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
}
