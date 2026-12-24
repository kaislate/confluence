//! The quick add: a searchable list, with pictures, of everything that can go
//! on the bench or into a cable.

use std::collections::BTreeSet;

use confluence_api::{DeviceKind, PosGroup, PosId, PositionStatus, State};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, DragAndDrop, Id, Key, Pos2, Rect, ScrollArea, Sense, Stroke, StrokeKind,
    TextEdit, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType,
};

use super::art;
use super::model::node_name;
use super::patch::Jack;
use super::pen::Pen;
use crate::faces::picture::{maker_color, Portrait};
use crate::faces::plan::Category;
use crate::faces::Carried;
use crate::gear::lit::Batch;
use crate::gear::paint;
use crate::gear::skins::{self, GearSkin};
use crate::plugins::matches_filter;
use crate::rack_screen::Pick;

const W: f32 = 400.0;
const H: f32 = 456.0;
const ROW: f32 = 50.0;

/// What the picker was opened for.
#[derive(Clone, Debug, PartialEq)]
pub enum For {
    /// Something new on the bench, at this place.
    Bench(Pos2),
    /// Something new there, connected to this jack.
    Jack(Jack, Pos2),
    /// Something in between, into these routes; the place in the middle.
    Cable(Vec<(u32, u32)>, Pos2),
    /// An effect at this place in a bus's chain.
    Chain { bus: u32, at: usize },
}

/// What was chosen.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Effect(Pick, String),
    NewBus,
    /// A bus or device that is there already.
    Slot(u32),
    Device {
        pos: PosId,
        kind: DeviceKind,
        name: String,
    },
}

pub struct Picker {
    pub what: For,
    /// On screen, where it was opened.
    pub at: Pos2,
    pub filter: String,
    row: usize,
    /// The frame it was opened in: that click does not close it.
    fresh: bool,
}

impl Picker {
    pub fn new(what: For, at: Pos2) -> Picker {
        Picker { what, at, filter: String::new(), row: 0, fresh: true }
    }
}

struct Entry {
    choice: Choice,
    name: String,
    about: String,
    art: String,
    colour: Color32,
    /// Set for a plugin: it is shown by its photo.
    who: Option<Portrait>,
}

/// The first free position for a device of this kind.
fn free_position(state: &State, kind: DeviceKind) -> Option<PosId> {
    let group = match kind {
        DeviceKind::Asio => PosGroup::Asio,
        DeviceKind::WasapiRender => PosGroup::WinOut,
        DeviceKind::WasapiCapture | DeviceKind::WasapiLoopback => PosGroup::WinIn,
        _ => return None,
    };
    let held = |d: &PosId| state.positions.iter().any(|p| p.pos == *d && p.status != PositionStatus::Empty);
    let all = state.positions.iter().map(|p| p.pos).filter(|p| p.group == group);
    all.filter(|p| !held(p)).min_by_key(|p| p.index)
}

fn entries(
    state: &State,
    what: &For,
    builtins: bool,
    filter: &str,
    palette: &[Color32],
) -> Vec<(&'static str, Vec<Entry>)> {
    let mut out: Vec<(&'static str, Vec<Entry>)> = Vec::new();
    let mut add = |title, list: Vec<Entry>| {
        if !list.is_empty() {
            out.push((title, list));
        }
    };
    let hit = |a: &str, b: &str| matches_filter(a, b, filter);
    let mut buses = Vec::new();
    if !matches!(what, For::Chain { .. }) {
        if !matches!(what, For::Cable(..)) && hit("New bus", "empty insert bus") {
            buses.push(Entry {
                choice: Choice::NewBus,
                name: "New bus".into(),
                about: "Stereo, empty: add effects later".into(),
                art: "bus".into(),
                colour: skins::OLED_CYAN,
                who: None,
            });
        }
        // What is on the bench can be connected or put in between.
        if !matches!(what, For::Bench(_)) {
            let fits = |s: &&confluence_api::SlotState| match what {
                For::Jack(j, _) if j.source => s.outputs > 0,
                For::Jack(..) => s.inputs > 0,
                _ => s.is_bus(),
            };
            for s in state.slots.iter().filter(fits) {
                let name = node_name(s);
                if hit(&name, "on the bench") {
                    buses.push(Entry {
                        choice: Choice::Slot(s.id),
                        about: if s.is_bus() { "Bus on the bench".into() } else { "On the bench".into() },
                        art: art::device_key(state, s).into(),
                        colour: skins::palette_color(palette, s.id),
                        who: None,
                        name,
                    });
                }
            }
        }
        // Where a cable may simply end at one of them they come first.
        if matches!(what, For::Jack(..)) {
            add("Buses and what is here", std::mem::take(&mut buses));
        }
    }
    for c in Category::ALL.into_iter().filter(|_| builtins) {
        let all = confluence_builtin::effects().iter().filter_map(|e| Some((e, crate::faces::plan::plan(e.name)?)));
        let fits = all.filter(|(e, p)| p.category == c && (hit(e.display, e.description) || hit(c.title(), "")));
        let list = fits.map(|(e, p)| Entry {
            choice: Choice::Effect(Pick::Builtin(e.name), e.display.to_string()),
            name: e.display.into(),
            about: e.description.into(),
            art: e.name.into(),
            colour: p.accent,
            who: None,
        });
        add(c.title(), list.collect());
    }
    let plugins = crate::plugins::matching(&state.plugins, filter).into_iter().map(|p| Entry {
        choice: Choice::Effect(Pick::Plugin { path: p.path.clone(), id: p.id.clone() }, p.name.clone()),
        name: p.name.clone(),
        about: p.vendor.clone(),
        art: String::new(),
        colour: maker_color(&p.vendor),
        who: Some(Portrait::plugin(&p.path, &p.id, &p.name, &p.vendor)),
    });
    add("Plugins", plugins.collect());
    add("Buses", buses);
    if matches!(what, For::Bench(_) | For::Jack(..)) {
        let mut list = Vec::new();
        let mut seen = BTreeSet::new();
        for d in &state.devices {
            let used =
                state.positions.iter().any(|p| p.device.as_ref().is_some_and(|h| h.kind == d.kind && h.name == d.name));
            let fits = match what {
                For::Jack(j, _) if j.source => d.outputs > 0,
                For::Jack(..) => d.inputs > 0,
                _ => true,
            };
            if used || !fits || !hit(&d.name, "device") || !seen.insert(d.name.clone()) {
                continue;
            }
            let Some(pos) = free_position(state, d.kind) else { continue };
            let art = match d.kind {
                DeviceKind::Asio => "device-asio",
                DeviceKind::WasapiRender => "device-speakers",
                _ => "device-mic",
            };
            list.push(Entry {
                choice: Choice::Device { pos, kind: d.kind, name: d.name.clone() },
                name: d.name.clone(),
                about: format!("Add as {}", pos.label()),
                art: art.into(),
                colour: skins::AMBER,
                who: None,
            });
        }
        add("Devices", list);
    }
    out
}

/// What came of the picker this frame.
pub enum Outcome {
    Open,
    Closed,
    Chosen(Choice),
    /// Something is being dragged out of it.
    Dragged,
}

/// Draws it over `area`.
pub fn show(
    ui: &mut Ui,
    area: Rect,
    state: &State,
    builtins: bool,
    palette: &[Color32],
    s: &GearSkin,
    pk: &mut Picker,
) -> Outcome {
    let size = Vec2::new(W, H.min(area.height() - 24.0));
    let room = Rect::from_min_max(
        area.min + Vec2::splat(12.0),
        (area.max - size - Vec2::splat(12.0)).max(area.min + Vec2::splat(12.0)),
    );
    let r = Rect::from_min_size(room.clamp(pk.at + Vec2::new(10.0, -60.0)), size);
    // Over everything else on the bench.
    let blocker = ui.interact(area, Id::new("flow-picker-back"), Sense::click());
    let _ = ui.interact(r, Id::new("flow-picker-body"), Sense::click_and_drag());
    let p = ui.painter().clone();
    paint::floating(&p, r, s, 12);
    let pen = Pen { p: &p, z: 1.0, s };
    let title = match &pk.what {
        For::Bench(_) => "Add to the bench",
        For::Jack(j, _) if j.source => "Send this to\u{2026}",
        For::Jack(..) => "Feed this from\u{2026}",
        For::Cable(..) => "Put in between\u{2026}",
        For::Chain { .. } => "Add an effect",
    };
    pen.text(r.min + Vec2::new(18.0, 22.0), Align2::LEFT_CENTER, title, 15.0, true, s.ink, 240.0);
    let hint = Pos2::new(r.right() - 18.0, r.top() + 22.0);
    pen.text(hint, Align2::RIGHT_CENTER, "or drag one onto the bench", 10.5, false, s.text(s.ink, 0.65), 170.0);

    let field = Rect::from_min_size(r.min + Vec2::new(16.0, 38.0), Vec2::new(W - 32.0, 32.0));
    pen.well(field);
    // Its keys are read before the field sees them.
    let (up, down, enter, esc) = ui.input_mut(|i| {
        let mut take = |k: Key| i.consume_key(egui::Modifiers::NONE, k);
        (take(Key::ArrowUp), take(Key::ArrowDown), take(Key::Enter), take(Key::Escape))
    });
    let edit = Id::new("flow-picker-search");
    let mut inner = ui.new_child(UiBuilder::new().max_rect(field.shrink2(Vec2::new(10.0, 6.0))));
    let glow = skins::OLED_CYAN;
    let resp = inner.add(
        TextEdit::singleline(&mut pk.filter)
            .id(edit)
            .frame(egui::Frame::NONE)
            .desired_width(f32::INFINITY)
            .font(paint::font(ui.ctx(), "label", 14.0))
            .text_color(glow)
            .hint_text(egui::RichText::new("Search effects, plugins, buses, devices").color(paint::alpha(glow, 0.6))),
    );
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, "Search to add"));
    if resp.changed() {
        pk.row = 0;
    }
    // The field keeps the keyboard as long as the picker is open.
    if !resp.has_focus() {
        resp.request_focus();
    }

    let shelves = entries(state, &pk.what, builtins, &pk.filter, palette);
    let count: usize = shelves.iter().map(|(_, l)| l.len()).sum();
    if down && count > 0 {
        pk.row = (pk.row + 1) % count;
    }
    if up && count > 0 {
        pk.row = (pk.row + count - 1) % count;
    }
    let mut out = Outcome::Open;
    let list = Rect::from_min_max(Pos2::new(r.left() + 10.0, field.bottom() + 10.0), r.max - Vec2::new(10.0, 12.0));
    let mut body = ui.new_child(UiBuilder::new().max_rect(list));
    ScrollArea::vertical().id_salt("flow-picker-list").auto_shrink([false, false]).show(&mut body, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let p = ui.painter().clone();
        let pen = Pen { p: &p, z: 1.0, s };
        let mut n = 0;
        for (title, list) in &shelves {
            let (h, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
            let ink = s.text(s.ink, 0.65);
            pen.text(
                h.left_center() + Vec2::new(8.0, 2.0),
                Align2::LEFT_CENTER,
                &title.to_uppercase(),
                10.5,
                true,
                ink,
                300.0,
            );
            for e in list {
                let on = n == pk.row;
                let (r, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width() - 6.0, ROW), Sense::click_and_drag());
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, on, format!("Add {}", e.name)));
                if on && (up || down) {
                    resp.scroll_to_me(None);
                }
                if ui.is_rect_visible(r) {
                    let t = paint::touch(ui.ctx(), &resp);
                    let lit = ui.ctx().animate_bool_with_time(resp.id.with("on"), on, 0.12);
                    row(&pen, r.translate(Vec2::new(0.0, -t.lift() * 0.7)), e, t.hover.max(lit), t.hover);
                }
                if resp.clicked() || (on && enter) {
                    out = Outcome::Chosen(e.choice.clone());
                }
                if resp.drag_started() {
                    if let Choice::Effect(pick, name) = &e.choice {
                        DragAndDrop::set_payload(ui.ctx(), pick.clone());
                        let who = match pick {
                            Pick::Builtin(n) => confluence_builtin::effect(n).map(Portrait::effect),
                            Pick::Plugin { .. } => e.who.clone(),
                        };
                        if let Some(mut who) = who {
                            who.accent = e.colour;
                            Carried { name: name.clone(), who, key: String::new(), from: resp.rect }.put(ui.ctx());
                        }
                        out = Outcome::Dragged;
                    }
                }
                n += 1;
            }
        }
        if count == 0 {
            let (h, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 60.0), Sense::hover());
            pen.text(h.center(), Align2::CENTER_CENTER, "Nothing by that name", 12.0, false, s.text(s.ink, 0.7), 300.0);
        }
    });
    let pressed_out = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !r.contains(q)));
    let fresh = std::mem::take(&mut pk.fresh);
    if esc || (!fresh && (blocker.clicked() || pressed_out)) {
        return Outcome::Closed;
    }
    out
}

/// `on` (0..1): chosen or under the pointer; `gleam`: how far a glint is.
fn row(pen: &Pen, r: Rect, e: &Entry, on: f32, gleam: f32) {
    let s = pen.s;
    let mut b = Batch::new();
    let tone = paint::mix(paint::mix(s.p3, s.ground, 0.4), e.colour, 0.06 + 0.16 * on);
    b.glow(r, 7.0, 12.0, e.colour, 0.45 * on);
    b.pane(r, 7.0, tone, 0.9, e.colour, 0.10 + 1.1 * on, gleam);
    b.paint(pen.p);
    let pic = Rect::from_min_size(r.min + Vec2::new(5.0, 5.0), Vec2::new(64.0, 40.0));
    match &e.who {
        Some(who) => art::plugin(pen, pic, who),
        None => art::show(pen, pic, &e.art, e.colour),
    }
    let room = r.width() - 92.0;
    pen.text(Pos2::new(pic.right() + 12.0, r.top() + 17.0), Align2::LEFT_CENTER, &e.name, 13.0, true, s.ink, room);
    let ink = s.text(s.ink, 0.72);
    pen.text(Pos2::new(pic.right() + 12.0, r.top() + 34.0), Align2::LEFT_CENTER, &e.about, 11.0, false, ink, room);
    if on > 0.5 {
        pen.p.rect_stroke(r, 7.0, Stroke::new(1.4, crate::faces::controls::on_plate(s.accent, s)), StrokeKind::Inside);
    }
}
