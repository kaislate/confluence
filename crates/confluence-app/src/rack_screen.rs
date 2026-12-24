//! The Rack screen: every insert bus is a rack of effects. The buses stand
//! along the top, the gallery's shelf at the left, and the selected bus's
//! units in the middle, each with its own faceplate (see [`crate::faces`]).
//! The whole gallery opens over the window (see [`gallery`]).
//!
//! A bus runs its units from the top one down. An older engine's buses hold
//! one unit each, and [`units`] is the only place that knows it.

mod card;
pub mod gallery;
pub mod keys;
pub mod stock;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

use confluence_api::{
    BusRef, ChainPresetInfo, Command, EffectLevel, EffectPresetInfo, EffectSource, LoadedPlugin, ModulatedParam,
    PluginInfo, SlotState, State, MAX_CHAIN,
};
use confluence_builtin::EffectInfo;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, DragAndDrop, Id, Layout, Pos2, Rect, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType,
};

use self::gallery::{Gallery, Goal, Got, Room};
use self::keys::Ask;
use self::stock::Library;
use crate::commands::Edit;
use crate::faces::picture::{self, Lean, Light, Portrait};
use crate::faces::{self, Bench, Carried, Change, Grip, Levels, Memory, Place, Unit};
use crate::flow::peak_db;
use crate::gear::lit::{self, Batch, Cable, Material};
use crate::gear::motion::{Curve, Motion, SETTLE};
use crate::gear::skins::{self, GearSkin, GREEN, RED};
use crate::gear::{desk, paint};
use crate::macro_plate::{self, Part, PlateState};
use crate::presets_menu::{self, PresetAct};
use crate::wires::{self, WireKey, Wires};

/// The strip of buses along the top, and on a short window.
const BUSES_H: f32 = 80.0;
const BUSES_LOW: f32 = 58.0;
/// How wide the gallery's shelf is, and the least room the rack keeps beside
/// it. With less than both there is no shelf, only the whole gallery.
const SHELF_W: (f32, f32) = (196.0, 330.0);
const RACK_MIN: f32 = 400.0;
/// The widest a unit is drawn; a wider rack stands in the middle.
const UNIT_MAX: f32 = 1_180.0;
const MARGIN: f32 = 14.0;
/// The strip over a chain: a window for each place, and its presets.
const CHAIN_H: f32 = 36.0;
/// The least height of a rack that shows its macros without being asked, and
/// what the plate leaves for the units before it scrolls along with them.
const PLATE_FROM: f32 = 500.0;
const UNITS_MIN: f32 = 240.0;
/// Between two units: as they stand, with the pointer there, and parted for
/// something to be let go.
const GAP: f32 = 12.0;
const GAP_NEAR: f32 = 26.0;
const GAP_OPEN: f32 = 62.0;
/// How long a picture flies from its card to its unit, and how long it waits
/// for the engine to make the unit.
const FLIGHT: f32 = 0.55;
const FLIGHT_WAIT: f64 = 1.5;
/// How long a unit put in another's place may take to load.
const SWAP_WAIT: f64 = 60.0;

/// What the user did on the Rack screen.
#[derive(Clone, Debug, PartialEq)]
pub enum RackAction {
    Edit(Edit),
    /// Select a bus (the inspector and the matrix follow).
    Select(u32),
}

/// What an effect costs, in words: its share of the time there is for a block.
pub fn load_text(l: &confluence_api::EffectLoad) -> String {
    match (l.resting, l.permille) {
        (true, _) => "resting".into(),
        (_, 0) => "0 %".into(),
        (_, n) if n < 100 => format!("{}.{} %", n / 10, n % 10),
        (_, n) => format!("{} %", n / 10),
    }
}

/// Something the gallery can put into a rack.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Builtin(&'static str),
    Plugin { path: String, id: String },
}

impl Pick {
    /// The edit that loads it into `bus`.
    pub fn load(&self, bus: u32) -> Edit {
        match self {
            Pick::Builtin(name) => Edit::LoadBuiltin { bus, name: (*name).to_string() },
            Pick::Plugin { path, id } => Edit::LoadPlugin { bus, path: path.clone(), plugin_id: id.clone() },
        }
    }

    /// The edit that puts it into `bus`'s chain, `position` effects down.
    pub fn insert(&self, bus: u32, position: usize) -> Edit {
        let source = self.source();
        Edit::Fx(Command::InsertEffect { bus: BusRef::Id(bus), position: position as u32, source, key: None })
    }

    pub fn source(&self) -> EffectSource {
        match self {
            Pick::Builtin(name) => EffectSource::Builtin { name: (*name).to_string() },
            Pick::Plugin { path, id } => EffectSource::Plugin { path: path.clone(), plugin_id: id.clone() },
        }
    }

    /// Into the end of a chain, or in place of what an older engine's bus has.
    fn add(&self, bus: u32, held: usize, chains: bool) -> Edit {
        if chains {
            self.insert(bus, held)
        } else {
            self.load(bus)
        }
    }
}

/// A picture on its way from the gallery into the rack.
struct Flight {
    who: Portrait,
    from: Rect,
    bus: u32,
    /// Asked for at, and under way since: once its unit is there.
    asked: f64,
    since: Option<(f64, u32)>,
}

/// An effect that is to go once the one for its place has come.
struct Swap {
    bus: u32,
    old: u32,
    /// What it makes way for, and the units there were.
    pick: Pick,
    had: Vec<u32>,
    asked: f64,
}

/// What the screen keeps from frame to frame.
#[derive(Default)]
pub struct RackState {
    /// The bus whose rack is shown (the first one when it is gone).
    pub bus: Option<u32>,
    pub gallery: Gallery,
    /// The unit the keyboard acts on.
    pub chosen: Option<u32>,
    /// Bring this unit into view.
    reveal: Option<u32>,
    /// The tray for a new bus is open; its name, and whether it is on its way.
    adding: bool,
    pub waiting: bool,
    name: String,
    channels: u32,
    memories: HashMap<(u32, u32), Memory>,
    /// The engine's presets, once asked for.
    pub effect_presets: Vec<EffectPresetInfo>,
    pub chain_presets: Vec<ChainPresetInfo>,
    /// The lists above were asked for and still hold.
    pub presets_known: bool,
    /// The name a chain is being saved under.
    naming: String,
    /// The bus's macros and modulators.
    pub plate: PlateState,
    /// What was copied: the unit, and its effect if the unit is gone.
    clip: Option<(Grip, Pick)>,
    swap: Option<Swap>,
    flights: Vec<Flight>,
    /// The units of the shown bus in the last frame.
    known: Option<(u32, Vec<u32>)>,
    /// Where something held would land, as of the last frame.
    parted: Option<usize>,
    /// Something had the keyboard in the last frame.
    had_focus: bool,
    /// The frame the screen was last drawn in.
    frame: u64,
    /// The sheet of keys, open since.
    pub help: Option<f64>,
    /// Said over the rack for a moment.
    note: Option<(&'static str, f64)>,
}

/// What the screen draws from.
pub struct Views<'a> {
    pub state: &'a State,
    pub meters: Option<&'a confluence_api::MeterFrame>,
    /// Parameter edits the engine has not answered yet.
    pub pending: &'a HashMap<(u32, u32), f64>,
    /// The same for one effect of a chain: by bus, key and parameter.
    pub fx_pending: &'a HashMap<(u32, u32, u32), f64>,
    /// The same for macros and modulators.
    pub wires_pending: &'a BTreeMap<WireKey, Command>,
    /// Whether this engine has macros and modulators.
    pub macros: bool,
    /// Where the modulators have the parameters now.
    pub modulated: &'a [ModulatedParam],
    /// The levels between the effects of a chain.
    pub effect_levels: &'a [EffectLevel],
    /// Whether a bus of this engine holds a chain.
    pub chains: bool,
    /// Whether this engine takes an effect from one bus to another as it is.
    pub taking: bool,
    /// The bus a plugin is being loaded into.
    pub loading: Option<u32>,
    pub palette: &'a [Color32],
    /// Whether this engine has built-in effects.
    pub builtins: bool,
    pub editable: bool,
}

/// The insert buses, in slot order.
pub fn buses(state: &State) -> Vec<&SlotState> {
    state.slots.iter().filter(|s| s.is_bus()).collect()
}

/// The bus to show: the one asked for if it is still there, else the first.
pub fn shown_bus(asked: Option<u32>, buses: &[&SlotState]) -> Option<u32> {
    asked.filter(|id| buses.iter().any(|b| b.id == *id)).or_else(|| buses.first().map(|b| b.id))
}

/// An effect on a bus.
#[derive(Clone, Copy)]
pub struct Held<'a> {
    /// Its key in the chain; `None` on an older engine.
    pub key: Option<u32>,
    pub bypassed: bool,
    pub plugin: &'a LoadedPlugin,
}

/// The effects on a bus in the order they run.
pub fn units(state: &State, bus: u32) -> Vec<Held<'_>> {
    if let Some(c) = state.bus_chains.iter().find(|c| c.bus == bus) {
        return c.effects.iter().map(|e| Held { key: Some(e.key), bypassed: e.bypassed, plugin: &e.plugin }).collect();
    }
    let first = state.bus_plugins.iter().filter(|p| p.bus == bus);
    first.map(|plugin| Held { key: None, bypassed: false, plugin }).collect()
}

/// The type of effect a preset is for.
fn preset_type(info: &PluginInfo) -> &str {
    builtin_of(info).map_or(info.id.as_str(), |e| e.name)
}

/// The built-in effect a loaded plugin is, if it is one.
pub fn builtin_of(info: &PluginInfo) -> Option<&'static EffectInfo> {
    if !info.path.is_empty() {
        return None;
    }
    confluence_builtin::effect(info.id.strip_prefix("confluence.")?)
}

/// The loudest channel into a bus (its sends) and out of it (its returns).
pub(crate) fn levels(meters: Option<&confluence_api::MeterFrame>, slot: &SlotState) -> Levels {
    let peak = |input: bool, first: u32, n: u32| {
        (first..first + n).filter_map(|c| peak_db(meters, input, c)).fold(Levels::SILENT.input, f32::max)
    };
    Levels { input: peak(false, slot.first_output, slot.outputs), output: peak(true, slot.first_input, slot.inputs) }
}

/// The parameters with the edits still on their way on top, so that a knob
/// stays where it was put.
pub(crate) fn with_pending<'a>(
    p: &'a LoadedPlugin,
    effect: Option<&'static EffectInfo>,
    pending: impl Fn(u32) -> Option<f64>,
) -> Cow<'a, [confluence_api::ParamState]> {
    if !p.params.iter().any(|q| pending(q.id).is_some()) {
        return Cow::Borrowed(&p.params);
    }
    let mut params = p.params.clone();
    for q in &mut params {
        let Some(v) = pending(q.id).filter(|v| *v != q.value) else { continue };
        q.value = v;
        q.text = match effect.and_then(|e| e.params.iter().find(|s| s.id == q.id)) {
            Some(s) => s.text(v),
            None => format!("{v:.2}"),
        };
    }
    Cow::Owned(params)
}

/// How the screen divides `width`: the shelf's share and the rack's.
/// `None` when there is no room for both.
pub fn split(width: f32) -> Option<(f32, f32)> {
    let shelf = (width * 0.265).clamp(SHELF_W.0, SHELF_W.1);
    (width - shelf >= RACK_MIN).then_some((shelf, width - shelf))
}

/// What a gallery's pick is in a loaded unit.
fn is(info: &PluginInfo, pick: &Pick) -> bool {
    match pick {
        Pick::Builtin(name) => builtin_of(info).is_some_and(|e| e.name == *name),
        Pick::Plugin { path, id } => info.path == *path && info.id == *id,
    }
}

/// What would load the effect `info` again.
fn pick_of(info: &PluginInfo) -> Pick {
    match builtin_of(info) {
        Some(e) => Pick::Builtin(e.name),
        None => Pick::Plugin { path: info.path.clone(), id: info.id.clone() },
    }
}

/// The picture and the name of what is on a bus.
fn portrait(info: &PluginInfo) -> Portrait {
    match builtin_of(info) {
        Some(e) => Portrait::effect(e),
        None => Portrait::plugin(&info.path, &info.id, &info.name, &info.vendor),
    }
}

/// The screen while it is drawn: what it draws from, and what was done.
struct Scene<'a, 'b> {
    v: &'a Views<'a>,
    s: &'b GearSkin,
    motion: &'b mut Motion,
    lib: &'b mut dyn Library,
    out: Vec<RackAction>,
}

/// Draws the screen over all of `ui`.
pub fn show(
    ui: &mut Ui,
    views: &Views,
    s: &GearSkin,
    st: &mut RackState,
    lib: &mut dyn Library,
    motion: &mut Motion,
) -> Vec<RackAction> {
    let mut c = Scene { v: views, s, motion, lib, out: Vec::new() };
    let area = ui.max_rect();
    let buses = buses(views.state);
    let bus = shown_bus(st.bus, &buses);
    let slot = buses.iter().find(|b| Some(b.id) == bus).copied();
    st.memories.retain(|(id, _), _| buses.iter().any(|b| b.id == *id));
    if views.chains && views.editable && !st.presets_known {
        st.presets_known = true;
        c.edit(Edit::Fx(Command::ListEffectPresets { effect: None }));
        c.edit(Edit::Fx(Command::ListChainPresets));
    }
    // Another screen was shown meanwhile: what was open over this one is not
    // what one comes back for.
    let frame = ui.ctx().cumulative_frame_nr();
    if frame > st.frame + 1 {
        (st.gallery.wall, st.help) = (None, None);
    }
    st.frame = frame;
    arrivals(st, &mut c, slot);
    work_keys(ui, st, &mut c, &buses, slot);

    let both = split(area.width());
    let h = if area.height() < 480.0 { BUSES_LOW } else { BUSES_H };
    let top = Rect::from_min_size(area.min, Vec2::new(area.width(), h));
    bus_strip(ui, top, &mut c, &buses, bus, both.is_none(), st);
    let below = Rect::from_min_max(top.left_bottom(), area.max);
    let items = stock::all(views.state, views.builtins, &*c.lib);
    let held = slot.map_or(0, |b| units(views.state, b.id).len());
    let full = (views.chains && held >= MAX_CHAIN).then_some("This rack is full");
    let mut got = Vec::new();
    let rack = match both {
        Some((w, _)) => {
            let edge = below.left() + w;
            let shelf = Rect::from_min_max(below.min, Pos2::new(edge, below.bottom()));
            got = gallery::docked(ui, shelf, &mut c.room(&items, slot, full), &mut st.gallery);
            Rect::from_min_max(Pos2::new(edge, below.top()), below.max)
        }
        None => below,
    };
    for g in got {
        put(st, &mut c, slot, g, &Goal::Add(None));
    }
    match slot {
        Some(slot) => rack_column(ui, rack, &mut c, slot, st),
        None => no_bus(ui, rack.shrink2(Vec2::new(MARGIN, 10.0)), &mut c, st),
    }
    fly(ui.ctx(), st, &mut c);
    carried(ui, c.motion);

    // The whole gallery, over everything.
    if let Some(goal) = st.gallery.wall.as_ref().map(|w| w.goal.clone()) {
        let screen = ui.ctx().content_rect();
        let top = if screen.height() < 560.0 { screen.top() } else { area.top() - 8.0 };
        // It stands in a light of its own: what shines under it is dimmed.
        lit::douse(ui.ctx());
        let got = gallery::wall(ui.ctx(), top, &mut c.room(&items, slot, full), &mut st.gallery);
        for g in got {
            let stay = g.stay;
            put(st, &mut c, slot, g, &goal);
            if let (true, Some(w)) = (stay, &mut st.gallery.wall) {
                // The next one goes under it.
                w.goal = match &goal {
                    Goal::Add(at) => Goal::Add(at.map(|i| i + 1)),
                    Goal::Replace { .. } => Goal::Add(None),
                };
            }
        }
    }
    if let Some(opened) = st.help {
        if !keys::sheet(ui.ctx(), c.motion, opened) {
            st.help = None;
        }
    }
    st.had_focus = ui.ctx().memory(|m| m.focused().is_some());
    let mut out = c.out;
    if !views.editable {
        // Without an engine there is nobody to send an edit to.
        out.retain(|a| matches!(a, RackAction::Select(_)));
    }
    if let Some(RackAction::Select(id)) = out.iter().rev().find(|a| matches!(a, RackAction::Select(_))) {
        if st.bus != Some(*id) {
            st.chosen = None;
        }
        st.bus = Some(*id);
    }
    out
}

impl<'a> Scene<'a, '_> {
    fn edit(&mut self, e: Edit) {
        self.out.push(RackAction::Edit(e));
    }

    fn fx(&mut self, c: Command) {
        self.edit(Edit::Fx(c));
    }

    fn room<'r>(
        &'r mut self,
        all: &'r [stock::Item<'r>],
        slot: Option<&SlotState>,
        full: Option<&'static str>,
    ) -> Room<'r, 'r> {
        Room {
            all,
            lib: &mut *self.lib,
            motion: &mut *self.motion,
            target: slot.map(|b| b.label.clone().unwrap_or_else(|| b.name.clone())),
            editable: self.v.editable && slot.is_some(),
            builtins: self.v.builtins,
            full,
        }
    }
}

/// Puts what the gallery gave into the rack of `slot`.
fn put(st: &mut RackState, c: &mut Scene, slot: Option<&SlotState>, got: Got, goal: &Goal) {
    let Some(slot) = slot.filter(|_| c.v.editable) else { return };
    let (holds, now) = (units(c.v.state, slot.id), c.motion.now());
    let had: Vec<u32> = holds.iter().filter_map(|h| h.key).collect();
    let end = holds.len();
    if !c.v.chains {
        c.edit(got.pick.load(slot.id));
    } else {
        let full = end >= MAX_CHAIN;
        match goal {
            Goal::Add(_) if full => {
                st.note = Some(("This rack is full", now));
                return;
            }
            Goal::Add(at) => c.edit(got.pick.insert(slot.id, at.unwrap_or(end).min(end))),
            Goal::Replace { key, .. } => match holds.iter().position(|h| h.key == Some(*key)) {
                // No room for both: the old one goes first.
                Some(at) if full => {
                    c.fx(Command::UnloadPlugin { bus: BusRef::IdFx(slot.id, *key) });
                    c.edit(got.pick.insert(slot.id, at));
                }
                // The old one stays until the new one is there.
                Some(at) => {
                    c.edit(got.pick.insert(slot.id, at));
                    st.swap = Some(Swap { bus: slot.id, old: *key, pick: got.pick.clone(), had, asked: now });
                }
                None => c.edit(got.pick.insert(slot.id, end)),
            },
        }
    }
    c.lib.used(&got.key);
    if !c.motion.reduce {
        st.flights.push(Flight { who: got.who, from: got.from, bus: slot.id, asked: now, since: None });
    }
}

/// Greets the units that came since the last frame, and lets those go that
/// they stand in for.
fn arrivals(st: &mut RackState, c: &mut Scene, slot: Option<&SlotState>) {
    let now = c.motion.now();
    if let Some(swap) = &st.swap {
        let here = units(c.v.state, swap.bus);
        let come = here.iter().any(|h| h.key.is_some_and(|k| !swap.had.contains(&k)) && is(&h.plugin.info, &swap.pick));
        let gone = !here.iter().any(|h| h.key == Some(swap.old));
        if come && !gone {
            c.out.push(RackAction::Edit(Edit::Fx(Command::UnloadPlugin { bus: BusRef::IdFx(swap.bus, swap.old) })));
        }
        if come || gone || now - swap.asked > SWAP_WAIT {
            st.swap = None;
        }
    }
    let Some(slot) = slot else {
        st.known = None;
        return;
    };
    let keys: Vec<u32> = units(c.v.state, slot.id).iter().map(|h| h.key.unwrap_or(0)).collect();
    if let Some((_, had)) = st.known.take().filter(|k| k.0 == slot.id) {
        for key in keys.iter().filter(|k| !had.contains(k)) {
            let memory = st.memories.entry((slot.id, *key)).or_default();
            // A picture on its way lands on it; else it lights up at once.
            match st.flights.iter_mut().find(|f| f.bus == slot.id && f.since.is_none()) {
                Some(f) => f.since = Some((now, *key)),
                None => memory.landed = Some(now),
            }
            memory.arrive();
            st.reveal = Some(*key);
        }
        st.memories.retain(|(bus, key), _| *bus != slot.id || keys.contains(key));
    }
    if st.chosen.is_some_and(|k| !keys.contains(&k)) {
        st.chosen = None;
    }
    st.known = Some((slot.id, keys));
}

/// Does what the keys ask for.
fn work_keys(ui: &Ui, st: &mut RackState, c: &mut Scene, buses: &[&SlotState], slot: Option<&SlotState>) {
    if st.gallery.wall.is_some() || st.help.is_some() || st.adding {
        return;
    }
    let now = c.motion.now();
    for ask in keys::asked(ui.ctx(), st.had_focus) {
        let holds = slot.map(|b| units(c.v.state, b.id)).unwrap_or_default();
        let at = holds.iter().position(|h| h.key.is_some() && h.key == st.chosen);
        match ask {
            Ask::Help => st.help = Some(now),
            Ask::Open(seek) => {
                if slot.is_some() {
                    // Under the unit in hand, or at the end.
                    let goal = Goal::Add(at.map(|i| i + 1).filter(|i| *i < holds.len()));
                    st.gallery.open(goal, now, seek);
                }
            }
            Ask::Bus(by) => {
                let i = buses.iter().position(|b| Some(b.id) == slot.map(|s| s.id));
                let to = i.map(|i| (i as i32 + by).clamp(0, buses.len() as i32 - 1) as usize);
                if let Some(b) = to.filter(|to| Some(*to) != i).and_then(|to| buses.get(to)) {
                    c.out.push(RackAction::Select(b.id));
                }
            }
            Ask::Drop => st.chosen = None,
            Ask::Go(by) => {
                let last = holds.len() as i32 - 1;
                let to = match at {
                    Some(i) => (i as i32 + by).clamp(0, last.max(0)),
                    None if by > 0 => 0,
                    None => last.max(0),
                };
                st.chosen = holds.get(to as usize).and_then(|h| h.key);
                st.reveal = st.chosen;
            }
            Ask::FoldAll => fold_all(st, slot.map_or(0, |b| b.id), &holds),
            Ask::Paste => {
                let (Some(slot), Some((g, pick))) = (slot.filter(|_| c.v.chains), st.clip.clone()) else { continue };
                if holds.len() >= MAX_CHAIN {
                    st.note = Some(("This rack is full", now));
                    continue;
                }
                let to = at.map_or(holds.len(), |i| i + 1);
                let there = units(c.v.state, g.0).iter().any(|h| h.key == Some(g.1));
                c.edit(if there { copy(g, slot.id, to) } else { pick.insert(slot.id, to) });
            }
            _ => {
                let Some(i) = at else { continue };
                let h = holds[i];
                let bus = h.plugin.bus;
                let Some(key) = h.key else { continue };
                let change = match ask {
                    Ask::Remove => {
                        let next = holds.get(i + 1).or(if i > 0 { holds.get(i - 1) } else { None });
                        st.chosen = next.and_then(|h| h.key);
                        Change::Unload
                    }
                    Ask::Duplicate if holds.len() >= MAX_CHAIN => {
                        st.note = Some(("This rack is full", now));
                        continue;
                    }
                    Ask::Duplicate => Change::Duplicate,
                    Ask::Bypass => Change::Bypass(!h.bypassed),
                    Ask::Shift(by) => {
                        let to = i as i32 + by;
                        if to < 0 || to >= holds.len() as i32 {
                            continue;
                        }
                        st.reveal = Some(key);
                        Change::Move(to as usize)
                    }
                    Ask::Fold => {
                        let m = st.memories.entry((bus, key)).or_default();
                        m.folded = !m.folded;
                        st.reveal = Some(key);
                        continue;
                    }
                    Ask::Replace => {
                        let name = h.plugin.info.name.clone();
                        st.gallery.open(Goal::Replace { key, name }, now, false);
                        continue;
                    }
                    Ask::Copy => {
                        st.clip = Some((Grip(bus, key), pick_of(&h.plugin.info)));
                        // Without text there, Ctrl+V would not reach the app.
                        ui.ctx().copy_text(h.plugin.info.name.clone());
                        continue;
                    }
                    _ => continue,
                };
                if let Some(e) = edit(h.plugin, h.key, i, change) {
                    c.edit(e);
                }
            }
        }
    }
}

/// Folds every unit, or opens them all if all are folded.
fn fold_all(st: &mut RackState, bus: u32, holds: &[Held]) {
    let keys = || holds.iter().map(|h| (bus, h.key.unwrap_or(0)));
    let all = keys().all(|k| st.memories.get(&k).is_some_and(|m| m.folded));
    for k in keys() {
        st.memories.entry(k).or_default().folded = !all;
    }
}

/// The buses along the top, a glass key each, and "+ Bus".
fn bus_strip(
    ui: &mut Ui,
    r: Rect,
    c: &mut Scene,
    buses: &[&SlotState],
    bus: Option<u32>,
    narrow: bool,
    st: &mut RackState,
) {
    let (s, views) = (c.s, c.v);
    // Room round the keys for their light.
    let row = Rect::from_min_max(r.min, r.max - Vec2::new(MARGIN, 0.0));
    let mut ui = ui.new_child(UiBuilder::new().max_rect(row).layout(Layout::left_to_right(Align::Center)));
    ui.spacing_mut().item_spacing.x = 10.0;
    if narrow || st.adding {
        ui.add_space(MARGIN - 10.0);
    }
    if narrow && !buses.is_empty() && paint::pill_labeled(&mut ui, "Effects", "Browse effects", s).clicked() {
        st.gallery.open(Goal::Add(None), c.motion.now(), false);
    }
    if st.adding {
        bus_tray(&mut ui, s, st, &mut c.out);
        return;
    }
    // "+ Bus" keeps its place at the right; the buses scroll beside it.
    let add_w = 84.0;
    let from = ui.cursor().left();
    let field = Rect::from_min_max(Pos2::new(from, row.top()), row.max);
    let mut keys = ui.new_child(UiBuilder::new().max_rect(field).layout(Layout::top_down(Align::Min)));
    let ran = ScrollArea::horizontal()
        .id_salt("rack-buses")
        .max_width(field.width() - add_w)
        .auto_shrink([true, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(&mut keys, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.set_min_height(row.height());
                ui.add_space(if narrow { 4.0 } else { MARGIN });
                for slot in buses {
                    let holds = units(views.state, slot.id);
                    let on = Some(slot.id) == bus;
                    let key = bus_key(ui, slot, &holds, on, levels(views.meters, slot), row.height(), c);
                    if key.clicked() {
                        c.out.push(RackAction::Select(slot.id));
                    }
                    let end = holds.len();
                    if let Some(pick) = released::<Pick>(&key) {
                        c.edit(pick.add(slot.id, end, views.chains));
                        c.out.push(RackAction::Select(slot.id));
                        if let Some(held) = Carried::get(ui.ctx()) {
                            c.lib.used(&held.key);
                        }
                    }
                    // A unit let go on another bus goes there; with Ctrl a
                    // copy of it does.
                    if let Some(g) = released::<Grip>(&key).filter(|g| g.0 != slot.id) {
                        let copies = !views.taking || ui.input(|i| i.modifiers.command);
                        c.edit(if copies { copy(*g, slot.id, end) } else { take(*g, slot.id, end) });
                        c.out.push(RackAction::Select(slot.id));
                    }
                }
            });
        });
    let right = field.left() + ran.content_size.x.min(field.width() - add_w) + 10.0;
    let rest = Rect::from_min_max(Pos2::new(right, row.top()), Pos2::new(right + add_w, row.bottom()));
    let mut ui = ui.new_child(UiBuilder::new().max_rect(rest).layout(Layout::left_to_right(Align::Center)));
    let add = ui.add_enabled_ui(views.editable, |ui| paint::pill_labeled(ui, "+ Bus", "Add a bus", s)).inner;
    if add.clicked() && views.editable {
        open_tray(st, buses);
    }
    if !views.editable {
        return;
    }
    // What is let go here gets a bus of its own.
    if views.taking {
        if let Some(g) = released::<Grip>(&add) {
            let held = units(views.state, g.0).into_iter().find(|h| h.key == Some(g.1));
            let name = held.map_or("Effect".into(), |h| h.plugin.info.name.clone());
            let effect = BusRef::IdFx(g.0, g.1);
            let (routes, from, to) = (Vec::new(), Vec::new(), Vec::new());
            c.fx(Command::ExtractEffect { effect, routes, from, to, name });
        }
        if let Some(pick) = released::<Pick>(&add) {
            let held = Carried::get(ui.ctx());
            let name = held.as_ref().map_or("Effect".into(), |h| h.name.clone());
            let (routes, from, to) = (Vec::new(), Vec::new(), Vec::new());
            c.fx(Command::SpliceEffect { routes, from, to, source: pick.source(), name });
            if let Some(h) = held {
                c.lib.used(&h.key);
            }
        }
        if dragging(&ui) && ui.rect_contains_pointer(add.rect) {
            ui.painter().rect_stroke(add.rect.expand(2.0), 9.0, Stroke::new(2.0, s.accent), egui::StrokeKind::Outside);
        }
    }
}

fn open_tray(st: &mut RackState, buses: &[&SlotState]) {
    st.adding = true;
    st.waiting = false;
    st.channels = 2;
    // The first free "FX n".
    let taken = |name: &str| buses.iter().any(|b| b.name.eq_ignore_ascii_case(name));
    st.name = (1..).map(|n| format!("FX {n}")).find(|n| !taken(n)).unwrap_or_default();
}

/// The colour a bus has on every screen.
fn bus_color(slot: &SlotState, palette: &[Color32]) -> Color32 {
    let own = slot.color.map(|[a, b, c]| Color32::from_rgb(a, b, c));
    own.unwrap_or_else(|| skins::palette_color(palette, slot.id))
}

/// One bus in the strip: a glass key with the picture of its first effect, its
/// level and a lamp for each of its effects.
fn bus_key(
    ui: &mut Ui,
    slot: &SlotState,
    holds: &[Held],
    on: bool,
    level: Levels,
    tall: f32,
    c: &mut Scene,
) -> egui::Response {
    let s = c.s;
    let name = slot.label.as_deref().unwrap_or(&slot.name);
    let about = match holds {
        [] => "Empty".to_string(),
        [one] => one.plugin.info.name.clone(),
        many => format!("{} effects", many.len()),
    };
    let title = paint::font(ui.ctx(), "label-bold", 14.0);
    let small = paint::font(ui.ctx(), "label", 11.0);
    let h = tall - if tall < 70.0 { 14.0 } else { 22.0 };
    let art_w = (h - 10.0) * 1.12;
    let width = |text: &str, f: &egui::FontId| ui.painter().layout_no_wrap(text.to_string(), f.clone(), s.ink).size().x;
    let w = (width(name, &title).max(width(&about, &small)) + art_w + 32.0).clamp(art_w + 92.0, art_w + 176.0);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let what = format!("Bus {name}");
    resp.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, on, &what));
    let id = Id::new(("rack-bus", slot.id));
    let offered = resp.dnd_hover_payload::<Pick>().is_some() || resp.dnd_hover_payload::<Grip>().is_some();
    let t = paint::touch(ui.ctx(), &resp);
    let near = t.hover.max(ui.ctx().animate_bool_with_time(id.with("offered"), offered, 0.12));
    let lit_up = ui.ctx().animate_bool_with_time(id.with("on"), on, 0.18);
    let own = bus_color(slot, c.v.palette);
    let heard = level.input > faces::glass::PRESENT_DB || level.output > faces::glass::PRESENT_DB;
    let glow = c.motion.phosphor(id.with("lamp"), if heard { 1.0 } else { 0.0 }, 0.25);
    let (loud, _) = c.motion.ppm(id.with("level"), level.output.max(level.input));
    let fault = holds.iter().any(|u| u.plugin.status != confluence_api::PluginStatus::Running);
    let art = Rect::from_min_size(r.min + Vec2::splat(5.0), Vec2::new(art_w, h - 10.0)).translate(Vec2::new(3.0, 0.0));
    let who = match holds.first() {
        Some(h) => portrait(&h.plugin.info),
        None => Portrait::plain("bus", own),
    };
    let k = paint::meter_frac(loud) * glow;
    let p = ui.painter();
    let gl = lit::on(ui.ctx());
    let r = r.translate(Vec2::new(0.0, t.press * 1.5));
    if gl {
        let mut b = Batch::new();
        b.shadow(r, 10.0, 10.0 + 5.0 * near, Vec2::new(2.5, 6.0), 0.8);
        let glass = if s.light() {
            paint::mix(s.p1, own, 0.14)
        } else {
            paint::mix(paint::mix(s.p2, Color32::BLACK, 0.45), own, 0.08 + 0.20 * lit_up)
        };
        b.glow(r, 10.0, 14.0, own, 0.45 * lit_up + 0.18 * near + 0.12 * k);
        b.pane(r, 10.0, glass, 0.97, own, 0.14 + 0.62 * lit_up + 0.3 * near, near);
        b.recess(art.expand(2.0), 8.0, 3.0, Material::matte(Color32::from_rgb(8, 9, 12)));
        b.paint(p);
        lit::light(ui.ctx(), r.center(), 60.0, own, 0.12 * lit_up + 0.1 * near + 0.1 * k, w);
    } else {
        p.rect_filled(r, CornerRadius::same(10), paint::mix(s.p2, own, 0.10 + 0.20 * lit_up + 0.08 * near));
        let edge = paint::alpha(faces::on_ground(own, s), 0.35 + 0.65 * lit_up);
        p.rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0 + lit_up, edge), StrokeKind::Inside);
    }
    let pointer = ui.ctx().pointer_hover_pos();
    let dim = if holds.is_empty() { 0.55 } else { 0.92 };
    let light = Light { power: dim + 0.3 * k + 0.12 * near, fade: 1.0, foot: 0.0, zoom: 1.0, whole: false };
    picture::paint(p, art, 6.0, &Lean { grow: 1.0, ..Lean::toward(art, pointer, near * 0.6) }, &who, light);
    let mut b = Batch::new();
    b.glass(art, 6.0, 1.0);
    let x = art.right() + 10.0;
    let room = r.right() - x - 8.0;
    // A lamp for every effect, dark while it is bypassed.
    let low = h < 50.0;
    let pips = r.bottom() - if low { 6.5 } else { 11.0 };
    let bar = Rect::from_min_max(Pos2::new(x, pips - 2.0), Pos2::new(r.right() - 10.0, pips + 2.0));
    let step = (bar.width() / MAX_CHAIN as f32).min(13.0);
    for i in 0..MAX_CHAIN {
        let at = Rect::from_center_size(Pos2::new(x + (i as f32 + 0.5) * step, pips), Vec2::new(step - 3.0, 4.0));
        let (hue, k) = match holds.get(i) {
            Some(h) => (portrait(&h.plugin.info).accent, if h.bypassed { 0.05 } else { 0.45 + 0.55 * glow }),
            None => (Color32::from_gray(0x60), 0.0),
        };
        if gl {
            b.lamp(at, 2.0, 1.0, 0.8, Material::plastic(paint::mix(hue, Color32::BLACK, 0.75)), hue, k, 1.0);
        } else {
            p.rect_filled(at, CornerRadius::same(2), paint::mix(s.p3, hue, k));
        }
    }
    b.paint(p);
    let mid = if low { r.center().y - 3.0 } else { r.center().y - 6.0 };
    let gap = if low { 7.5 } else { 9.0 };
    let ink = paint::mix(s.ink, Color32::WHITE, if s.light() { 0.0 } else { lit_up });
    paint::truncated(p, Pos2::new(x, mid - gap), Align2::LEFT_CENTER, name, title, ink, room - 12.0);
    paint::truncated(p, Pos2::new(x, mid + gap), Align2::LEFT_CENTER, &about, small, s.text(s.ink, 0.72), room);
    let lamp = Pos2::new(r.right() - 12.0, mid - gap);
    let (colour, glow) = if fault { (RED, 1.0) } else { (GREEN, glow) };
    paint::led_glow(p, lamp, s, colour, glow);
    resp
}

/// Naming a new bus.
fn bus_tray(ui: &mut Ui, s: &GearSkin, st: &mut RackState, actions: &mut Vec<RackAction>) {
    let field = desk::field(ui, &mut st.name, "Bus name", 160.0);
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    ui.add(egui::DragValue::new(&mut st.channels).range(1..=64).suffix(" ch"));
    let name = st.name.trim().to_string();
    if st.waiting {
        ui.add(egui::Spinner::new());
        return;
    }
    let ok = !name.is_empty();
    let add = ui.add_enabled_ui(ok, |ui| paint::pill_labeled(ui, "Add", "Add insert bus", s)).inner.clicked();
    if ok && (add || entered) {
        st.waiting = true;
        actions.push(RackAction::Edit(Edit::AddBus { name, channels: st.channels }));
    }
    if paint::pill_labeled(ui, "Cancel", "Cancel the new bus", s).clicked() {
        st.adding = false;
    }
}

impl RackState {
    /// The engine has answered the new bus: `id` when it was made.
    pub fn bus_added(&mut self, id: Option<u32>) {
        self.waiting = false;
        if id.is_some() {
            self.bus = id;
            self.adding = false;
        }
    }
}

/// What is being dragged, under the pointer: its picture on glass, high over
/// the rack.
fn carried(ui: &Ui, motion: &mut Motion) {
    let id = Id::new("rack-carried-lift");
    if !dragging(ui) {
        return;
    }
    let (Some(held), Some(at)) = (Carried::get(ui.ctx()), ui.ctx().pointer_interact_pos()) else { return };
    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    let come = motion.spring_from(id, 0.0, 1.0, SETTLE);
    let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::new("rack-carried-layer")));
    let size = Vec2::new(132.0, 92.0) * (0.80 + 0.20 * come);
    let r = Rect::from_min_size(at + Vec2::new(10.0, 6.0) - size * 0.12, size);
    // It hangs from the hand: the faster it goes, the more it leans.
    let v = if motion.reduce { Vec2::ZERO } else { ui.input(|i| i.pointer.velocity()) };
    let to = |x: f32| (x * 0.0004).clamp(-0.32, 0.32);
    let turn = Vec2::new(motion.spring(id.with("x"), to(v.x), SETTLE), motion.spring(id.with("y"), to(v.y), SETTLE));
    floating(&p, r, &held.who, &held.name, turn, come);
}

/// A card in the air.
fn floating(p: &egui::Painter, r: Rect, who: &Portrait, name: &str, turn: Vec2, k: f32) {
    let mut b = Batch::new();
    b.shadow(r, 12.0, 26.0, Vec2::new(9.0, 20.0) * k, 0.75);
    b.glow(r, 12.0, 30.0, who.accent, 0.40 * k);
    b.paint(p);
    lit::light(p.ctx(), r.center(), 46.0, who.accent, 0.6 * k, 220.0);
    let lean = Lean { centre: r.center(), turn, grow: 1.0 };
    let foot = if name.is_empty() { 0.0 } else { 0.9 };
    picture::paint(
        p,
        r,
        12.0,
        &lean,
        who,
        Light { power: 1.1, fade: 1.0, foot, zoom: 1.0 - 0.14 * foot, whole: false },
    );
    picture::glint(p, r, 12.0, &lean, Some(r.left_top() + r.size() * (0.3 + turn.x)), 0.8);
    let rim = Stroke::new(1.6, paint::mix(who.accent, Color32::WHITE, 0.25));
    picture::rim(p, r.shrink(0.8), 12.0, &lean, rim);
    if !name.is_empty() {
        let f = paint::font(p.ctx(), "label-bold", 13.0);
        let at = lean.at(Pos2::new(r.center().x, r.bottom() - 13.0), 8.0);
        paint::truncated(p, at, Align2::CENTER_CENTER, name, f, Color32::WHITE, r.width() - 14.0);
    }
}

/// The pictures on their way from the gallery to their units.
fn fly(ctx: &egui::Context, st: &mut RackState, c: &mut Scene) {
    let now = c.motion.now();
    let memories = &mut st.memories;
    st.flights.retain(|f| {
        let Some((since, key)) = f.since else {
            // It waits where its card was, and gives up in the end.
            let left = 1.0 - ((now - f.asked) / FLIGHT_WAIT) as f32;
            if left > 0.0 {
                c.motion.wake();
            }
            return left > 0.0;
        };
        let Some(memory) = memories.get_mut(&(f.bus, key)) else { return false };
        let k = c.motion.since(since, FLIGHT);
        if k >= 1.0 {
            memory.landed = Some(now);
            c.motion.wake();
            return false;
        }
        let Some(to) = memory.window else { return true };
        let e = Curve::Enter.at(k);
        let arc = (k * std::f32::consts::PI).sin();
        let mid = f.from.center() + (to.center() - f.from.center()) * e - Vec2::new(0.0, 70.0 * arc);
        let size = (f.from.size() + (to.size() - f.from.size()) * e) * (1.0 + 0.12 * arc);
        let r = Rect::from_center_size(mid, size);
        let layer = egui::LayerId::new(egui::Order::Tooltip, Id::new("rack-flight"));
        let way = (to.center() - f.from.center()).normalized();
        floating(&ctx.layer_painter(layer), r, &f.who, "", way * 0.34 * arc, 0.35 + 0.65 * arc);
        true
    });
}

/// Something is being dragged that a rack takes.
fn dragging(ui: &Ui) -> bool {
    DragAndDrop::has_payload_of_type::<Pick>(ui.ctx()) || DragAndDrop::has_payload_of_type::<Grip>(ui.ctx())
}

/// What was let go on `r`, if it is a `T`. (Asked for another type, egui
/// throws the payload away.)
fn released<T: std::any::Any + Send + Sync>(r: &egui::Response) -> Option<std::sync::Arc<T>> {
    DragAndDrop::has_payload_of_type::<T>(&r.ctx).then(|| r.dnd_release_payload::<T>())?
}

fn take(g: Grip, to: u32, position: usize) -> Edit {
    let effect = BusRef::IdFx(g.0, g.1);
    Edit::Fx(Command::MoveEffectTo { effect, to: BusRef::Id(to), position: position as u32 })
}

fn copy(g: Grip, to: u32, position: usize) -> Edit {
    let from = BusRef::IdFx(g.0, g.1);
    Edit::Fx(Command::CopyEffect { from, to: BusRef::Id(to), position: position as u32 })
}

/// Between which units something let go at height `y` lands: how many of
/// `plates` stay above it.
fn landing(plates: &[Rect], y: f32) -> usize {
    plates.iter().filter(|r| r.center().y < y).count()
}

/// Where the unit now `at` ends up when it is let go at `landing`; `None`:
/// where it is.
fn moved(at: usize, landing: usize) -> Option<usize> {
    let to = if landing > at { landing - 1 } else { landing };
    (to != at).then_some(to)
}

/// The levels into and out of the unit at `i` of a chain.
fn unit_levels(views: &Views, bus: u32, holds: &[Held], i: usize, whole: Levels) -> Levels {
    if holds.len() < 2 {
        return whole;
    }
    let out = |h: &Held| {
        let l = views.effect_levels.iter().find(|l| l.bus == bus && Some(l.key) == h.key);
        l.map_or(Levels::SILENT.output, |l| confluence_api::byte_db(l.peak).max(Levels::SILENT.output))
    };
    Levels { input: if i == 0 { whole.input } else { out(&holds[i - 1]) }, output: out(&holds[i]) }
}

/// The strip over the units: a small window for every place in the chain, how
/// much it delays, its presets.
fn chain_strip(ui: &mut Ui, r: Rect, c: &mut Scene, bus: u32, holds: &[Held], plate: bool, st: &mut RackState) {
    let (s, views, held) = (c.s, c.v, holds.len());
    let mut pills = ui.new_child(UiBuilder::new().max_rect(r).layout(Layout::right_to_left(Align::Center)));
    pills.spacing_mut().item_spacing.x = 6.0;
    paint::compact_pills(&mut pills, |ui| {
        if paint::pill_labeled(ui, "?", "Keys", s).clicked() {
            st.help = Some(c.motion.now());
        }
        let clear = ui.add_enabled_ui(held > 0, |ui| paint::pill_labeled(ui, "Clear", "Clear the rack", s)).inner;
        if clear.clicked() && held > 0 {
            c.fx(Command::ClearChain { bus: BusRef::Id(bus) });
        }
        let pill = paint::pill_labeled(ui, "Presets", "Rack presets", s);
        let items: Vec<_> = st
            .chain_presets
            .iter()
            .map(|p| presets_menu::Item { name: &p.name, factory: p.factory, about: p.effects.join(" \u{2192} ") })
            .collect();
        let act = presets_menu::show(&pill, &items, held > 0, &mut st.naming);
        let to = BusRef::Id(bus);
        if let Some(a) = act {
            c.fx(match a {
                PresetAct::Load(name) => Command::LoadChainPreset { bus: to, name },
                PresetAct::Save(name) => Command::SaveChainPreset { bus: to, name },
                PresetAct::Delete(name) => Command::DeleteChainPreset { name },
            });
        }
        if views.macros && paint::pill_latched(ui, "Macros", "Macros and modulators", plate, s).clicked() {
            st.plate.open = Some(!plate);
        }
        let all =
            held > 0 && holds.iter().all(|h| st.memories.get(&(bus, h.key.unwrap_or(0))).is_some_and(|m| m.folded));
        let what = if all { "Unfold every unit" } else { "Fold every unit" };
        let fold = ui.add_enabled_ui(held > 0, |ui| paint::pill_latched(ui, "Fold", what, all, s)).inner;
        if fold.clicked() && held > 0 {
            fold_all(st, bus, holds);
        }
    });
    // The places at the left, as large as there is room for.
    let room = pills.min_rect().left() - r.left() - 12.0;
    let h = r.height() - 8.0;
    let step = (room / MAX_CHAIN as f32).min(h * 1.45 + 5.0);
    if step < 11.0 {
        return;
    }
    let pointer = ui.ctx().pointer_hover_pos();
    let gl = lit::on(ui.ctx());
    let mut pictures = Vec::new();
    let mut b = Batch::new();
    for i in 0..MAX_CHAIN {
        let at =
            Rect::from_min_size(Pos2::new(r.left() + 3.0 + i as f32 * step, r.top() + 3.0), Vec2::new(step - 5.0, h));
        b.recess(at.expand(1.5), 5.5, 3.0, Material::matte(skins::shift(s.p3, -0.5)));
        if !gl {
            ui.painter().rect_filled(at, CornerRadius::same(4), skins::shift(s.p3, -0.4));
        }
        let Some(h) = holds.get(i) else { continue };
        let name = &h.plugin.info.name;
        let resp = ui.interact(at, Id::new(("rack-place", bus, i)), Sense::click());
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("Go to {name}")));
        if resp.clicked() {
            st.chosen = h.key;
            st.reveal = h.key;
        }
        let t = paint::touch(ui.ctx(), &resp);
        let (who, on) = (portrait(&h.plugin.info), st.chosen.is_some() && st.chosen == h.key);
        let k = if h.bypassed { 0.0 } else { 1.0 };
        b.glow(at, 4.0, 8.0, who.accent, k * 0.25 + 0.4 * t.hover + if on { 0.5 } else { 0.0 });
        pictures.push((at, who, k, t.hover, on));
        resp.on_hover_text(name);
    }
    b.paint(ui.painter());
    for (at, who, k, near, on) in pictures {
        let lean = Lean::toward(at, pointer, near);
        let light = Light { power: 0.25 + 0.75 * k + 0.2 * near, fade: 1.0, foot: 0.0, zoom: 1.0, whole: false };
        picture::paint(ui.painter(), at, 4.0, &lean, &who, light);
        let rim = if on { Color32::WHITE } else { paint::alpha(who.accent, 0.35 + 0.65 * near) };
        picture::rim(ui.painter(), at.shrink(0.5), 4.0, &lean, Stroke::new(1.2, rim));
    }
    let latency = views.state.bus_chains.iter().find(|c| c.bus == bus).map_or(0, |c| c.latency);
    let end = r.left() + step * MAX_CHAIN as f32 + 10.0;
    if latency > 0 && room - step * MAX_CHAIN as f32 > 92.0 {
        let ms = f64::from(latency) * 1_000.0 / views.state.status.sample_rate.max(1.0);
        let at = Pos2::new(end, r.top() + 3.0 + h / 2.0);
        let text = format!("{ms:.1} MS LATE");
        paint::etched_text(ui.painter(), at, Align2::LEFT_CENTER, &text, s, s.ground_ink, 10.0, true, 0.10, 0.75);
    }
}

/// The place under or between units where an effect can go. `open`: how far
/// it is parted for something held, 0..1; true when it was pressed.
fn seam(ui: &mut Ui, w: f32, what: &str, c: &mut Scene, id: Id, parted: bool) -> bool {
    let near_id = id.with("near");
    let was = ui.data(|d| d.get_temp::<bool>(near_id)).unwrap_or(false);
    let want = match (parted, was) {
        (true, _) => GAP_OPEN,
        (_, true) => GAP_NEAR,
        _ => GAP,
    };
    let h = c.motion.spring(id, want, SETTLE).max(0.0);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, what));
    let near = (resp.hovered() || resp.has_focus()) && !parted;
    ui.data_mut(|d| d.insert_temp(near_id, near));
    let s = c.s;
    if parted {
        let held = Carried::get(ui.ctx());
        let accent = held.as_ref().map_or(s.accent, |h| h.who.accent);
        let k = ((h - GAP) / (GAP_OPEN - GAP)).clamp(0.0, 1.0);
        let slot = r.shrink2(Vec2::new(faces::EAR + 4.0, 6.0));
        if slot.height() > 8.0 {
            berth(ui, slot, accent, k, s);
            if let Some(h) = held.filter(|_| k > 0.6) {
                let f = paint::font(ui.ctx(), "label-bold", 13.0);
                let ink = paint::alpha(faces::on_ground(accent, s), k);
                ui.painter().text(slot.center(), Align2::CENTER_CENTER, &h.name, f, ink);
            }
        }
        return false;
    }
    let k = ((h - GAP) / (GAP_NEAR - GAP)).clamp(0.0, 1.0);
    if k > 0.02 {
        let y = r.center().y;
        let accent = s.accent;
        let bar = Rect::from_center_size(Pos2::new(r.center().x, y), Vec2::new((w - 2.0 * faces::EAR - 40.0) * k, 3.0));
        let mut b = Batch::new();
        b.lamp(bar, 1.5, 1.0, 1.0, Material::plastic(accent), accent, 0.45 * k, 1.0).glow(
            bar,
            2.0,
            11.0,
            accent,
            0.35 * k,
        );
        b.paint(ui.painter());
        if !lit::on(ui.ctx()) {
            ui.painter().rect_filled(bar, CornerRadius::same(2), paint::alpha(accent, k));
        }
        lit::light(ui.ctx(), bar.center(), 60.0, accent, 0.25 * k, w * 0.35);
        card::plus(ui.painter(), bar.center(), 11.0 * k, accent, k);
    }
    resp.clicked()
}

/// A lit slot waiting for a unit.
fn berth(ui: &Ui, r: Rect, accent: Color32, k: f32, s: &GearSkin) {
    let p = ui.painter();
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        let floor = Material::plastic(paint::mix(skins::shift(s.p3, -0.5), accent, 0.10 * k));
        b.glow(r, 8.0, 14.0, accent, 0.30 * k);
        b.glowing_recess(r, 8.0, 5.0, floor, accent, 0.05 * k);
        b.pane(r, 8.0, paint::mix(accent, Color32::BLACK, 0.7), 0.12, accent, 0.9 * k, 0.0);
        b.paint(p);
        lit::light(ui.ctx(), r.center(), 60.0, accent, 0.25 * k, r.width() * 0.5);
    }
    let ink = paint::alpha(faces::on_ground(accent, s), 0.35 + 0.6 * k);
    let c = r.shrink(3.0);
    let corners = [c.left_top(), c.right_top(), c.right_bottom(), c.left_bottom(), c.left_top()];
    p.extend(egui::Shape::dashed_line(&corners, Stroke::new(1.0, ink), 6.0, 5.0));
}

/// The free place under the last unit; true when it was pressed.
fn free_place(ui: &mut Ui, w: f32, s: &GearSkin, wanted: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 58.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Add an effect"));
    let r = r.shrink2(Vec2::new(faces::EAR + 4.0, 5.0));
    let t = paint::touch(ui.ctx(), &resp);
    let k = t.hover.max(ui.ctx().animate_bool_with_time(resp.id.with("wanted"), wanted, 0.15));
    berth(ui, r, s.accent, k, s);
    let f = paint::font(ui.ctx(), "label-bold", 13.0);
    let text = "Add an effect";
    let g = ui.painter().layout_no_wrap(text.into(), f, s.text(s.ground_ink, 0.72 + 0.28 * k));
    let x = r.center().x - g.size().x / 2.0 + 14.0;
    card::plus(ui.painter(), Pos2::new(x - 18.0, r.center().y), 10.0 + 1.5 * k, s.accent, 0.65 + 0.35 * k);
    let at = Pos2::new(x, r.center().y - g.size().y / 2.0);
    ui.painter().galley(at, g, s.ground_ink);
    resp.clicked()
}

/// The selected bus's rack: its units one under the other between two rails.
fn rack_column(ui: &mut Ui, r: Rect, c: &mut Scene, slot: &SlotState, st: &mut RackState) {
    let (s, views) = (c.s, c.v);
    let bay = Rect::from_min_max(r.min + Vec2::new(MARGIN, 8.0), r.max - Vec2::new(MARGIN, 10.0));
    let mut ui = ui.new_child(UiBuilder::new().id_salt(("rack-bay", slot.id)).max_rect(bay));
    let holds = units(views.state, slot.id);
    let w = (bay.width() - 2.0 * 6.0).min(UNIT_MAX);
    let left = bay.center().x - w / 2.0;
    let mut cabinet = Rect::from_min_max(Pos2::new(left - 6.0, bay.top()), Pos2::new(left + w + 6.0, bay.bottom()));
    let controls = views.macros.then(|| wires::shown(&views.state.bus_controls, slot.id, views.wires_pending));
    let wires = controls.as_ref().map(|controls| Wires {
        controls,
        bindings: &views.state.control_bindings,
        learning: views.state.control_learning.as_ref(),
        modulated: views.modulated,
        midi: !views.state.midi_inputs.is_empty(),
    });
    let plate = st.plate.open.unwrap_or(bay.height() >= PLATE_FROM);
    if views.chains {
        let strip = Rect::from_min_size(cabinet.min, Vec2::new(cabinet.width(), CHAIN_H - 4.0));
        chain_strip(&mut ui, strip, c, slot.id, &holds, plate, st);
        cabinet.min.y += CHAIN_H;
    }
    let mut plate = wires.filter(|_| plate);
    if let Some(wires) = &plate {
        let h = macro_plate::height(w, wires, &st.plate);
        if cabinet.height() - h - 8.0 >= UNITS_MIN {
            let r = Rect::from_min_size(Pos2::new(left, cabinet.top()), Vec2::new(w, h));
            bus_plate(&mut ui, r, wires, &holds, st, s, c.motion, &mut c.out);
            cabinet.min.y += h + 8.0;
            plate = None;
        }
    }
    cabinet_box(ui.painter(), cabinet, s);
    let dragged = dragging(&ui);
    let own = DragAndDrop::payload::<Grip>(ui.ctx()).filter(|g| g.0 == slot.id);
    // A unit moved within its rack always fits.
    let full = views.chains && holds.len() >= MAX_CHAIN && own.is_none();
    let mut plates: Vec<Rect> = Vec::with_capacity(holds.len());
    let mut powers = Vec::with_capacity(holds.len());
    let pointer = ui.ctx().pointer_interact_pos();
    let level = levels(views.meters, slot);
    let loading = views.loading == Some(slot.id);
    let inside = cabinet.shrink2(Vec2::new(6.0, 6.0));
    let mut list = ui.new_child(UiBuilder::new().max_rect(inside));
    list.set_clip_rect(cabinet.shrink(1.0).intersect(ui.clip_rect()));
    let parted = st.parted.take().filter(|_| dragged);
    let mut open = None;
    let gap = |i: usize| Id::new(("rack-gap", slot.id, i));
    ScrollArea::vertical()
        .id_salt(("rack-units", slot.id))
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(&mut list, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // Something held near an edge brings on what is beyond it.
            if let Some(at) = pointer.filter(|at| dragged && cabinet.contains(*at)) {
                let near = |d: f32| (1.0 - d / 48.0).clamp(0.0, 1.0);
                let pull = near(at.y - cabinet.top()) - near(cabinet.bottom() - at.y);
                if pull != 0.0 {
                    ui.scroll_with_delta(Vec2::new(0.0, pull * 14.0));
                    ui.ctx().request_repaint();
                }
            }
            if let Some(wires) = &plate {
                let size = Vec2::new(w, macro_plate::height(w, wires, &st.plate));
                let (r, _) = ui.allocate_exact_size(size, Sense::hover());
                bus_plate(ui, r, wires, &holds, st, s, c.motion, &mut c.out);
                ui.add_space(6.0);
            }
            for (i, h) in holds.iter().enumerate() {
                let u = h.plugin;
                if !views.chains || full && !dragged {
                    ui.add_space(if i == 0 { 2.0 } else { GAP });
                } else if seam(ui, w, &format!("Insert an effect above {}", u.info.name), c, gap(i), parted == Some(i))
                {
                    open = Some(Goal::Add(Some(i)));
                }
                let effect = builtin_of(&u.info);
                let pending = |param: u32| match h.key {
                    Some(key) => views.fx_pending.get(&(u.bus, key, param)).copied(),
                    None => views.pending.get(&(u.bus, param)).copied(),
                };
                let kind = preset_type(&u.info);
                let place = h.key.map(|_| Place {
                    at: i,
                    of: holds.len(),
                    bypassed: h.bypassed,
                    presets: st.effect_presets.iter().filter(|p| p.effect == kind).collect(),
                });
                let unit = Unit {
                    key: (u.bus, h.key.unwrap_or(0)),
                    name: &u.info.name,
                    vendor: &u.info.vendor,
                    path: &u.info.path,
                    id: &u.info.id,
                    effect,
                    params: with_pending(u, effect, pending),
                    status: &u.status,
                    latency: u.latency,
                    has_editor: u.has_editor,
                    editor_open: u.editor_open,
                    place,
                    wires: wires.filter(|_| h.key.is_some()),
                };
                let mut bench = Bench { skin: s, motion: c.motion, sample_rate: views.state.status.sample_rate as f32 };
                let memory = st.memories.entry(unit.key).or_default();
                memory.chosen = h.key.is_some() && st.chosen == h.key;
                let top = ui.cursor().top();
                let level = unit_levels(views, u.bus, &holds, i, level);
                let done = faces::show(ui, w, &unit, level, memory, &mut bench);
                for change in done {
                    match (change, h.key) {
                        (Change::Select, key) => st.chosen = key,
                        (Change::Replace, Some(key)) => {
                            open = Some(Goal::Replace { key, name: u.info.name.clone() });
                        }
                        (change, key) => {
                            c.out.extend(edit(u, key, i, change).map(RackAction::Edit));
                        }
                    }
                }
                let r = Rect::from_min_max(Pos2::new(left, top), Pos2::new(left + w, ui.min_rect().bottom()));
                if h.key.is_some() && st.reveal == h.key {
                    ui.scroll_to_rect(r.expand(GAP), None);
                    st.reveal = None;
                }
                plates.push(r);
                let accent = unit.accent();
                powers.push((accent, level, !h.bypassed));
            }
            if loading {
                ui.add_space(GAP);
                blank(ui, w, 86.0, "Loading\u{2026}", "", s, false);
            } else if holds.is_empty() {
                let what =
                    "Double-click a card in the gallery, or drag it here. Until then audio passes straight through.";
                if blank(ui, w, 170.0, "This rack is empty", what, s, dragged) {
                    open = Some(Goal::Add(None));
                }
            } else if views.chains && holds.len() < MAX_CHAIN {
                let h = c.motion.spring(gap(holds.len()), if parted == Some(holds.len()) { 6.0 } else { 3.0 }, SETTLE);
                ui.add_space(h);
                if free_place(ui, w, s, parted == Some(holds.len())) {
                    // Shown over the window: there every effect has its card.
                    open = Some(Goal::Add(None));
                }
            }
            ui.add_space(6.0);
        });
    pipes(&ui, cabinet, &plates, &powers, c.motion);
    if let Some(goal) = open {
        st.gallery.open(goal, c.motion.now(), false);
    }
    // The whole cabinet takes a drop, between the units it is let go at. On an
    // older engine it takes the place of what is there.
    let over = ui.interact(cabinet, Id::new(("rack-drop", slot.id)), Sense::hover());
    let lands = pointer.map(|at| landing(&plates, at.y));
    if dragged && over.contains_pointer() {
        let accent = Carried::get(ui.ctx()).map_or(s.accent, |h| h.who.accent);
        let lit = faces::on_ground(accent, s);
        ui.painter().rect_stroke(cabinet, CornerRadius::same(8), Stroke::new(2.0, lit), StrokeKind::Inside);
        let stays = own.as_ref().is_some_and(|g| {
            let at = holds.iter().position(|h| h.key == Some(g.1));
            at.zip(lands).is_some_and(|(at, to)| moved(at, to).is_none())
        });
        st.parted = lands.filter(|_| views.chains && !full && !stays && !plates.is_empty());
        let why = match (views.chains, full) {
            (true, true) => Some("This rack is full"),
            (false, _) if !holds.is_empty() => Some("Drop to replace what is loaded"),
            _ => None,
        };
        if let Some(why) = why {
            say(&ui, cabinet, why, s);
        }
    }
    if let Some((why, at)) = st.note {
        if c.motion.since(at, 2.4) < 1.0 {
            say(&ui, cabinet, why, s);
        } else {
            st.note = None;
        }
    }
    let to = lands.unwrap_or(holds.len());
    if let Some(pick) = released::<Pick>(&over).filter(|_| !full) {
        let at = pointer.unwrap_or(cabinet.center());
        let held = Carried::get(ui.ctx());
        let got = Got {
            pick: (*pick).clone(),
            key: held.as_ref().map(|h| h.key.clone()).unwrap_or_default(),
            who: held.map_or(Portrait::plain("plugin", s.accent), |h| h.who),
            from: Rect::from_min_size(at, Vec2::new(132.0, 92.0)),
            stay: false,
        };
        put(st, c, Some(slot), got, &Goal::Add(Some(to)));
    }
    if let Some(g) = released::<Grip>(&over) {
        let at = holds.iter().position(|h| g.0 == slot.id && h.key == Some(g.1));
        if let Some(position) = at.and_then(|at| moved(at, to)) {
            let bus = BusRef::IdFx(g.0, g.1);
            c.fx(Command::MoveEffect { bus, position: position as u32 });
        }
    }
}

/// A few words at the foot of the cabinet.
fn say(ui: &Ui, cabinet: Rect, why: &str, s: &GearSkin) {
    let at = Pos2::new(cabinet.center().x, cabinet.bottom() - 26.0);
    let note = Rect::from_center_size(at, Vec2::new(250.0, 30.0));
    paint::floating(ui.painter(), note, s, 8);
    let f = paint::font(ui.ctx(), "label-bold", 12.5);
    ui.painter().text(note.center(), Align2::CENTER_CENTER, why, f, s.ink);
}

/// The signal as light in two tubes, down the ears of every unit and across to
/// the next, each stretch in the colour of the unit and as bright as what
/// comes out of it. The light moves only while there is a signal.
fn pipes(ui: &Ui, cabinet: Rect, plates: &[Rect], units: &[(Color32, Levels, bool)], motion: &mut Motion) {
    if !lit::on(ui.ctx()) || plates.is_empty() {
        return;
    }
    let p = ui.painter().with_clip_rect(cabinet.shrink(2.0).intersect(ui.clip_rect()));
    let mut b = Batch::new();
    let mut moving = false;
    for (i, (r, (accent, level, on))) in plates.iter().zip(units).enumerate() {
        let k = paint::meter_frac(level.output.max(level.input));
        let heard = level.output.max(level.input) > faces::glass::PRESENT_DB;
        moving |= heard;
        let to = plates.get(i + 1).map_or(r.bottom() + 4.0, |n| n.top());
        // Bypassed, the signal goes by without the unit's colour.
        let hue = if *on { *accent } else { Color32::from_gray(0x8a) };
        for x in [r.left() + faces::EAR + 0.5, r.right() - faces::EAR - 0.5] {
            let n = 1 + ((to - r.top()) / 40.0) as usize;
            let course: Vec<_> =
                (0..=n).map(|j| (Pos2::new(x, r.top() + (to - r.top()) * j as f32 / n as f32), Vec2::RIGHT)).collect();
            let phase = if motion.reduce { 0.0 } else { (motion.now() * 90.0) as f32 % 3_600.0 - r.top() };
            b.cable(
                &course,
                &Cable {
                    color: paint::mix(hue, Color32::BLACK, 0.72),
                    width: 4.0,
                    glow: hue,
                    level: if heard {
                        0.35 + 0.65 * k
                    } else if *on {
                        0.10
                    } else {
                        0.0
                    },
                    phase,
                    wave: 72.0,
                    selected: 0.0,
                    opacity: 1.0,
                    lift: 0.0,
                },
            );
        }
    }
    b.paint(&p);
    if moving && !motion.reduce {
        motion.follow_signal();
    }
}

/// The macros and modulators of the bus.
#[allow(clippy::too_many_arguments)]
fn bus_plate<'a>(
    ui: &mut Ui,
    r: Rect,
    wires: &Wires,
    holds: &[Held<'a>],
    st: &mut RackState,
    s: &GearSkin,
    motion: &mut Motion,
    actions: &mut Vec<RackAction>,
) {
    let part = |h: Held<'a>| Some(Part { key: h.key?, name: &h.plugin.info.name, params: &h.plugin.params });
    let parts: Vec<Part> = holds.iter().copied().filter_map(part).collect();
    let done = macro_plate::show(ui, r, wires, &parts, &mut st.plate, s, motion);
    actions.extend(done.into_iter().map(|c| RackAction::Edit(Edit::Fx(c))));
}

/// What a change on a unit's faceplate asks of the engine: on unit `u` with
/// key `key`, the one at `at` in its chain.
fn edit(u: &LoadedPlugin, key: Option<u32>, at: usize, change: Change) -> Option<Edit> {
    let bus = u.bus;
    if let Some(key) = key {
        let fx = BusRef::IdFx(bus, key);
        return Some(Edit::Fx(match change {
            Change::Set { param, value } => return Some(Edit::SetFxParam { bus, key, param, value }),
            Change::ShowEditor => Command::ShowEditor { bus: fx },
            Change::HideEditor => Command::HideEditor { bus: fx },
            Change::Unload => Command::UnloadPlugin { bus: fx },
            Change::Bypass(bypass) => Command::SetEffectBypass { bus: fx, bypass },
            Change::Move(to) => Command::MoveEffect { bus: fx, position: to as u32 },
            Change::Wire(c) => c,
            // The screen's own affair.
            Change::Select | Change::Replace => return None,
            Change::Duplicate => return Some(copy(Grip(bus, key), bus, at + 1)),
            Change::Preset(PresetAct::Load(name)) => Command::LoadEffectPreset { bus: fx, name },
            Change::Preset(PresetAct::Save(name)) => Command::SaveEffectPreset { bus: fx, name },
            Change::Preset(PresetAct::Delete(name)) => {
                Command::DeleteEffectPreset { effect: preset_type(&u.info).to_string(), name }
            }
        }));
    }
    Some(match change {
        Change::Set { param, value } => Edit::SetParam { bus, param, value },
        Change::ShowEditor => Edit::ShowEditor { bus },
        Change::HideEditor => Edit::HideEditor { bus },
        Change::Unload => Edit::UnloadPlugin { bus },
        // Only a unit in a chain is offered these.
        Change::Bypass(_) | Change::Move(_) | Change::Duplicate | Change::Preset(_) | Change::Wire(_) => return None,
        Change::Select | Change::Replace => return None,
    })
}

/// The cabinet: a dark well with a drilled steel rail down each side.
fn cabinet_box(p: &egui::Painter, r: Rect, s: &GearSkin) {
    if !lit::on(p.ctx()) {
        paint::recess(p, r, s, 8);
        rails(p, r, s);
        return;
    }
    let mut b = Batch::new();
    let floor = if s.light() { skins::shift(s.p3, -0.25) } else { skins::shift(s.p3, -0.45) };
    b.recess(r, 10.0, 7.0, Material { rough: 0.55, ..Material::plastic(floor) });
    let metal = Material { rough: 0.42, ..Material::brushed(paint::mix(s.p2, Color32::from_gray(0x90), 0.12)) };
    for x in [r.left() + 6.0, r.right() - 6.0 - faces::EAR] {
        let rail = Rect::from_min_max(Pos2::new(x, r.top() + 5.0), Pos2::new(x + faces::EAR, r.bottom() - 5.0));
        b.slab(rail, 2.0, 1.5, 1.5, metal);
        let mut y = rail.top() + 14.0;
        while y < rail.bottom() - 10.0 {
            let hole = Rect::from_center_size(Pos2::new(rail.center().x, y), Vec2::splat(8.0));
            b.recess(hole, 2.0, 3.0, Material::matte(Color32::from_rgb(6, 7, 9)));
            y += 22.0;
        }
    }
    b.paint(p);
}

/// The cabinet's two rails, with a square hole every rack step.
fn rails(p: &egui::Painter, cabinet: Rect, s: &GearSkin) {
    let metal = paint::mix(s.bed, if s.light() { Color32::WHITE } else { Color32::from_gray(0x80) }, 0.16);
    for x in [cabinet.left() + 6.0, cabinet.right() - 6.0 - faces::EAR] {
        let rail =
            Rect::from_min_max(Pos2::new(x, cabinet.top() + 1.0), Pos2::new(x + faces::EAR, cabinet.bottom() - 1.0));
        p.rect_filled(rail, CornerRadius::ZERO, metal);
        p.line_segment([rail.left_top(), rail.left_bottom()], Stroke::new(1.0, Color32::from_white_alpha(22)));
        p.line_segment([rail.right_top(), rail.right_bottom()], Stroke::new(1.0, Color32::from_black_alpha(90)));
        let mut y = rail.top() + 16.0;
        while y < rail.bottom() - 10.0 {
            let hole = Rect::from_center_size(Pos2::new(rail.center().x, y), Vec2::splat(7.0));
            p.rect_filled(hole, CornerRadius::same(1), Color32::from_black_alpha(if s.light() { 110 } else { 190 }));
            y += 22.0;
        }
    }
}

/// An empty bay: what to do with it. True when it was pressed.
fn blank(ui: &mut Ui, w: f32, h: f32, title: &str, about: &str, s: &GearSkin, wanted: bool) -> bool {
    let sense = if about.is_empty() { Sense::hover() } else { Sense::click() };
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, h), sense);
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, title));
    let r = r.shrink2(Vec2::new(faces::EAR + 4.0, 5.0));
    let near = paint::touch(ui.ctx(), &resp).hover;
    let k = near.max(ui.ctx().animate_bool_with_time(resp.id.with("wanted"), wanted, 0.15));
    berth(ui, r, s.accent, k, s);
    let p = ui.painter();
    let f = paint::font(ui.ctx(), "label-bold", 16.0);
    let up = if about.is_empty() { 0.0 } else { 6.0 };
    p.text(r.center() - Vec2::new(0.0, up), Align2::CENTER_CENTER, title, f, s.text(s.ground_ink, 0.95));
    if !about.is_empty() {
        card::plus(p, r.center() - Vec2::new(0.0, 42.0), 15.0 + 2.0 * k, s.accent, 0.7 + 0.3 * k);
        wrapped(ui, r.center() + Vec2::new(0.0, 28.0), r.width() - 30.0, about, s);
    }
    resp.clicked()
}

/// Centred text over as many lines as it needs, its middle at `at`.
fn wrapped(ui: &Ui, at: Pos2, width: f32, text: &str, s: &GearSkin) {
    let ink = s.text(s.ground_ink, 0.72);
    let mut job =
        egui::text::LayoutJob::simple(text.to_string(), paint::font(ui.ctx(), "label", 12.5), ink, width.min(440.0));
    job.halign = Align::Center;
    let g = ui.painter().layout_job(job);
    ui.painter().galley(at - Vec2::new(0.0, g.size().y / 2.0), g, ink);
}

/// No bus at all: what one is, and a way to make it.
fn no_bus(ui: &mut Ui, r: Rect, c: &mut Scene, st: &mut RackState) {
    let s = c.s;
    cabinet_box(ui.painter(), r, s);
    let mid = r.center();
    let side = (r.height() * 0.34).clamp(0.0, 150.0);
    if side > 70.0 {
        let art = Rect::from_center_size(mid - Vec2::new(0.0, 66.0 + side / 2.0), Vec2::new(side * 1.5, side));
        let who = Portrait::plain("bus", s.accent);
        let mut b = Batch::new();
        b.glow(art, 12.0, 30.0, s.accent, 0.25);
        b.paint(ui.painter());
        picture::paint(ui.painter(), art, 12.0, &Lean::flat(art), &who, Light::FULL);
        picture::rim(ui.painter(), art, 12.0, &Lean::flat(art), Stroke::new(1.2, paint::alpha(s.accent, 0.7)));
    }
    let f = paint::font(ui.ctx(), "label-bold", 18.0);
    ui.painter().text(mid - Vec2::new(0.0, 48.0), Align2::CENTER_CENTER, "No rack yet", f, s.text(s.ground_ink, 0.95));
    let what = "A bus holds effects. Route something into it on the matrix, and its output out to where you listen.";
    wrapped(ui, mid - Vec2::new(0.0, 12.0), r.width() - 2.0 * faces::EAR - 50.0, what, s);
    let row = Rect::from_center_size(mid + Vec2::new(0.0, 36.0), Vec2::new(160.0, 30.0));
    let mut ui = ui
        .new_child(UiBuilder::new().max_rect(row).layout(Layout::centered_and_justified(egui::Direction::LeftToRight)));
    let ready = c.v.editable && !st.waiting;
    let make = ui.add_enabled_ui(ready, |ui| paint::pill_labeled(ui, "Add an FX bus", "Add the first bus", s)).inner;
    if make.clicked() && ready {
        st.waiting = true;
        c.edit(Edit::AddBus { name: "FX 1".into(), channels: 2 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{ClockRole, EngineStatus, PluginStatus};
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    use super::stock::LocalLibrary;
    use crate::gear::skins::Finish;

    fn slot(id: u32, name: &str, bus: bool) -> SlotState {
        SlotState {
            input_names: Vec::new(),
            output_names: Vec::new(),
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
            id,
            name: name.into(),
            device: if bus { confluence_api::BUS_DEVICE } else { "asio" }.into(),
            role: ClockRole::Soft,
            online: true,
            first_input: id * 2,
            inputs: 2,
            first_output: id * 2,
            outputs: 2,
            color: None,
        }
    }

    fn state(buses: &[&str]) -> State {
        State {
            version: 0,
            status: EngineStatus {
                master: "internal".into(),
                sample_rate: 48_000.0,
                block: 256,
                blocks: 0,
                dsp_load: 0.0,
                xruns: 0,
            },
            slots: std::iter::once(slot(0, "Card", false))
                .chain(buses.iter().enumerate().map(|(i, n)| slot(i as u32 + 1, n, true)))
                .collect(),
            points: Vec::new(),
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
            setlist: Default::default(),
            midi_monitor: Vec::new(),
            rigs: Vec::new(),
            current_rig: None,
            scriptlets: Vec::new(),
            scriptlet_chain: Vec::new(),
            tail: Default::default(),
            soundboard: Default::default(),
            undo: None,
            redo: None,
            recall_safe: Default::default(),
            scene_routes: Default::default(),
            bus_chains: Vec::new(),
            bus_controls: Vec::new(),
            control_bindings: Vec::new(),
            control_learning: None,
            library: Default::default(),
            playing: Default::default(),
        }
    }

    fn loaded(bus: u32, name: &str) -> LoadedPlugin {
        let e = confluence_builtin::effect(name).unwrap();
        LoadedPlugin {
            bus,
            info: e.info(),
            status: PluginStatus::Running,
            params: e.params.iter().map(|s| s.state(s.default)).collect(),
            latency: 0,
            has_editor: false,
            editor_open: false,
        }
    }

    struct Bay {
        state: State,
        rack: RackState,
        lib: LocalLibrary,
        motion: Motion,
        pending: HashMap<(u32, u32), f64>,
        fx_pending: HashMap<(u32, u32, u32), f64>,
        chains: bool,
        macros: bool,
        done: Vec<RackAction>,
    }

    fn harness(state: State, size: Vec2) -> Harness<'static, Bay> {
        let bay = Bay {
            state,
            rack: RackState::default(),
            lib: LocalLibrary::default(),
            motion: Motion::default(),
            pending: HashMap::new(),
            fx_pending: HashMap::new(),
            chains: false,
            macros: false,
            done: vec![],
        };
        let mut ready = false;
        let mut h = Harness::builder().with_size(size).with_step_dt(1.0 / 60.0).build_ui_state(
            move |ui, b: &mut Bay| {
                if !std::mem::replace(&mut ready, true) {
                    crate::gear::install_fonts(ui.ctx());
                    ui.ctx().request_repaint();
                    return;
                }
                b.motion.begin_frame(ui.ctx());
                let views = Views {
                    state: &b.state,
                    meters: None,
                    pending: &b.pending,
                    fx_pending: &b.fx_pending,
                    wires_pending: &BTreeMap::new(),
                    macros: b.macros,
                    modulated: &[],
                    effect_levels: &[],
                    chains: b.chains,
                    taking: true,
                    loading: None,
                    palette: &[Color32::RED, Color32::GREEN],
                    builtins: true,
                    editable: true,
                };
                let mut whole = ui.new_child(UiBuilder::new().max_rect(ui.ctx().content_rect()));
                b.done.extend(show(
                    &mut whole,
                    &views,
                    &GearSkin::preset(Finish::Graphite),
                    &mut b.rack,
                    &mut b.lib,
                    &mut b.motion,
                ));
                b.motion.end_frame(ui.ctx());
            },
            bay,
        );
        h.run_steps(4);
        h
    }

    #[test]
    fn the_browser_and_the_rack_share_the_width_or_take_turns() {
        for w in (300..2_600).step_by(7).map(|w| w as f32) {
            match split(w) {
                Some((browser, rack)) => {
                    assert!((browser + rack - w).abs() < 0.01);
                    assert!(rack >= RACK_MIN && (SHELF_W.0..=SHELF_W.1).contains(&browser), "{w}");
                }
                None => assert!(w < SHELF_W.1 + RACK_MIN, "{w} has room for both"),
            }
        }
        assert!(split(720.0).is_some(), "the smallest window with the inspector shut shows both");
    }

    #[test]
    fn the_rack_falls_back_to_the_first_bus() {
        let s = state(&["A", "B"]);
        let all = buses(&s);
        assert_eq!(all.len(), 2, "a sound card is no rack");
        assert_eq!(
            (shown_bus(Some(2), &all), shown_bus(Some(9), &all), shown_bus(None, &all)),
            (Some(2), Some(1), Some(1))
        );
        assert_eq!(shown_bus(Some(1), &[]), None);
    }

    #[test]
    fn a_built_in_is_told_from_a_plugin_of_the_same_name() {
        let mut info = confluence_builtin::effect("tuner").unwrap().info();
        assert_eq!(builtin_of(&info).map(|e| e.name), Some("tuner"));
        info.path = "C:/plugins/tuner.clap".into();
        assert!(builtin_of(&info).is_none());
    }

    #[test]
    fn a_knob_stays_where_it_was_put_until_the_engine_answers() {
        let p = loaded(1, "compressor");
        let e = builtin_of(&p.info);
        assert!(matches!(with_pending(&p, e, |_| None), Cow::Borrowed(_)));
        let params = with_pending(&p, e, |id| (id == 0).then_some(-40.0));
        assert_eq!((params[0].value, params[0].text.as_str()), (-40.0, "-40.0 dB"));
        assert_eq!(params[1], p.params[1]);
    }

    #[test]
    fn a_double_click_loads_into_the_shown_bus() {
        let mut h = harness(state(&["A", "B"]), Vec2::new(1_100.0, 700.0));
        h.get_by_label("Bus B").click();
        h.run_steps(3);
        assert_eq!(h.state().rack.bus, Some(2));
        h.get_by(|n| n.placeholder() == Some("Search effects")).click();
        h.run_steps(2);
        h.get_by(|n| n.placeholder() == Some("Search effects")).type_text("tuner");
        h.run_steps(3);
        assert!(h.query_by_label("Load Compressor").is_none(), "the search hides the others");
        // Let the click on "Bus B" grow old, or the next would be the third.
        h.run_steps(40);
        h.get_by_label("Load Tuner").click();
        h.get_by_label("Load Tuner").click();
        h.run_steps(3);
        let load = RackAction::Edit(Edit::LoadBuiltin { bus: 2, name: "tuner".into() });
        assert_eq!(h.state().done, [RackAction::Select(2), load]);
        assert_eq!(h.state().lib.recent(), ["tuner"], "it is remembered");
    }

    #[test]
    fn an_effect_is_dragged_into_the_rack() {
        let mut h = harness(state(&["A"]), Vec2::new(1_100.0, 700.0));
        shelf(&mut h, "Dynamics");
        let from = h.get_by_label("Load Noise Gate").rect().center();
        let to = h.get_by_label("This rack is empty").rect().center();
        h.drag_at(from);
        h.run_steps(2);
        for i in 1..=6 {
            h.hover_at(from + (to - from) * (i as f32 / 6.0));
            h.run_steps(1);
        }
        assert!(h.state().done.is_empty(), "nothing loads before it is let go");
        h.drop_at(to);
        h.run_steps(3);
        assert_eq!(h.state().done, [RackAction::Edit(Edit::LoadBuiltin { bus: 1, name: "noise-gate".into() })]);
    }

    #[test]
    fn without_a_bus_the_screen_offers_to_make_one() {
        let mut h = harness(state(&[]), Vec2::new(1_100.0, 700.0));
        h.get_by_label("Add the first bus").click();
        h.run_steps(3);
        assert_eq!(h.state().done, [RackAction::Edit(Edit::AddBus { name: "FX 1".into(), channels: 2 })]);
        assert!(h.state().rack.waiting);
        h.state_mut().rack.bus_added(None);
        assert!(!h.state().rack.waiting, "a refusal lets one try again");
    }

    #[test]
    fn a_new_bus_gets_the_first_free_name() {
        let mut h = harness(state(&["FX 1", "FX 3"]), Vec2::new(1_100.0, 700.0));
        h.get_by_label("Add a bus").click();
        h.run_steps(3);
        h.get_by_label("Add insert bus").click();
        h.run_steps(3);
        assert_eq!(h.state().done, [RackAction::Edit(Edit::AddBus { name: "FX 2".into(), channels: 2 })]);
        h.state_mut().rack.bus_added(Some(2));
        h.run_steps(3);
        assert!(h.query_by_label("Add insert bus").is_none(), "the tray shuts");
        assert_eq!(h.state().rack.bus, Some(2));
    }

    #[test]
    fn a_narrow_window_has_the_gallery_over_the_rack() {
        let mut h = harness(state(&["A"]), Vec2::new(480.0, 420.0));
        assert!(h.query_by_label("This rack is empty").is_some() && h.query_by_label("Load Tuner").is_none());
        h.get_by_label("Browse effects").click();
        h.run_steps(20);
        assert!(h.query_by_label("Close the gallery").is_some());
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(h.query_by_label("Close the gallery").is_none() && h.query_by_label("This rack is empty").is_some());
    }

    #[test]
    fn a_units_controls_stay_inside_the_window_at_every_width() {
        for w in [720.0, 900.0, 1_280.0, 2_000.0] {
            let mut s = state(&["A"]);
            s.bus_plugins.push(loaded(1, "equalizer"));
            let h = harness(s, Vec2::new(w, 1_400.0));
            let browser = split(w).unwrap().0;
            let head = h.get_by_label("Parametric EQ faceplate").rect();
            assert!(head.left() > browser, "{w}: under the browser");
            for name in ["Unload Parametric EQ", "Low Cut", "Output"] {
                let r = h.get_by_label(name).rect();
                assert!(r.left() > browser && r.right() < w, "{w}: {name} at {r:?}");
            }
        }
    }

    fn chained(names: &[&str]) -> State {
        let mut s = state(&["A", "B"]);
        let effects = names.iter().enumerate().map(|(i, n)| confluence_api::ChainEffect {
            key: i as u32 * 10,
            bypassed: false,
            plugin: loaded(1, n),
        });
        s.bus_chains = vec![confluence_api::BusChain { bus: 1, latency: 480, effects: effects.collect() }];
        s.bus_plugins = vec![loaded(1, names[0])];
        s
    }

    fn chain_harness(names: &[&str], size: Vec2) -> Harness<'static, Bay> {
        let mut h = harness(chained(names), size);
        h.state_mut().chains = true;
        h.run_steps(3);
        h.state_mut().done.clear(); // the lists of presets were asked for
        h
    }

    fn fx(c: Command) -> RackAction {
        RackAction::Edit(Edit::Fx(c))
    }

    /// Shows the docked shelf of this name.
    fn shelf(h: &mut Harness<'static, Bay>, name: &str) {
        h.get_by_label(&format!("Show {name}")).click();
        h.run_steps(4);
    }

    fn insert(name: &str, position: u32) -> RackAction {
        let source = EffectSource::Builtin { name: name.into() };
        fx(Command::InsertEffect { bus: BusRef::Id(1), position, source, key: None })
    }

    /// Presses the keys one after the other and returns what they did.
    fn press(h: &mut Harness<'static, Bay>, keys: &[(egui::Modifiers, egui::Key)]) -> Vec<RackAction> {
        h.state_mut().done.clear();
        for (m, k) in keys {
            h.key_press_modifiers(*m, *k);
            h.run_steps(3);
        }
        std::mem::take(&mut h.state_mut().done)
    }

    fn drag_to(h: &mut Harness<'static, Bay>, from: Pos2, to: Pos2) {
        h.drag_at(from);
        h.run_steps(2);
        for i in 1..=6 {
            h.hover_at(from + (to - from) * (i as f32 / 6.0));
            h.run_steps(1);
        }
        h.drop_at(to);
        h.run_steps(3);
    }

    #[test]
    fn what_is_let_go_lands_between_the_units() {
        let r = |y: f32| Rect::from_min_size(Pos2::new(0.0, y), Vec2::new(10.0, 100.0));
        let plates = [r(0.0), r(100.0), r(200.0)];
        assert_eq!([-5.0, 60.0, 149.0, 151.0, 900.0].map(|y| landing(&plates, y)), [0, 1, 1, 2, 3]);
        assert_eq!([0, 1].map(|to| moved(0, to)), [None, None], "above or below itself is where it is");
        assert_eq!((moved(0, 2), moved(0, 3), moved(2, 0), moved(2, 2)), (Some(1), Some(2), Some(0), None));
    }

    #[test]
    fn a_chains_units_are_moved_bypassed_and_turned_by_their_key() {
        let mut h = chain_harness(&["tuner", "limiter"], Vec2::new(1_100.0, 1_000.0));
        let grab = |h: &Harness<'static, Bay>, n: &str| h.get_by_label(n).rect().left_center() + Vec2::new(60.0, 0.0);
        let (tuner, limiter) = (grab(&h, "Tuner faceplate"), grab(&h, "Limiter faceplate"));
        drag_to(&mut h, limiter, tuner);
        assert_eq!(h.state().done, [fx(Command::MoveEffect { bus: BusRef::IdFx(1, 10), position: 0 })]);
        h.state_mut().done.clear();
        h.get_by_label("Limiter on").click();
        h.run_steps(3);
        let bypass = Command::SetEffectBypass { bus: BusRef::IdFx(1, 10), bypass: true };
        assert_eq!(h.state().done, [fx(bypass)]);
        h.state_mut().done.clear();
        // Let go on another bus: it goes there.
        let bus = h.get_by_label("Bus B").rect().center();
        drag_to(&mut h, tuner, bus);
        let effect = BusRef::IdFx(1, 0);
        let there = Command::MoveEffectTo { effect, to: BusRef::Id(2), position: 0 };
        assert_eq!(h.state().done, [fx(there), RackAction::Select(2)]);
        h.state_mut().done.clear();
        // On the key that adds a bus: one of its own.
        let add = h.get_by_label("Add a bus").rect().center();
        drag_to(&mut h, tuner, add);
        let (routes, from, to) = (vec![], vec![], vec![]);
        let own = Command::ExtractEffect { effect, routes, from, to, name: "Tuner".into() };
        assert_eq!(h.state().done, [fx(own)]);
    }

    #[test]
    fn an_effect_is_dropped_between_two_and_a_full_rack_takes_none() {
        let mut h = chain_harness(&["tuner", "limiter"], Vec2::new(1_100.0, 1_000.0));
        shelf(&mut h, "Dynamics");
        let from = h.get_by_label("Load Noise Gate").rect().center();
        let above_limiter = h.get_by_label("Limiter faceplate").rect().center();
        drag_to(&mut h, from, above_limiter);
        let source = EffectSource::Builtin { name: "noise-gate".into() };
        let insert = Command::InsertEffect { bus: BusRef::Id(1), position: 1, source, key: None };
        assert_eq!(h.state().done, [fx(insert)]);
        let mut h = chain_harness(&["tuner"; MAX_CHAIN], Vec2::new(1_100.0, 1_000.0));
        let to = h.get_all_by_label("Tuner faceplate").next().unwrap().rect().center();
        drag_to(&mut h, from, to);
        assert!(h.state().done.is_empty(), "{:?}", h.state().done);
    }

    #[test]
    fn presets_are_loaded_saved_and_deleted_from_the_plate() {
        let mut h = chain_harness(&["tuner", "limiter"], Vec2::new(1_100.0, 1_000.0));
        let preset =
            |effect: &str, name: &str, factory| EffectPresetInfo { effect: effect.into(), name: name.into(), factory };
        h.state_mut().rack.effect_presets =
            vec![preset("limiter", "Loud", true), preset("limiter", "Mine", false), preset("tuner", "Low", true)];
        let bus = BusRef::IdFx(1, 10);
        let open = |h: &mut Harness<'static, Bay>| {
            h.get_by_label("Presets for Limiter").click();
            h.run_steps(4);
        };
        open(&mut h);
        assert!(h.query_by_label("Low").is_none(), "another effect's");
        h.get_by_label("Loud").click();
        h.run_steps(4);
        open(&mut h);
        h.get_by_label("Delete preset Mine").click();
        h.run_steps(4);
        open(&mut h);
        h.get_by(|n| n.placeholder() == Some("Save as\u{2026}")).click();
        h.run_steps(2);
        h.get_by(|n| n.placeholder() == Some("Save as\u{2026}")).type_text("Hot");
        h.run_steps(3);
        h.get_by_label("Save preset").click();
        h.run_steps(4);
        let want = [
            Command::LoadEffectPreset { bus, name: "Loud".into() },
            Command::DeleteEffectPreset { effect: "limiter".into(), name: "Mine".into() },
            Command::SaveEffectPreset { bus, name: "Hot".into() },
        ];
        assert_eq!(h.state().done, want.map(fx));
    }

    #[test]
    fn a_knob_is_tied_to_a_new_modulator_from_its_menu_and_a_macro_is_turned() {
        let mut h = chain_harness(&["limiter"], Vec2::new(1_280.0, 1_000.0));
        h.state_mut().macros = true;
        h.run_steps(3);
        h.get_by_label("Ceiling").click_secondary();
        h.run_steps(4);
        h.get_by_label_contains("Modulate").click();
        h.run_steps(4);
        h.get_by_label("New LFO").click();
        h.run_steps(4);
        let bus = BusRef::Id(1);
        match h.state().done.as_slice() {
            [RackAction::Edit(Edit::Fx(Command::PutModulator { bus: b, index: 0, to: Some(m) }))] => {
                assert_eq!((*b, m.links[0].key, m.links[0].param), (bus, 0, 1));
            }
            other => panic!("{other:?}"),
        }
        h.state_mut().done.clear();
        h.get_by_label("Macro 3").focus();
        h.run_steps(2);
        h.key_press(egui::Key::ArrowUp);
        h.run_steps(2);
        assert_eq!(h.state().done, [fx(Command::SetMacro { bus, index: 2, value: 0.02 })]);
    }

    #[test]
    fn the_macros_stay_inside_the_window_and_out_of_the_way_of_a_small_one() {
        for (w, tall) in [(480.0, 420.0), (720.0, 420.0), (900.0, 700.0), (1_280.0, 860.0), (2_000.0, 1_200.0)] {
            let mut h = chain_harness(&["limiter"], Vec2::new(w, tall));
            h.state_mut().macros = true;
            h.run_steps(3);
            let shown = h.query_by_label("Macro 1").is_some();
            assert_eq!(shown, tall > 600.0, "{w} x {tall}");
            if !shown {
                h.get_by_label("Macros and modulators").click();
                h.run_steps(4);
            }
            for i in 1..=8 {
                let r = h.get_by_label(&format!("Macro {i}")).rect();
                assert!(r.left() > 0.0 && r.right() < w, "{w}: macro {i} at {r:?}");
            }
        }
    }

    #[test]
    fn a_macro_is_named_and_its_links_are_edited_in_its_menu() {
        let mut s = chained(&["limiter"]);
        let mut c = confluence_api::BusControls::new(1);
        let link = confluence_api::MacroLink { key: 0, param: 1, from: 0.0, to: 1.0 };
        c.macros[0].links = vec![link];
        s.bus_controls = vec![c];
        let mut h = harness(s, Vec2::new(1_280.0, 900.0));
        (h.state_mut().chains, h.state_mut().macros) = (true, true);
        h.run_steps(3);
        h.state_mut().done.clear();
        h.get_by_label("Macro 1").click_secondary();
        h.run_steps(4);
        h.get_by(|n| n.placeholder() == Some("Macro 1")).focus();
        h.run_steps(2);
        h.get_by(|n| n.placeholder() == Some("Macro 1")).type_text("Air");
        h.run_steps(2);
        // A press beside the menu keeps the name.
        let beside = h.get_by_label("Limiter faceplate").rect().center();
        h.drag_at(beside);
        h.run_steps(1);
        h.drop_at(beside);
        h.run_steps(4);
        let edit = |name: Option<&str>, links| {
            let name = name.map(str::to_string);
            fx(Command::EditMacro { bus: BusRef::Id(1), index: 0, name, links })
        };
        assert_eq!(h.state().done.first(), Some(&edit(Some("Air"), vec![link])));
        h.run_steps(40);
        h.state_mut().done.clear();
        h.get_by_label("Macro 1").click_secondary();
        h.run_steps(4);
        h.get_by_label("Unlink Limiter \u{b7} Ceiling").click();
        h.run_steps(4);
        assert_eq!(h.state().done, [edit(None, vec![])]);
    }

    #[test]
    fn each_unit_of_a_chain_shows_its_own_levels() {
        let s = chained(&["tuner", "limiter"]);
        let effect_levels = [(0, 128), (10, 64)].map(|(key, peak)| EffectLevel { bus: 1, key, peak });
        let views = Views {
            state: &s,
            meters: None,
            pending: &HashMap::new(),
            fx_pending: &HashMap::new(),
            wires_pending: &BTreeMap::new(),
            macros: false,
            modulated: &[],
            effect_levels: &effect_levels,
            chains: true,
            taking: true,
            loading: None,
            palette: &[],
            builtins: true,
            editable: true,
        };
        let whole = Levels { input: -3.0, output: -4.0 };
        let holds = units(&s, 1);
        assert_eq!(unit_levels(&views, 1, &holds, 0, whole), Levels { input: -3.0, output: -48.0 });
        assert_eq!(unit_levels(&views, 1, &holds, 1, whole), Levels { input: -48.0, output: -72.0 });
        assert_eq!(unit_levels(&views, 1, &holds[..1], 0, whole), whole, "a lone effect puts out what the bus does");
    }

    #[test]
    fn a_chains_plates_keep_their_pills_inside_at_every_width() {
        for w in [480.0, 720.0, 900.0, 1_280.0] {
            let h = chain_harness(&["limiter", "tuner"], Vec2::new(w, 1_200.0));
            for name in ["Limiter on", "Presets for Limiter", "More for Limiter", "Rack presets", "Clear the rack"] {
                let r = h.get_by_label(name).rect();
                assert!(r.left() > 0.0 && r.right() < w, "{w}: {name} at {r:?}");
            }
        }
    }

    use egui::{Key, Modifiers};
    const NONE: Modifiers = Modifiers::NONE;

    #[test]
    fn the_arrows_choose_a_unit_and_the_keys_act_on_it() {
        let mut h = chain_harness(&["tuner", "limiter", "chorus"], Vec2::new(1_100.0, 1_000.0));
        assert_eq!(press(&mut h, &[(NONE, Key::Delete)]), [], "nothing is chosen");
        press(&mut h, &[(NONE, Key::ArrowDown), (NONE, Key::ArrowDown)]);
        assert_eq!(h.state().rack.chosen, Some(10));
        let bus = BusRef::IdFx(1, 10);
        let bypass = fx(Command::SetEffectBypass { bus, bypass: true });
        assert_eq!(press(&mut h, &[(NONE, Key::B)]), std::slice::from_ref(&bypass));
        assert_eq!(press(&mut h, &[(NONE, Key::Num0)]), [bypass]);
        let moved = |position| fx(Command::MoveEffect { bus, position });
        assert_eq!(press(&mut h, &[(Modifiers::ALT, Key::ArrowUp)]), [moved(0)]);
        assert_eq!(press(&mut h, &[(Modifiers::ALT, Key::ArrowDown)]), [moved(2)]);
        let copy = |to, position| fx(Command::CopyEffect { from: bus, to: BusRef::Id(to), position });
        assert_eq!(press(&mut h, &[(Modifiers::COMMAND, Key::D)]), [copy(1, 2)]);
        press(&mut h, &[(NONE, Key::Enter)]);
        assert!(h.state().rack.memories[&(1, 10)].folded);
        assert_eq!(press(&mut h, &[(NONE, Key::Delete)]), [fx(Command::UnloadPlugin { bus })]);
        assert_eq!(h.state().rack.chosen, Some(20), "the next one is in hand");
        press(&mut h, &[(NONE, Key::Escape)]);
        assert_eq!(h.state().rack.chosen, None);
    }

    #[test]
    fn a_unit_is_copied_to_another_bus_with_the_keyboard() {
        let mut h = chain_harness(&["tuner", "limiter"], Vec2::new(1_100.0, 1_000.0));
        press(&mut h, &[(NONE, Key::ArrowDown)]);
        h.event(egui::Event::Copy);
        h.run_steps(2);
        let right = press(&mut h, &[(Modifiers::COMMAND, Key::ArrowRight)]);
        assert_eq!(right, [RackAction::Select(2)]);
        h.event(egui::Event::Paste("Tuner".into()));
        h.run_steps(2);
        let copy = Command::CopyEffect { from: BusRef::IdFx(1, 0), to: BusRef::Id(2), position: 0 };
        assert_eq!(std::mem::take(&mut h.state_mut().done), [fx(copy)]);
        // Its unit is gone by then: the same effect afresh.
        h.state_mut().state.bus_chains[0].effects.remove(0);
        h.event(egui::Event::Paste("Tuner".into()));
        h.run_steps(2);
        let source = EffectSource::Builtin { name: "tuner".into() };
        let afresh = Command::InsertEffect { bus: BusRef::Id(2), position: 0, source, key: None };
        assert_eq!(h.state().done, [fx(afresh)]);
        assert_eq!(press(&mut h, &[(Modifiers::COMMAND, Key::ArrowLeft)]), [RackAction::Select(1)]);
    }

    #[test]
    fn a_text_field_keeps_its_keys() {
        let mut h = chain_harness(&["tuner", "limiter"], Vec2::new(1_100.0, 1_000.0));
        press(&mut h, &[(NONE, Key::ArrowDown)]);
        h.get_by(|n| n.placeholder() == Some("Search effects")).click();
        h.run_steps(3);
        let done = press(&mut h, &[(NONE, Key::Delete), (NONE, Key::B), (NONE, Key::Backspace), (NONE, Key::Slash)]);
        assert_eq!(done, []);
        assert!(h.state().rack.gallery.wall.is_none());
    }

    #[test]
    fn the_gallery_is_searched_and_enter_adds_what_was_found() {
        let mut h = chain_harness(&["tuner", "limiter"], Vec2::new(1_200.0, 800.0));
        press(&mut h, &[(NONE, Key::Slash)]);
        assert!(h.state().rack.gallery.wall.is_some());
        h.event(egui::Event::Text("chorus".into()));
        h.run_steps(4);
        assert!(h.query_by_label("Jump to A").is_none());
        // It goes at the end, and the gallery shuts.
        assert_eq!(press(&mut h, &[(NONE, Key::Enter)]), [insert("chorus", 2)]);
        assert!(h.state().rack.gallery.wall.is_none());
        assert_eq!(h.state().lib.recent(), ["chorus"]);
        // Tab opens it too; with Shift it stays open for the next one.
        press(&mut h, &[(NONE, Key::Tab)]);
        let first = press(&mut h, &[(Modifiers::SHIFT, Key::Enter)]);
        let wall = h.state().rack.gallery.wall.as_ref();
        assert!(first.len() == 1 && wall.is_some(), "{first:?}");
        // The arrows choose, a digit adds one of the first nine.
        press(&mut h, &[(NONE, Key::ArrowRight)]);
        assert_eq!(h.state().rack.gallery.wall.as_ref().map(|w| w.at), Some(1));
        press(&mut h, &[(NONE, Key::F)]);
        assert_eq!(h.state().lib.favourites.len(), 1);
        let third = press(&mut h, &[(NONE, Key::Num3)]);
        assert!(third.len() == 1 && h.state().rack.gallery.wall.is_none(), "{third:?}");
    }

    #[test]
    fn an_effect_is_put_between_two_units() {
        let mut h = chain_harness(&["tuner", "limiter"], Vec2::new(1_100.0, 1_000.0));
        h.get_by_label("Insert an effect above Limiter").click();
        h.run_steps(20);
        assert_eq!(h.state().rack.gallery.wall.as_ref().map(|w| w.goal.clone()), Some(Goal::Add(Some(1))));
        press(&mut h, &[(NONE, Key::Slash)]);
        h.event(egui::Event::Text("noise gate".into()));
        h.run_steps(4);
        // Those that follow go under it.
        assert_eq!(press(&mut h, &[(Modifiers::SHIFT, Key::Enter)]), [insert("noise-gate", 1)]);
        assert_eq!(press(&mut h, &[(NONE, Key::Enter)]), [insert("noise-gate", 2)]);
    }

    #[test]
    fn a_replaced_effect_goes_once_the_new_one_is_there() {
        let mut h = chain_harness(&["tuner", "limiter"], Vec2::new(1_100.0, 1_000.0));
        press(&mut h, &[(NONE, Key::ArrowDown), (NONE, Key::R), (NONE, Key::Slash)]);
        h.event(egui::Event::Text("chorus".into()));
        h.run_steps(4);
        assert_eq!(press(&mut h, &[(NONE, Key::Enter)]), [insert("chorus", 0)]);
        h.run_steps(10);
        assert_eq!(h.state().done, [], "the old one plays until then");
        let new = confluence_api::ChainEffect { key: 77, bypassed: false, plugin: loaded(1, "chorus") };
        h.state_mut().state.bus_chains[0].effects.insert(0, new);
        h.run_steps(5);
        assert_eq!(h.state().done, [fx(Command::UnloadPlugin { bus: BusRef::IdFx(1, 0) })]);
        // In a full rack there is no room for both.
        let mut h = chain_harness(&["tuner"; MAX_CHAIN], Vec2::new(1_100.0, 1_000.0));
        press(&mut h, &[(NONE, Key::ArrowDown), (NONE, Key::R), (NONE, Key::Slash)]);
        h.event(egui::Event::Text("chorus".into()));
        h.run_steps(4);
        let gone = fx(Command::UnloadPlugin { bus: BusRef::IdFx(1, 0) });
        assert_eq!(press(&mut h, &[(NONE, Key::Enter)]), [gone, insert("chorus", 0)]);
    }

    #[test]
    fn a_full_rack_says_so_and_keeps_the_gallery_open() {
        let mut h = chain_harness(&["tuner"; MAX_CHAIN], Vec2::new(1_100.0, 1_000.0));
        assert_eq!(press(&mut h, &[(NONE, Key::Tab), (NONE, Key::Enter)]), []);
        assert!(h.state().rack.gallery.wall.is_some());
        assert_eq!(h.state().lib.recent(), [""; 0]);
    }

    #[test]
    fn folded_units_are_a_strip_each_and_eight_fit() {
        let mut h = chain_harness(&["tuner"; MAX_CHAIN], Vec2::new(1_100.0, 760.0));
        h.get_by_label("Fold every unit").click();
        h.run_steps(90);
        let all: Vec<Rect> = h.get_all_by_label("Tuner faceplate").map(|n| n.rect()).collect();
        assert_eq!(all.len(), MAX_CHAIN, "each is drawn");
        assert!(all.iter().all(|r| r.bottom() < 760.0), "{all:?}");
        assert_eq!(h.query_all_by_label("Tuner on").count(), MAX_CHAIN, "with its switch");
        h.get_by_label("Unfold every unit").click();
        h.run_steps(90);
        assert!(h.get_by_label("Fold every unit").rect().width() > 0.0);
    }

    #[test]
    fn a_question_mark_shows_the_keys() {
        let mut h = chain_harness(&["tuner"], Vec2::new(1_100.0, 760.0));
        press(&mut h, &[(Modifiers::SHIFT, Key::Questionmark)]);
        assert!(h.query_by_label("Keys on the Rack screen").is_some());
        press(&mut h, &[(NONE, Key::Escape)]);
        assert!(h.query_by_label("Keys on the Rack screen").is_none());
    }

    #[test]
    fn a_silent_rack_left_alone_comes_to_rest() {
        let mut h = chain_harness(&["tuner", "chorus", "limiter"], Vec2::new(1_200.0, 900.0));
        h.run_steps(240);
        assert!(!h.state().motion.active(), "something still moves");
        press(&mut h, &[(NONE, Key::Tab)]);
        h.run_steps(240);
        assert!(!h.state().motion.active(), "the gallery still moves");
    }
}
