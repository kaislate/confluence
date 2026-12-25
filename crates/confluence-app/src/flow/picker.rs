//! The quick add: a searchable list, with pictures, of everything that can go
//! on the bench or into a cable. It opens where it is asked for, or stays
//! open beside the bench; everything in it can be dragged out.

use std::collections::{BTreeSet, HashSet};

use confluence_api::{DeviceKind, PosGroup, PosId, PositionStatus, State};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, DragAndDrop, Id, Key, Pos2, Rect, ScrollArea, Sense, Stroke, StrokeKind,
    TextEdit, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType,
};

use super::model::node_name;
use super::patch::Jack;
use super::pen::Pen;
use super::{art, hidden, Views};
use crate::faces::picture::Portrait;
use crate::faces::plan::Category;
use crate::faces::Carried;
use crate::gear::lit::Batch;
use crate::gear::paint;
use crate::gear::skins::{self, GearSkin};
use crate::library::Kind;
use crate::plugins::matches_filter;
use crate::rack_screen::stock::{self, Asked, Item, Place, Sort, What};
use crate::rack_screen::Pick;

const W: f32 = 400.0;
const H: f32 = 540.0;
/// How wide it is beside the bench.
pub const SHELF: f32 = 316.0;
const ROW: f32 = 50.0;
const TITLE: f32 = 22.0;
const GAP: f32 = 4.0;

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
    /// An effect instead of `key`, which is at this place in the chain.
    Replace { bus: u32, key: u32, at: usize },
}

/// What was chosen.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Effect(Pick, String),
    NewBus,
    /// A bus or device that is there already.
    Slot(u32),
    /// A device that was taken off the bench.
    Hidden(u32),
    Device {
        pos: PosId,
        kind: DeviceKind,
        name: String,
    },
}

/// What is dragged out of the list when it is no effect (an effect is carried
/// as its [`Pick`], which the rack takes too).
#[derive(Clone, Debug, PartialEq)]
pub struct Held(pub Choice);

/// The part of the list that is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Part {
    #[default]
    All,
    Effects,
    Instruments,
    Devices,
}

impl Part {
    fn title(self) -> &'static str {
        match self {
            Part::All => "All",
            Part::Effects => "Effects",
            Part::Instruments => "Instruments",
            Part::Devices => "Devices",
        }
    }
}

/// What the list depends on: it is made anew only when this changes.
#[derive(Clone, Debug, PartialEq)]
struct Stamp {
    version: u64,
    library: u64,
    filter: String,
    part: Part,
    what: Want,
    hidden: BTreeSet<String>,
}

/// [`For`] without its places.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Want {
    Bench,
    Jack(Jack),
    Cable,
    Chain,
}

impl From<&For> for Want {
    fn from(f: &For) -> Want {
        match f {
            For::Bench(_) => Want::Bench,
            For::Jack(j, _) => Want::Jack(*j),
            For::Cable(..) => Want::Cable,
            For::Chain { .. } | For::Replace { .. } => Want::Chain,
        }
    }
}

type Shelves = Vec<(String, Vec<Entry>)>;

pub struct Picker {
    pub what: For,
    /// On screen, where it was opened.
    pub at: Pos2,
    pub filter: String,
    part: Part,
    row: usize,
    /// The frame it was opened in: that click does not close it.
    fresh: bool,
    list: Option<(Stamp, Shelves)>,
}

impl Picker {
    pub fn new(what: For, at: Pos2) -> Picker {
        Picker { what, at, filter: String::new(), part: Part::All, row: 0, fresh: true, list: None }
    }
}

#[derive(Clone)]
struct Entry {
    choice: Choice,
    name: String,
    about: String,
    colour: Color32,
    /// The picture it is shown by; `None` for a plugin, which has a photo.
    art: Option<&'static str>,
    who: Portrait,
}

impl Entry {
    fn plain(choice: Choice, name: String, about: String, art: &'static str, colour: Color32) -> Entry {
        Entry { choice, name, about, colour, art: Some(art), who: Portrait::plain(art, colour) }
    }

    fn effect(i: &Item) -> Entry {
        let art = match i.what {
            What::Builtin(e) => Some(e.name),
            What::Plugin(_) => None,
        };
        let about = match i.what {
            What::Builtin(e) => e.description.to_string(),
            What::Plugin(_) if i.maker.trim().is_empty() => i.kind.to_string(),
            What::Plugin(_) => format!("{} \u{b7} {}", i.maker, i.kind),
        };
        let mut who = i.portrait();
        who.accent = i.accent;
        Entry {
            choice: Choice::Effect(i.pick(), i.name.to_string()),
            name: i.name.to_string(),
            about,
            colour: i.accent,
            art,
            who,
        }
    }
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

/// The effects and plugins, under the headings they are looked for by. A
/// search puts what fits best first.
fn effects(v: &Views, filter: &str, part: Part) -> Shelves {
    let mut items = stock::all(v.state, v.builtins, v.library);
    let plays = |i: &Item| i.kind == Kind::Instrument.label();
    match part {
        Part::Effects => items.retain(|i| !plays(i)),
        Part::Instruments => items.retain(plays),
        _ => {}
    }
    let find = |place: Place, sort: Sort| -> Vec<Entry> {
        let asked = Asked { place, query: filter.to_string(), maker: None, sort, few: false };
        stock::find(&items, &asked, v.library).into_iter().map(|i| Entry::effect(&items[i])).collect()
    };
    if !filter.trim().is_empty() {
        return vec![("Effects and plugins".into(), find(Place::All, Sort::Shelves))];
    }
    let mut out = vec![
        ("Favourites".to_string(), find(Place::Favourites, Sort::Name)),
        ("Recent".to_string(), find(Place::Recent, Sort::Shelves)),
    ];
    out[1].1.truncate(6);
    for c in Category::ALL {
        let own = items.iter().filter(|i| i.category == Some(c) && !i.is_plugin());
        out.push((c.title().to_string(), own.map(Entry::effect).collect()));
    }
    out
}

/// Every plugin, by name.
fn plugins(v: &Views, part: Part) -> Shelves {
    let mut items = stock::all(v.state, false, v.library);
    let plays = |i: &Item| i.kind == Kind::Instrument.label();
    let mut out: Shelves = Vec::new();
    items.sort_by_cached_key(|i| i.name.to_lowercase());
    let of = |on: bool| items.iter().filter(|i| plays(i) == on).map(Entry::effect).collect::<Vec<_>>();
    if part != Part::Effects {
        out.push(("Instruments".into(), of(true)));
    }
    if part != Part::Instruments {
        out.push(("Plugins".into(), of(false)));
    }
    out
}

fn shelves(v: &Views, what: Want, filter: &str, part: Part) -> Shelves {
    let state = v.state;
    let hit = |a: &str, b: &str| matches_filter(a, b, filter);
    let mut out: Shelves = Vec::new();
    let mut buses = Vec::new();
    let away = hidden::slots(state, v.hidden);
    let things = matches!(part, Part::All | Part::Devices) && what != Want::Chain;
    if things {
        if what != Want::Cable && hit("New bus", "empty insert bus") {
            let about = "Stereo, empty: add effects later".into();
            buses.push(Entry::plain(Choice::NewBus, "New bus".into(), about, "bus", skins::OLED_CYAN));
        }
        // What is on the bench can be connected or put in between, and what
        // was taken off it can come back.
        let fits = |s: &confluence_api::SlotState| match what {
            Want::Jack(j) if j.source => s.outputs > 0,
            Want::Jack(_) => s.inputs > 0,
            Want::Cable => s.is_bus(),
            Want::Bench | Want::Chain => false,
        };
        for s in state.slots.iter().filter(|s| fits(s) && !away.contains(&s.id)) {
            let name = node_name(s);
            if hit(&name, "on the bench") {
                let about = if s.is_bus() { "Bus on the bench" } else { "On the bench" };
                let (art, colour) = (art::device_key(state, s), skins::palette_color(v.palette, s.id));
                buses.push(Entry::plain(Choice::Slot(s.id), name, about.into(), art, colour));
            }
        }
        // Where a cable may simply end at one of them they come first.
        if matches!(what, Want::Jack(_)) {
            out.push(("Buses and what is here".into(), std::mem::take(&mut buses)));
        }
        if what != Want::Cable {
            let back = hidden::list(v).into_iter().filter_map(|id| state.slots.iter().find(|s| s.id == id));
            let back = back.filter(|s| match what {
                Want::Jack(_) => fits(s),
                _ => true,
            });
            let back = back.map(|s| (node_name(s), s)).filter(|(name, _)| hit(name, "hidden device"));
            let entry = |(name, s): (String, &confluence_api::SlotState)| {
                let (art, colour) = (art::device_key(state, s), skins::palette_color(v.palette, s.id));
                Entry::plain(Choice::Hidden(s.id), name, "Hidden: brings it back".into(), art, colour)
            };
            out.push(("Hidden devices".into(), back.map(entry).collect()));
        }
    }
    if part != Part::Devices {
        out.extend(effects(v, filter, part));
    }
    if things {
        out.push(("Buses".into(), buses));
        if what != Want::Cable {
            out.push(("Devices".into(), devices(state, what, &hit)));
        }
    }
    // They are many: what else there is comes before them.
    if part != Part::Devices && filter.trim().is_empty() {
        out.extend(plugins(v, part));
    }
    out.retain(|(_, l)| !l.is_empty());
    out
}

/// The devices of this PC that hold no position yet.
fn devices(state: &State, what: Want, hit: &dyn Fn(&str, &str) -> bool) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for d in &state.devices {
        let used =
            state.positions.iter().any(|p| p.device.as_ref().is_some_and(|h| h.kind == d.kind && h.name == d.name));
        let fits = match what {
            Want::Jack(j) if j.source => d.outputs > 0,
            Want::Jack(_) => d.inputs > 0,
            _ => true,
        };
        if used || !fits || !hit(&d.name, "device") || !seen.insert(&d.name) {
            continue;
        }
        let Some(pos) = free_position(state, d.kind) else { continue };
        let art = match d.kind {
            DeviceKind::Asio => "device-asio",
            DeviceKind::WasapiRender => "device-speakers",
            _ => "device-mic",
        };
        let choice = Choice::Device { pos, kind: d.kind, name: d.name.clone() };
        out.push(Entry::plain(choice, d.name.clone(), format!("Add as {}", pos.label()), art, skins::AMBER));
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
    /// It is to stay open beside the bench, or no longer.
    Dock(bool),
}

/// Draws it over `area`, where it was asked for.
pub fn show(ui: &mut Ui, area: Rect, v: &Views, s: &GearSkin, pk: &mut Picker) -> Outcome {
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
    let title = match &pk.what {
        For::Bench(_) => "Add to the bench",
        For::Jack(j, _) if j.source => "Send this to\u{2026}",
        For::Jack(..) => "Feed this from\u{2026}",
        For::Cable(..) => "Put in between\u{2026}",
        For::Chain { .. } => "Add an effect",
        For::Replace { .. } => "Replace the effect with\u{2026}",
    };
    let esc = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
    let out = body(ui, r, v, s, pk, title, "Click one, or drag it out", false);
    let pressed_out = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !r.contains(q)));
    let fresh = std::mem::take(&mut pk.fresh);
    if esc || (!fresh && (blocker.clicked() || pressed_out)) {
        return Outcome::Closed;
    }
    out
}

/// Draws it in `r` beside the bench, where it stays open. `target` says where
/// a click puts something.
pub fn shelf(ui: &mut Ui, r: Rect, v: &Views, s: &GearSkin, pk: &mut Picker, target: &str) -> Outcome {
    let _ = ui.interact(r, Id::new("flow-shelf-body"), Sense::click_and_drag());
    let p = ui.painter().clone();
    let plate = r.shrink2(Vec2::new(8.0, 10.0));
    paint::floating(&p, plate, s, 12);
    body(ui, plate, v, s, pk, "Add", target, true)
}

#[allow(clippy::too_many_arguments)]
fn body(
    ui: &mut Ui,
    r: Rect,
    v: &Views,
    s: &GearSkin,
    pk: &mut Picker,
    title: &str,
    sub: &str,
    docked: bool,
) -> Outcome {
    let mut out = Outcome::Open;
    let p = ui.painter().clone();
    let pen = Pen { p: &p, z: 1.0, s };
    let wide = r.width() - 32.0;
    pen.text(r.min + Vec2::new(18.0, 21.0), Align2::LEFT_CENTER, title, 15.0, true, s.ink, wide - 90.0);
    pen.text(r.min + Vec2::new(18.0, 40.0), Align2::LEFT_CENTER, sub, 11.0, false, s.text(s.ink, 0.72), wide);
    let corner = Rect::from_min_size(Pos2::new(r.right() - 112.0, r.top() + 10.0), Vec2::new(98.0, 24.0));
    let mut row_ = ui.new_child(
        UiBuilder::new()
            .max_rect(corner)
            .layout(egui::Layout::right_to_left(egui::Align::Center))
            .id_salt(("picker-dock", docked)),
    );
    let (label, says) = match docked {
        true => ("Put away", "Put the list away"),
        false => ("Keep open", "Keep the list open beside the bench"),
    };
    if paint::pill_labeled(&mut row_, label, says, s).clicked() {
        out = Outcome::Dock(!docked);
    }

    let field = Rect::from_min_size(r.min + Vec2::new(16.0, 54.0), Vec2::new(wide, 32.0));
    pen.well(field);
    let edit = Id::new(("flow-picker-search", docked));
    let typing = !docked || ui.ctx().memory(|m| m.has_focus(edit));
    // Its keys are read before the field sees them.
    let (up, down, enter) = ui.input_mut(|i| {
        let mut take = |k: Key| typing && i.consume_key(egui::Modifiers::NONE, k);
        (take(Key::ArrowUp), take(Key::ArrowDown), take(Key::Enter))
    });
    let mut inner = ui.new_child(UiBuilder::new().max_rect(field.shrink2(Vec2::new(10.0, 6.0))));
    let glow = skins::OLED_CYAN;
    // Or the hint is written in the finish's ink, dark on some.
    inner.visuals_mut().weak_text_color = Some(paint::alpha(glow, 0.6));
    let resp = inner.add(
        TextEdit::singleline(&mut pk.filter)
            .id(edit)
            .frame(egui::Frame::NONE)
            .desired_width(f32::INFINITY)
            .font(paint::font(ui.ctx(), "label", 14.0))
            .text_color(glow)
            .hint_text(egui::RichText::new("Search").color(paint::alpha(glow, 0.6))),
    );
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, "Search to add"));
    if resp.changed() {
        pk.row = 0;
    }
    // The field keeps the keyboard as long as the list floats.
    if !docked && !resp.has_focus() {
        resp.request_focus();
    }

    let what = Want::from(&pk.what);
    let parts: &[Part] = match what {
        Want::Cable | Want::Chain => &[Part::All, Part::Effects, Part::Instruments],
        _ => &[Part::All, Part::Effects, Part::Instruments, Part::Devices],
    };
    if !parts.contains(&pk.part) {
        pk.part = Part::All;
    }
    let at = Rect::from_min_size(Pos2::new(field.left(), field.bottom() + 8.0), Vec2::new(wide, 22.0));
    let mut chips = ui.new_child(
        UiBuilder::new()
            .max_rect(at)
            .layout(egui::Layout::left_to_right(egui::Align::Center))
            .id_salt(("picker-parts", docked)),
    );
    chips.spacing_mut().item_spacing.x = 5.0;
    paint::compact_pills(&mut chips, |ui| {
        for part in parts {
            let says = format!("Show {}", part.title().to_lowercase());
            if paint::pill_lit(ui, part.title(), &says, pk.part == *part, s).clicked() {
                pk.part = *part;
                pk.row = 0;
            }
        }
    });

    let stamp = Stamp {
        version: v.state.version,
        library: v.library.stamp(),
        filter: pk.filter.clone(),
        part: pk.part,
        what,
        hidden: v.hidden.clone(),
    };
    if pk.list.as_ref().is_none_or(|l| l.0 != stamp) {
        pk.list = Some((stamp, shelves(v, what, &pk.filter, pk.part)));
    }
    let shelves = pk.list.as_ref().map_or(&[][..], |l| &l.1);
    let count: usize = shelves.iter().map(|(_, l)| l.len()).sum();
    if down && count > 0 {
        pk.row = (pk.row + 1) % count;
    }
    if up && count > 0 {
        pk.row = (pk.row + count - 1) % count;
    }
    let list = Rect::from_min_max(Pos2::new(r.left() + 10.0, at.bottom() + 8.0), r.max - Vec2::new(10.0, 12.0));
    let mut child = ui.new_child(UiBuilder::new().max_rect(list).id_salt(("picker-list", docked)));
    ScrollArea::vertical().id_salt("flow-picker-list").auto_shrink([false, false]).show(&mut child, |ui| {
        let p = ui.painter().clone();
        let pen = Pen { p: &p, z: 1.0, s };
        let wide = ui.available_width() - 6.0;
        let tall = shelves.iter().map(|(_, l)| TITLE + GAP + l.len() as f32 * (ROW + GAP)).sum::<f32>();
        let (all, _) = ui.allocate_exact_size(Vec2::new(wide, tall.max(60.0)), Sense::hover());
        if count == 0 {
            let at = Pos2::new(all.center().x, all.top() + 30.0);
            pen.text(at, Align2::CENTER_CENTER, "Nothing by that name", 12.0, false, s.text(s.ink, 0.7), 300.0);
        }
        let seen = ui.clip_rect();
        let (mut y, mut n) = (all.top(), 0);
        for (title, list) in shelves {
            let h = Rect::from_min_size(Pos2::new(all.left(), y), Vec2::new(wide, TITLE));
            if h.intersects(seen) {
                let ink = s.text(s.ink, 0.65);
                let at = h.left_center() + Vec2::new(8.0, 2.0);
                pen.text(at, Align2::LEFT_CENTER, &title.to_uppercase(), 10.5, true, ink, wide);
            }
            y += TITLE + GAP;
            // Only what is in view is there at all: there can be thousands.
            for (k, e) in list.iter().enumerate() {
                let r = Rect::from_min_size(Pos2::new(all.left(), y + k as f32 * (ROW + GAP)), Vec2::new(wide, ROW));
                let on = typing && n + k == pk.row;
                if on && (up || down) {
                    ui.scroll_to_rect(r, None);
                }
                if on && enter {
                    out = Outcome::Chosen(e.choice.clone());
                }
                if !r.intersects(seen) {
                    continue;
                }
                let id = Id::new(("flow-picker-row", docked, n + k));
                let resp = ui.interact(r, id, Sense::click_and_drag()).on_hover_cursor(CursorIcon::Grab);
                resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, on, format!("Add {}", e.name)));
                let t = paint::touch(ui.ctx(), &resp);
                let lit = ui.ctx().animate_bool_with_time(id.with("on"), on, 0.12);
                row(&pen, r.translate(Vec2::new(0.0, -t.lift() * 0.7)), e, t.hover.max(lit), t.hover);
                if resp.clicked() {
                    out = Outcome::Chosen(e.choice.clone());
                }
                if resp.drag_started_by(egui::PointerButton::Primary) {
                    match &e.choice {
                        Choice::Effect(pick, _) => DragAndDrop::set_payload(ui.ctx(), pick.clone()),
                        other => DragAndDrop::set_payload(ui.ctx(), Held(other.clone())),
                    }
                    let who = e.who.clone();
                    Carried { name: e.name.clone(), who, key: String::new(), from: resp.rect }.put(ui.ctx());
                    out = Outcome::Dragged;
                }
            }
            y += list.len() as f32 * (ROW + GAP);
            n += list.len();
        }
    });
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
    match e.art {
        Some(key) => art::show(pen, pic, key, e.colour),
        None => art::plugin(pen, pic, &e.who),
    }
    let room = r.width() - 92.0;
    pen.text(Pos2::new(pic.right() + 12.0, r.top() + 17.0), Align2::LEFT_CENTER, &e.name, 13.0, true, s.ink, room);
    let ink = s.text(s.ink, 0.72);
    pen.text(Pos2::new(pic.right() + 12.0, r.top() + 34.0), Align2::LEFT_CENTER, &e.about, 11.0, false, ink, room);
    if on > 0.5 {
        pen.p.rect_stroke(r, 7.0, Stroke::new(1.4, crate::faces::controls::on_plate(s.accent, s)), StrokeKind::Inside);
    }
}
