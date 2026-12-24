//! The Rack screen: every insert bus is a rack of effects. The buses stand
//! along the top, a browser of effects on the left, and the selected bus's
//! units in the middle, each with its own faceplate (see [`crate::faces`]).
//!
//! A bus runs its units from the top one down. An older engine's buses hold
//! one unit each, and [`units`] is the only place that knows it.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

use confluence_api::{
    BusRef, ChainPresetInfo, Command, EffectLevel, EffectPresetInfo, EffectSource, LoadedPlugin, ModulatedParam,
    PluginInfo, SlotState, State, MAX_CHAIN,
};
use confluence_builtin::EffectInfo;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, DragAndDrop, Id, Layout, Pos2, Rect, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType,
};

use crate::commands::Edit;
use crate::faces::plan::Category;
use crate::faces::{self, Bench, Change, Grip, Levels, Memory, Place, Unit, CARRIED};
use crate::flow::peak_db;
use crate::gear::motion::Motion;
use crate::gear::skins::{self, GearSkin, GREEN, RED};
use crate::gear::{desk, paint};
use crate::macro_plate::{self, Part, PlateState};
use crate::plugins::matches_filter;
use crate::presets_menu::{self, PresetAct};
use crate::wires::{self, WireKey, Wires};

/// The strip of buses along the top.
const BUSES_H: f32 = 58.0;
/// How wide the browser is, and the least room the rack keeps beside it.
/// With less than both the two take turns.
const BROWSER_W: (f32, f32) = (196.0, 280.0);
const RACK_MIN: f32 = 400.0;
/// The widest a unit is drawn; a wider rack stands in the middle.
const UNIT_MAX: f32 = 1_060.0;
const MARGIN: f32 = 14.0;
/// The strip over a chain: how full it is, its presets.
const CHAIN_H: f32 = 30.0;
/// The least height of a rack that shows its macros without being asked, and
/// what the plate leaves for the units before it scrolls along with them.
const PLATE_FROM: f32 = 520.0;
const UNITS_MIN: f32 = 240.0;
/// A row in the browser.
const ROW_H: f32 = 42.0;

/// What the user did on the Rack screen.
#[derive(Clone, Debug, PartialEq)]
pub enum RackAction {
    Edit(Edit),
    /// Select a bus (the inspector and the matrix follow).
    Select(u32),
}

/// Something the browser can put into a rack.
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
        let source = match self {
            Pick::Builtin(name) => EffectSource::Builtin { name: (*name).to_string() },
            Pick::Plugin { path, id } => EffectSource::Plugin { path: path.clone(), plugin_id: id.clone() },
        };
        Edit::Fx(Command::InsertEffect { bus: BusRef::Id(bus), position: position as u32, source, key: None })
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

/// Which shelf of the browser is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shelf {
    #[default]
    All,
    Built(Category),
    Plugins,
}

/// What the screen keeps from frame to frame.
#[derive(Default)]
pub struct RackState {
    /// The bus whose rack is shown (the first one when it is gone).
    pub bus: Option<u32>,
    pub filter: String,
    pub shelf: Shelf,
    /// Too narrow for both: the browser is shown instead of the rack.
    browsing: bool,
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
    /// Put the cursor into the browser's search.
    seek: bool,
    /// The bus's macros and modulators.
    pub plate: PlateState,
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
fn levels(meters: Option<&confluence_api::MeterFrame>, slot: &SlotState) -> Levels {
    let peak = |input: bool, first: u32, n: u32| {
        (first..first + n).filter_map(|c| peak_db(meters, input, c)).fold(Levels::SILENT.input, f32::max)
    };
    Levels { input: peak(false, slot.first_output, slot.outputs), output: peak(true, slot.first_input, slot.inputs) }
}

/// The parameters with the edits still on their way on top, so that a knob
/// stays where it was put.
fn with_pending<'a>(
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

/// How the screen divides `width`: the browser's share and the rack's.
/// `None` when there is no room for both.
pub fn split(width: f32) -> Option<(f32, f32)> {
    let browser = (width * 0.25).clamp(BROWSER_W.0, BROWSER_W.1);
    (width - browser >= RACK_MIN).then_some((browser, width - browser))
}

/// A line of the browser.
struct Entry<'a> {
    pick: Pick,
    name: &'a str,
    /// What it does, or who makes it.
    about: &'a str,
    accent: Color32,
}

/// The shelves that have something on them for `filter`: a title, and what
/// stands under it.
fn shelves<'a>(state: &'a State, builtins: bool, shelf: Shelf, filter: &str) -> Vec<(&'static str, Vec<Entry<'a>>)> {
    let mut out = Vec::new();
    for c in Category::ALL.into_iter().filter(|c| builtins && matches!(shelf, Shelf::All) || shelf == Shelf::Built(*c))
    {
        let found = confluence_builtin::effects()
            .iter()
            .filter_map(|e| Some((e, faces::plan::plan(e.name)?)))
            .filter(|(e, p)| {
                p.category == c
                    && (matches_filter(e.display, e.description, filter) || matches_filter(c.title(), "", filter))
            })
            .map(|(e, p)| Entry {
                pick: Pick::Builtin(e.name),
                name: e.display,
                about: e.description,
                accent: p.accent,
            })
            .collect::<Vec<_>>();
        if !found.is_empty() {
            out.push((c.title(), found));
        }
    }
    if matches!(shelf, Shelf::All | Shelf::Plugins) {
        let found = crate::plugins::matching(&state.plugins, filter)
            .into_iter()
            .map(|p| Entry {
                pick: Pick::Plugin { path: p.path.clone(), id: p.id.clone() },
                name: &p.name,
                about: &p.vendor,
                accent: Color32::from_gray(0x9a),
            })
            .collect::<Vec<_>>();
        if !found.is_empty() {
            out.push(("Installed plugins", found));
        }
    }
    out
}

/// Draws the screen over all of `ui`.
pub fn show(ui: &mut Ui, views: &Views, s: &GearSkin, st: &mut RackState, motion: &mut Motion) -> Vec<RackAction> {
    let mut actions = Vec::new();
    let area = ui.max_rect();
    let buses = buses(views.state);
    let bus = shown_bus(st.bus, &buses);
    st.memories.retain(|(id, _), _| buses.iter().any(|b| b.id == *id));
    if views.chains && views.editable && !st.presets_known {
        st.presets_known = true;
        actions.push(RackAction::Edit(Edit::Fx(Command::ListEffectPresets { effect: None })));
        actions.push(RackAction::Edit(Edit::Fx(Command::ListChainPresets)));
    }
    let both = split(area.width());

    let top = Rect::from_min_size(area.min, Vec2::new(area.width(), BUSES_H));
    bus_strip(ui, top, views, &buses, bus, both.is_none(), s, st, motion, &mut actions);
    let below = Rect::from_min_max(top.left_bottom(), area.max);
    let (browser, rack) = match both {
        Some((w, _)) => {
            let edge = below.left() + w;
            paint::seam(ui.painter(), below.left_top(), below.right_top(), s);
            let (l, r) = (
                Rect::from_min_max(below.min, Pos2::new(edge, below.bottom())),
                Rect::from_min_max(Pos2::new(edge, below.top()), below.max),
            );
            (Some(l), Some(r))
        }
        None if st.browsing => (Some(below), None),
        None => (None, Some(below)),
    };
    if let Some(r) = browser {
        let slot = buses.iter().find(|b| Some(b.id) == bus).copied();
        browse(ui, r, views, slot, s, st, &mut actions);
    }
    if let Some(r) = rack {
        rack_column(ui, r, views, &buses, bus, s, st, motion, &mut actions);
    }
    carried(ui, s);
    if !views.editable {
        // Without an engine there is nobody to send an edit to.
        actions.retain(|a| matches!(a, RackAction::Select(_)));
    }
    if let Some(RackAction::Select(id)) = actions.iter().rev().find(|a| matches!(a, RackAction::Select(_))) {
        st.bus = Some(*id);
    }
    actions
}

/// The buses along the top: a lamp each for its signal, and "+ Bus".
#[allow(clippy::too_many_arguments)]
fn bus_strip(
    ui: &mut Ui,
    r: Rect,
    views: &Views,
    buses: &[&SlotState],
    bus: Option<u32>,
    narrow: bool,
    s: &GearSkin,
    st: &mut RackState,
    motion: &mut Motion,
    actions: &mut Vec<RackAction>,
) {
    let row = Rect::from_min_max(r.min + Vec2::new(MARGIN, 10.0), r.max - Vec2::new(MARGIN, 10.0));
    let mut ui = ui.new_child(UiBuilder::new().max_rect(row).layout(Layout::left_to_right(Align::Center)));
    ui.spacing_mut().item_spacing.x = 8.0;
    if narrow && !buses.is_empty() {
        let (label, what) = if st.browsing { ("Rack", "Back to the rack") } else { ("Effects", "Browse effects") };
        if paint::pill_labeled(&mut ui, label, what, s).clicked() {
            st.browsing = !st.browsing;
        }
    }
    if st.adding {
        bus_tray(&mut ui, s, st, actions);
        return;
    }
    // "+ Bus" keeps its place at the right; the buses scroll beside it.
    let (add_w, row_w) = (74.0, ui.available_width());
    ScrollArea::horizontal()
        .id_salt("rack-buses")
        .max_width(row_w - add_w)
        .auto_shrink([true, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(&mut ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for slot in buses {
                    let holds = units(views.state, slot.id);
                    let on = Some(slot.id) == bus;
                    let key = bus_key(ui, slot, &holds, on, levels(views.meters, slot), views.palette, s, motion);
                    if key.clicked() {
                        actions.push(RackAction::Select(slot.id));
                        st.browsing = false;
                    }
                    let end = holds.len();
                    if let Some(pick) = released::<Pick>(&key) {
                        actions.push(RackAction::Edit(pick.add(slot.id, end, views.chains)));
                        actions.push(RackAction::Select(slot.id));
                    }
                    // A unit let go on another bus is copied there.
                    if let Some(g) = released::<Grip>(&key).filter(|g| g.0 != slot.id) {
                        actions.push(RackAction::Edit(copy(*g, slot.id, end)));
                        actions.push(RackAction::Select(slot.id));
                    }
                }
            });
        });
    let add = ui.add_enabled_ui(views.editable, |ui| paint::pill_labeled(ui, "+ Bus", "Add a bus", s)).inner;
    if add.clicked() && views.editable {
        open_tray(st, buses);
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

/// One bus in the strip.
#[allow(clippy::too_many_arguments)]
fn bus_key(
    ui: &mut Ui,
    slot: &SlotState,
    holds: &[Held],
    on: bool,
    level: Levels,
    palette: &[Color32],
    s: &GearSkin,
    motion: &mut Motion,
) -> egui::Response {
    let name = slot.label.as_deref().unwrap_or(&slot.name);
    let about = match holds {
        [] => "Empty".to_string(),
        [one] => one.plugin.info.name.clone(),
        many => format!("{} effects", many.len()),
    };
    let title = paint::font(ui.ctx(), "label-bold", 13.0);
    let small = paint::font(ui.ctx(), "label", 10.5);
    let width = |text: &str, f: &egui::FontId| ui.painter().layout_no_wrap(text.to_string(), f.clone(), s.ink).size().x;
    let w = (width(name, &title).max(width(&about, &small)) + 40.0).clamp(96.0, 190.0);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 38.0), Sense::click());
    let what = format!("Bus {name}");
    resp.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, on, &what));
    // The key stands proud; the selected one is pressed in and lit.
    let p = ui.painter();
    let round = CornerRadius::same(7);
    let offered = resp.dnd_hover_payload::<Pick>().is_some() || resp.dnd_hover_payload::<Grip>().is_some();
    let hover = if resp.hovered() || offered { 0.10 } else { 0.0 };
    paint::rounded_shade(p, r, 7.0, |q, _, _| {
        let k = ((q.y - r.top()) / r.height()).clamp(0.0, 1.0);
        let (a, b) = if on { (s.p3, s.p2) } else { (s.p1, s.p3) };
        paint::mix(paint::mix(a, b, k), Color32::WHITE, hover)
    });
    let edge =
        if on { faces::on_ground(s.accent, s) } else { Color32::from_black_alpha(if s.light() { 60 } else { 130 }) };
    p.rect_stroke(r, round, Stroke::new(if on { 1.6 } else { 1.0 }, edge), StrokeKind::Inside);
    let heard = level.input > faces::glass::PRESENT_DB || level.output > faces::glass::PRESENT_DB;
    let glow = motion.phosphor(Id::new(("rack-bus-lamp", slot.id)), if heard { 1.0 } else { 0.0 }, 0.25);
    let fault = holds.iter().any(|u| u.plugin.status != confluence_api::PluginStatus::Running);
    let lamp = Pos2::new(r.left() + 15.0, r.center().y);
    let (colour, glow) = if fault { (RED, 1.0) } else { (GREEN, glow) };
    paint::led_glow(p, lamp, s, colour, glow);
    let x = r.left() + 29.0;
    let room = r.right() - x - 8.0;
    paint::truncated(p, Pos2::new(x, r.top() + 12.5), Align2::LEFT_CENTER, name, title, s.ink, room);
    paint::truncated(p, Pos2::new(x, r.top() + 27.0), Align2::LEFT_CENTER, &about, small, s.text(s.ink, 0.62), room);
    // Its colour, the same one it has on every other screen.
    let own = slot
        .color
        .map(|[a, b, c]| Color32::from_rgb(a, b, c))
        .unwrap_or_else(|| skins::palette_color(palette, slot.id));
    let mark = Rect::from_min_size(r.min + Vec2::new(1.5, 9.0), Vec2::new(3.0, r.height() - 18.0));
    p.rect_filled(mark, CornerRadius::same(1), own);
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

/// The browser: search, shelves, and a row for every effect.
fn browse(
    ui: &mut Ui,
    r: Rect,
    views: &Views,
    target: Option<&SlotState>,
    s: &GearSkin,
    st: &mut RackState,
    actions: &mut Vec<RackAction>,
) {
    let inner = Rect::from_min_max(r.min + Vec2::new(MARGIN, 12.0), r.max - Vec2::new(6.0, 0.0));
    let mut ui =
        ui.new_child(UiBuilder::new().id_salt("rack-browser").max_rect(inner).layout(Layout::top_down(Align::Min)));
    ui.spacing_mut().item_spacing = Vec2::new(5.0, 6.0);
    let w = inner.width() - 8.0;
    let search = desk::field(&mut ui, &mut st.filter, "Search effects", w);
    if std::mem::take(&mut st.seek) {
        search.request_focus();
    }
    ui.allocate_ui(Vec2::new(w, 0.0), |ui| {
        paint::compact_pills(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                let mut all = vec![(Shelf::All, "All")];
                if views.builtins {
                    all.extend(Category::ALL.map(|c| (Shelf::Built(c), c.title())));
                }
                all.push((Shelf::Plugins, "Plugins"));
                for (shelf, name) in all {
                    if paint::pill_lit(ui, name, &format!("Show {name}"), st.shelf == shelf, s).clicked() {
                        st.shelf = shelf;
                    }
                }
            });
        });
    });
    if st.shelf == Shelf::Plugins
        && paint::pill_labeled(&mut ui, "Plugin library\u{2026}", "Plugin library", s).clicked()
    {
        crate::library::ask_open(ui.ctx());
    }
    ui.add_space(2.0);
    let found = shelves(views.state, views.builtins, st.shelf, &st.filter);
    ScrollArea::vertical().id_salt("rack-browser-list").auto_shrink([false, false]).show(&mut ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.set_width(w);
        if found.is_empty() {
            let text = match (st.shelf, st.filter.trim().is_empty()) {
                (Shelf::Plugins, true) => "No CLAP or VST3 plugins were found on this machine.",
                _ => "Nothing here by that name.",
            };
            ui.add_space(10.0);
            ui.label(egui::RichText::new(text).color(s.text(s.ground_ink, 0.7)));
        }
        for (title, entries) in found {
            let (head, _) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::hover());
            paint::etched_text(
                ui.painter(),
                head.left_center() + Vec2::new(0.0, 3.0),
                Align2::LEFT_CENTER,
                &title.to_uppercase(),
                s,
                s.ground_ink,
                10.0,
                true,
                0.12,
                0.6,
            );
            for e in &entries {
                if row(ui, e, w, target, s) {
                    if let Some(bus) = target {
                        let held = units(views.state, bus.id).len();
                        actions.push(RackAction::Edit(e.pick.add(bus.id, held, views.chains)));
                        st.browsing = false;
                    }
                }
            }
        }
        ui.add_space(12.0);
    });
}

/// One effect in the browser; true when it was asked to load.
fn row(ui: &mut Ui, e: &Entry, w: f32, target: Option<&SlotState>, s: &GearSkin) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, ROW_H), Sense::click_and_drag());
    let what = format!("Load {}", e.name);
    let enabled = ui.is_enabled() && target.is_some();
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &what));
    if resp.drag_started() || resp.dragged() {
        resp.dnd_set_drag_payload(e.pick.clone());
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        ui.ctx().data_mut(|d| d.insert_temp(Id::new(CARRIED), (e.name.to_string(), e.accent)));
    }
    if !ui.is_rect_visible(r) {
        return false;
    }
    let hot = resp.hovered() || resp.dragged() || resp.has_focus();
    let p = ui.painter();
    if hot {
        p.rect_filled(r, CornerRadius::same(6), paint::alpha(s.ground_ink, 0.10));
    }
    let mark = Rect::from_min_size(r.min + Vec2::new(5.0, 9.0), Vec2::new(4.0, r.height() - 18.0));
    p.rect_filled(mark, CornerRadius::same(2), faces::on_ground(e.accent, s));
    let x = r.left() + 17.0;
    let room = r.right() - x - 6.0;
    let name = paint::font(ui.ctx(), "label-bold", 13.0);
    let about = paint::font(ui.ctx(), "label", 11.0);
    paint::truncated(p, Pos2::new(x, r.top() + 14.0), Align2::LEFT_CENTER, e.name, name, s.ground_ink, room);
    paint::truncated(
        p,
        Pos2::new(x, r.top() + 29.0),
        Align2::LEFT_CENTER,
        e.about,
        about,
        s.text(s.ground_ink, 0.66),
        room,
    );
    // A press that no pointer made: Enter or Space, or a screen reader.
    let pressed = resp.clicked() && !resp.clicked_by(egui::PointerButton::Primary);
    let hint = match target {
        Some(b) => format!(
            "{}\n\nDouble-click to add it to {}, or drag it onto a rack.",
            e.about,
            b.label.as_deref().unwrap_or(&b.name)
        ),
        None => format!("{}\n\nAdd a bus first: effects are loaded into one.", e.about),
    };
    let resp = resp.on_hover_text(hint);
    resp.double_clicked() || pressed
}

/// The effect or unit being dragged, under the pointer.
fn carried(ui: &Ui, s: &GearSkin) {
    if !dragging(ui) {
        return;
    }
    let held = ui.ctx().data(|d| d.get_temp::<(String, Color32)>(Id::new(CARRIED)));
    let (Some((name, accent)), Some(at)) = (held, ui.ctx().pointer_interact_pos()) else { return };
    let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::new("rack-carried-layer")));
    let f = paint::font(ui.ctx(), "label-bold", 13.0);
    let w = p.layout_no_wrap(name.clone(), f.clone(), s.ink).size().x + 34.0;
    let r = Rect::from_min_size(at + Vec2::new(12.0, 6.0), Vec2::new(w, 30.0));
    paint::floating(&p, r, s, 7);
    p.rect_filled(
        Rect::from_min_size(r.min + Vec2::new(8.0, 8.0), Vec2::new(4.0, 14.0)),
        CornerRadius::same(2),
        accent,
    );
    p.text(Pos2::new(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, name, f, s.ink);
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

/// The strip over the units: how full the chain is, how much it delays, and
/// its presets.
#[allow(clippy::too_many_arguments)]
fn chain_strip(
    ui: &mut Ui,
    r: Rect,
    views: &Views,
    bus: u32,
    held: usize,
    plate: bool,
    s: &GearSkin,
    st: &mut RackState,
    actions: &mut Vec<RackAction>,
) {
    let latency = views.state.bus_chains.iter().find(|c| c.bus == bus).map_or(0, |c| c.latency);
    let mut text = format!("{held} OF {MAX_CHAIN}");
    if latency > 0 && r.width() >= 480.0 {
        let ms = f64::from(latency) * 1_000.0 / views.state.status.sample_rate.max(1.0);
        text += &format!("  \u{b7}  {ms:.1} MS LATENCY");
    }
    let at = r.left_center() + Vec2::new(4.0, -2.0);
    paint::etched_text(ui.painter(), at, Align2::LEFT_CENTER, &text, s, s.ground_ink, 10.0, true, 0.12, 0.7);
    let mut ui = ui.new_child(UiBuilder::new().max_rect(r).layout(Layout::right_to_left(Align::Center)));
    ui.spacing_mut().item_spacing.x = 6.0;
    paint::compact_pills(&mut ui, |ui| {
        let clear = ui.add_enabled_ui(held > 0, |ui| paint::pill_labeled(ui, "Clear", "Clear the rack", s)).inner;
        if clear.clicked() && held > 0 {
            actions.push(RackAction::Edit(Edit::Fx(Command::ClearChain { bus: BusRef::Id(bus) })));
        }
        let pill = paint::pill_labeled(ui, "Rack presets", "Rack presets", s);
        let items: Vec<_> = st
            .chain_presets
            .iter()
            .map(|p| presets_menu::Item { name: &p.name, factory: p.factory, about: p.effects.join(" \u{2192} ") })
            .collect();
        let act = presets_menu::show(&pill, &items, held > 0, &mut st.naming);
        let bus = BusRef::Id(bus);
        actions.extend(act.map(|a| {
            RackAction::Edit(Edit::Fx(match a {
                PresetAct::Load(name) => Command::LoadChainPreset { bus, name },
                PresetAct::Save(name) => Command::SaveChainPreset { bus, name },
                PresetAct::Delete(name) => Command::DeleteChainPreset { name },
            }))
        }));
        if views.macros && paint::pill_latched(ui, "Macros", "Macros and modulators", plate, s).clicked() {
            st.plate.open = Some(!plate);
        }
    });
}

/// The free place under the last unit; true when it was pressed.
fn free_place(ui: &mut Ui, w: f32, s: &GearSkin, wanted: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 46.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Add an effect"));
    let r = r.shrink2(Vec2::new(faces::EAR + 14.0, 6.0));
    let lit = wanted || resp.hovered() || resp.has_focus();
    let ink = if lit { faces::on_ground(s.accent, s) } else { s.text(s.ground_ink, 0.30) };
    let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    ui.painter().extend(egui::Shape::dashed_line(&corners, Stroke::new(1.0, ink), 6.0, 5.0));
    let f = paint::font(ui.ctx(), "label-bold", 12.0);
    let text = s.text(s.ground_ink, if lit { 0.95 } else { 0.6 });
    ui.painter().text(r.center(), Align2::CENTER_CENTER, "+ Effect", f, text);
    resp.clicked()
}

/// The selected bus's rack: its units one under the other between two rails.
#[allow(clippy::too_many_arguments)]
fn rack_column(
    ui: &mut Ui,
    r: Rect,
    views: &Views,
    buses: &[&SlotState],
    bus: Option<u32>,
    s: &GearSkin,
    st: &mut RackState,
    motion: &mut Motion,
    actions: &mut Vec<RackAction>,
) {
    let bay = r.shrink2(Vec2::new(MARGIN, 10.0));
    let Some(slot) = buses.iter().find(|b| Some(b.id) == bus) else {
        no_bus(ui, bay, views, s, st, actions);
        return;
    };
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
        chain_strip(&mut ui, strip, views, slot.id, holds.len(), plate, s, st, actions);
        cabinet.min.y += CHAIN_H;
    }
    let mut plate = wires.filter(|_| plate);
    if let Some(wires) = &plate {
        let h = macro_plate::height(w, wires, &st.plate);
        if cabinet.height() - h - 8.0 >= UNITS_MIN {
            let r = Rect::from_min_size(Pos2::new(left, cabinet.top()), Vec2::new(w, h));
            bus_plate(&mut ui, r, wires, &holds, st, s, motion, actions);
            cabinet.min.y += h + 8.0;
            plate = None;
        }
    }
    paint::recess(ui.painter(), cabinet, s, 8);
    rails(ui.painter(), cabinet, s);
    let dragged = dragging(&ui);
    let own = DragAndDrop::payload::<Grip>(ui.ctx()).filter(|g| g.0 == slot.id);
    // A unit moved within its rack always fits.
    let full = views.chains && holds.len() >= MAX_CHAIN && own.is_none();
    let mut plates = Vec::with_capacity(holds.len());
    let pointer = ui.ctx().pointer_interact_pos();
    let level = levels(views.meters, slot);
    let loading = views.loading == Some(slot.id);
    let inside = cabinet.shrink2(Vec2::new(6.0, 6.0));
    let mut list = ui.new_child(UiBuilder::new().max_rect(inside));
    list.set_clip_rect(cabinet.shrink(1.0).intersect(ui.clip_rect()));
    ScrollArea::vertical()
        .id_salt("rack-units")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(&mut list, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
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
                bus_plate(ui, r, wires, &holds, st, s, motion, actions);
            }
            for (i, h) in holds.iter().enumerate() {
                let u = h.plugin;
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
                    effect,
                    params: with_pending(u, effect, pending),
                    status: &u.status,
                    latency: u.latency,
                    has_editor: u.has_editor,
                    editor_open: u.editor_open,
                    place,
                    wires: wires.filter(|_| h.key.is_some()),
                };
                let mut bench = Bench { skin: s, motion, sample_rate: views.state.status.sample_rate as f32 };
                let memory = st.memories.entry(unit.key).or_default();
                let top = ui.cursor().top();
                let level = unit_levels(views, u.bus, &holds, i, level);
                for change in faces::show(ui, w, &unit, level, memory, &mut bench) {
                    actions.extend(edit(u, h.key, i, change).map(RackAction::Edit));
                }
                let bottom = ui.min_rect().bottom();
                plates.push(Rect::from_min_max(Pos2::new(left, top), Pos2::new(left + w, bottom)));
            }
            if loading {
                blank(ui, w, 86.0, "Loading\u{2026}", "", s, false);
            } else if holds.is_empty() {
                let what =
                    "Double-click an effect in the browser, or drag it here. Until then audio passes straight through.";
                blank(ui, w, 150.0, "This rack is empty", what, s, dragged);
            } else if views.chains && holds.len() < MAX_CHAIN && free_place(ui, w, s, dragged && own.is_none()) {
                // Shown beside the rack, or in its place when it is narrow.
                st.browsing = true;
                st.seek = true;
            }
        });
    // The whole cabinet takes a drop, between the units it is let go at. On an
    // older engine it takes the place of what is there.
    let over = ui.interact(cabinet, Id::new(("rack-drop", slot.id)), Sense::hover());
    if dragged && over.contains_pointer() {
        let lit = faces::on_ground(s.accent, s);
        ui.painter().rect_stroke(cabinet, CornerRadius::same(8), Stroke::new(2.0, lit), StrokeKind::Inside);
        let lands = pointer.map(|at| landing(&plates, at.y));
        let stays = own.as_ref().is_some_and(|g| {
            let at = holds.iter().position(|h| h.key == Some(g.1));
            at.zip(lands).is_some_and(|(at, to)| moved(at, to).is_none())
        });
        if let Some(i) = lands.filter(|_| views.chains && !full && !stays && !plates.is_empty()) {
            let y = plates.get(i).map_or_else(|| plates[i - 1].bottom() + 3.0, |r| r.top() - 3.0);
            let p = ui.painter().with_clip_rect(cabinet.shrink(2.0));
            let line = [Pos2::new(left + 4.0, y), Pos2::new(left + w - 4.0, y)];
            p.line_segment(line, Stroke::new(7.0, paint::alpha(lit, 0.28)));
            p.line_segment(line, Stroke::new(2.5, lit));
        }
        let why = match (views.chains, full) {
            (true, true) => Some("This rack is full"),
            (false, _) if !holds.is_empty() => Some("Drop to replace what is loaded"),
            _ => None,
        };
        if let Some(why) = why {
            let note =
                Rect::from_center_size(Pos2::new(cabinet.center().x, cabinet.bottom() - 24.0), Vec2::new(250.0, 28.0));
            paint::floating(ui.painter(), note, s, 8);
            let f = paint::font(ui.ctx(), "label-bold", 12.0);
            ui.painter().text(note.center(), Align2::CENTER_CENTER, why, f, s.ink);
        }
    }
    let to = pointer.map_or(holds.len(), |at| landing(&plates, at.y));
    if let Some(pick) = released::<Pick>(&over).filter(|_| !full) {
        actions.push(RackAction::Edit(if views.chains { pick.insert(slot.id, to) } else { pick.load(slot.id) }));
    }
    if let Some(g) = released::<Grip>(&over) {
        let at = holds.iter().position(|h| g.0 == slot.id && h.key == Some(g.1));
        if let Some(position) = at.and_then(|at| moved(at, to)) {
            let bus = BusRef::IdFx(g.0, g.1);
            actions.push(RackAction::Edit(Edit::Fx(Command::MoveEffect { bus, position: position as u32 })));
        }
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
    })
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

/// An empty bay: what to do with it.
fn blank(ui: &mut Ui, w: f32, h: f32, title: &str, about: &str, s: &GearSkin, wanted: bool) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, title));
    let r = r.shrink2(Vec2::new(faces::EAR + 14.0, 12.0));
    let p = ui.painter();
    let ink = if wanted { faces::on_ground(s.accent, s) } else { s.text(s.ground_ink, 0.45) };
    let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    p.extend(egui::Shape::dashed_line(&corners, Stroke::new(1.2, ink), 6.0, 5.0));
    let f = paint::font(ui.ctx(), "label-bold", 15.0);
    let up = if about.is_empty() { 0.0 } else { 18.0 };
    p.text(r.center() - Vec2::new(0.0, up), Align2::CENTER_CENTER, title, f, s.text(s.ground_ink, 0.95));
    if !about.is_empty() {
        wrapped(ui, r.center() + Vec2::new(0.0, 14.0), r.width() - 30.0, about, s);
    }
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
fn no_bus(ui: &mut Ui, r: Rect, views: &Views, s: &GearSkin, st: &mut RackState, actions: &mut Vec<RackAction>) {
    paint::recess(ui.painter(), r, s, 8);
    rails(ui.painter(), r, s);
    let c = r.center();
    let f = paint::font(ui.ctx(), "label-bold", 17.0);
    ui.painter().text(c - Vec2::new(0.0, 52.0), Align2::CENTER_CENTER, "No rack yet", f, s.text(s.ground_ink, 0.95));
    let what = "A bus holds effects. Route something into it on the matrix, and its output out to where you listen.";
    wrapped(ui, c - Vec2::new(0.0, 16.0), r.width() - 2.0 * faces::EAR - 50.0, what, s);
    let row = Rect::from_center_size(c + Vec2::new(0.0, 30.0), Vec2::new(150.0, 28.0));
    let mut ui = ui
        .new_child(UiBuilder::new().max_rect(row).layout(Layout::centered_and_justified(egui::Direction::LeftToRight)));
    let make = ui
        .add_enabled_ui(views.editable && !st.waiting, |ui| {
            paint::pill_labeled(ui, "Add an FX bus", "Add the first bus", s)
        })
        .inner;
    if make.clicked() && views.editable && !st.waiting {
        st.waiting = true;
        actions.push(RackAction::Edit(Edit::AddBus { name: "FX 1".into(), channels: 2 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{ClockRole, EngineStatus, PluginStatus};
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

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
                    assert!(rack >= RACK_MIN && (BROWSER_W.0..=BROWSER_W.1).contains(&browser), "{w}");
                }
                None => assert!(w < BROWSER_W.1 + RACK_MIN, "{w} has room for both"),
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
    fn every_built_in_effect_stands_on_one_shelf() {
        let s = state(&[]);
        let all: Vec<String> = shelves(&s, true, Shelf::All, "")
            .into_iter()
            .flat_map(|(_, e)| e.into_iter().map(|e| e.name.to_string()))
            .collect();
        assert_eq!(all.len(), confluence_builtin::effects().len());
        for e in confluence_builtin::effects() {
            assert_eq!(all.iter().filter(|n| *n == e.display).count(), 1, "{}", e.name);
        }
        let by_shelf: usize =
            Category::ALL.iter().flat_map(|c| shelves(&s, true, Shelf::Built(*c), "")).map(|(_, e)| e.len()).sum();
        assert_eq!(by_shelf, all.len());
        assert!(shelves(&s, false, Shelf::All, "").is_empty(), "an engine without them offers none");
        assert!(shelves(&s, true, Shelf::All, "no such thing").is_empty());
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
    }

    #[test]
    fn an_effect_is_dragged_into_the_rack() {
        let mut h = harness(state(&["A"]), Vec2::new(1_100.0, 700.0));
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
    fn a_narrow_window_turns_between_the_browser_and_the_rack() {
        let mut h = harness(state(&["A"]), Vec2::new(480.0, 420.0));
        assert!(h.query_by_label("This rack is empty").is_some() && h.query_by_label("Load Tuner").is_none());
        h.get_by_label("Browse effects").click();
        h.run_steps(3);
        assert!(h.query_by_label("This rack is empty").is_none());
        h.get_by_label("Back to the rack").click();
        h.run_steps(3);
        assert!(h.query_by_label("This rack is empty").is_some());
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
        // Let go on another bus: a copy.
        let bus = h.get_by_label("Bus B").rect().center();
        drag_to(&mut h, tuner, bus);
        let copy = Command::CopyEffect { from: BusRef::IdFx(1, 0), to: BusRef::Id(2), position: 0 };
        assert_eq!(h.state().done, [fx(copy), RackAction::Select(2)]);
    }

    #[test]
    fn an_effect_is_dropped_between_two_and_a_full_rack_takes_none() {
        let mut h = chain_harness(&["tuner", "limiter"], Vec2::new(1_100.0, 1_000.0));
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
}
