//! The health drawer: what is wrong and how to mend it, and the outputs by
//! how well they do, with the choice of the master clock.

use eframe::egui::{self, Align2, Id, Pos2, Rect, Sense, Vec2, WidgetInfo, WidgetType};

use super::model::{issues, ranked_outputs, Issue, IssueFix, Severity};
use super::{FlowAction, Views};
use crate::commands::Edit;
use crate::gear::lit::Batch;
use crate::gear::paint;
use crate::gear::skins::{GearSkin, AMBER, GREEN, RED};
use crate::matrix::Selection;

pub const W: f32 = 430.0;

fn colour(s: Severity) -> egui::Color32 {
    match s {
        Severity::Fault => RED,
        Severity::Warning => AMBER,
        Severity::Info => GREEN,
    }
}

/// Draws the drawer in `r`; true when it was closed.
pub fn show(ui: &mut egui::Ui, r: Rect, v: &Views, skin: &GearSkin, actions: &mut Vec<FlowAction>) -> bool {
    let _ = ui.interact(r, Id::new("flow-drawer"), Sense::click_and_drag());
    paint::floating(ui.painter(), r, skin, 12);
    let inner = r.shrink2(Vec2::new(16.0, 12.0));
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(inner).id_salt("flow-drawer-body"));
    ui.set_clip_rect(r.intersect(ui.clip_rect()));
    let close = Rect::from_min_size(Pos2::new(inner.right() - 66.0, inner.top() + 2.0), Vec2::new(66.0, 24.0));
    paint::etched_text(
        ui.painter(),
        inner.left_top() + Vec2::new(2.0, 14.0),
        Align2::LEFT_CENTER,
        "Health",
        skin,
        skin.ink,
        18.0,
        true,
        0.0,
        1.0,
    );
    let mut row =
        ui.new_child(egui::UiBuilder::new().max_rect(close).layout(egui::Layout::right_to_left(egui::Align::Center)));
    let closed = paint::pill_labeled(&mut row, "Close", "Close health", skin).clicked();
    ui.add_space(34.0);
    egui::ScrollArea::vertical().id_salt("flow-health").auto_shrink([false, false]).show(&mut ui, |ui| {
        issues_panel(ui, &issues(v), skin, actions);
        ui.add_space(14.0);
        ranked_panel(ui, v, skin, actions);
    });
    closed
}

/// A section title inside a panel.
fn section(ui: &mut egui::Ui, title: &str, right: &str, skin: &GearSkin) -> Rect {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::hover());
    let p = ui.painter();
    paint::etched_text(
        p,
        Pos2::new(r.left() + 2.0, r.center().y),
        Align2::LEFT_CENTER,
        title,
        skin,
        skin.ink,
        10.5,
        true,
        0.14,
        0.8,
    );
    if !right.is_empty() {
        paint::etched_text(
            p,
            Pos2::new(r.right() - 2.0, r.center().y),
            Align2::RIGHT_CENTER,
            right,
            skin,
            skin.ink,
            10.0,
            false,
            0.02,
            0.55,
        );
    }
    r
}

fn issues_panel(ui: &mut egui::Ui, list: &[Issue], skin: &GearSkin, actions: &mut Vec<FlowAction>) {
    section(ui, "POTENTIAL ISSUES", &format!("{} FOUND", list.len()), skin);
    if list.is_empty() {
        paint::etched_text(
            ui.painter(),
            ui.cursor().min + Vec2::new(8.0, 14.0),
            Align2::LEFT_CENTER,
            "No issues found.",
            skin,
            skin.ink,
            11.5,
            false,
            0.0,
            0.6,
        );
        ui.add_space(24.0);
        return;
    }
    for it in list {
        let fix_w = if it.fix.is_some() { 104.0 } else { 0.0 };
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::hover());
        let p = ui.painter();
        paint::seam(p, r.left_bottom(), r.right_bottom(), skin);
        paint::led(p, Pos2::new(r.left() + 8.0, r.top() + 15.0), skin, colour(it.severity), true);
        let text_w = r.width() - 22.0 - fix_w;
        paint::truncated(
            p,
            Pos2::new(r.left() + 20.0, r.top() + 9.0),
            Align2::LEFT_TOP,
            &it.title,
            paint::font(ui.ctx(), "label-bold", 11.5),
            skin.ink,
            text_w,
        );
        paint::truncated(
            p,
            Pos2::new(r.left() + 20.0, r.top() + 24.0),
            Align2::LEFT_TOP,
            &it.detail,
            paint::font(ui.ctx(), "label", 9.5),
            skin.text(skin.ink, 0.55),
            text_w,
        );
        let label = format!("{} \u{b7} {}", it.title, it.detail);
        let info = ui.interact(
            Rect::from_min_size(r.min, Vec2::new(text_w + 20.0, r.height())),
            Id::new(("flow-issue", &it.id)),
            Sense::hover(),
        );
        info.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &label));
        if let (Some(fix), Some(verb)) = (&it.fix, it.fix_label) {
            let at = Rect::from_min_size(
                Pos2::new(r.right() - fix_w + 6.0, r.center().y - 11.0),
                Vec2::new(fix_w - 12.0, 22.0),
            );
            let accessible = format!("{verb} ({})", it.title);
            let mut child = ui.new_child(
                egui::UiBuilder::new().max_rect(at).layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let b = paint::pill_labeled(&mut child, verb, &accessible, skin);
            if b.clicked() {
                match fix {
                    IssueFix::Edit(e) => actions.push(FlowAction::Edit(e.clone())),
                    IssueFix::Focus(id) => actions.push(FlowAction::Select(Selection::Slot(*id))),
                }
            }
        }
    }
}

fn ranked_panel(ui: &mut egui::Ui, v: &Views, skin: &GearSkin, actions: &mut Vec<FlowAction>) {
    let list = ranked_outputs(v);
    section(ui, "RANKED OUTPUTS", "BY AVAILABILITY AND HEALTH", skin);
    // The clock choice, always in view: the master the engine is running.
    let master_pos = v.state.positions.iter().find(|p| p.master).map(|p| p.pos);
    let (mr, mresp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::hover());
    let p = ui.painter();
    paint::oled_well(p, mr.shrink2(Vec2::new(2.0, 3.0)), skin);
    let text = match master_pos {
        Some(pos) => format!("MASTER CLOCK \u{b7} {}", pos.label()),
        None => "MASTER CLOCK \u{b7} INTERNAL".to_string(),
    };
    mresp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &text));
    paint::oled_text(p, Pos2::new(mr.left() + 12.0, mr.center().y), &text, paint::OLED_S + 4.0, skin.oled);
    if master_pos.is_some() {
        let at = Rect::from_min_size(Pos2::new(mr.right() - 96.0, mr.center().y - 10.0), Vec2::new(88.0, 20.0));
        let mut child =
            ui.new_child(egui::UiBuilder::new().max_rect(at).layout(egui::Layout::left_to_right(egui::Align::Center)));
        if paint::pill_labeled(&mut child, "Internal", "Use internal clock", skin).clicked() {
            actions.push(FlowAction::Edit(Edit::SetMaster { pos: None }));
        }
    }
    ui.add_space(4.0);
    for (i, o) in list.iter().enumerate() {
        let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::click());
        resp.widget_info(|| {
            WidgetInfo::labeled(
                WidgetType::Button,
                true,
                format!(
                    "Ranked output {} \u{b7} {} \u{b7} {} \u{b7} {}{}",
                    i + 1,
                    o.name,
                    o.status,
                    o.health,
                    if o.master { " \u{b7} MASTER" } else { "" }
                ),
            )
        });
        if resp.clicked() {
            if let Some(id) = o.slots.first() {
                actions.push(FlowAction::Select(Selection::Slot(*id)));
            }
        }
        let p = ui.painter();
        let t = paint::touch(ui.ctx(), &resp);
        if t.hover > 0.0 {
            let mut b = Batch::new();
            b.pane(r.shrink(1.0), 7.0, skin.p1, 0.35 * t.hover, skin.accent, t.hover, t.hover);
            b.paint(p);
        }
        paint::seam(p, r.left_bottom(), r.right_bottom(), skin);
        let tag = Rect::from_min_size(Pos2::new(r.left() + 4.0, r.top() + 10.0), Vec2::new(22.0, 22.0));
        paint::recess(p, tag, skin, 4);
        paint::etched_text(
            p,
            tag.center(),
            Align2::CENTER_CENTER,
            &format!("{}", i + 1),
            skin,
            skin.ink,
            11.0,
            true,
            0.0,
            0.9,
        );
        paint::truncated(
            p,
            Pos2::new(tag.right() + 8.0, r.top() + 9.0),
            Align2::LEFT_TOP,
            &o.name,
            paint::font(ui.ctx(), "label-bold", 11.5),
            skin.ink,
            r.width() - 130.0,
        );
        let words = [o.status.as_str(), o.health.as_str()]
            .iter()
            .filter(|w| !w.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" \u{b7} ");
        paint::truncated(
            p,
            Pos2::new(tag.right() + 8.0, r.top() + 24.0),
            Align2::LEFT_TOP,
            &format!("{} \u{b7} {} ch \u{b7} {} routes \u{b7} {}", o.pos.label(), o.channels, o.routes, words),
            paint::font(ui.ctx(), "label", 9.5),
            skin.text(skin.ink, 0.55),
            r.width() - 130.0,
        );
        // Health as a small meter: the score's share of a perfect 100.
        let bar = Rect::from_min_size(Pos2::new(r.right() - 72.0, r.top() + 12.0), Vec2::new(66.0, 5.0));
        p.rect_filled(bar, 1.0, paint::alpha(skin.ink, 0.12));
        let k = (o.score as f32 / 100.0).clamp(0.0, 1.0);
        let colour = if k > 0.8 {
            GREEN
        } else if k > 0.5 {
            AMBER
        } else {
            RED
        };
        p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * k, bar.height())), 1.0, colour);
        let chip_x = r.right() - 72.0;
        if o.master {
            let at = Rect::from_min_size(Pos2::new(chip_x, r.top() + 24.0), Vec2::new(66.0, 14.0));
            p.rect_filled(at, 7.0, skin.accent);
            paint::etched_text(
                p,
                at.center(),
                Align2::CENTER_CENTER,
                "MASTER",
                skin,
                skin.on_accent(),
                8.5,
                true,
                0.08,
                1.0,
            );
        } else if o.can_master {
            let at = Rect::from_min_size(Pos2::new(chip_x, r.top() + 22.0), Vec2::new(66.0, 18.0));
            let mut child = ui.new_child(
                egui::UiBuilder::new().max_rect(at).layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let label = format!("Make master ({})", o.pos.label());
            if paint::pill_labeled(&mut child, "Master", &label, skin).clicked() {
                actions.push(FlowAction::Edit(Edit::SetMaster { pos: Some(o.pos) }));
            }
        }
    }
    if list.is_empty() {
        paint::etched_text(
            ui.painter(),
            ui.cursor().min + Vec2::new(8.0, 14.0),
            Align2::LEFT_CENTER,
            "No output devices yet.",
            skin,
            skin.ink,
            11.5,
            false,
            0.0,
            0.6,
        );
        ui.add_space(24.0);
    }
}
