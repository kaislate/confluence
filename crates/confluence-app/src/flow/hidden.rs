//! Devices taken off the bench: they go on working, and are kept in a tray
//! from which they can be brought back.

use std::collections::{BTreeSet, HashMap, HashSet};

use confluence_api::{PositionStatus, State};
use eframe::egui::{self, Align2, Id, Pos2, Rect, ScrollArea, Sense, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType};

use super::pen::Pen;
use super::{art, model, Views};
use crate::gear::lit::Batch;
use crate::gear::paint;
use crate::gear::skins::GearSkin;
use crate::matrix::band_keys;

/// The devices' keys: a bus is never hidden.
fn keys(state: &State) -> HashMap<u32, String> {
    let mut keys = band_keys(&state.slots, &state.positions);
    for s in state.slots.iter().filter(|s| s.is_bus()) {
        keys.remove(&s.id);
    }
    keys
}

/// The slots of the devices in `hidden`.
pub fn slots(state: &State, hidden: &BTreeSet<String>) -> HashSet<u32> {
    if hidden.is_empty() {
        return HashSet::new();
    }
    keys(state).into_iter().filter(|(_, k)| hidden.contains(k)).map(|(id, _)| id).collect()
}

/// `hidden` with the devices of `slots` put away, or back on the bench.
pub fn with(state: &State, hidden: &BTreeSet<String>, slots: &[u32], away: bool) -> BTreeSet<String> {
    let keys = keys(state);
    let mut out = hidden.clone();
    for k in slots.iter().filter_map(|s| keys.get(s)) {
        if away {
            out.insert(k.clone());
        } else {
            out.remove(k);
        }
    }
    out
}

/// `hidden` without the positions that are empty now: what is put there next
/// is something else, and is shown. `None`: as it is.
pub fn pruned(state: &State, hidden: &BTreeSet<String>) -> Option<BTreeSet<String>> {
    let empty = |k: &String| {
        let at = k.strip_prefix("pos:");
        at.is_some_and(|at| {
            state.positions.iter().any(|p| p.status == PositionStatus::Empty && p.pos.to_string() == at)
        })
    };
    let kept: BTreeSet<String> = hidden.iter().filter(|k| !empty(k)).cloned().collect();
    (kept.len() < hidden.len()).then_some(kept)
}

/// The devices on the bench that no route goes to or comes from, one slot of
/// each.
pub fn idle(v: &Views) -> Vec<u32> {
    let own = super::patch::Owners::new(&v.state.slots);
    let used: HashSet<u32> =
        v.points.iter().flat_map(|p| [own.of(true, p.input), own.of(false, p.output)]).flatten().map(|o| o.2).collect();
    let keys = keys(v.state);
    // A device is one, however many slots it has.
    let busy: HashSet<&String> = used.iter().filter_map(|s| keys.get(s)).collect();
    let idle = keys.iter().filter(|(_, k)| !busy.contains(k) && !v.hidden.contains(*k));
    one_each(idle.map(|(id, _)| *id).collect(), &keys)
}

/// The first slot of each device in `ids`.
fn one_each(mut ids: Vec<u32>, keys: &HashMap<u32, String>) -> Vec<u32> {
    let mut seen = HashSet::new();
    ids.sort_unstable();
    ids.retain(|id| seen.insert(&keys[id]));
    ids
}

/// A hidden device: the first of its slots stands for it.
pub fn list(v: &Views) -> Vec<u32> {
    let keys = keys(v.state);
    one_each(keys.iter().filter(|(_, k)| v.hidden.contains(*k)).map(|(id, _)| *id).collect(), &keys)
}

/// What was asked for in the tray.
pub enum Asked {
    Show(Vec<u32>),
    HideIdle,
    Close,
}

pub const W: f32 = 340.0;
const ROW: f32 = 50.0;

/// How tall the tray wants to be.
pub fn height(v: &Views) -> f32 {
    108.0 + list(v).len().max(1) as f32 * (ROW + 6.0)
}

/// Draws the tray in `r`.
pub fn show(ui: &mut Ui, r: Rect, v: &Views, colour: &dyn Fn(u32) -> egui::Color32, s: &GearSkin) -> Option<Asked> {
    let _ = ui.interact(r, Id::new("flow-hidden-tray"), Sense::click_and_drag());
    let p = ui.painter().clone();
    paint::floating(&p, r, s, 12);
    let pen = Pen { p: &p, z: 1.0, s };
    pen.text(r.min + Vec2::new(18.0, 24.0), Align2::LEFT_CENTER, "Hidden devices", 15.0, true, s.ink, 200.0);
    let mut out = None;
    let close = Rect::from_min_size(Pos2::new(r.right() - 82.0, r.top() + 12.0), Vec2::new(66.0, 24.0));
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(close)
            .layout(egui::Layout::right_to_left(egui::Align::Center))
            .id_salt("hidden-close"),
    );
    if paint::pill_labeled(&mut row, "Close", "Close hidden devices", s).clicked() {
        out = Some(Asked::Close);
    }
    let all = list(v);
    let foot = Rect::from_min_max(Pos2::new(r.left() + 14.0, r.bottom() - 42.0), r.max - Vec2::new(14.0, 12.0));
    let body =
        Rect::from_min_max(Pos2::new(r.left() + 12.0, r.top() + 46.0), Pos2::new(r.right() - 12.0, foot.top() - 6.0));
    if all.is_empty() {
        let text = "A device you hide goes on working. Select one and press Del, and find it here.";
        let f = paint::font(ui.ctx(), "label", 12.0);
        let g = p.layout(text.into(), f, s.text(s.ink, 0.75), body.width() - 12.0);
        p.galley(body.min + Vec2::new(6.0, 4.0), g, s.ink);
    }
    let mut child = ui.new_child(UiBuilder::new().max_rect(body).id_salt("hidden-body"));
    ScrollArea::vertical().id_salt("flow-hidden-list").auto_shrink([false, false]).show(&mut child, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        for id in &all {
            let Some(slot) = v.state.slots.iter().find(|s| s.id == *id) else { continue };
            let name = model::node_name(slot);
            let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width() - 4.0, ROW), Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("Show {name} on the bench")));
            let t = paint::touch(ui.ctx(), &resp);
            let c = colour(*id);
            let p = ui.painter().clone();
            let pen = Pen { p: &p, z: 1.0, s };
            let mut b = Batch::new();
            b.glow(r, 7.0, 12.0, c, 0.45 * t.hover);
            let tone = paint::mix(paint::mix(s.p3, s.ground, 0.4), c, 0.08 + 0.16 * t.hover);
            b.pane(r, 7.0, tone, 0.9, c, 0.12 + 1.1 * t.hover, t.hover);
            b.paint(&p);
            let pic = Rect::from_min_size(r.min + Vec2::splat(5.0), Vec2::new(64.0, 40.0));
            art::show(&pen, pic, art::device_key(v.state, slot), c);
            let x = pic.right() + 12.0;
            let room = r.right() - x - 58.0;
            pen.text(Pos2::new(x, r.top() + 17.0), Align2::LEFT_CENTER, &name, 13.0, true, s.ink, room);
            let bad = model::unavailable(v.state, slot).map(|b| b.1);
            let at = model::position_of(v.state, *id).map(|p| p.pos.label());
            let about = [at.as_deref(), bad].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
            pen.text(Pos2::new(x, r.top() + 34.0), Align2::LEFT_CENTER, &about, 11.0, false, s.text(s.ink, 0.72), room);
            let ink = crate::faces::controls::on_plate(s.accent, s);
            let ink = paint::mix(s.text(s.ink, 0.75), ink, t.hover);
            pen.text(r.right_center() - Vec2::new(12.0, 0.0), Align2::RIGHT_CENTER, "Show", 12.0, true, ink, 50.0);
            if resp.clicked() {
                out = Some(Asked::Show(vec![*id]));
            }
        }
    });
    let mut row = ui.new_child(
        UiBuilder::new().max_rect(foot).layout(egui::Layout::left_to_right(egui::Align::Center)).id_salt("hidden-foot"),
    );
    row.spacing_mut().item_spacing.x = 8.0;
    if !all.is_empty() && paint::pill_labeled(&mut row, "Show all", "Show all hidden devices", s).clicked() {
        out = Some(Asked::Show(all.clone()));
    }
    let n = idle(v).len();
    if n > 0 {
        let label = format!("Hide unused  {n}");
        if paint::pill_labeled(&mut row, &label, "Hide devices without a route", s).clicked() {
            out = Some(Asked::HideIdle);
        }
    }
    out
}
