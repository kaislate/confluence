//! Taking a device out of its position: its key on the card, the Delete key,
//! the bin a carried card is dropped on, and every offline device of a
//! section at once.
//!
//! Undo brings a cleared device back with its channels and routes, so it goes at
//! once. An older engine cannot (its undo history ends there): on one of those
//! a device with routes is asked about first, on the card, with how many go.

use confluence_api::{PointState, PosId, PositionState, PositionStatus, SlotState};
use eframe::egui::{self, Align2, Color32, Id, Key, Pos2, Rect, Sense, Vec2, WidgetInfo, WidgetType};

use crate::commands::Edit;
use crate::devices_screen::{split_name, Confirm, ScreenAction, ScreenState, DOUBLE_CLICK_SECS};
use crate::gear::icons::{self, Icon};
use crate::gear::lit::{self, Batch, Material};
use crate::gear::paint;
use crate::gear::skins::{self, GearSkin, RED};

/// The line's height on a card: it covers the name and what is under it.
const LINE_H: f32 = 46.0;
/// The bin's size, and how far it stands off the screen's foot.
const BIN: Vec2 = Vec2::new(300.0, 58.0);
const BIN_UP: f32 = 22.0;

/// How many routes begin or end at `p`'s device.
pub fn routes_of(p: &PositionState, slots: &[SlotState], points: &[PointState]) -> usize {
    let own: Vec<&SlotState> = p.slots.iter().filter_map(|id| slots.iter().find(|s| s.id == *id)).collect();
    let at = |ch: u32, first: u32, n: u32| (first..first + n).contains(&ch);
    points
        .iter()
        .filter(|r| own.iter().any(|s| at(r.input, s.first_input, s.inputs) || at(r.output, s.first_output, s.outputs)))
        .count()
}

/// "1 route goes too", "4 routes go too".
fn goes_too(routes: usize) -> String {
    if routes == 1 {
        "1 route goes too".into()
    } else {
        format!("{routes} routes go too")
    }
}

/// Whether `p` can be emptied at all: a built-in virtual device cannot.
pub fn removable(p: &PositionState) -> bool {
    !p.pos.group.is_virtual() && p.status != PositionStatus::Empty
}

/// What `p` is called once it is gone: its name and where it was.
fn called(p: &PositionState) -> String {
    let name = p.device.as_ref().map(|d| split_name(d.kind, &d.name).0).filter(|n| !n.is_empty());
    name.map_or_else(|| p.pos.label(), |n| format!("{n} from {}", p.pos.label()))
}

/// Takes `p`'s device out, or asks on its card where routes would go with it
/// for good.
/// A built-in device is offered to be switched off instead.
pub fn ask(p: &PositionState, st: &mut ScreenState, actions: &mut Vec<ScreenAction>, now: f64) {
    let on = !matches!(p.status, PositionStatus::Off | PositionStatus::Empty);
    if p.pos.group.is_virtual() {
        if on {
            st.confirm = Some(Confirm { pos: p.pos, clear: false, at: now });
        }
        return;
    }
    if !removable(p) {
        return;
    }
    if !st.undoes && st.routes.get(&p.pos).copied().unwrap_or(0) > 0 {
        st.confirm = Some(Confirm { pos: p.pos, clear: true, at: now });
    } else {
        remove(p, st, actions);
    }
}

fn remove(p: &PositionState, st: &mut ScreenState, actions: &mut Vec<ScreenAction>) {
    st.confirm = None;
    let what = match st.routes.get(&p.pos).copied().unwrap_or(0) {
        0 => called(p),
        1 => format!("{} and its route", called(p)),
        n => format!("{} and its {n} routes", called(p)),
    };
    st.removed.insert(p.pos, what);
    actions.push(ScreenAction::Edit(Edit::ClearPosition { pos: p.pos }));
}

/// The question on the card `card`, one line along its foot: how many routes
/// go, and both answers. Enter removes and Escape keeps. It was asked `since`
/// seconds ago: the second half of a double-click on the key is no answer.
pub fn line(
    ui: &mut egui::Ui,
    card: Rect,
    p: &PositionState,
    skin: &GearSkin,
    st: &mut ScreenState,
    actions: &mut Vec<ScreenAction>,
    since: f64,
) {
    let routes = st.routes.get(&p.pos).copied().unwrap_or(0);
    let h = LINE_H.min(card.height() - 6.0);
    let r = Rect::from_min_max(
        Pos2::new(card.left() + 4.0, card.bottom() - h - 3.0),
        Pos2::new(card.right() - 4.0, card.bottom() - 3.0),
    );
    // What is under it takes no clicks meant for it.
    ui.interact(r, Id::new(("remove-line", p.pos.to_string())), Sense::click());
    let painter = ui.painter().clone();
    let radius = 7.0;
    let face = if skin.light() { paint::mix(skin.p2, RED, 0.18) } else { paint::mix(skin.bed, RED, 0.12) };
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        b.shadow(r, radius, 8.0, Vec2::new(2.0, 3.0), 0.7);
        b.slab(r, radius, 2.0, 1.5, Material::matte(face));
        b.pane(r, radius, face, 0.6, RED, 0.45, 0.0);
        b.paint(&painter);
    } else {
        painter.rect_filled(r, radius, face);
        painter.rect_stroke(r, radius, egui::Stroke::new(1.0, paint::alpha(RED, 0.7)), egui::StrokeKind::Inside);
    }
    let inner = r.shrink2(Vec2::new(8.0, 0.0));
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    let mut keys = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(layout));
    keys.spacing_mut().item_spacing.x = 6.0;
    let (yes, no) = paint::compact_pills(&mut keys, |ui| {
        // On a compact card "Keep" comes to stand where the key was.
        let yes = paint::pill_tinted(ui, "Remove", "Remove it and its routes", RED, skin).clicked();
        let no = paint::pill_labeled(ui, "Keep", "Keep the device", skin).clicked();
        (yes, no)
    });
    let (yes, no) = if since < DOUBLE_CLICK_SECS { (false, false) } else { (yes, no) };
    let text = format!("Remove? {}.", goes_too(routes));
    let room = keys.min_rect().left() - 8.0 - inner.left();
    let words = Rect::from_min_size(inner.min, Vec2::new(room.max(0.0), inner.height()));
    let label = ui.interact(words, Id::new(("remove-text", p.pos.to_string())), Sense::hover());
    label.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &text));
    let ink = skins::ink_on(face);
    let font = paint::font(ui.ctx(), "label-bold", 11.5);
    paint::truncated(&painter, words.left_center(), Align2::LEFT_CENTER, &text, font, ink, room);
    let typing = ui.ctx().memory(|m| m.focused().is_some_and(|f| f != Id::new(("position-card", p.pos.to_string()))));
    let (enter, escape) = if typing {
        (false, false)
    } else {
        ui.input_mut(|i| {
            let mut key = |k| i.consume_key(egui::Modifiers::NONE, k);
            (key(Key::Enter), key(Key::Escape))
        })
    };
    if yes || enter {
        remove(p, st, actions);
    } else if no || escape {
        st.confirm = None;
    }
}

/// Where the bin stands in the screen `area`.
pub fn bin_rect(area: Rect) -> Rect {
    let c = Pos2::new(area.center().x, area.bottom() - BIN_UP - BIN.y / 2.0);
    Rect::from_center_size(c, BIN.min(area.size()))
}

/// The bin, while the card of `p` is carried: true while it would be dropped in.
pub fn bin(ui: &egui::Ui, area: Rect, p: &PositionState, skin: &GearSkin) -> bool {
    let ctx = ui.ctx();
    let can = removable(p);
    let r = bin_rect(area);
    let over = ctx.input(|i| i.pointer.latest_pos()).is_some_and(|at| r.contains(at));
    let k = ctx.animate_bool_with_time(Id::new("remove-bin-over"), over && can, 0.12);
    let layer = egui::LayerId::new(egui::Order::Foreground, Id::new("remove-bin"));
    let painter = ctx.layer_painter(layer);
    let floor = paint::mix(skins::shift(skin.bed, -0.25), RED, 0.10 + 0.20 * k);
    if lit::on(ctx) {
        let mut b = Batch::new();
        b.shadow(r, 14.0, 26.0, Vec2::new(4.0, 10.0), 0.8);
        b.slab(r, 14.0, 4.0, 4.0, Material::coat(skin.p2));
        let red = if can { 0.10 + 0.45 * k } else { 0.0 };
        b.glowing_recess(r.shrink(5.0), 10.0, 5.0, Material::coat(floor), RED, red);
        b.glow(r, 14.0, 24.0, RED, 0.45 * k);
        b.paint(&painter);
        lit::light(ctx, r.center(), 40.0, RED, 0.6 * k, 260.0);
    } else {
        painter.rect_filled(r, 14.0, skin.p2);
        painter.rect_filled(r.shrink(5.0), 10.0, floor);
        let edge = paint::alpha(RED, if can { 0.4 + 0.6 * k } else { 0.0 });
        painter.rect_stroke(r.shrink(5.0), 10.0, egui::Stroke::new(1.5, edge), egui::StrokeKind::Inside);
    }
    let text = if !can {
        format!("{} is built in: it stays", p.pos.label())
    } else if over {
        format!("Let go to remove {}", p.pos.label())
    } else {
        "Drop here to remove".to_string()
    };
    let place = ui.interact(r, Id::new("remove-bin-place"), Sense::hover());
    place.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &text));
    let ink = paint::alpha(skins::ink_on(floor), if can { 0.85 + 0.15 * k } else { 0.75 });
    let font = paint::font(ctx, "label-bold", 13.0);
    let g = painter.layout(text, font, ink, r.width() - 70.0);
    let wide = g.size().x + 26.0;
    let left = r.center().x - wide / 2.0;
    let mark = Rect::from_center_size(Pos2::new(left + 8.0, r.center().y), Vec2::splat(17.0 + 3.0 * k));
    icons::draw(&painter, mark, Icon::Bin, ink);
    painter.galley(Pos2::new(left + 26.0, r.center().y - g.size().y / 2.0), g, Color32::WHITE);
    over && can
}

/// The devices of `positions` whose hardware is away.
pub fn offline<'a>(positions: impl Iterator<Item = &'a PositionState>) -> Vec<PosId> {
    positions
        .filter(|p| removable(p) && matches!(p.status, PositionStatus::Filled { online: false }))
        .map(|p| p.pos)
        .collect()
}

/// Asks about every offline device of a section, under its header.
pub fn offline_question(
    ctx: &egui::Context,
    anchor: Rect,
    title: &str,
    gone: &[PosId],
    skin: &GearSkin,
    st: &mut ScreenState,
    actions: &mut Vec<ScreenAction>,
) {
    if st.offline_asked.as_deref() != Some(title) {
        return;
    }
    if gone.is_empty() {
        st.offline_asked = None;
        return;
    }
    let routes: usize = gone.iter().filter_map(|p| st.routes.get(p)).sum();
    let what = if gone.len() == 1 { "1 offline device".to_string() } else { format!("{} offline devices", gone.len()) };
    let mut question = format!("Remove {what} from {title}?");
    if routes > 0 {
        question.push_str(&format!(" {}.", goes_too(routes)));
    }
    let names: Vec<String> = gone.iter().map(|p| p.label()).collect();
    let shown = egui::Area::new(Id::new("remove-offline"))
        .order(egui::Order::Foreground)
        .fixed_pos(anchor.left_bottom() + Vec2::new(8.0, 2.0))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(&question).on_hover_text(names.join("\n"));
                        let yes = paint::pill_tinted(ui, "Remove", "Remove the offline devices", RED, skin).clicked();
                        let no = paint::pill_labeled(ui, "Keep", "Keep the offline devices", skin).clicked();
                        (yes, no)
                    })
                    .inner
                })
                .inner
        });
    let (yes, no) = shown.inner;
    if yes {
        for (k, pos) in gone.iter().enumerate() {
            // One note for them all, with the last.
            st.removed.insert(*pos, if k + 1 == gone.len() { what.clone() } else { String::new() });
            actions.push(ScreenAction::Edit(Edit::ClearPosition { pos: *pos }));
        }
    }
    if yes || no || ctx.input(|i| i.key_pressed(Key::Escape)) {
        st.offline_asked = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{ClockRole, DeviceKind, PositionDevice};

    fn position(pos: &str, status: PositionStatus, slots: Vec<u32>) -> PositionState {
        PositionState {
            pos: pos.parse().unwrap(),
            status,
            device: Some(PositionDevice { kind: DeviceKind::NetSend, name: "10.0.0.2:9/Main:2".into() }),
            shape: None,
            daw: None,
            master: false,
            color: None,
            slots,
        }
    }

    fn slot(id: u32, first_input: u32, inputs: u32, first_output: u32, outputs: u32) -> SlotState {
        SlotState {
            id,
            name: "S".into(),
            device: String::new(),
            role: ClockRole::Soft,
            online: true,
            first_input,
            inputs,
            first_output,
            outputs,
            color: None,
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
            input_names: Vec::new(),
            output_names: Vec::new(),
        }
    }

    const HERE: PositionStatus = PositionStatus::Filled { online: true };
    const AWAY: PositionStatus = PositionStatus::Filled { online: false };

    #[test]
    fn a_device_counts_each_of_its_routes_once() {
        let slots = [slot(1, 0, 2, 0, 2), slot(2, 2, 2, 2, 2)];
        let at = |input, output| PointState { input, output, gain_db: 0.0, mute: false, invert: false };
        // Into itself (once), out to the other, and one that is not its own.
        let points = [at(0, 0), at(1, 3), at(2, 2)];
        assert_eq!(routes_of(&position("net-out:1", HERE, vec![1]), &slots, &points), 2);
        assert_eq!(routes_of(&position("net-out:1", HERE, vec![1, 2]), &slots, &points), 3);
        assert_eq!(routes_of(&position("net-out:1", HERE, vec![]), &slots, &points), 0);
        assert_eq!((goes_too(1), goes_too(4)), ("1 route goes too".into(), "4 routes go too".into()));
    }

    #[test]
    fn only_a_device_whose_routes_would_be_lost_is_asked_about() {
        let p = position("net-out:1", HERE, vec![1]);
        let (mut st, mut actions) = (ScreenState::default(), Vec::new());
        ask(&p, &mut st, &mut actions, 0.0);
        assert_eq!(actions, [ScreenAction::Edit(Edit::ClearPosition { pos: p.pos })], "no routes: at once");
        assert!(st.confirm.is_none() && st.removed.contains_key(&p.pos));
        actions.clear();
        st.routes.insert(p.pos, 2);
        ask(&p, &mut st, &mut actions, 0.0);
        assert!(actions.is_empty(), "nothing before the answer");
        assert!(st.confirm.is_some_and(|c| c.clear && c.pos == p.pos));
        (st.confirm, st.undoes) = (None, true);
        ask(&p, &mut st, &mut actions, 0.0);
        assert!(st.confirm.is_none() && actions.len() == 1, "Undo brings it back: no question");
    }

    #[test]
    fn a_built_in_device_is_offered_to_be_switched_off() {
        let p = PositionState { device: None, ..position("vasio:A", PositionStatus::On { online: true }, vec![1]) };
        let (mut st, mut actions) = (ScreenState::default(), Vec::new());
        ask(&p, &mut st, &mut actions, 0.0);
        assert!(!removable(&p) && actions.is_empty());
        assert!(st.confirm.is_some_and(|c| !c.clear), "the question to turn it off");
    }

    #[test]
    fn offline_devices_are_those_whose_hardware_is_away() {
        let all = [
            position("net-out:1", HERE, vec![1]),
            position("net-out:2", AWAY, vec![2]),
            position("net-out:3", PositionStatus::Disabled, vec![3]),
            position("net-out:4", PositionStatus::Empty, vec![]),
            position("vasio:A", PositionStatus::On { online: false }, vec![4]),
        ];
        let gone: Vec<String> = offline(all.iter()).iter().map(|p| p.to_string()).collect();
        assert_eq!(gone, ["net-out:2"], "one switched off by hand is kept");
    }
}
