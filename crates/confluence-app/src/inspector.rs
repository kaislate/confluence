//! The inspector: the selected route, the selected slot (with clock health),
//! or a summary when nothing is selected.

use confluence_api::{
    byte_db, BusRef, ChainEffect, ClockRole, Command, MidiBinding, MidiControl, PluginStatus, PointState, ScaleCurve,
    SlotState, State, WidgetGroup, WidgetKind, WidgetMember,
};
use std::collections::VecDeque;

use confluence_client::{HealthSample, StoreView, HISTORY_LEN};
use eframe::egui::{self, Align2, Color32, DragValue, Pos2, Rect, RichText, Slider, TextEdit, Vec2};

use crate::gear::motion::{Motion, SILENT_DB};
use crate::gear::skins::GearSkin;
use crate::gear::{desk, lit, oled_meter, paint};

use crate::commands::Edit;
use crate::graph::{plot, Series};
use crate::matrix::{point_label, range_label, Selection};
use crate::skin::Look;
use crate::theme::{fader_db, fader_pos, GAIN_MAX_DB, GAIN_MIN_DB};

/// The figures on the gain fader's scale (dB).
pub const FADER_MARKS: [(f32, &str); 6] = [
    (-60.0, "\u{2212}60"),
    (-40.0, "\u{2212}40"),
    (-20.0, "\u{2212}20"),
    (-10.0, "\u{2212}10"),
    (0.0, "0"),
    (12.0, "+12"),
];

/// The two ends of what is inspected, one under the other. The OLED above
/// carries the title; these are the plain words (the arrow glyph is not in
/// every face), in body type so they do not compete with it.
fn ends(ui: &mut egui::Ui, from: &str, to: &str) {
    ui.label(RichText::new(format!("From {from}")).strong());
    if !to.is_empty() {
        ui.label(RichText::new(format!("To {to}")).strong());
    }
}

/// A quiet line of explanation.
fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).weak());
}

pub enum Action {
    Edit(Edit),
    /// Ask before removing this slot.
    RemoveSlot(u32),
    /// Open the plugin picker for this bus.
    PickPlugin(u32),
    /// Show this bus on the Rack screen.
    OpenInRack(u32),
    /// Unfold a matrix band (inputs or outputs) by its layout key.
    Unfold {
        input: bool,
        key: String,
    },
}

/// What the inspector needs to show plugins between engine updates.
pub struct PluginUi<'a> {
    /// Parameter values sent but not yet confirmed: (bus, param) → value.
    pub pending: &'a std::collections::HashMap<(u32, u32), f64>,
    /// A bus whose plugin is being loaded.
    pub loading: Option<u32>,
}

/// Routes with an end on one of the slot's channels.
pub fn routes_of(state: &State, slot: &SlotState) -> usize {
    let ins = slot.first_input..slot.first_input + slot.inputs;
    let outs = slot.first_output..slot.first_output + slot.outputs;
    state.points.iter().filter(|p| ins.contains(&p.input) || outs.contains(&p.output)).count()
}

/// The rack panel's OLED: what is selected, and its state in one line.
pub fn header(state: &State, selection: &Selection, point: Option<&PointState>) -> (String, String) {
    match *selection {
        Selection::None => (
            format!(
                "{} DEVICE{} \u{b7} {} ROUTE{}",
                state.slots.len(),
                if state.slots.len() == 1 { "" } else { "S" },
                state.points.len(),
                if state.points.len() == 1 { "" } else { "S" }
            ),
            "SELECT A CARD OR A CROSSPOINT".into(),
        ),
        Selection::Cell { input, output } => {
            let label = point_label(&state.slots, input, output).replace('\u{2192}', ">").to_uppercase();
            let state_line = match point {
                Some(p) => format!(
                    "{:+.1} DB{}{}",
                    p.gain_db,
                    if p.mute { " \u{b7} MUTED" } else { "" },
                    if p.invert { " \u{b7} INVERTED" } else { "" }
                ),
                None => "NO ROUTE".into(),
            };
            (label, state_line)
        }
        // The app says it (see `zone::header`): it knows how the lines are ordered.
        Selection::Zone { .. } => ("ZONE".into(), String::new()),
        Selection::Block { inputs, outputs } => {
            let label =
                format!("{} > {}", range_label(&state.slots, true, inputs), range_label(&state.slots, false, outputs));
            let n = block_routes(state, inputs, outputs).len();
            (label.to_uppercase(), if n == 1 { "1 ROUTE".into() } else { format!("{n} ROUTES") })
        }
        Selection::Slot(id) => match state.slots.iter().find(|s| s.id == id) {
            Some(s) => {
                let mut parts = Vec::new();
                if s.role == ClockRole::Master {
                    parts.push("MASTER".to_string());
                }
                parts.push(if s.online { "ONLINE".into() } else { "OFFLINE".into() });
                if s.inputs > 0 {
                    parts.push(format!("{} IN", s.inputs));
                }
                if s.outputs > 0 {
                    parts.push(format!("{} OUT", s.outputs));
                }
                (s.name.to_uppercase(), parts.join(" \u{b7} "))
            }
            None => ("SLOT REMOVED".into(), String::new()),
        },
    }
}

fn range_text(first: u32, n: u32) -> String {
    match n {
        0 => "none".into(),
        1 => format!("{}", first + 1),
        _ => format!("{}–{}", first + 1, first + n),
    }
}

/// A channel's level now, in dB, and whether it has clipped.
fn level(view: &StoreView, input: bool, ch: u32) -> (f32, bool) {
    let Some(m) = &view.meters else { return (SILENT_DB, false) };
    let (all, first, clipped) =
        if input { (&m.inputs, m.first_input, &m.clipped_in) } else { (&m.outputs, m.first_output, &m.clipped_out) };
    let peak = ch.checked_sub(first).and_then(|i| all.get(i as usize)).map(|v| byte_db(v[0]));
    (peak.unwrap_or(SILENT_DB), clipped.contains(&ch))
}

/// `slot`'s colour as everywhere else: its device's.
fn colour_of(state: &State, look: &Look, slot: &SlotState) -> Color32 {
    match (slot.color, state.positions.iter().find(|p| p.slots.contains(&slot.id))) {
        (Some([r, g, b]), _) => Color32::from_rgb(r, g, b),
        (None, Some(p)) => crate::devices_screen::device_color(p, &look.skin.slot_colors),
        (None, None) => look.slot(slot.id),
    }
}

/// The device that is inspected: its picture in its colour, how it is, and
/// its loudest channel each way.
pub fn slot_head(ui: &mut egui::Ui, view: &StoreView, look: &Look, id: u32, skin: &GearSkin, motion: &mut Motion) {
    let Some(state) = &view.state else { return };
    let Some(slot) = state.slots.iter().find(|s| s.id == id) else { return };
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 138.0), egui::Sense::hover());
    if !ui.is_rect_visible(r) {
        return;
    }
    let p = ui.painter();
    let colour = skin.muted(colour_of(state, look, slot));
    let pic = Rect::from_min_size(r.min + Vec2::new(0.0, 4.0), Vec2::new(r.width(), 88.0));
    let power = if slot.online { 1.0 } else { 0.15 };
    crate::picture::window(p, pic, 9.0, crate::picture::key_of_slot(&slot.device), colour, power);
    let led = if slot.online { crate::gear::skins::GREEN } else { crate::gear::skins::AMBER };
    let word = match (slot.role == ClockRole::Master, slot.online) {
        (_, false) => "OFFLINE",
        (true, _) => "MASTER CLOCK",
        _ => "ONLINE",
    };
    let f = paint::font(ui.ctx(), "label-bold", 10.0);
    let g = p.layout_no_wrap(word.into(), f, Color32::WHITE);
    let tag = Rect::from_min_size(pic.min + Vec2::splat(7.0), Vec2::new(g.size().x + 27.0, 18.0));
    p.rect_filled(tag, 9.0, Color32::from_black_alpha(190));
    paint::led_glow(p, Pos2::new(tag.left() + 11.0, tag.center().y), skin, led, 0.9);
    p.galley(Pos2::new(tag.left() + 20.0, tag.center().y - g.size().y / 2.0), g, Color32::WHITE);
    // Its loudest channel each way, in a slot under the picture.
    let ways = [(true, slot.first_input, slot.inputs), (false, slot.first_output, slot.outputs)];
    let used = ways.iter().filter(|w| w.2 > 0).count().max(1) as f32;
    let w = (r.width() - 12.0 * (used - 1.0)) / used;
    let mut x = r.left();
    for (is_input, first, n) in ways.into_iter().filter(|w| w.2 > 0) {
        let all = (first..first + n).map(|ch| level(view, is_input, ch));
        let (db, clip) = all.fold((SILENT_DB, false), |(a, c), (db, clip)| (a.max(db), c || clip));
        let (now, hold) = motion.ppm(egui::Id::new(("inspector-device", is_input)), db);
        let (now, hold) = (paint::meter_frac(now), paint::meter_frac(hold));
        let text = format!("{} {n}", if is_input { "IN" } else { "OUT" });
        let f = paint::font(ui.ctx(), "label-bold", 10.0);
        let ink = skin.text(skin.ground_ink, 0.75);
        p.text(Pos2::new(x + 1.0, pic.bottom() + 16.0), Align2::LEFT_CENTER, text, f, ink);
        let well = Rect::from_min_size(Pos2::new(x, pic.bottom() + 25.0), Vec2::new(w, 14.0));
        paint::oled_well(p, well, skin);
        let run = well.shrink2(Vec2::new(5.0, 4.0));
        let mut m = egui::epaint::Mesh::default();
        oled_meter::led_run(&mut m, run, (run.width() / 5.0) as usize, now, hold, clip, false);
        p.add(oled_meter::finished(p.ctx(), m));
        if now > 0.02 {
            let at = Pos2::new(run.left() + run.width() * now, run.center().y);
            lit::light(ui.ctx(), at, 34.0, oled_meter::led_color(now), 0.35 * now, 90.0);
        }
        x += w + 12.0;
    }
}

/// The two ends of a route as they are now: what each is, and its level.
/// Nothing is drawn of an end that is not there.
pub fn route_head(
    ui: &mut egui::Ui,
    view: &StoreView,
    look: &Look,
    input: u32,
    output: u32,
    skin: &GearSkin,
    motion: &mut Motion,
) {
    let Some(state) = &view.state else { return };
    let from = state.slots.iter().find(|s| (s.first_input..s.first_input + s.inputs).contains(&input));
    let to = state.slots.iter().find(|s| (s.first_output..s.first_output + s.outputs).contains(&output));
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 106.0), egui::Sense::hover());
    if !ui.is_rect_visible(r) {
        return;
    }
    let half = (r.width() - 34.0) / 2.0;
    let p = ui.painter();
    let ends = [(from, true, input, r.left()), (to, false, output, r.right() - half)];
    for (slot, is_input, ch, x) in ends {
        let Some(slot) = slot else { continue };
        let colour = skin.muted(colour_of(state, look, slot));
        let pic = Rect::from_min_size(Pos2::new(x, r.top() + 4.0), Vec2::new(half, 68.0));
        let power = if slot.online { 1.0 } else { 0.15 };
        crate::picture::window(p, pic, 8.0, crate::picture::key_of_slot(&slot.device), colour, power);
        let first = if is_input { slot.first_input } else { slot.first_output };
        let text = format!("{} {}", if is_input { "IN" } else { "OUT" }, ch - first + 1);
        let tag = Rect::from_min_size(pic.min + Vec2::splat(5.0), Vec2::new(10.0 + 6.4 * text.len() as f32, 15.0));
        p.rect_filled(tag, 4.0, Color32::from_black_alpha(170));
        p.text(tag.center(), Align2::CENTER_CENTER, text, paint::font(ui.ctx(), "label-bold", 10.0), Color32::WHITE);
        // Its level, in a slot under the picture.
        let (db, clip) = level(view, is_input, ch);
        let (now, hold) = motion.ppm(egui::Id::new(("inspector-level", is_input, ch)), db);
        let (now, hold) = (paint::meter_frac(now), paint::meter_frac(hold));
        let well = Rect::from_min_size(Pos2::new(x, pic.bottom() + 9.0), Vec2::new(half, 14.0));
        paint::oled_well(p, well, skin);
        let run = well.shrink2(Vec2::new(5.0, 4.0));
        let mut m = egui::epaint::Mesh::default();
        oled_meter::led_run(&mut m, run, (run.width() / 5.0) as usize, now, hold, clip, false);
        p.add(oled_meter::finished(p.ctx(), m));
        if now > 0.02 {
            let at = Pos2::new(run.left() + run.width() * now, run.center().y);
            lit::light(ui.ctx(), at, 34.0, oled_meter::led_color(now), 0.35 * now, 90.0);
        }
    }
    // The way across.
    let c = Pos2::new(r.center().x, r.top() + 38.0);
    let ink = egui::Stroke::new(2.0, skin.text(skin.ground_ink, 0.7));
    p.line_segment([c - Vec2::new(7.0, 0.0), c + Vec2::new(6.0, 0.0)], ink);
    p.line_segment([c + Vec2::new(1.0, -5.0), c + Vec2::new(6.0, 0.0)], ink);
    p.line_segment([c + Vec2::new(1.0, 5.0), c + Vec2::new(6.0, 0.0)], ink);
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    view: &StoreView,
    look: &Look,
    selection: &Selection,
    point: Option<PointState>,
    history: Option<&VecDeque<Option<HealthSample>>>,
    editable: bool,
    plugin_ui: &PluginUi,
    monitor: &mut crate::midi_monitor::MonitorUi,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let Some(state) = &view.state else {
        ui.label("Waiting for the engine…");
        return actions;
    };
    ui.add_enabled_ui(editable, |ui| match *selection {
        Selection::None => summary(ui, look, state, &mut actions),
        Selection::Cell { input, output } => point_panel(ui, state, input, output, point, &mut actions),
        Selection::Slot(id) => slot_panel(ui, look, view, history, state, id, plugin_ui, &mut actions),
        Selection::Block { inputs, outputs } => block_panel(ui, state, inputs, outputs, &mut actions),
        Selection::Zone { .. } => {}
    });
    // Everything the MIDI inputs send, whatever is selected: folded until asked for.
    let edits = desk::fold(ui, "MIDI monitor", false, |ui| crate::midi_monitor::show(ui, state, monitor, editable));
    actions.extend(edits.unwrap_or_default().into_iter().map(Action::Edit));
    actions
}

/// The routes inside a block of inputs and outputs, in engine order.
fn block_routes(state: &State, (i0, i1): (u32, u32), (o0, o1): (u32, u32)) -> Vec<&PointState> {
    state.points.iter().filter(|p| (i0..i1).contains(&p.input) && (o0..o1).contains(&p.output)).collect()
}

/// A folded cell: both ends, the routes behind it, and a way to unfold it.
fn block_panel(ui: &mut egui::Ui, state: &State, inputs: (u32, u32), outputs: (u32, u32), actions: &mut Vec<Action>) {
    ends(ui, &range_label(&state.slots, true, inputs), &range_label(&state.slots, false, outputs));
    let routes = block_routes(state, inputs, outputs);
    let count = if routes.len() == 1 { "1 route".to_string() } else { format!("{} routes", routes.len()) };
    desk::section(ui, &count);
    for p in &routes {
        ui.label(
            format!("{} \u{b7} {:+.1} dB", point_label(&state.slots, p.input, p.output), p.gain_db).replace("+-", "-"),
        );
    }
    // The keys the matrix saves bands under (order and folding change none of them).
    let layout = crate::matrix::GridLayout::arranged(
        &state.slots,
        &state.positions,
        crate::matrix::CELL_DEFAULT,
        &crate::prefs::LayoutPrefs::default(),
    );
    let key_of = |input: bool, ch: u32| {
        let axis = if input { &layout.rows } else { &layout.cols };
        axis.bands.iter().find(|b| ch >= b.first_channel && ch < b.first_channel + b.channels).map(|b| b.key.clone())
    };
    ui.horizontal(|ui| {
        for (input, (start, end), text) in [(true, inputs, "Unfold inputs"), (false, outputs, "Unfold outputs")] {
            if end > start + 1 {
                if let Some(key) = key_of(input, start) {
                    if ui.add(desk::key(text)).clicked() {
                        actions.push(Action::Unfold { input, key });
                    }
                }
            }
        }
    });
}

fn summary(ui: &mut egui::Ui, look: &Look, state: &State, actions: &mut Vec<Action>) {
    for n in &state.notices {
        // The finish's warning tone (dark on a light ground); the skin file's
        // warn colour is for the matrix.
        let _ = look;
        ui.label(RichText::new(n).color(ui.visuals().warn_fg_color));
    }
    if !state.notices.is_empty() {
        ui.add_space(8.0);
    }
    if !state.widget_groups.is_empty() || !state.midi_curves.is_empty() {
        desk::section(ui, "Widgets");
        for g in &state.widget_groups {
            ui.label(format!("{} · {} · {} members", g.name, g.kind.label(), g.members.len()));
        }
        let shaped = state.midi_curves.iter().filter(|c| c.curve != ScaleCurve::Linear).count();
        if shaped > 0 {
            note(ui, &format!("{shaped} shaped control{}", if shaped == 1 { "" } else { "s" }));
        }
    }
    // Rigs are the whole MIDI setup, not one route's: they live here, where
    // they can be reached with nothing selected.
    rig_section(ui, state, actions);
    note(ui, "Click a cell or a slot header to inspect it.");
}

fn point_panel(
    ui: &mut egui::Ui,
    state: &State,
    input: u32,
    output: u32,
    point: Option<PointState>,
    actions: &mut Vec<Action>,
) {
    let label = point_label(&state.slots, input, output);
    let (from, to) = label.split_once(" \u{2192} ").unwrap_or((label.as_str(), ""));
    ends(ui, from, to);
    let set =
        |gain_db: f32, mute: bool, invert: bool| Action::Edit(Edit::SetPoint { input, output, gain_db, mute, invert });
    match point {
        Some(p) => {
            desk::section(ui, "Gain");
            // The fader moves a position (fine steps near 0 dB, see
            // `fader_db`); the number field shows and edits the real gain, so
            // the fader's range never overwrites a gain outside it.
            let mut pos = fader_pos(p.gain_db);
            let mut typed = p.gain_db;
            let marks = FADER_MARKS.map(|(db, text)| (fader_pos(db), text));
            let slider = desk::fader(ui, &mut pos, "Gain (dB)", &marks);
            let mut toggled = None;
            let field = ui
                .horizontal(|ui| {
                    let field = ui
                        .scope(|ui| {
                            ui.spacing_mut().interact_size = Vec2::new(84.0, paint::PILL_H);
                            let value =
                                DragValue::new(&mut typed).range(GAIN_MIN_DB..=GAIN_MAX_DB).speed(0.1).suffix(" dB");
                            desk::drag(ui, value)
                        })
                        .inner;
                    // Mute cuts in the fault colour, phase lights in the accent.
                    let cut = ui.visuals().error_fg_color;
                    if desk::latch(ui, "Mute", p.mute, Some(cut)).clicked() {
                        toggled = Some(set(p.gain_db, !p.mute, p.invert));
                    }
                    if desk::latch(ui, "Invert", p.invert, None).on_hover_text("Invert the phase").clicked() {
                        toggled = Some(set(p.gain_db, p.mute, !p.invert));
                    }
                    field
                })
                .inner;
            let gain = if field.changed() {
                typed
            } else if slider.changed() {
                (fader_db(pos) * 10.0).round() / 10.0 // 0.1 dB steps
            } else {
                p.gain_db
            };
            if gain != p.gain_db {
                actions.push(set(gain, p.mute, p.invert));
            }
            actions.extend(toggled);
            midi_section(ui, state, input, output, actions);
            desk::section(ui, "Route");
            if ui.add(desk::key("Remove route")).clicked() {
                actions.push(Action::Edit(Edit::RemovePoint { input, output }));
            }
        }
        None => {
            note(ui, "No route");
            if ui.add(desk::key("Route at 0 dB")).clicked() {
                actions.push(set(0.0, false, false));
            }
        }
    }
}

/// A group name not in use yet (`Gang 1`, `Gang 2`, …).
fn fresh_group_name(groups: &[WidgetGroup], kind: WidgetKind) -> String {
    (1..)
        .map(|n| format!("{} {n}", kind.label()))
        .find(|name| !groups.iter().any(|g| &g.name == name))
        .unwrap_or_default()
}

/// One control's curve picker; a choice sends the edit, and a stored curve can
/// be removed.
fn curve_picker(ui: &mut egui::Ui, state: &State, control: &MidiControl, actions: &mut Vec<Action>) {
    let stored = state.midi_curves.iter().find(|c| &c.control == control);
    let curve = stored.map(|c| c.curve).unwrap_or_default();
    ui.label("Curve");
    desk::combo(ui, |ui| {
        egui::ComboBox::from_id_salt(("curve", &control.device, control.channel, control.cc))
            .selected_text(curve.label())
            .show_ui(ui, |ui| {
                for c in ScaleCurve::ALL {
                    if desk::choice(ui, c == curve, c.label()).clicked() && c != curve {
                        actions.push(Action::Edit(Edit::SetMidiCurve {
                            device: control.device.clone(),
                            channel: control.channel,
                            cc: control.cc,
                            curve: c,
                        }));
                    }
                }
            })
            .response
    });
    if stored.is_some() && ui.add(desk::small("Remove curve")).clicked() {
        actions.push(Action::Edit(Edit::RemoveMidiCurve {
            device: control.device.clone(),
            channel: control.channel,
            cc: control.cc,
        }));
    }
}

/// The groups this route's controls belong to: members, offsets and scales,
/// with a way to leave or delete one.
fn group_editor(ui: &mut egui::Ui, state: &State, controls: &[MidiControl], actions: &mut Vec<Action>) {
    let groups: Vec<&WidgetGroup> =
        state.widget_groups.iter().filter(|g| g.members.iter().any(|m| controls.contains(&m.control))).collect();
    for g in groups {
        let mut edited = g.clone();
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} · {}", g.kind.label(), g.name)).strong());
            if ui.add(desk::small("Delete group")).clicked() {
                edited.members.clear();
                changed = true;
            }
        });
        for m in &g.members {
            let binding = state.midi_bindings.iter().find(|b| b.control() == m.control);
            let route = binding
                .map(|b| point_label(&state.slots, b.input, b.output))
                .unwrap_or_else(|| format!("CC {} · ch {}", m.control.cc, m.control.channel));
            // A radio set shows which member is on: past halfway, as the
            // engine counts it.
            let on = binding.is_some_and(|b| {
                state.points.iter().any(|p| {
                    (p.input, p.output) == (b.input, b.output) && confluence_api::taper::fader_pos(p.gain_db) >= 0.5
                })
            });
            let mark = match (g.kind, on) {
                (WidgetKind::Radio, true) => "\u{25cf} ",
                (WidgetKind::Radio, false) => "\u{25cb} ",
                (WidgetKind::Gang, _) => "",
            };
            ui.horizontal(|ui| {
                ui.label(format!("{mark}{route}"));
                if g.kind == WidgetKind::Gang {
                    let mut offset = m.offset;
                    let mut scale = m.scale;
                    let o = desk::drag(ui, DragValue::new(&mut offset).range(-1.0..=1.0).speed(0.01).prefix("off "));
                    let s = desk::drag(ui, DragValue::new(&mut scale).range(0.0..=2.0).speed(0.01).prefix("x "));
                    let touched = o.changed() || s.changed() || o.drag_stopped() || s.drag_stopped();
                    if touched {
                        if let Some(x) = edited.members.iter_mut().find(|x| x.control == m.control) {
                            (x.offset, x.scale) = (offset, scale);
                        }
                    }
                    // One edit when the drag (or typing) ends, not one per frame.
                    if touched && !o.dragged() && !s.dragged() && (offset != m.offset || scale != m.scale) {
                        changed = true;
                    }
                }
                if ui.add(desk::small("Leave")).clicked() {
                    edited.members.retain(|x| x.control != m.control);
                    changed = true;
                }
            });
        }
        if changed {
            // A radio needs two members: one left is no set at all.
            let too_few = edited.kind == WidgetKind::Radio && edited.members.len() < 2;
            if edited.members.is_empty() || too_few {
                actions.push(Action::Edit(Edit::RemoveWidgetGroup { name: g.name.clone() }));
            } else {
                actions.push(Action::Edit(Edit::SetWidgetGroup { group: edited }));
            }
        }
    }
}

/// The route's MIDI controls: bindings (with Forget), their curves, widget
/// groups, and MIDI Learn.
fn midi_section(ui: &mut egui::Ui, state: &State, input: u32, output: u32, actions: &mut Vec<Action>) {
    desk::fold(ui, "MIDI", true, |ui| midi_controls(ui, state, input, output, actions));
}

fn midi_controls(ui: &mut egui::Ui, state: &State, input: u32, output: u32, actions: &mut Vec<Action>) {
    let bindings: Vec<&MidiBinding> =
        state.midi_bindings.iter().filter(|b| (b.input, b.output) == (input, output)).collect();
    let controls: Vec<MidiControl> = bindings.iter().map(|b| b.control()).collect();
    for b in &bindings {
        let control = b.control();
        ui.horizontal(|ui| {
            ui.label(format!("CC {} · ch {} · {}", b.cc, b.channel, b.device));
            if ui.add(desk::small("Forget")).clicked() {
                actions.push(Action::Edit(Edit::RemoveMidiBinding {
                    device: b.device.clone(),
                    channel: b.channel,
                    cc: b.cc,
                }));
            }
        });
        ui.horizontal(|ui| {
            curve_picker(ui, state, &control, actions);
            // Joining a group that exists: the group then drives this control too.
            let mut join = None;
            desk::combo(ui, |ui| {
                egui::ComboBox::from_id_salt(("group", &control.device, control.channel, control.cc))
                    .selected_text("Add to group")
                    .show_ui(ui, |ui| {
                        for g in state.widget_groups.iter().filter(|g| g.member(&control).is_none()) {
                            if ui.add(desk::key(&g.name)).clicked() {
                                join = Some(g.name.clone());
                            }
                        }
                    })
                    .response
            });
            if let Some(name) = join {
                if let Some(g) = state.widget_groups.iter().find(|g| g.name == name) {
                    let mut g = g.clone();
                    g.members.push(WidgetMember::direct(control.clone()));
                    actions.push(Action::Edit(Edit::SetWidgetGroup { group: g }));
                }
            }
        });
    }
    group_editor(ui, state, &controls, actions);
    if !bindings.is_empty() {
        ui.horizontal(|ui| {
            if ui.add(desk::small("New gang")).clicked() {
                let name = fresh_group_name(&state.widget_groups, WidgetKind::Gang);
                let group = WidgetGroup::new(name, WidgetKind::Gang, WidgetMember::direct(bindings[0].control()));
                actions.push(Action::Edit(Edit::SetWidgetGroup { group }));
            }
            // A radio keeps exactly one on, so it starts with two controls.
            let radio = ui.add_enabled(controls.len() >= 2, desk::key("New radio").small());
            if radio.on_disabled_hover_text("a radio needs two controls").clicked() {
                let name = fresh_group_name(&state.widget_groups, WidgetKind::Radio);
                let members = controls.iter().take(2).cloned().map(WidgetMember::direct).collect();
                actions.push(Action::Edit(Edit::SetWidgetGroup {
                    group: WidgetGroup { name, kind: WidgetKind::Radio, members },
                }));
            }
        });
    }
    if state.midi_learning == Some((input, output)) {
        ui.label(RichText::new("Move a control on your MIDI device…").italics());
        if ui.add(desk::key("Cancel")).clicked() {
            actions.push(Action::Edit(Edit::CancelMidiLearn));
        }
    } else if ui.add(desk::key("MIDI Learn")).clicked() {
        actions.push(Action::Edit(Edit::LearnMidi { input, output }));
    }
    if state.midi_inputs.is_empty() {
        note(ui, "No MIDI inputs found");
    }
}

/// The rig picker: the saved rigs (switch or delete), the one in force named,
/// and a field to save the current setup under a name.
fn rig_section(ui: &mut egui::Ui, state: &State, actions: &mut Vec<Action>) {
    desk::fold(ui, "Rigs", true, |ui| rigs(ui, state, actions));
}

fn rigs(ui: &mut egui::Ui, state: &State, actions: &mut Vec<Action>) {
    match &state.current_rig {
        Some(name) => {
            ui.label(RichText::new(format!("Current rig: {name}")).strong());
        }
        None => note(ui, "No rig in use"),
    }
    for r in &state.rigs {
        ui.horizontal(|ui| {
            let current = state.current_rig.as_deref() == Some(r.name.as_str());
            let mark = if current { "\u{25cf} " } else { "" };
            ui.label(format!("{mark}{} \u{b7} {} bindings", r.name, r.bindings));
            if ui.add(desk::small("Switch")).on_hover_text(format!("Switch to {}", r.name)).clicked() {
                actions.push(Action::Edit(Edit::RecallRig { name: r.name.clone() }));
            }
            // Deleting asks first: the button becomes the question.
            let ask = egui::Id::new(("delete-rig", r.name.as_str()));
            let pending: bool = ui.memory(|m| m.data.get_temp(ask).unwrap_or(false));
            if pending {
                if ui.add(desk::small("Delete?")).clicked() {
                    actions.push(Action::Edit(Edit::DeleteRig { name: r.name.clone() }));
                    ui.memory_mut(|m| m.data.insert_temp(ask, false));
                }
                if ui.add(desk::small("Keep")).clicked() {
                    ui.memory_mut(|m| m.data.insert_temp(ask, false));
                }
            } else if ui.add(desk::small("Delete rig")).clicked() {
                ui.memory_mut(|m| m.data.insert_temp(ask, true));
            }
        });
    }
    // The name being typed lives in egui's memory: the inspector is redrawn
    // every frame and keeps nothing else.
    let id = egui::Id::new("new-rig-name");
    let mut name: String = ui.memory(|m| m.data.get_temp(id).unwrap_or_default());
    ui.horizontal(|ui| {
        desk::text(ui, TextEdit::singleline(&mut name).margin(desk::FIELD).hint_text("Rig name").desired_width(120.0));
        let trimmed = name.trim().to_string();
        let save = ui.add_enabled(!trimmed.is_empty(), desk::key("Save rig").small());
        if save.clicked() {
            actions.push(Action::Edit(Edit::SaveRig { name: trimmed }));
            name.clear();
        }
    });
    ui.memory_mut(|m| m.data.insert_temp(id, name));
}

#[allow(clippy::too_many_arguments)]
fn slot_panel(
    ui: &mut egui::Ui,
    look: &Look,
    view: &StoreView,
    history: Option<&VecDeque<Option<HealthSample>>>,
    state: &State,
    id: u32,
    plugin_ui: &PluginUi,
    actions: &mut Vec<Action>,
) {
    let c = &look.skin.colors;
    let (accent, warn, error) = (c.accent, c.warn, c.error);
    let Some(slot) = state.slots.iter().find(|s| s.id == id) else {
        ui.label("Slot removed");
        return;
    };
    ui.label(RichText::new(&slot.name).strong());
    if slot.is_bus() {
        bus_panel(ui, view, state, slot, look, plugin_ui, actions);
        return;
    }
    note(ui, &format!("Device: {}", if slot.device.is_empty() { "—" } else { slot.device.as_str() }));
    let vban = slot.device.starts_with("vban-");
    if vban {
        ui.label(RichText::new("Not encrypted: anyone on the network can listen in or send in its place").color(warn));
    }
    note(ui, &format!("Role: {:?}", slot.role));
    if slot.online {
        note(ui, "Online");
    } else {
        ui.label(RichText::new("OFFLINE").color(warn).strong());
    }
    note(
        ui,
        &format!(
            "in {} · out {}",
            range_text(slot.first_input, slot.inputs),
            range_text(slot.first_output, slot.outputs)
        ),
    );
    if let Some(h) = view.health.iter().find(|h| h.id == id) {
        if h.device_lost {
            ui.label(RichText::new("Device lost: its channels are silent until it returns").color(error).strong());
        }
        if h.attached == Some(false) {
            ui.label(h.idle_note.as_deref().unwrap_or("nothing attached"));
        }
        if let Some(n) = h.net {
            desk::section(ui, "Network");
            ui.label(format!("Packets {} · lost {} · late {} · reordered {}", n.packets, n.lost, n.late, n.reordered));
            if n.malformed > 0 {
                ui.label(format!("{} unreadable packets dropped", n.malformed));
            }
            if n.mismatched > 0 {
                let then = if vban { "the stream follows by itself" } else { "remove the stream and add it again" };
                let s = format!("{} packets at another sample rate or block size dropped: {then}", n.mismatched);
                ui.label(RichText::new(s).color(warn));
            }
            if n.silent_ms > 1000 {
                let s = if n.silent_ms == u64::MAX {
                    "No packets yet".to_string()
                } else {
                    format!("No packets for {:.1} s", n.silent_ms as f64 / 1000.0)
                };
                ui.label(RichText::new(s).color(warn));
            }
        }
        desk::section(ui, "Clock health");
        let samples = history;
        let bridged = samples.is_some_and(|r| r.iter().flatten().any(|s| s.target > 0.0));
        match (slot.role, bridged, samples) {
            (ClockRole::Master, false, _) => {
                ui.label("Master clock (no bridge)");
            }
            (_, true, Some(ring)) => {
                let col = |f: fn(&confluence_client::HealthSample) -> f64| {
                    ring.iter().map(|s| s.as_ref().map(f)).collect::<Vec<_>>()
                };
                plot(
                    ui,
                    "Fill and target graph",
                    80.0,
                    HISTORY_LEN,
                    &[
                        Series { name: "fill", color: accent, values: col(|s| s.fill) },
                        Series { name: "target", color: Color32::GRAY, values: col(|s| s.target) },
                    ],
                );
                plot(
                    ui,
                    "Drift and correction graph",
                    80.0,
                    HISTORY_LEN,
                    &[
                        Series { name: "device ppm", color: warn, values: col(|s| s.ppm) },
                        Series { name: "correction ppm", color: accent, values: col(|s| s.correction) },
                    ],
                );
            }
            _ => {
                ui.label("No clock bridge (runs on the engine clock)");
            }
        }
        ui.label(format!("Underruns {} · Overruns {}", h.underruns, h.overruns));
        if h.device_faults > 0 {
            ui.label(RichText::new(format!("Device faults {}", h.device_faults)).color(error));
        }
        if h.driver_requests > 0 {
            if slot.role == ClockRole::Master {
                // Its callback drives the engine: reopening it in place would
                // destroy the audio side, so the engine restarts instead.
                ui.label(
                    RichText::new(format!("{} driver requests: the master clock must be restarted", h.driver_requests))
                        .color(warn),
                );
                if ui.add(desk::key("Restart engine…")).clicked() {
                    actions.push(Action::Edit(Edit::RestartEngine));
                }
            } else {
                ui.label(RichText::new(format!("{} driver requests (reopening)", h.driver_requests)).color(warn));
            }
        }
    }
    colour_row(ui, look, slot, actions);
    desk::section(ui, "Slot");
    if ui.add(desk::key("Remove slot…")).clicked() {
        actions.push(Action::RemoveSlot(id));
    }
}

/// A round lens of one colour; the `chosen` one is lit in its chrome collar.
fn lens(ui: &mut egui::Ui, c: Color32, chosen: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::Vec2::splat(22.0), egui::Sense::click());
    let p = ui.painter();
    if lit::on(ui.ctx()) {
        let mut b = lit::Batch::new();
        let t = paint::touch(ui.ctx(), &resp);
        let k = if chosen { 1.0 } else { 0.14 + 0.6 * t.hover };
        paint::lit_led(&mut b, r.center(), 8.0 + 1.2 * t.hover - 0.8 * t.press, c, k);
        lit::light(ui.ctx(), r.center(), 16.0, c, 0.5 * t.hover, 90.0);
        b.paint(p);
        if chosen {
            lit::light(ui.ctx(), r.center(), 16.0, c, 0.6, 80.0);
        }
    } else {
        p.circle_filled(r.center(), 9.0, c);
    }
    if chosen || resp.has_focus() {
        // The chosen one wears a ring in the text colour.
        p.circle_stroke(r.center(), 11.0, egui::Stroke::new(1.5, ui.visuals().text_color()));
    }
    resp
}

/// The colour of `slot`'s device (all its slots): a palette swatch, any
/// colour, or back to the default.
fn colour_row(ui: &mut egui::Ui, look: &Look, slot: &SlotState, actions: &mut Vec<Action>) {
    desk::fold(ui, "Colour", true, |ui| colours(ui, look, slot, actions));
}

fn colours(ui: &mut egui::Ui, look: &Look, slot: &SlotState, actions: &mut Vec<Action>) {
    let id = slot.id;
    ui.horizontal_wrapped(|ui| {
        for c in &look.skin.slot_colors {
            let rgb = [c.r(), c.g(), c.b()];
            let name = format!("Colour #{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
            let chosen = slot.color == Some(rgb);
            let r = lens(ui, *c, chosen).on_hover_text(&name);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
            if r.clicked() {
                actions.push(Action::Edit(Edit::SetSlotColor { id, color: Some(rgb) }));
            }
        }
        let mut any = slot.color.unwrap_or([128, 128, 128]);
        if egui::widgets::color_picker::color_edit_button_srgb(ui, &mut any).on_hover_text("Any colour").changed() {
            actions.push(Action::Edit(Edit::SetSlotColor { id, color: Some(any) }));
        }
        if ui.add_enabled(slot.color.is_some(), desk::key("Default colour")).clicked() {
            actions.push(Action::Edit(Edit::SetSlotColor { id, color: None }));
        }
    });
}

/// The way from a bus to its rack, where its effect has a faceplate.
fn open_in_rack(ui: &mut egui::Ui, bus: u32, actions: &mut Vec<Action>) {
    if ui.add(desk::key("Open in Rack")).clicked() {
        actions.push(Action::OpenInRack(bus));
    }
}

/// The effects of a chain, each with its switch. Their controls are in the Rack.
fn effects(ui: &mut egui::Ui, bus: u32, chain: &[ChainEffect], error: Color32, actions: &mut Vec<Action>) {
    for e in chain {
        ui.horizontal(|ui| {
            let mut on = !e.bypassed;
            let r = desk::check(ui, &mut on, &e.plugin.info.name);
            if r.changed() {
                let bus = BusRef::IdFx(bus, e.key);
                actions.push(Action::Edit(Edit::Fx(Command::SetEffectBypass { bus, bypass: !on })));
            }
            match &e.plugin.status {
                PluginStatus::Running => {}
                PluginStatus::Faulted => drop(ui.label(RichText::new("Stopped after an error").color(error))),
                PluginStatus::Failed(why) => {
                    ui.label(RichText::new("Missing").color(error)).on_hover_text(why);
                }
            }
        });
    }
    open_in_rack(ui, bus, actions);
}

/// An insert bus: its channels, its plugin and the plugin's parameters.
fn bus_panel(
    ui: &mut egui::Ui,
    view: &StoreView,
    state: &State,
    slot: &SlotState,
    look: &Look,
    plugin_ui: &PluginUi,
    actions: &mut Vec<Action>,
) {
    let (warn, error) = (look.skin.colors.warn, look.skin.colors.error);
    note(ui, &format!("Insert bus · {} channels", slot.inputs));
    note(
        ui,
        &format!(
            "sends {} · returns {}",
            range_text(slot.first_output, slot.outputs),
            range_text(slot.first_input, slot.inputs)
        ),
    );
    let bus = slot.id;
    let chain = state.bus_chains.iter().find(|c| c.bus == bus).map_or(&[][..], |c| &c.effects);
    if chain.len() > 1 {
        desk::section(ui, "Effects");
        effects(ui, bus, chain, error, actions);
    } else {
        desk::section(ui, "Plugin");
    }
    match state.bus_plugins.iter().find(|p| p.bus == bus) {
        _ if chain.len() > 1 => {}
        _ if plugin_ui.loading == Some(bus) => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new());
                ui.label("Loading the plugin…");
            });
        }
        None => {
            ui.label("Plugin: none");
            ui.label(RichText::new("Passes audio through").weak());
            ui.horizontal(|ui| {
                if ui.add(desk::key("Load plugin…")).clicked() {
                    actions.push(Action::PickPlugin(bus));
                }
                open_in_rack(ui, bus, actions);
            });
        }
        Some(p) => {
            ui.label(RichText::new(&p.info.name).strong());
            if !p.info.vendor.is_empty() {
                ui.label(RichText::new(&p.info.vendor).weak());
            }
            match &p.status {
                PluginStatus::Running => {}
                PluginStatus::Faulted => {
                    ui.label(RichText::new("The plugin stopped after an error — load it again").color(error));
                }
                PluginStatus::Failed(why) => {
                    ui.label(RichText::new(format!("Missing: {why}")).color(warn));
                }
            }
            if p.latency > 0 {
                ui.label(
                    RichText::new(format!("Latency {} samples, compensated on every other path", p.latency)).weak(),
                );
            }
            if p.has_editor {
                ui.horizontal(|ui| {
                    if p.editor_open {
                        if ui.add(desk::key("Bring editor to front")).clicked() {
                            actions.push(Action::Edit(Edit::ShowEditor { bus }));
                        }
                        if ui.add(desk::key("Close editor")).clicked() {
                            actions.push(Action::Edit(Edit::HideEditor { bus }));
                        }
                    } else if ui.add(desk::key("Show editor")).clicked() {
                        actions.push(Action::Edit(Edit::ShowEditor { bus }));
                    }
                });
            } else if p.status == PluginStatus::Running {
                ui.label(RichText::new("This plugin has no editor of its own").weak());
            }
            ui.horizontal(|ui| {
                if ui.add(desk::key("Replace…")).clicked() {
                    actions.push(Action::PickPlugin(bus));
                }
                if ui.add(desk::key("Unload")).clicked() {
                    actions.push(Action::Edit(Edit::UnloadPlugin { bus }));
                }
                open_in_rack(ui, bus, actions);
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical().id_salt("plugin-params").show(ui, |ui| {
                for q in &p.params {
                    let pending = plugin_ui.pending.get(&(bus, q.id)).copied();
                    let mut v = pending.unwrap_or(q.value);
                    ui.horizontal(|ui| {
                        let mut slider = Slider::new(&mut v, q.min..=q.max).show_value(false).text(&q.name);
                        if q.stepped {
                            slider = slider.step_by(1.0);
                        }
                        let r = ui.add_enabled(!q.read_only, slider);
                        let shown = match pending {
                            Some(x) if x != q.value => format!("{x:.2}"),
                            _ => q.text.clone(),
                        };
                        ui.label(shown);
                        if r.double_clicked() {
                            actions.push(Action::Edit(Edit::SetParam { bus, param: q.id, value: q.default }));
                        } else if r.changed() {
                            actions.push(Action::Edit(Edit::SetParam { bus, param: q.id, value: v }));
                        }
                    });
                }
            });
        }
    }
    if let Some(h) = view.health.iter().find(|h| h.id == bus) {
        if h.device_faults > 0 {
            ui.label(RichText::new(format!("Processing faults {}", h.device_faults)).color(error));
        }
    }
    colour_row(ui, look, slot, actions);
    desk::section(ui, "Slot");
    if ui.add(desk::key("Remove slot…")).clicked() {
        actions.push(Action::RemoveSlot(bus));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{ClockRole, EngineStatus};

    fn slot(id: u32, first_input: u32, inputs: u32, first_output: u32, outputs: u32) -> SlotState {
        SlotState {
            input_names: Vec::new(),
            output_names: Vec::new(),
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
            id,
            name: format!("S{id}"),
            device: String::new(),
            role: ClockRole::Soft,
            online: true,
            first_input,
            inputs,
            first_output,
            outputs,
            color: None,
        }
    }

    #[test]
    fn a_slots_routes_are_those_on_its_channels() {
        let a = slot(1, 0, 2, 0, 2);
        let b = slot(2, 2, 2, 2, 2);
        let p = |input, output| PointState { input, output, gain_db: 0.0, mute: false, invert: false };
        let state = State {
            version: 0,
            status: EngineStatus {
                master: "internal".into(),
                sample_rate: 48_000.0,
                block: 256,
                blocks: 0,
                dsp_load: 0.0,
                xruns: 0,
            },
            slots: vec![a.clone(), b.clone()],
            points: vec![p(0, 2), p(1, 1), p(3, 3)],
            devices: Vec::new(),
            notices: Vec::new(),
            plugins: Vec::new(),
            bad_plugins: Vec::new(),
            bus_plugins: Vec::new(),
            scenes: Vec::new(),
            current_scene: None,
            morphing: false,
            midi_inputs: Vec::new(),
            midi_bindings: Vec::new(),
            midi_learning: None,
            scripts: Vec::new(),
            peers: Vec::new(),
            positions: Vec::new(),
            midi_curves: Vec::new(),
            widget_groups: Vec::new(),
            action_lists: Vec::new(),
            setlist: confluence_api::SetlistState::default(),
            midi_monitor: Vec::new(),
            rigs: Vec::new(),
            current_rig: None,
            scriptlets: Vec::new(),
            scriptlet_chain: Vec::new(),
            tail: Default::default(),
            soundboard: Default::default(),
            scene_routes: Default::default(),
            recall_safe: Default::default(),
            undo: Default::default(),
            redo: Default::default(),
            bus_chains: Vec::new(),
            bus_controls: Vec::new(),
            control_bindings: Vec::new(),
            control_learning: None,
            library: Default::default(),
            playing: Default::default(),
        };
        assert_eq!(routes_of(&state, &a), 2, "0→2 (its input) and 1→1 (both)");
        assert_eq!(routes_of(&state, &b), 2, "0→2 (its output) and 3→3");
    }
}

#[cfg(test)]
mod display_tests {
    use super::*;
    use confluence_api::{ClockRole, EngineStatus};
    use confluence_client::ConnState;
    use egui_kittest::kittest::{NodeT, Queryable};
    use egui_kittest::Harness;

    fn view_with(point: PointState) -> StoreView {
        let slot = SlotState {
            input_names: Vec::new(),
            output_names: Vec::new(),
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
            id: 1,
            name: "S".into(),
            device: String::new(),
            role: ClockRole::Soft,
            online: true,
            first_input: 0,
            inputs: 2,
            first_output: 0,
            outputs: 2,
            color: None,
        };
        StoreView {
            state: Some(std::sync::Arc::new(State {
                version: 1,
                status: EngineStatus {
                    master: "internal".into(),
                    sample_rate: 48_000.0,
                    block: 256,
                    blocks: 0,
                    dsp_load: 0.0,
                    xruns: 0,
                },
                slots: vec![slot],
                points: vec![point],
                devices: Vec::new(),
                notices: Vec::new(),
                plugins: Vec::new(),
                bad_plugins: Vec::new(),
                bus_plugins: Vec::new(),
                scenes: Vec::new(),
                current_scene: None,
                morphing: false,
                midi_inputs: Vec::new(),
                midi_bindings: Vec::new(),
                midi_learning: None,
                scripts: Vec::new(),
                peers: Vec::new(),
                positions: Vec::new(),
                midi_curves: Vec::new(),
                widget_groups: Vec::new(),
                action_lists: Vec::new(),
                setlist: confluence_api::SetlistState::default(),
                midi_monitor: Vec::new(),
                rigs: Vec::new(),
                current_rig: None,
                scriptlets: Vec::new(),
                scriptlet_chain: Vec::new(),
                tail: Default::default(),
                soundboard: Default::default(),
                scene_routes: Default::default(),
                recall_safe: Default::default(),
                undo: Default::default(),
                redo: Default::default(),
                bus_chains: Vec::new(),
                bus_controls: Vec::new(),
                control_bindings: Vec::new(),
                control_learning: None,
                library: Default::default(),
                playing: Default::default(),
            })),
            conn: ConnState::Live,
            status: None,
            health: Vec::new(),
            last_event: None,
            snapshots: 1,
            meters: None,
            effect_levels: Vec::new(),
            effect_loads: Vec::new(),
            modulated: Vec::new(),
            notes: Vec::new(),
            capabilities: Vec::new(),
        }
    }

    fn bus_view(plugin: Option<confluence_api::LoadedPlugin>) -> StoreView {
        let mut view = view_with(PointState { input: 0, output: 0, gain_db: 0.0, mute: false, invert: false });
        let state = std::sync::Arc::make_mut(view.state.as_mut().unwrap());
        state.slots.push(SlotState {
            input_names: Vec::new(),
            output_names: Vec::new(),
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
            id: 2,
            name: "FX".into(),
            device: confluence_api::BUS_DEVICE.into(),
            role: ClockRole::Strict,
            online: true,
            first_input: 2,
            inputs: 2,
            first_output: 2,
            outputs: 2,
            color: None,
        });
        state.bus_plugins = plugin.into_iter().collect();
        view
    }

    fn gain_plugin(status: confluence_api::PluginStatus) -> confluence_api::LoadedPlugin {
        confluence_api::LoadedPlugin {
            bus: 2,
            info: confluence_api::PluginInfo {
                path: "t.clap".into(),
                id: "t".into(),
                name: "Test Gain".into(),
                vendor: "Confluence".into(),
                version: "1".into(),
            },
            status,
            latency: 0,
            has_editor: false,
            editor_open: false,
            params: vec![confluence_api::ParamState {
                id: 1,
                name: "Gain".into(),
                module: String::new(),
                min: -60.0,
                max: 12.0,
                default: 0.0,
                value: 0.0,
                text: "0.0 dB".into(),
                stepped: false,
                read_only: false,
            }],
        }
    }

    /// Runs the inspector with bus 2 selected; returns what it asked for.
    fn bus_panel_actions(view: &StoreView, setup: impl Fn(&mut Harness<'_>)) -> Vec<Action> {
        let look = Look::builtin();
        let pending = std::collections::HashMap::new();
        let sel = Selection::Slot(2);
        let mut out = Vec::new();
        {
            let mut h = Harness::new_ui(|ui| {
                let ui_state = PluginUi { pending: &pending, loading: None };
                out.extend(show(
                    ui,
                    view,
                    &look,
                    &sel,
                    None,
                    None,
                    true,
                    &ui_state,
                    &mut crate::midi_monitor::MonitorUi::default(),
                ));
            });
            h.run();
            setup(&mut h);
            h.run();
        }
        out
    }

    #[test]
    fn a_bus_opens_in_the_rack_with_or_without_an_effect() {
        for plugin in [None, Some(gain_plugin(confluence_api::PluginStatus::Running))] {
            let actions = bus_panel_actions(&bus_view(plugin), |h| h.get_by_label("Open in Rack").click());
            assert!(matches!(actions[..], [Action::OpenInRack(2)]));
        }
    }

    #[test]
    fn a_network_streams_packets_and_losses_are_shown() {
        let mut view = view_with(PointState { input: 0, output: 0, gain_db: 0.0, mute: false, invert: false });
        view.health.push(confluence_api::SlotHealth {
            id: 1,
            underruns: 0,
            overruns: 0,
            fill_frames: 0.0,
            target_frames: 0.0,
            device_ppm: 0.0,
            correction_ppm: 0.0,
            device_lost: true,
            device_faults: 0,
            driver_requests: 0,
            attached: None,
            idle_note: None,
            net: Some(confluence_api::NetStats {
                packets: 1200,
                lost: 3,
                late: 1,
                reordered: 7,
                malformed: 0,
                silent_ms: 2500,
                mismatched: 40,
            }),
        });
        let look = Look::builtin();
        let pending = std::collections::HashMap::new();
        let sel = Selection::Slot(1);
        let mut h = Harness::new_ui(|ui| {
            let ui_state = PluginUi { pending: &pending, loading: None };
            show(ui, &view, &look, &sel, None, None, true, &ui_state, &mut crate::midi_monitor::MonitorUi::default());
        });
        h.run();
        assert!(h.query_by_label("Packets 1200 · lost 3 · late 1 · reordered 7").is_some());
        assert!(h.query_by_label_contains("No packets for 2.5 s").is_some());
        assert!(h.query_by_label_contains("40 packets at another sample rate").is_some());
    }

    /// Runs the inspector with slot 1 of `view` selected, clicking `label`.
    fn slot_panel_click(view: &StoreView, label: &str) -> Vec<Action> {
        let look = Look::builtin();
        let pending = std::collections::HashMap::new();
        let sel = Selection::Slot(1);
        let mut out = Vec::new();
        {
            let mut h = Harness::new_ui(|ui| {
                let ui_state = PluginUi { pending: &pending, loading: None };
                out.extend(show(
                    ui,
                    view,
                    &look,
                    &sel,
                    None,
                    None,
                    true,
                    &ui_state,
                    &mut crate::midi_monitor::MonitorUi::default(),
                ));
            });
            h.run();
            h.get_by_label(label).click();
            h.run();
        }
        out
    }

    #[test]
    fn a_slots_device_is_coloured_from_the_palette_or_put_back_to_the_default() {
        let view = view_with(PointState { input: 0, output: 0, gain_db: 0.0, mute: false, invert: false });
        let first = Look::builtin().skin.slot_colors[0];
        let label = format!("Colour #{:02x}{:02x}{:02x}", first.r(), first.g(), first.b());
        let picked = slot_panel_click(&view, &label);
        let want = Some([first.r(), first.g(), first.b()]);
        assert!(picked
            .iter()
            .any(|a| matches!(a, Action::Edit(Edit::SetSlotColor { id: 1, color }) if *color == want)));

        let mut coloured = view.clone();
        std::sync::Arc::make_mut(coloured.state.as_mut().unwrap()).slots[0].color = Some([1, 2, 3]);
        let reset = slot_panel_click(&coloured, "Default colour");
        assert!(reset.iter().any(|a| matches!(a, Action::Edit(Edit::SetSlotColor { id: 1, color: None }))));
    }

    #[test]
    fn a_bus_without_a_plugin_offers_to_load_one() {
        let view = bus_view(None);
        let actions = bus_panel_actions(&view, |h| {
            assert!(h.query_by_label("Plugin: none").is_some());
            h.get_by_label("Load plugin…").click();
        });
        assert!(actions.iter().any(|a| matches!(a, Action::PickPlugin(2))));
    }

    #[test]
    fn a_plugins_parameter_is_a_slider_that_sends_its_value() {
        use eframe::egui::accesskit::{Action as AkAction, ActionData, ActionRequest};
        let view = bus_view(Some(gain_plugin(confluence_api::PluginStatus::Running)));
        let actions = bus_panel_actions(&view, |h| {
            assert!(h.query_by_label("Test Gain").is_some());
            assert!(h.query_by_label("0.0 dB").is_some(), "the plugin's own text");
            let (target_node, target_tree) = h.get_by_label("Gain").accesskit_node().locate();
            h.event(eframe::egui::Event::AccessKitActionRequest(ActionRequest {
                action: AkAction::SetValue,
                target_node,
                target_tree,
                data: Some(ActionData::NumericValue(-6.0)),
            }));
        });
        let sent: Vec<&Edit> = actions
            .iter()
            .filter_map(|a| match a {
                Action::Edit(e) => Some(e),
                _ => None,
            })
            .collect();
        assert_eq!(sent, [&Edit::SetParam { bus: 2, param: 1, value: -6.0 }]);
    }

    fn edits(actions: &[Action]) -> Vec<&Edit> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Edit(e) => Some(e),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_plugin_with_an_editor_can_show_and_close_it() {
        let mut p = gain_plugin(confluence_api::PluginStatus::Running);
        p.has_editor = true;
        let closed = bus_view(Some(p.clone()));
        let actions = bus_panel_actions(&closed, |h| h.get_by_label("Show editor").click());
        assert_eq!(edits(&actions), [&Edit::ShowEditor { bus: 2 }]);
        p.editor_open = true;
        let open = bus_view(Some(p));
        let actions = bus_panel_actions(&open, |h| {
            assert!(h.query_by_label("Bring editor to front").is_some());
            h.get_by_label("Close editor").click();
        });
        assert_eq!(edits(&actions), [&Edit::HideEditor { bus: 2 }]);
    }

    #[test]
    fn a_plugin_without_an_editor_says_so() {
        let view = bus_view(Some(gain_plugin(confluence_api::PluginStatus::Running)));
        bus_panel_actions(&view, |h| {
            assert!(h.query_by_label("Show editor").is_none());
            assert!(h.query_by_label("This plugin has no editor of its own").is_some());
        });
    }

    #[test]
    fn a_plugins_trouble_is_spelled_out() {
        let faulted = bus_view(Some(gain_plugin(confluence_api::PluginStatus::Faulted)));
        bus_panel_actions(&faulted, |h| {
            assert!(h.query_by_label_contains("stopped after an error").is_some());
        });
        let failed = bus_view(Some(gain_plugin(confluence_api::PluginStatus::Failed("t.clap was not found".into()))));
        bus_panel_actions(&failed, |h| {
            assert!(h.query_by_label_contains("Missing: t.clap was not found").is_some());
        });
    }

    /// The route panel's actions with route 0→0, after `setup`.
    fn route_panel_actions(view: &StoreView, setup: impl Fn(&mut Harness<'_>)) -> Vec<Action> {
        let look = Look::builtin();
        let pending = std::collections::HashMap::new();
        let sel = Selection::Cell { input: 0, output: 0 };
        let pt = view.state.as_ref().and_then(|s| s.points.first().cloned());
        let mut out = Vec::new();
        {
            let mut h = Harness::new_ui(|ui| {
                let ui_state = PluginUi { pending: &pending, loading: None };
                out.extend(show(
                    ui,
                    view,
                    &look,
                    &sel,
                    pt.clone(),
                    None,
                    true,
                    &ui_state,
                    &mut crate::midi_monitor::MonitorUi::default(),
                ));
            });
            h.run();
            setup(&mut h);
            h.run();
        }
        out
    }

    #[test]
    fn a_routes_midi_controls_are_shown_learned_and_forgotten() {
        let pt = PointState { input: 0, output: 0, gain_db: 0.0, mute: false, invert: false };
        let mut view = view_with(pt.clone());
        let none = route_panel_actions(&view, |h| h.get_by_label("MIDI Learn").click());
        assert_eq!(edits(&none), [&Edit::LearnMidi { input: 0, output: 0 }]);
        std::sync::Arc::make_mut(view.state.as_mut().unwrap()).midi_bindings =
            vec![confluence_api::MidiBinding { device: "nanoKONTROL2".into(), channel: 1, cc: 7, input: 0, output: 0 }];
        let bound = route_panel_actions(&view, |h| {
            assert!(h.query_by_label("CC 7 · ch 1 · nanoKONTROL2").is_some());
            h.get_by_label("Forget").click();
        });
        assert_eq!(edits(&bound), [&Edit::RemoveMidiBinding { device: "nanoKONTROL2".into(), channel: 1, cc: 7 }]);
        std::sync::Arc::make_mut(view.state.as_mut().unwrap()).midi_learning = Some((0, 0));
        let learning = route_panel_actions(&view, |h| {
            assert!(h.query_by_label_contains("Move a control").is_some());
            h.get_by_label("Cancel").click();
        });
        assert_eq!(edits(&learning), [&Edit::CancelMidiLearn]);
    }

    #[test]
    fn a_routes_widget_curve_is_shown_and_a_group_is_made_and_deleted() {
        let pt = PointState { input: 0, output: 0, gain_db: 0.0, mute: false, invert: false };
        let mut view = view_with(pt);
        let control = MidiControl { device: "Pad".into(), channel: 1, cc: 7 };
        {
            let state = std::sync::Arc::make_mut(view.state.as_mut().unwrap());
            state.midi_bindings = vec![MidiBinding { device: "Pad".into(), channel: 1, cc: 7, input: 0, output: 0 }];
            state.midi_curves = vec![confluence_api::MidiCurve { control: control.clone(), curve: ScaleCurve::SCurve }];
        }
        let made = route_panel_actions(&view, |h| {
            assert!(h.query_by_label("Curve").is_some(), "the control's curve is shown");
            h.get_by_label("New gang").click();
        });
        let group = made
            .iter()
            .find_map(|a| match a {
                Action::Edit(Edit::SetWidgetGroup { group }) => Some(group.clone()),
                _ => None,
            })
            .expect("a group was made");
        assert_eq!(group.kind, WidgetKind::Gang);
        assert_eq!(group.name, "Gang 1");
        assert_eq!(group.members, [WidgetMember::direct(control.clone())]);

        std::sync::Arc::make_mut(view.state.as_mut().unwrap()).widget_groups =
            vec![WidgetGroup::new("G", WidgetKind::Radio, WidgetMember::direct(control))];
        let deleted = route_panel_actions(&view, |h| h.get_by_label("Delete group").click());
        assert_eq!(edits(&deleted), [&Edit::RemoveWidgetGroup { name: "G".into() }]);
    }

    /// The summary panel's actions (nothing selected), after `setup`.
    fn summary_actions(view: &StoreView, setup: impl Fn(&mut Harness<'_>)) -> Vec<Action> {
        let look = Look::builtin();
        let pending = std::collections::HashMap::new();
        let mut out = Vec::new();
        {
            let mut h = Harness::new_ui(|ui| {
                let ui_state = PluginUi { pending: &pending, loading: None };
                out.extend(show(
                    ui,
                    view,
                    &look,
                    &Selection::None,
                    None,
                    None,
                    true,
                    &ui_state,
                    &mut crate::midi_monitor::MonitorUi::default(),
                ));
            });
            h.run();
            setup(&mut h);
            h.run();
        }
        out
    }

    #[test]
    fn rigs_are_saved_switched_and_deleted_without_a_route() {
        let pt = PointState { input: 0, output: 0, gain_db: 0.0, mute: false, invert: false };
        let mut view = view_with(pt);
        {
            let state = std::sync::Arc::make_mut(view.state.as_mut().unwrap());
            state.rigs = vec![confluence_api::RigInfo { name: "Main".into(), bindings: 1, curves: 0, groups: 0 }];
            state.current_rig = Some("Main".into());
        }
        // Nothing is selected: the rig picker is still there.
        let saved = summary_actions(&view, |h| {
            assert!(h.query_by_label("Current rig: Main").is_some(), "the one in force is named");
            h.get_by(|n| n.placeholder() == Some("Rig name")).click();
            h.run();
            h.get_by(|n| n.placeholder() == Some("Rig name")).type_text("Live");
            h.run(); // the save button enables with the name
            h.get_by_label("Save rig").click();
        });
        assert_eq!(edits(&saved), [&Edit::SaveRig { name: "Live".into() }]);
        let switched = summary_actions(&view, |h| h.get_by_label("Switch").click());
        assert_eq!(edits(&switched), [&Edit::RecallRig { name: "Main".into() }]);
        // Deleting asks first.
        let asked = summary_actions(&view, |h| h.get_by_label("Delete rig").click());
        assert!(edits(&asked).is_empty(), "the first click only asks");
        let deleted = summary_actions(&view, |h| {
            h.get_by_label("Delete rig").click();
            h.run();
            assert!(h.query_by_label("Delete?").is_some(), "the question is shown");
            h.get_by_label("Delete?").click();
        });
        assert_eq!(edits(&deleted), [&Edit::DeleteRig { name: "Main".into() }]);
    }

    #[test]
    fn a_stored_curve_can_be_removed() {
        let pt = PointState { input: 0, output: 0, gain_db: 0.0, mute: false, invert: false };
        let mut view = view_with(pt);
        let control = MidiControl { device: "Pad".into(), channel: 1, cc: 7 };
        {
            let state = std::sync::Arc::make_mut(view.state.as_mut().unwrap());
            state.midi_bindings = vec![MidiBinding { device: "Pad".into(), channel: 1, cc: 7, input: 0, output: 0 }];
            state.midi_curves = vec![confluence_api::MidiCurve { control: control.clone(), curve: ScaleCurve::Linear }];
        }
        let removed = route_panel_actions(&view, |h| h.get_by_label("Remove curve").click());
        assert_eq!(
            edits(&removed),
            [&Edit::RemoveMidiCurve { device: "Pad".into(), channel: 1, cc: 7 }],
            "a stored curve, even linear, can be forgotten"
        );
    }

    #[test]
    fn a_group_does_not_hide_the_new_group_buttons() {
        let pt = PointState { input: 0, output: 0, gain_db: 0.0, mute: false, invert: false };
        let mut view = view_with(pt);
        let control = MidiControl { device: "Pad".into(), channel: 1, cc: 7 };
        {
            let state = std::sync::Arc::make_mut(view.state.as_mut().unwrap());
            state.midi_bindings = vec![MidiBinding { device: "Pad".into(), channel: 1, cc: 7, input: 0, output: 0 }];
            state.widget_groups = vec![WidgetGroup::new("G", WidgetKind::Gang, WidgetMember::direct(control))];
        }
        route_panel_actions(&view, |h| {
            assert!(h.query_by_label("New gang").is_some(), "still offered beside an existing group");
            assert!(h.query_by_label("New radio").is_some());
        });
    }

    #[test]
    fn the_summary_counts_only_shaped_curves() {
        let pt = PointState { input: 0, output: 0, gain_db: 0.0, mute: false, invert: false };
        let mut view = view_with(pt);
        let control = |cc| MidiControl { device: "Pad".into(), channel: 1, cc };
        std::sync::Arc::make_mut(view.state.as_mut().unwrap()).midi_curves = vec![
            confluence_api::MidiCurve { control: control(1), curve: ScaleCurve::Linear },
            confluence_api::MidiCurve { control: control(2), curve: ScaleCurve::SCurve },
        ];
        let look = Look::builtin();
        let pending = std::collections::HashMap::new();
        let mut h = Harness::new_ui(|ui| {
            let ui_state = PluginUi { pending: &pending, loading: None };
            show(
                ui,
                &view,
                &look,
                &Selection::None,
                None,
                None,
                true,
                &ui_state,
                &mut crate::midi_monitor::MonitorUi::default(),
            );
        });
        h.run();
        assert!(h.query_by_label("1 shaped control").is_some(), "linear is not shaped");
    }

    #[test]
    fn a_fresh_group_name_does_not_clash() {
        assert_eq!(fresh_group_name(&[], WidgetKind::Gang), "Gang 1");
        assert_eq!(fresh_group_name(&[], WidgetKind::Radio), "Radio 1");
        let groups = [WidgetGroup::new(
            "Gang 1",
            WidgetKind::Gang,
            WidgetMember::direct(MidiControl { device: "Pad".into(), channel: 1, cc: 1 }),
        )];
        assert_eq!(fresh_group_name(&groups, WidgetKind::Gang), "Gang 2");
    }

    #[test]
    fn a_folded_cell_lists_the_routes_behind_it_and_unfolds() {
        let pt = PointState { input: 1, output: 0, gain_db: -6.0, mute: false, invert: false };
        let view = view_with(pt);
        let look = Look::builtin();
        let sel = Selection::Block { inputs: (0, 2), outputs: (0, 1) };
        let mut out = Vec::new();
        {
            let mut h = Harness::new_ui(|ui| {
                let pending = std::collections::HashMap::new();
                let plugin_ui = PluginUi { pending: &pending, loading: None };
                out.extend(show(
                    ui,
                    &view,
                    &look,
                    &sel,
                    None,
                    None,
                    true,
                    &plugin_ui,
                    &mut crate::midi_monitor::MonitorUi::default(),
                ));
            });
            h.run();
            assert!(h.query_by_label("From S, all inputs").is_some());
            assert!(h.query_by_label("To S out 1").is_some());
            assert!(h.query_by_label("1 route").is_some());
            assert!(h.query_by_label("S in 2 → S out 1 · -6.0 dB").is_some());
            assert!(h.query_by_label("Unfold outputs").is_none(), "one output: nothing folded there");
            h.get_by_label("Unfold inputs").click();
            h.run();
        }
        assert!(out.iter().any(|a| matches!(a, Action::Unfold { input: true, key } if key == "slot:S")));
        let state = view.state.as_ref().unwrap();
        assert_eq!(header(state, &sel, None).1, "1 ROUTE");
    }

    #[test]
    fn unfolding_a_positions_second_slot_names_that_slot() {
        let pt = PointState { input: 0, output: 2, gain_db: 0.0, mute: false, invert: false };
        let mut view = view_with(pt);
        let state = std::sync::Arc::make_mut(view.state.as_mut().unwrap());
        let mut second = state.slots[0].clone();
        (second.id, second.name, second.first_input, second.first_output) = (2, "S2".into(), 2, 2);
        state.slots.push(second);
        state.positions = vec![confluence_api::PositionState {
            pos: "asio:1".parse().unwrap(),
            status: confluence_api::PositionStatus::Filled { online: true },
            device: None,
            shape: None,
            daw: None,
            master: false,
            color: None,
            slots: vec![1, 2],
        }];
        let look = Look::builtin();
        let sel = Selection::Block { inputs: (0, 1), outputs: (2, 4) };
        let mut out = Vec::new();
        {
            let mut h = Harness::new_ui(|ui| {
                let pending = std::collections::HashMap::new();
                let plugin_ui = PluginUi { pending: &pending, loading: None };
                out.extend(show(
                    ui,
                    &view,
                    &look,
                    &sel,
                    None,
                    None,
                    true,
                    &plugin_ui,
                    &mut crate::midi_monitor::MonitorUi::default(),
                ));
            });
            h.run();
            h.get_by_label("Unfold outputs").click();
            h.run();
        }
        assert!(
            out.iter().any(|a| matches!(a, Action::Unfold { input: false, key } if key == "pos:asio:1#2")),
            "the key the matrix saved for it"
        );
    }

    /// A route quieter than the slider's range must still show its real gain
    /// in the number field (and nudging it must start from that value).
    #[test]
    fn a_gain_outside_the_slider_range_is_shown_as_it_is() {
        let pt = PointState { input: 0, output: 0, gain_db: -80.0, mute: false, invert: false };
        let view = view_with(pt.clone());
        let look = Look::builtin();
        let sel = Selection::Cell { input: 0, output: 0 };
        let mut sent = Vec::new();
        let mut h = Harness::new_ui(|ui| {
            let pending = std::collections::HashMap::new();
            let plugin_ui = PluginUi { pending: &pending, loading: None };
            for a in show(
                ui,
                &view,
                &look,
                &sel,
                Some(pt.clone()),
                None,
                true,
                &plugin_ui,
                &mut crate::midi_monitor::MonitorUi::default(),
            ) {
                if let Action::Edit(e) = a {
                    sent.push(e);
                }
            }
        });
        h.run();
        let field = h.get_by_role(eframe::egui::accesskit::Role::SpinButton).value();
        assert_eq!(field.as_deref(), Some("-80.0 dB"), "the number field shows the real gain");
        drop(h);
        assert!(sent.is_empty(), "showing the panel sends nothing: {sent:?}");
    }
}
