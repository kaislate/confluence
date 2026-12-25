//! The window: one `StoreView` per frame drives the rail, the matrix or the
//! Devices screen, the rack panel (inspector) and the scene rail; edits go
//! to the worker. One `Motion` owns every animation and asks for frames
//! only while something moves.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use confluence_api::{Capability, ClockRole, Command, PointState, SlotHealth, SlotState, State};
use confluence_client::{ConnState, StateStore, StoreView, Update};
use eframe::egui::{self, Align, Align2, Id, Key, Layout, Pos2, Rect, Vec2};

use crate::commands::{Edit, Outcome, Worker};
use crate::engine_launch::{EngineExit, Launcher};
use crate::gear::desk;
use crate::gear::icons::Icon;
use crate::gear::motion::{Curve, Motion};
use crate::gear::paint;
use crate::gear::skins::{Finish, GearSkin};
use crate::grid_view;
use crate::matrix::{
    key_edit, move_selection, selection_at, selection_cell, selection_valid, CellKey, GridLayout, Selection,
};
use crate::notify::Notes;
use crate::pending::Pending;
use crate::shell;
use crate::skin::Look;
use crate::wires::WireKey;
use crate::zone::Zone;

/// eframe storage key for the inspector's open state.
pub const INSPECTOR_KEY: &str = "inspector_open";
/// Live but silent for this long: "Not responding".
const QUIET: Duration = Duration::from_secs(2);
/// Reconnecting for this long: offer Start engine too.
const OFFER_START_AFTER: Duration = Duration::from_secs(3);
/// A press that moves further than this before release is a drag, not a
/// click (spec §4.1; egui's default is 6 px).
const CLICK_DIST: f32 = 3.0;
/// How high the matrix has to be for its view bar to stand over it.
const VIEW_BAR_FROM: f32 = 240.0;
/// The xrun count flashes for this long after it rises.
const XRUN_FLASH: Duration = Duration::from_secs(1);
/// After a restart is asked for, the engine's controls say so for this long
/// instead of offering to start a second engine.
const RESTART_WAIT: Duration = Duration::from_secs(15);
/// How often the lamp for what is wrong looks again.
const AILING_EVERY: Duration = Duration::from_millis(500);
/// Ctrl and one of these opens the tab in that place.
const TAB_KEYS: [Key; 9] =
    [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];

pub struct AppConfig {
    pub pipe: String,
    pub engine_exe: PathBuf,
    pub engine_args: Vec<String>,
    /// A skin folder (`--skin`); `None` for the built-in skin.
    pub skin: Option<PathBuf>,
}

/// The connection badge's text.
pub fn badge(conn: &ConnState, last_event: Option<Instant>, now: Instant) -> String {
    match conn {
        ConnState::Connecting => "Connecting…".into(),
        ConnState::Reconnecting { since } => {
            format!("Reconnecting ({} s)", now.saturating_duration_since(*since).as_secs())
        }
        ConnState::Live if last_event.is_some_and(|t| now.saturating_duration_since(t) >= QUIET) => {
            "Not responding".into()
        }
        ConnState::Live => "Live".into(),
    }
}

/// The master clock slot's driver requests (reset, resync, rate change) as
/// last reported, or 0 when there is no master slot or no health yet.
pub fn master_driver_requests(slots: &[SlotState], health: &[SlotHealth]) -> u64 {
    let masters: Vec<u32> = slots.iter().filter(|s| s.role == ClockRole::Master).map(|s| s.id).collect();
    health.iter().filter(|h| masters.contains(&h.id)).map(|h| h.driver_requests).sum()
}

/// What the window says when it cannot open at all (a release build has no
/// console, so this is shown in a message box).
pub fn startup_error_text(e: &dyn std::fmt::Display) -> String {
    format!(
        "Confluence could not open its window: {e}

The audio engine runs on its own; audio is not affected."
    )
}

/// How long telemetry may wait to be drawn: the top bar's figures are fine a
/// few times a second; a slot's live graphs get every sample.
pub const TELEMETRY_REPAINT: Duration = Duration::from_millis(250);

/// `None`: repaint now; else repaint within this long.
pub fn telemetry_repaint(graphs_shown: bool) -> Option<Duration> {
    if graphs_shown {
        None
    } else {
        Some(TELEMETRY_REPAINT)
    }
}

/// What a store update asks of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repaint {
    Now,
    After(Duration),
    Skip,
}

/// How to repaint for `what`: meter frames only while meters are on screen
/// (the Devices screen), telemetry slowly unless live graphs are shown.
pub fn repaint_for(what: Update, graphs_shown: bool, meters_shown: Option<Duration>) -> Repaint {
    match what {
        Update::Meters => meters_shown.map_or(Repaint::Skip, Repaint::After),
        Update::Telemetry => telemetry_repaint(graphs_shown).map_or(Repaint::Now, Repaint::After),
        _ => Repaint::Now,
    }
}

/// True once per new snapshot: `seen` is the snapshot count last handled.
pub fn fresh_snapshot(seen: &mut u64, snapshots: u64) -> bool {
    let fresh = snapshots != *seen;
    *seen = snapshots;
    fresh
}

/// The xrun count last seen and when it last rose (the top bar flashes then).
/// A lower count (a restarted engine) becomes the new baseline, so new xruns
/// flash again rather than only once they pass the old total.
pub fn track_xruns(seen: (u64, Option<Instant>), count: u64, now: Instant) -> (u64, Option<Instant>) {
    if count > seen.0 {
        (count, Some(now))
    } else {
        (count, seen.1)
    }
}

/// Keys that act on the selected cell.
const CELL_KEYS: [(Key, CellKey); 7] = [
    (Key::Space, CellKey::Toggle),
    (Key::Plus, CellKey::Up),
    (Key::Equals, CellKey::Up),
    (Key::Minus, CellKey::Down),
    (Key::M, CellKey::Mute),
    (Key::I, CellKey::Invert),
    (Key::Delete, CellKey::Remove),
];

/// The cell actions for the keys pressed this frame, and whether they step
/// finely. Fine is Alt, not Shift: typing `+` already needs Shift on many
/// layouts. Ctrl/Cmd combinations are left to other shortcuts (e.g. zoom).
pub fn cell_keys(pressed: &[Key], mods: egui::Modifiers) -> (Vec<CellKey>, bool) {
    if mods.ctrl || mods.command {
        return (Vec::new(), false);
    }
    let mut keys: Vec<CellKey> = Vec::new();
    for (k, action) in CELL_KEYS {
        if pressed.contains(&k) && !keys.contains(&action) {
            keys.push(action);
        }
    }
    (keys, mods.alt)
}

/// When the window must look again even if nothing arrives: while not
/// connected (timers in the banner), or when a live engine would cross the
/// "Not responding" threshold.
pub fn next_check(conn: &ConnState, last_event: Option<Instant>, now: Instant) -> Option<Duration> {
    const TICK: Duration = Duration::from_millis(500);
    match (conn, last_event) {
        (ConnState::Live, Some(t)) => {
            let silent = now.saturating_duration_since(t);
            Some(if silent >= QUIET { TICK } else { QUIET - silent + Duration::from_millis(100) })
        }
        _ => Some(TICK),
    }
}

/// The value of `name` in `args`: `--name VALUE` or `--name=VALUE`.
pub fn flag(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == name {
            return it.next().cloned();
        }
        if let Some(v) = a.strip_prefix(&prefix) {
            return Some(v.to_string());
        }
    }
    None
}

/// The cell size at which `cols` × `rows` cells fit `area` (the cell area,
/// headers excluded), within the zoom range.
/// `rows` and `cols` are (channels, devices): each device's separator strip
/// takes its room first.
pub fn fit_cell(area: Vec2, (rows, row_bands): (usize, usize), (cols, col_bands): (usize, usize)) -> f32 {
    if rows == 0 || cols == 0 {
        return crate::matrix::CELL_DEFAULT;
    }
    let sep = crate::matrix::SEP;
    let by_w = (area.x - col_bands as f32 * sep) / cols as f32;
    let by_h = (area.y - row_bands as f32 * sep) / rows as f32;
    by_w.min(by_h).floor().clamp(crate::matrix::CELL_MIN, crate::matrix::CELL_MAX)
}

/// The cell size a matrix opens at: as large as shows it all, within what
/// is comfortable to read and to hit. A large one scrolls.
pub fn roomy_cell(area: Vec2, rows: (usize, usize), cols: (usize, usize)) -> f32 {
    let least = if area.min_elem() < 360.0 { 24.0 } else { 30.0 };
    fit_cell(area, rows, cols).clamp(least, 44.0)
}

/// The rack panel's starting width for a window `window_w` wide: 320 px on
/// a desktop, narrower on a laptop so the screens keep their room.
pub fn rack_panel_width(window_w: f32) -> f32 {
    (window_w * 0.22).clamp(220.0, 320.0)
}

/// The screens the central panel switches between.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Screen {
    Matrix,
    Rack,
    Devices,
    Flow,
    Stage,
    Pairing,
    Settings,
    /// The plugin library. It has no tab: it is opened from other screens.
    Library,
}

/// What the strip under the rail offers, if anything.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BannerAction {
    Start,
    Restart,
    /// Deal the plugins that wait for a choice.
    Decide,
}

pub struct ConfluenceApp {
    store: StateStore,
    worker: Worker,
    launcher: Launcher,
    pipe: String,
    /// Since when an engine is looked for, to start one if there is none.
    start_from: Option<Instant>,
    /// The context the store and worker wake, set on the first frame.
    repaint: Arc<Mutex<Option<egui::Context>>>,
    view: Arc<StoreView>,
    pending: Pending,
    notes: Notes,
    selection: Selection,
    cell: f32,
    pub inspector_open: bool,
    xruns: (u64, Option<Instant>),
    /// When a restart was asked for: its controls wait while it happens.
    restart_at: Option<Instant>,
    /// The snapshot count then: a later one comes from the engine that is back.
    restart_snapshots: u64,
    /// The store's snapshot count last handled (see `fresh_snapshot`).
    snapshots_seen: u64,
    /// Whether live health graphs are on screen (telemetry repaints at full rate).
    graphs_live: Arc<AtomicBool>,
    /// Whether meters are on screen (meter frames repaint only then).
    meters_live: Arc<AtomicU32>,
    look: Look,
    skin_dir: Option<PathBuf>,
    /// A slot waiting for "Remove ‹name›?" to be confirmed.
    confirm_remove: Option<u32>,
    /// Which screen the central panel shows.
    screen: Screen,
    screen_state: crate::devices_screen::ScreenState,
    flow_state: crate::flow::ScreenState,
    /// How many things were wrong when last counted, and whether one is a fault.
    ailing: Option<(Instant, (usize, bool))>,
    rack_state: crate::rack_screen::RackState,
    stage: crate::stage::ScreenState,
    /// Something had the keyboard last frame: Esc was its key, not ours.
    had_focus: bool,
    pairing_state: crate::pairing_screen::ScreenState,
    /// The engine's start-up settings, for the Settings screen.
    engine_settings: crate::settings::EngineView,
    /// The plugin picker, while open.
    picker: Option<crate::plugins::Picker>,
    /// Parameter values sent and not yet confirmed: (bus, param) → value.
    param_pending: HashMap<(u32, u32), f64>,
    /// The same for the effects of a chain: by bus, key and parameter.
    fx_pending: HashMap<(u32, u32, u32), f64>,
    /// Edits of macros and modulators the engine has not answered yet.
    wires_pending: std::collections::BTreeMap<WireKey, Command>,
    /// A bus whose plugin is being loaded.
    plugin_loading: Option<u32>,
    scene_bar: crate::scenes::SceneBar,
    library: crate::library::LibraryUi,
    /// The screen the library was opened from.
    library_from: Screen,
    /// How many undecided plugins the user was last told of.
    library_told: u32,
    /// The actions window and the action lists setlist shown in it.
    actions_open: bool,
    actions: crate::actions::ActionsUi,
    /// The MIDI monitor's filters, in the inspector.
    monitor: crate::midi_monitor::MonitorUi,
    scripts_open: bool,
    scripts: crate::scripts::ScriptsUi,
    scriptlets_open: bool,
    /// The soundboard window and its editor.
    soundboard_open: bool,
    soundboard: crate::soundboard::SoundboardUi,
    /// The gear finish (Settings), and the one egui's widgets were last styled for.
    finish: Finish,
    styled_for: Option<Finish>,
    /// How meters and names are shown, and the meter bridge.
    prefs: crate::prefs::ViewPrefs,
    motion: Motion,
    /// Engine notices and when they were first seen (they toast once).
    notices_seen: HashMap<String, Instant>,
    /// The matrix's routes last frame (a new one pops in).
    routes_seen: HashSet<(u32, u32)>,
    grid_state: grid_view::GridState,
    /// The cell area's size last frame, for Ctrl+0.
    matrix_area: Vec2,
    /// Cells take the room there is, until the user zooms.
    cell_auto: bool,
    /// The routes last copied.
    clip: Option<crate::zone::Clip>,
    /// The command palette, while open.
    palette: Option<crate::palette::Palette>,
    /// The tray icon and global hotkeys (`None` in tests, or before main
    /// starts them), and whether the icon is up.
    tray: Option<crate::tray::Link>,
    tray_icon: Option<bool>,
    /// The window is in the tray.
    hidden: bool,
    /// It was in the tray for this whole frame: nothing is drawn.
    asleep: bool,
    /// Quit was chosen along with stopping the engine, then.
    stopping: Option<Instant>,
    /// Quit was chosen: closing closes.
    quitting: bool,
    hotkeys: crate::hotkeys::Editor,
    /// What Windows said to each hotkey.
    bound: HashMap<crate::hotkeys::Chord, crate::hotkeys::Bound>,
    /// Where in the setlist a hotkey last stepped to, and when.
    place: Option<(usize, Instant)>,
    /// The powered-off face was the last thing shown: the desk comes up next.
    was_off: bool,
    /// The screen whose parts have come in, or are on their way.
    arrived: Option<Screen>,
}

/// The bus an edit loads an effect into, while that may take a while.
fn loads_into(edit: &Edit) -> Option<u32> {
    let to = match edit {
        Edit::LoadPlugin { bus, .. } | Edit::LoadBuiltin { bus, .. } => return Some(*bus),
        Edit::Fx(Command::InsertEffect { bus, .. } | Command::LoadChainPreset { bus, .. }) => bus,
        Edit::Fx(Command::CopyEffect { to, .. }) => to,
        _ => return None,
    };
    match to.bus() {
        confluence_api::BusRef::Id(id) => Some(id),
        _ => None,
    }
}

/// The engine owns plugin editor windows; Windows lets a background process
/// bring a window to the front only with the foreground process's leave.
fn allow_engine_to_the_front() {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
        // SAFETY: no pointers; failure only means the editor may open behind.
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    }
}

/// A screen that has nothing to draw yet: the engine is connected, its state
/// still on its way.
fn waiting(ui: &egui::Ui, skin: &GearSkin) {
    let (at, text) = (ui.max_rect().center(), "Waiting for the engine\u{2026}");
    paint::etched_text(ui.painter(), at, Align2::CENTER_CENTER, text, skin, skin.ground_ink, 13.0, false, 0.0, 0.7);
}

/// Whether the window fills the screen (F11).
fn full_screen(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
}

impl ConfluenceApp {
    pub fn new(config: AppConfig) -> Self {
        let repaint: Arc<Mutex<Option<egui::Context>>> = Arc::default();
        let wake: Arc<dyn Fn() + Send + Sync> = {
            let repaint = repaint.clone();
            Arc::new(move || {
                if let Ok(ctx) = repaint.lock() {
                    if let Some(ctx) = ctx.as_ref() {
                        ctx.request_repaint();
                    }
                }
            })
        };
        let graphs_live = Arc::new(AtomicBool::new(false));
        // Milliseconds between frames for the meters; 0: none are shown.
        let meters_live = Arc::new(AtomicU32::new(0));
        // Always with meters: the Devices screen shows them.
        let store = StateStore::spawn_with_meters(config.pipe.clone(), {
            let (repaint, graphs_live, meters_live) = (repaint.clone(), graphs_live.clone(), meters_live.clone());
            Box::new(move |what| {
                if let Ok(ctx) = repaint.lock() {
                    if let Some(ctx) = ctx.as_ref() {
                        let (graphs, meters) =
                            (graphs_live.load(Ordering::Relaxed), meters_live.load(Ordering::Relaxed));
                        let meters = (meters > 0).then(|| Duration::from_millis(u64::from(meters)));
                        match repaint_for(what, graphs, meters) {
                            Repaint::Now => ctx.request_repaint(),
                            Repaint::After(after) => ctx.request_repaint_after(after),
                            Repaint::Skip => {}
                        }
                    }
                }
            })
        });
        let worker = Worker::spawn(config.pipe.clone(), wake);
        let view = store.view();
        ConfluenceApp {
            store,
            worker,
            launcher: Launcher::new(config.engine_exe, config.engine_args),
            pipe: config.pipe,
            start_from: None,
            repaint,
            view,
            pending: Pending::default(),
            notes: Notes::default(),
            selection: Selection::None,
            cell: Look::builtin().skin.cell,
            inspector_open: true,
            xruns: (0, None),
            restart_at: None,
            restart_snapshots: 0,
            snapshots_seen: 0,
            graphs_live,
            meters_live,
            look: Look::builtin(),
            skin_dir: config.skin,
            confirm_remove: None,
            screen: Screen::Matrix,
            screen_state: crate::devices_screen::ScreenState::default(),
            flow_state: crate::flow::ScreenState::default(),
            ailing: None,
            rack_state: crate::rack_screen::RackState::default(),
            stage: crate::stage::ScreenState::default(),
            had_focus: false,
            pairing_state: crate::pairing_screen::ScreenState::default(),
            engine_settings: crate::settings::EngineView::default(),
            picker: None,
            param_pending: HashMap::new(),
            fx_pending: HashMap::new(),
            wires_pending: Default::default(),
            plugin_loading: None,
            scene_bar: crate::scenes::SceneBar::default(),
            library: Default::default(),
            library_from: Screen::Matrix,
            library_told: 0,
            actions_open: false,
            actions: crate::actions::ActionsUi::default(),
            monitor: crate::midi_monitor::MonitorUi::default(),
            scripts_open: false,
            scripts: crate::scripts::ScriptsUi::default(),
            scriptlets_open: false,
            soundboard_open: false,
            soundboard: crate::soundboard::SoundboardUi::default(),
            finish: Finish::default(),
            styled_for: None,
            prefs: crate::prefs::ViewPrefs::default(),
            motion: Motion::default(),
            notices_seen: HashMap::new(),
            routes_seen: HashSet::new(),
            grid_state: grid_view::GridState::default(),
            matrix_area: Vec2::new(800.0, 600.0),
            cell_auto: true,
            clip: None,
            palette: None,
            tray: None,
            tray_icon: None,
            hidden: false,
            asleep: false,
            stopping: None,
            quitting: false,
            hotkeys: crate::hotkeys::Editor::default(),
            bound: HashMap::new(),
            place: None,
            was_off: false,
            arrived: None,
        }
    }

    pub fn look(&self) -> &Look {
        &self.look
    }

    /// What the grid shows for a point (the pending value, else the engine's).
    pub fn point(&self, input: u32, output: u32) -> Option<PointState> {
        let actual = self.view.state.as_ref()?.points.iter().find(|p| (p.input, p.output) == (input, output));
        self.pending.effective((input, output), actual)
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    /// The gear skin for the finish chosen in Settings.
    pub fn skin(&self) -> GearSkin {
        GearSkin::preset(self.finish)
    }

    /// The devices' default colours, as the finish shows them.
    fn palette_colors(&self) -> Vec<egui::Color32> {
        let skin = self.skin();
        self.look.skin.slot_colors.iter().map(|c| skin.muted(*c)).collect()
    }

    fn undoes_removal(&self) -> bool {
        self.view.capabilities.contains(&Capability::Instruments)
    }

    fn send(&mut self, edit: Edit) {
        // An engine without notes to let go of still has a soundboard.
        let old = !self.view.capabilities.contains(&Capability::Instruments);
        let edit = if old && edit == Edit::Fx(Command::Panic) { Edit::StopAllClips } else { edit };
        match edit {
            Edit::SetParam { bus, param, value } => {
                self.param_pending.insert((bus, param), value);
            }
            Edit::SetFxParam { bus, key, param, value } => {
                self.fx_pending.insert((bus, key, param), value);
            }
            Edit::ShowEditor { .. } | Edit::Fx(Command::ShowEditor { .. }) => allow_engine_to_the_front(),
            Edit::Fx(ref c) => {
                if let Some(k) = WireKey::of(c) {
                    self.wires_pending.insert(k, c.clone());
                }
            }
            _ => {}
        }
        if let Some(bus) = loads_into(&edit) {
            self.plugin_loading = Some(bus);
        }
        self.pending.sent(&edit);
        self.worker.send(edit);
    }

    /// Sends edits made together: one undo step where the engine has those.
    fn send_together(&mut self, label: String, mut edits: Vec<Edit>) {
        if edits.len() < 2 || !self.view.capabilities.contains(&Capability::History) {
            for e in edits {
                self.send(e);
            }
            return;
        }
        while !edits.is_empty() {
            let rest = edits.split_off(edits.len().min(confluence_api::MAX_BATCH));
            self.send(Edit::Batch { label: label.clone(), edits });
            edits = rest;
        }
    }

    /// The grid as the matrix shows it.
    fn grid_of(&self, state: &State, cell: f32) -> GridLayout {
        GridLayout::shown(&state.slots, &state.positions, &state.points, cell, &self.prefs.layout)
    }

    fn layout(&self) -> Option<GridLayout> {
        let state = self.view.state.as_deref()?;
        Some(self.grid_of(state, self.cell))
    }

    /// Every shown route by its crosspoint: the engine's, with what is pending.
    fn shown_points(&self) -> impl Fn(u32, u32) -> Option<PointState> + '_ {
        let by_point: HashMap<(u32, u32), &PointState> =
            self.view.state.iter().flat_map(|s| &s.points).map(|p| ((p.input, p.output), p)).collect();
        move |i, o| self.pending.effective((i, o), by_point.get(&(i, o)).copied())
    }

    /// Does `op` to the selected cell or zone.
    fn zone_op(&mut self, ctx: &egui::Context, op: crate::zone::Op) {
        use crate::zone::{apply, Op, Zone};
        if !self.live() && op != Op::Copy {
            return;
        }
        let Some(layout) = self.layout() else { return };
        let Some(zone) = Zone::of(&layout, &self.selection) else { return };
        if zone.cells() > confluence_api::MAX_BATCH {
            self.notes.error("That zone is too big to change at once: select a smaller one".into(), Instant::now());
            return;
        }
        let out = apply(op, &zone, &layout, self.clip.as_ref(), &self.shown_points());
        if let Some(clip) = out.clip {
            // Text on the clipboard too: Windows sends no Paste without it.
            ctx.copy_text(clip.text());
            self.clip = Some(clip);
            self.grid_state.can_paste = true;
        }
        if let Some(s) = out.select {
            self.selection = s;
        }
        self.send_together(out.label, out.edits);
    }

    fn palette(&mut self, ctx: &egui::Context, view: &StoreView) {
        use crate::palette::{Act, Tool};
        let Some(p) = &mut self.palette else { return };
        let has = |c: Capability| view.capabilities.contains(&c);
        let mut tools = vec![Tool::Actions, Tool::Scripts];
        if has(Capability::Soundboard) {
            tools.insert(0, Tool::Soundboard);
        }
        if has(Capability::Scriptlets) {
            tools.push(Tool::Scriptlets);
        }
        if has(Capability::PluginLibrary) {
            tools.push(Tool::PluginLibrary);
        }
        let live = matches!(view.conn, ConnState::Live);
        // Without the engine only the window's own things can be done.
        let state = view.state.as_deref().filter(|_| live);
        // Only where an effect is added rather than put in another's place.
        let rack = view.state.as_ref().filter(|_| has(Capability::EffectChains));
        let rack = rack.and_then(|s| crate::rack_screen::shown_bus(self.rack_state.bus, &crate::rack_screen::buses(s)));
        let skin = GearSkin::preset(self.finish);
        let Some(done) = crate::palette::show(ctx, p, &skin, state, &tools, has(Capability::History), rack) else {
            return;
        };
        self.palette = None;
        ctx.memory_mut(|m| m.surrender_focus(Id::new("palette-query")));
        match done {
            None => {}
            Some(Act::Go(s)) => self.screen = s,
            Some(Act::Open(t)) => match t {
                Tool::Soundboard => self.soundboard_open = true,
                Tool::Actions => self.actions_open = true,
                Tool::Scripts => self.scripts_open = true,
                Tool::Scriptlets => self.scriptlets_open = true,
                Tool::PluginLibrary => self.open_library(false),
            },
            Some(Act::Inspector) => self.inspector_open = !self.inspector_open,
            Some(Act::Fit) => {
                self.screen = Screen::Matrix;
                self.fit();
            }
            Some(Act::Finish(f)) => self.finish = f,
            Some(Act::ChainEnds(ends)) => {
                self.screen = Screen::Matrix;
                self.prefs.layout.chain_ends = ends;
            }
            Some(Act::LeaveOutHidden(out)) => {
                self.screen = Screen::Matrix;
                self.prefs.layout.leave_out_hidden = out;
            }
            Some(Act::Send(e)) => self.send(e),
            Some(Act::Routes { label, edits, select }) => {
                self.selection = select;
                self.send_together(label, edits);
            }
            Some(Act::AddEffect { bus, name }) => {
                self.screen = Screen::Rack;
                self.selection = Selection::Slot(bus);
                let at = confluence_api::MAX_CHAIN;
                self.send(crate::rack_screen::Pick::Builtin(name).insert(bus, at));
            }
            Some(Act::Select(s)) => {
                self.selection = s;
                self.inspector_open = true;
            }
        }
    }

    /// Zooms so the whole matrix shows.
    fn fit(&mut self) {
        if let Some(l) = self.layout() {
            self.cell = fit_cell(self.matrix_area, (l.rows.len, l.rows.bands.len()), (l.cols.len, l.cols.bands.len()));
        }
    }

    fn on_outcome(&mut self, outcome: Outcome, now: Instant) {
        match outcome {
            Outcome::Done { edit, version, ids } => {
                self.pending.done(&edit, version);
                self.on_done(&edit, &ids, now);
            }
            Outcome::Failed { edit, reason } => {
                self.pending.failed(&edit);
                if let Edit::Library(c) = &edit {
                    self.library.answered(c, false);
                }
                self.on_failed(&edit, now);
                if matches!(&edit, Edit::Pairing(_)) {
                    // On the screen, not a toast: the screen would repeat it.
                    self.pairing_state.outstanding = self.pairing_state.outstanding.saturating_sub(1);
                    self.pairing_state.error = Some(reason);
                } else {
                    self.notes.error(reason, now);
                }
            }
            Outcome::Reply { edit, response } => match edit {
                Edit::Pairing(_) => self.pairing_state.reply(*response),
                Edit::EngineSettings(_) => self.engine_settings.reply(*response),
                Edit::Library(_) => self.library.reply(*response, now, &self.motion),
                Edit::Fx(_) => match *response {
                    confluence_api::Response::EffectPresets(all) => self.rack_state.effect_presets = all,
                    confluence_api::Response::ChainPresets(all) => self.rack_state.chain_presets = all,
                    _ => {}
                },
                _ => {}
            },
        }
    }

    /// A parameter's value is shown from the engine again once its edit is
    /// answered (unless a newer one is already on its way).
    fn param_answered(&mut self, edit: &Edit) {
        if let Edit::SetParam { bus, param, value } = edit {
            if self.param_pending.get(&(*bus, *param)) == Some(value) {
                self.param_pending.remove(&(*bus, *param));
            }
        }
        if let Edit::SetFxParam { bus, key, param, value } = edit {
            if self.fx_pending.get(&(*bus, *key, *param)) == Some(value) {
                self.fx_pending.remove(&(*bus, *key, *param));
            }
        }
        if let Edit::Fx(c) = edit {
            if let Some(k) = WireKey::of(c).filter(|k| self.wires_pending.get(k) == Some(c)) {
                self.wires_pending.remove(&k);
            }
        }
        if loads_into(edit).is_some_and(|bus| self.plugin_loading == Some(bus)) {
            self.plugin_loading = None;
        }
    }

    fn on_done(&mut self, edit: &Edit, ids: &[u32], now: Instant) {
        self.param_answered(edit);
        if let Edit::Library(c) = edit {
            self.library.answered(c, true);
        }
        if let Edit::AddBus { name, .. } = edit {
            self.screen_state.adding_bus = false;
            self.screen_state.bus_name.clear();
            self.rack_state.bus_added(ids.first().copied());
            self.notes.info(format!("Added insert bus {name}"), now);
            if let Some(id) = ids.first() {
                self.selection = Selection::Slot(*id);
            }
        }
        if let Edit::Fx(c) = edit {
            if let (Command::SpliceEffect { .. } | Command::ExtractEffect { .. } | Command::CloneBus { .. }, Some(id)) =
                (c, ids.first())
            {
                self.selection = Selection::Slot(*id);
                // What the Rack puts on a bus of its own is what it shows next.
                if self.screen == Screen::Rack {
                    self.rack_state.bus_added(Some(*id));
                    self.notes.info("It has its own bus now. Connect it on Flow or on the matrix".into(), now);
                }
            }
            let said = match c {
                Command::SaveEffectPreset { name, .. } => Some(format!("Saved preset {name}")),
                Command::SaveChainPreset { name, .. } => Some(format!("Saved rack preset {name}")),
                Command::DeleteEffectPreset { name, .. } | Command::DeleteChainPreset { name } => {
                    Some(format!("Deleted preset {name}"))
                }
                _ => None,
            };
            if let Some(said) = said {
                self.notes.info(said, now);
                self.rack_state.presets_known = false;
            }
        }
        if let Edit::AddDevice { kind, name } = edit {
            let base = crate::devices::base_name(*kind, name);
            self.notes.info(format!("Added {} {}", crate::devices::kind_title(*kind), base), now);
            if let Some(id) = ids.first() {
                self.selection = Selection::Slot(*id);
            }
        }
        if let Edit::FillPosition { pos, name, .. } = edit {
            self.screen_state.filling.remove(pos);
            self.notes.info(format!("{} now holds {name}", pos.label()), now);
            if let Some(id) = ids.first() {
                self.selection = Selection::Slot(*id);
            }
        }
        if let Edit::SetVirtual { pos, on, .. } = edit {
            let what = if *on { "Turned on" } else { "Turned off" };
            self.notes.info(format!("{what} {}", pos.label()), now);
        }
        if let Edit::ClearPosition { pos } = edit {
            let what = self.screen_state.removed.remove(pos).unwrap_or_else(|| pos.label());
            if !what.is_empty() {
                let back = if self.undoes_removal() { ". Ctrl+Z brings it back" } else { "" };
                self.notes.info(format!("Removed {what}{back}"), now);
            }
        }
        if let Edit::SetMaster { pos } = edit {
            let what = pos.map_or("the internal clock".to_string(), |p| p.label());
            self.notes.info(format!("The master clock will be {what} from the next start"), now);
        }
        if let Edit::SetSongPart { song, part } = edit {
            self.stage.clock.restart(song, part, now);
        }
        if let Edit::RestartEngine = edit {
            self.restart_at = Some(now);
            self.restart_snapshots = self.view.snapshots;
            self.notes.info("Restarting the engine…".to_string(), now);
        }
        if let Edit::StopEngine = edit {
            self.notes.info("The engine stopped. Everything is saved for the next start.".to_string(), now);
        }
    }

    fn on_failed(&mut self, edit: &Edit, _now: Instant) {
        self.param_answered(edit);
        if let Edit::AddBus { .. } = edit {
            self.screen_state.adding_bus = false;
            self.rack_state.bus_added(None);
        }
        if let Edit::SetSongPart { .. } = edit {
            self.stage.refused();
        }
        if let Edit::FillPosition { pos, .. } = edit {
            self.screen_state.filling.remove(pos);
            self.screen_state.just_filled.remove(pos);
        }
    }

    fn live(&self) -> bool {
        matches!(self.view.conn, ConnState::Live)
    }

    /// What happens whether or not the window is seen: it runs before every
    /// frame, and alone while the window is minimized. Hotkeys and the tray
    /// act here.
    pub fn tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let window = ctx.input(|i| i.viewport().clone());
        let was_hidden = self.hidden;
        let away = was_hidden || window.visible() == Some(false);
        if away {
            // Nothing is on screen: no meter or graph may wake us.
            self.meters_live.store(0, Ordering::Relaxed);
            self.graphs_live.store(false, Ordering::Relaxed);
            self.hotkeys.cancel(); // or they would stay released
            self.housekeeping(ctx, now);
        }
        for e in self.tray.as_ref().map(|t| t.events()).unwrap_or_default() {
            use crate::hotkeys::Action;
            use crate::tray::Event;
            match e {
                Event::Show => self.show_window(ctx),
                Event::Do(Action::ToggleWindow) if away || window.focused == Some(false) => self.show_window(ctx),
                Event::Do(Action::ToggleWindow) => self.hide_window(ctx),
                Event::Do(a) => self.act(&a, now),
                Event::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Event::StopAndQuit => {
                    if self.live() {
                        self.send(Edit::StopEngine);
                    }
                    self.stopping = Some(now);
                }
                Event::Icon(up) => {
                    self.tray_icon = Some(up);
                    if !up && self.hidden {
                        self.show_window(ctx); // nothing else would bring it back
                    }
                }
                Event::Bound(b) => self.bound = b,
            }
        }
        let to_tray = self.prefs.close_to_tray && self.tray_icon == Some(true) && !self.quitting;
        if window.close_requested() && to_tray {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_window(ctx);
        }
        self.asleep = was_hidden && self.hidden;
        self.tell_tray();
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        if ctx.input(|i| i.viewport().minimized) == Some(true) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// Into the tray, or to the taskbar while there is no icon to come back by.
    fn hide_window(&mut self, ctx: &egui::Context) {
        if self.tray_icon == Some(true) {
            self.hidden = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    }

    /// Does what a hotkey or the tray asks of the engine.
    fn act(&mut self, action: &crate::hotkeys::Action, now: Instant) {
        let state = self.view.state.as_deref();
        let edit = match state.filter(|_| self.live()) {
            Some(s) => action.edit(s, &mut self.place, now),
            None => Err("The engine is not running".into()),
        };
        let title = action.title(state);
        match edit {
            Ok(e) => self.send(e),
            Err(why) => self.notes.error(format!("{title}: {why}"), now),
        }
    }

    fn tell_tray(&mut self) {
        let live = self.live();
        let Some(tray) = &mut self.tray else { return };
        let state = self.view.state.as_deref().filter(|_| live);
        let scene =
            |s: &confluence_api::State, name: &str| (name.to_string(), s.current_scene.as_deref() == Some(name));
        tray.want(crate::tray::Wanted {
            scenes: state.map(|s| s.scenes.iter().map(|x| scene(s, &x.name)).collect()).unwrap_or_default(),
            live: state.is_some(),
            // A held chord would never reach the pane that is waiting for keys.
            bindings: if self.hotkeys.listening() { Vec::new() } else { self.prefs.hotkeys.clone() },
        });
    }

    /// The tray icon and hotkeys, once there is a window.
    pub fn set_tray(&mut self, tray: crate::tray::Link) {
        self.tray = Some(tray);
    }

    /// What the tray was last asked to show and hold (for tests).
    pub fn tray_wanted(&self) -> Option<&crate::tray::Wanted> {
        self.tray.as_ref()?.wanted()
    }

    /// The window is in the tray.
    pub fn hidden(&self) -> bool {
        self.hidden
    }

    /// Starts the engine unless one is running already.
    pub fn start_engine_if_none(&mut self) {
        self.start_from = Some(Instant::now());
    }

    /// See [`start_engine_if_none`](Self::start_engine_if_none). Only a pipe
    /// that is not there means that no engine runs: one that is there may
    /// belong to an engine still starting, or to another version's.
    fn start_if_none(&mut self, ctx: &egui::Context, now: Instant) {
        let Some(since) = self.start_from else { return };
        let waited = now.saturating_duration_since(since);
        if !matches!(self.view.conn, ConnState::Connecting) || self.launcher.pid().is_some() {
            self.start_from = None;
        } else if waited >= Duration::from_millis(300) {
            match confluence_client::Client::connect(&self.pipe, Duration::ZERO) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    self.start_from = None;
                    if let Err(e) = self.launcher.start(now) {
                        self.notes.error(e, now);
                    }
                }
                _ if waited >= Duration::from_secs(5) => {
                    self.start_from = None;
                    let text = "An engine is running but does not answer this window: it may be another version's. \
                                End confluence-engine.exe in the Task Manager, then press Start engine.";
                    self.notes.error(text.into(), now);
                }
                _ => {}
            }
        }
        ctx.request_repaint_after(Duration::from_millis(150));
    }

    /// The engine's news, the outcome of edits, and restarts.
    fn housekeeping(&mut self, ctx: &egui::Context, now: Instant) {
        self.view = self.store.view();
        // Quit once the engine has stopped, or after a while if it will not.
        if let Some(t) = self.stopping {
            if !self.live() || now.saturating_duration_since(t) >= Duration::from_secs(5) {
                self.stopping = None;
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        for o in self.worker.outcomes() {
            self.on_outcome(o, now);
        }
        match self.launcher.poll(now) {
            Some(EngineExit::Early(msg)) => self.notes.error(msg, now),
            Some(EngineExit::Restart) => {
                // The engine saved its state and stopped for a restart: bring it back.
                if let Err(e) = self.launcher.start(now) {
                    self.notes.error(e, now);
                }
            }
            None => {}
        }
        self.start_if_none(ctx, now);
        // An engine this window did not start (it was already running) has no
        // one watching it: once it has stopped for a restart, start it here.
        if let Some(t) = self.restart_at {
            let gone = !self.live() && now.saturating_duration_since(t) >= Duration::from_secs(1);
            if gone && self.launcher.pid().is_none() && self.launcher.ready(now) {
                if let Err(e) = self.launcher.start(now) {
                    self.notes.error(e, now);
                }
            }
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        // The engine that answers now is the new one, not the old one taking
        // its time to stop; or it never stopped: no longer restarting.
        if let Some(t) = self.restart_at {
            let back = self.view.snapshots > self.restart_snapshots;
            if self.live() && (back || now.saturating_duration_since(t) >= RESTART_WAIT) {
                self.restart_at = None;
            }
        }
        let view = self.view.clone();
        if fresh_snapshot(&mut self.snapshots_seen, view.snapshots) {
            // The snapshot is the truth now; edits pending against an older
            // connection got their outcome there or never will.
            self.pending.clear();
            // Another engine, or the same one restarted: ask it again.
            self.engine_settings = crate::settings::EngineView::default();
            self.rack_state.presets_known = false;
            self.library.forget_answers();
        }
        self.follow_library(ctx, &view, now);
        if let Some(state) = &view.state {
            self.pending.reconcile(state);
            self.stage.follow(&state.setlist, now);
            if !selection_valid(&self.selection, &state.slots) {
                self.selection = Selection::None;
            }
        }
    }

    pub fn draw(&mut self, ui: &mut egui::Ui) {
        if self.asleep {
            return;
        }
        let now = Instant::now();
        let ctx = ui.ctx().clone();
        if let Ok(mut r) = self.repaint.lock() {
            if r.is_none() {
                // First frame: load the skin (textures need the context) and style egui.
                if let Some(dir) = self.skin_dir.clone() {
                    let (look, warnings) = Look::load(&ctx, &dir);
                    self.cell = look.skin.cell;
                    self.cell_auto = false;
                    self.look = look;
                    for w in warnings {
                        self.notes.error(w, now);
                    }
                }
                self.look.apply(&ctx);
                crate::gear::install_fonts(&ctx);
                ctx.options_mut(|o| o.input_options.max_click_dist = CLICK_DIST);
                *r = Some(ctx.clone());
            }
        }
        if self.skin_dir.is_none() && self.styled_for != Some(self.finish) {
            crate::gear::apply_visuals(&ctx, &self.skin());
            self.styled_for = Some(self.finish);
        }
        crate::gear::set_skin(&ctx, &self.skin());
        crate::gear::lit::set_full(&ctx, self.prefs.lighting);
        crate::gear::lit::begin(&ctx, self.skin().gloss);
        self.motion.begin_frame(&ctx);
        crate::gear::motion::set_calm(&ctx, self.motion.reduce);
        self.housekeeping(&ctx, now);
        let view = self.view.clone();
        self.notes.prune(now);
        self.shortcuts(ui);
        if crate::library::asked_open(&ctx) {
            self.open_library(false);
        }

        // The show has the whole window: the inspector is not on it, and in
        // full screen neither are the rails.
        let on_stage = self.screen == Screen::Stage;
        let bare = on_stage && full_screen(&ctx);
        let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        let in_library = self.screen == Screen::Library;
        let graphs = self.inspector_open && !on_stage && !in_library && matches!(self.selection, Selection::Slot(_));
        self.graphs_live.store(graphs, Ordering::Relaxed);
        // Meters are on screen everywhere but on Pairing and Settings, and in
        // the popped-out bridge.
        let metered =
            matches!(self.screen, Screen::Devices | Screen::Matrix | Screen::Rack | Screen::Flow | Screen::Stage)
                || (self.inspector_open && matches!(self.selection, Selection::Cell { .. } | Selection::Slot(_)));
        let shown = (metered && !minimized) || self.prefs.bridge.popped;
        let pace = if shown { self.motion.signal_frame().as_millis() as u32 } else { 0 };
        self.meters_live.store(pace, Ordering::Relaxed);
        if !full_screen(&ctx) {
            shell::edge_resize(&ctx);
        }
        if !bare {
            self.rail(ui, &view, now);
        }
        self.banner(ui, &view, now);
        if !bare && !in_library {
            self.scene_rail(ui, &view);
        }
        // The rail may just have changed the screen.
        if !matches!(self.screen, Screen::Stage | Screen::Library)
            && (view.state.is_some() || self.screen == Screen::Settings)
        {
            self.side_panels(ui, &view, now);
        }
        if self.screen != Screen::Devices {
            // A picker belongs to the Devices screen: leaving it closes the
            // picker (and stops its running-app reader).
            self.screen_state.picker = None;
            self.screen_state.apps = None;
            self.screen_state.offline_asked = None;
        }
        if self.screen != Screen::Settings {
            self.hotkeys.cancel();
        }
        // A name being typed on the matrix is dropped once the grid is not
        // drawn: its box would come back without focus, on a slot id that an
        // engine restart may have given to another device.
        if self.screen != Screen::Matrix || !self.live() || view.state.is_none() {
            self.grid_state.renaming = None;
        }
        if self.screen == Screen::Settings {
            // Settings work whether or not the engine is there.
            self.settings_screen(ui);
        } else if matches!(view.conn, ConnState::Connecting) && view.state.is_none() {
            self.powered_off(ui, now);
        } else {
            match self.screen {
                Screen::Matrix => {
                    self.matrix(ui, &view);
                    self.keyboard(ui, &view);
                }
                Screen::Devices => {
                    self.devices_screen(ui, &view);
                }
                Screen::Rack => self.rack_screen(ui, &view),
                Screen::Flow => self.flow_screen(ui, &view),
                Screen::Stage if minimized => {}
                Screen::Stage => {
                    self.stage_keys(ui, &view);
                    self.stage_screen(ui, &view, bare);
                }
                Screen::Pairing => self.pairing_screen(ui, &view),
                Screen::Library => self.library_screen(ui, &view),
                Screen::Settings => {}
            }
        }
        // The screen just chosen, or the desk that has just come up.
        let skin = self.skin();
        let shown = ui.max_rect();
        let t = self.motion.tween_from(Id::new(("screen", self.screen)), 0.0, 1.0, Curve::Linear, 0.45);
        if self.arrived != Some(self.screen) {
            // Its parts come in one after the other from the next frame on.
            self.motion.arrive();
            self.arrived = Some(self.screen);
        }
        shell::sweep(&ctx, shown, &skin, t);
        if self.was_off && view.state.is_some() {
            let t = self.motion.tween_from(Id::new("power-up"), 0.0, 1.0, Curve::Linear, shell::POWER_UP);
            shell::power_up(&ctx, shown, &skin, t);
            self.was_off = t < 1.0;
        }
        if self.prefs.bridge.popped {
            crate::bridge::popout(&ctx, &view, &skin, &mut self.prefs, &mut self.motion);
        } else {
            crate::bridge::docked(&ctx);
        }
        self.notifications(&ctx, &view, now);
        self.dialogs(&ctx, &view);
        self.palette(&ctx, &view);

        if let Some(wait) = next_check(&view.conn, view.last_event, now) {
            ctx.request_repaint_after(wait);
        }
        if self.notes.has_info() || self.xruns.1.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        self.had_focus = ctx.memory(|m| m.focused().is_some());
        self.motion.end_frame(&ctx);
    }

    /// Ctrl and a number switch screens in the order of their tabs; Ctrl+0 fits
    /// the matrix; F11 is full screen, and Esc leaves it on the Stage screen.
    fn shortcuts(&mut self, ui: &egui::Ui) {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::F11)) {
            let full = full_screen(ui.ctx());
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
        }
        // Ctrl+K opens the palette from anywhere, a text field included.
        if self.hotkeys.listening() {
            return; // the Settings pane waits for keys
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::K)) {
            self.palette = if self.palette.is_some() { None } else { Some(crate::palette::Palette::new()) };
        }
        if self.palette.is_some() {
            return; // it has the keys
        }
        if ui.ctx().memory(|m| m.focused().is_some()) {
            return;
        }
        // A menu or a field that is open takes Esc for itself.
        let esc = ui.input(|i| i.key_pressed(Key::Escape)) && !self.had_focus && !egui::Popup::is_any_open(ui.ctx());
        if esc && self.screen == Screen::Stage && full_screen(ui.ctx()) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        let ctrl = |key: Key| ui.input(|i| i.modifiers.command && i.key_pressed(key));
        let zero = ctrl(Key::Num0);
        for (key, (screen, _)) in TAB_KEYS.into_iter().zip(shell::TABS) {
            if ctrl(key) {
                self.screen = screen;
            }
        }
        if self.screen == Screen::Library {
            return; // its undo is its own
        }
        // Ctrl+Z, and Ctrl+Y or Ctrl+Shift+Z.
        let (undo, redo) = ui.input(|i| {
            let (c, shift, z) = (i.modifiers.command, i.modifiers.shift, i.key_pressed(Key::Z));
            (c && !shift && z, c && (i.key_pressed(Key::Y) || (shift && z)))
        });
        if self.live() && self.view.capabilities.contains(&Capability::History) {
            // A held key repeats: only as many steps as there are.
            if let Some(state) = &self.view.state {
                let (undo, redo) = (undo && state.undo.is_some(), redo && state.redo.is_some());
                if undo {
                    self.send(Edit::Undo);
                } else if redo {
                    self.send(Edit::Redo);
                }
            }
        }
        if zero {
            self.fit();
        }
        // Pad shortcuts play their clips while the soundboard is open. egui
        // only sees keys the window has focus for, so they are not global.
        if self.soundboard_open {
            let plays: Vec<u32> = match &self.view.state {
                Some(state) => state
                    .soundboard
                    .pads
                    .iter()
                    .filter_map(|p| {
                        let key = crate::soundboard::shortcut_key(p.shortcut.as_deref()?)?;
                        ui.input(|i| i.key_pressed(key)).then_some(p.id)
                    })
                    .collect(),
                None => Vec::new(),
            };
            for id in plays {
                self.send(Edit::PlaySoundClip { id });
            }
        }
    }

    /// How many things are wrong, for the lamp on every screen: counted twice
    /// a second.
    fn ailing(&mut self, view: &StoreView, state: &State) -> (usize, bool) {
        let now = Instant::now();
        if let Some((_, was)) = self.ailing.filter(|(at, _)| now.saturating_duration_since(*at) < AILING_EVERY) {
            return was;
        }
        let has = |c| view.capabilities.contains(&c);
        let known = has(Capability::PluginLibrary);
        let library = crate::rack_screen::stock::Stock::new(&mut self.prefs.rack, self.library.library(), known);
        let is = crate::flow::model::ailing(&crate::flow::Views {
            state,
            points: &state.points,
            health: &view.health,
            meters: None,
            effect_levels: &[],
            loads: &[],
            notes: &[],
            pending: &self.param_pending,
            fx_pending: &self.fx_pending,
            palette: &[],
            selection: Selection::None,
            editable: false,
            patching: false,
            taking: false,
            builtins: false,
            places: &self.prefs.layout.flow,
            hidden: &self.prefs.layout.hidden,
            shelf: false,
            library: &library,
            taken: &[],
            silent: true,
        });
        self.ailing = Some((now, is));
        is
    }

    fn scene_rail(&mut self, ui: &mut egui::Ui, view: &StoreView) {
        let Some(state) = &view.state else { return };
        // Flow has it in its own bar, with the list.
        let ailing = (self.screen != Screen::Flow && self.live()).then(|| self.ailing(view, state));
        let editable = self.live();
        let skin = self.skin();
        let (bar, motion) = (&mut self.scene_bar, &mut self.motion);
        let knows = |c| view.capabilities.contains(&c);
        let (history, scoped, taught) =
            (knows(Capability::History), knows(Capability::SceneRoutes), knows(Capability::Instruments));
        let mut look = false;
        let edits = egui::Panel::bottom("scene-bar")
            .frame(egui::Frame::NONE)
            .exact_size(shell::SCENE_RAIL_H)
            .show_separator_line(false)
            .show(ui, |ui| {
                let r = ui.max_rect();
                shell::rail_face(ui.painter(), r, &skin);
                paint::seam(ui.painter(), Pos2::new(r.left(), r.top()), Pos2::new(r.right(), r.top()), &skin);
                let inner = Rect::from_min_max(r.min + Vec2::new(12.0, 7.0), r.max - Vec2::new(12.0, 7.0));
                // Undo and Redo hold the right end; the scenes have the rest.
                let mut end =
                    ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::right_to_left(Align::Center)));
                end.spacing_mut().item_spacing.x = 6.0;
                let mut asked = None;
                if history {
                    let (undo, redo) = (state.undo.as_deref(), state.redo.as_deref());
                    end.add_enabled_ui(editable, |ui| asked = shell::history(ui, &skin, undo, redo));
                }
                if let Some((n, fault)) = ailing {
                    let says = format!("Health \u{b7} {n} issue{} \u{b7} show", if n == 1 { "" } else { "s" });
                    let key = if n > 0 {
                        let hue = if fault { crate::gear::skins::RED } else { crate::gear::skins::AMBER };
                        paint::pill_tinted(&mut end, &format!("Health  {n}"), &says, hue, &skin)
                    } else {
                        paint::pill_labeled(&mut end, "Health", &says, &skin)
                    };
                    let hint = if n > 0 { "Something needs a look: show it on Flow" } else { "Nothing is wrong" };
                    look = key.on_hover_text(hint).clicked();
                }
                let room = Rect::from_min_max(inner.min, Pos2::new(end.min_rect().left() - 12.0, inner.bottom()));
                let mut child =
                    ui.new_child(egui::UiBuilder::new().max_rect(room).layout(Layout::left_to_right(Align::Center)));
                child.set_clip_rect(room.expand2(Vec2::new(0.0, 8.0)).intersect(ui.clip_rect()));
                let mut edits = crate::scenes::show(&mut child, state, bar, &skin, motion, editable, scoped, taught);
                edits.extend(asked.map(|undo| if undo { Edit::Undo } else { Edit::Redo }));
                edits
            })
            .inner;
        if look {
            self.screen = Screen::Flow;
            self.flow_state.show_health();
        }
        for e in edits {
            self.send(e);
        }
    }

    fn rail(&mut self, ui: &mut egui::Ui, view: &StoreView, now: Instant) {
        let skin = self.skin();
        let text = badge(&view.conn, view.last_event, now);
        let (status, dsp_warn) = match &view.status {
            Some(s) => {
                self.xruns = track_xruns(self.xruns, s.xruns, now);
                (Some(s.clone()), self.look.dsp_color(s.dsp_load))
            }
            None => (None, None),
        };
        let flashing = self.xruns.1.is_some_and(|t| now.saturating_duration_since(t) < XRUN_FLASH);
        if !flashing {
            self.xruns.1 = None;
        }
        let mut palette = self.palette.is_some();
        let motion = &mut self.motion;
        let screen = &mut self.screen;
        let (inspector, scripts, scriptlets, actions_open, soundboard) = (
            &mut self.inspector_open,
            &mut self.scripts_open,
            &mut self.scriptlets_open,
            &mut self.actions_open,
            &mut self.soundboard_open,
        );
        egui::Panel::top("top-bar").frame(egui::Frame::NONE).exact_size(shell::RAIL_H).show_separator_line(false).show(
            ui,
            |ui| {
                let r = ui.max_rect();
                shell::rail_face(ui.painter(), r, &skin);
                // The rail is the title bar: drag it to move the window,
                // double-click to maximize. (Registered first: the pills on
                // it take their own clicks.)
                let ctx = ui.ctx().clone();
                let full = full_screen(&ctx);
                let maximized = full || ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                let drag = ui.interact(r, egui::Id::new("title-drag"), egui::Sense::click_and_drag());
                let press = ctx.input(|i| i.pointer.press_origin());
                let at_edge = press.is_some_and(|p| {
                    !maximized && shell::resize_dir(ctx.content_rect(), p, shell::RESIZE_BAND).is_some()
                });
                // The rail's controls, as laid out last frame: a press there is theirs.
                let blocked: Vec<Rect> = ctx.data(|d| d.get_temp(egui::Id::new("title-blocked"))).unwrap_or_default();
                let free = press.is_some_and(|p| shell::may_drag_window(p, &blocked, at_edge));
                if drag.drag_started() && free && !full {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                // Restore leaves full screen before it unmaximizes.
                let resized = if full {
                    egui::ViewportCommand::Fullscreen(false)
                } else {
                    egui::ViewportCommand::Maximized(!maximized)
                };
                if drag.double_clicked() && free {
                    ctx.send_viewport_cmd(resized.clone());
                }
                let inner = Rect::from_min_max(r.min + Vec2::new(8.0, 6.0), r.max - Vec2::new(10.0, 8.0));
                // The right end first: what it leaves decides what the left can show.
                let mut end =
                    ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::right_to_left(Align::Center)));
                {
                    let ui = &mut end;
                    ui.spacing_mut().item_spacing.x = 2.0;
                    match shell::window_buttons(ui, &skin, maximized) {
                        Some(shell::WindowAction::Minimize) => {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }
                        Some(shell::WindowAction::ToggleMaximized) => ctx.send_viewport_cmd(resized),
                        Some(shell::WindowAction::Close) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                        None => {}
                    }
                    ui.add_space(10.0);
                    ui.spacing_mut().item_spacing.x = 6.0;
                    // Latching toggles, not tabs: the lit accent stays with the
                    // current screen, the one primary thing on the rail.
                    // The Stage screen has no room for the inspector.
                    let there = !matches!(*screen, Screen::Stage | Screen::Library);
                    let short = r.width() < 1360.0;
                    let pill = ui.add_enabled_ui(there, |ui| {
                        shell::rail_latch(ui, &skin, "Inspector", Icon::Inspector, *inspector && there, short)
                    });
                    if pill.inner.clicked() {
                        *inspector = !*inspector;
                    }
                    let mut tools: Vec<(&mut bool, &str)> = Vec::new();
                    // Only offer what this engine can do: an old one cannot
                    // decode the scriptlet commands.
                    if view.capabilities.contains(&Capability::Soundboard) {
                        tools.push((soundboard, "Soundboard…"));
                    }
                    tools.push((actions_open, "Actions…"));
                    tools.push((scripts, "Scripts…"));
                    if view.capabilities.contains(&Capability::Scriptlets) {
                        tools.push((scriptlets, "Scriptlets…"));
                    }
                    tools.push((&mut palette, "Find or route…   Ctrl+K"));
                    shell::tools_menu(ui, &skin, tools, short);
                }
                let right = Rect::from_min_max(Pos2::new(end.min_rect().left(), inner.top()), inner.max);
                let left = Rect::from_min_max(inner.min, Pos2::new(right.left() - 8.0, inner.bottom()));
                let mut row =
                    ui.new_child(egui::UiBuilder::new().max_rect(left).layout(Layout::left_to_right(Align::Center)));
                row.spacing_mut().item_spacing.x = 6.0;
                let compact = shell::tabs_compact(left.width(), shell::tabs_width(&row, &skin, false));
                let fit = shell::rail_fit(left.width(), shell::tabs_width(&row, &skin, compact));
                if fit.emblem {
                    // Its streams are lit while an engine is answering.
                    let on = if text == "Live" { 0.55 } else { 0.08 };
                    let glow = motion.phosphor(egui::Id::new("rail-emblem"), on, 0.2);
                    shell::wordmark(&mut row, &skin, fit.wordmark, glow);
                }
                let tabs_from = row.cursor().min.x;
                shell::segmented(&mut row, &skin, motion, screen, compact, &fit);
                let tabs = Rect::from_min_max(
                    Pos2::new(tabs_from, inner.top()),
                    Pos2::new(row.cursor().min.x, inner.bottom()),
                );
                row.add_space(if fit.tight { 6.0 } else { 14.0 });
                shell::engine_cluster(&mut row, &skin, motion, &text, status.as_ref(), flashing, dsp_warn, fit);
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("title-blocked"), vec![tabs, right]));
            },
        );
        if palette != self.palette.is_some() {
            self.palette = palette.then(crate::palette::Palette::new);
        }
    }

    /// A thin strip under the rail while the engine is away or quiet, or while
    /// its master clock driver asks to be reset.
    fn banner(&mut self, ui: &mut egui::Ui, view: &StoreView, now: Instant) {
        let skin = self.skin();
        let restarting = self.restart_at.is_some_and(|t| now.saturating_duration_since(t) < RESTART_WAIT);
        let master_requests = view.state.as_ref().map_or(0, |s| master_driver_requests(&s.slots, &view.health));
        let (text, action) = match view.conn {
            ConnState::Connecting if restarting => ("Restarting the engine…", None),
            ConnState::Connecting if view.state.is_some() => ("Engine not running", Some(BannerAction::Start)),
            ConnState::Connecting => return, // the powered-off face says it
            ConnState::Reconnecting { .. } if restarting => ("Restarting the engine…", None),
            ConnState::Reconnecting { since } => (
                "Reconnecting…",
                (now.saturating_duration_since(since) >= OFFER_START_AFTER).then_some(BannerAction::Start),
            ),
            ConnState::Live if restarting => ("Restarting the engine…", None),
            ConnState::Live => {
                if view.last_event.is_some_and(|t| now.saturating_duration_since(t) >= QUIET) {
                    ("Engine not responding", None)
                } else if master_requests > 0 {
                    // Its callback drives the engine: it cannot be reopened in place.
                    ("Master clock driver asked to reset", Some(BannerAction::Restart))
                } else if self.waiting_plugins(view) > self.library_told && self.screen != Screen::Library {
                    ("New plugins are waiting", Some(BannerAction::Decide))
                } else {
                    return;
                }
            }
        };
        let ready = self.launcher.ready(now);
        let (mut clicked, mut later) = (None, false);
        egui::Panel::top("banner").frame(egui::Frame::NONE).exact_size(30.0).show_separator_line(false).show(
            ui,
            |ui| {
                let r = ui.max_rect();
                ui.painter().rect_filled(r, egui::CornerRadius::ZERO, skin.ground);
                ui.painter().rect_filled(r, egui::CornerRadius::ZERO, paint::alpha(crate::gear::skins::AMBER, 0.12));
                let inner = Rect::from_min_max(r.min + Vec2::new(16.0, 3.0), r.max - Vec2::new(16.0, 3.0));
                let mut row =
                    ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)));
                let (tr, label) = row.allocate_exact_size(Vec2::new(170.0, 24.0), egui::Sense::hover());
                label.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text));
                paint::etched_text(
                    row.painter(),
                    tr.left_center(),
                    Align2::LEFT_CENTER,
                    text,
                    &skin,
                    crate::gear::skins::AMBER,
                    11.5,
                    true,
                    0.04,
                    1.0,
                );
                if let Some(action) = action {
                    let label = match action {
                        BannerAction::Start => "Start engine",
                        BannerAction::Restart => "Restart engine",
                        BannerAction::Decide => "Decide now",
                    };
                    let pressed = row
                        .add_enabled_ui(ready || action == BannerAction::Decide, |ui| {
                            paint::pill_labeled(ui, label, label, &skin)
                        })
                        .inner
                        .clicked()
                        && (ready || action == BannerAction::Decide);
                    if pressed {
                        clicked = Some(action);
                    }
                    if action == BannerAction::Decide
                        && paint::pill_labeled(&mut row, "Later", "Decide later", &skin).clicked()
                    {
                        later = true;
                    }
                }
            },
        );
        match clicked {
            Some(BannerAction::Start) => {
                if let Err(e) = self.launcher.start(now) {
                    self.notes.error(e, now);
                }
            }
            Some(BannerAction::Restart) => self.send(Edit::RestartEngine),
            Some(BannerAction::Decide) => self.open_library(true),
            None => {}
        }
        if later {
            self.library_told = self.waiting_plugins(view);
        }
    }

    /// No engine has ever answered: the rack is switched off.
    fn powered_off(&mut self, ui: &mut egui::Ui, now: Instant) {
        self.was_off = true;
        let skin = self.skin();
        let ready = self.launcher.ready(now);
        let motion = &mut self.motion;
        let start = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| shell::powered_off(ui, &skin, motion, ready, "Engine not running"))
            .inner;
        if start {
            if let Err(e) = self.launcher.start(now) {
                self.notes.error(e, now);
            }
        }
    }

    /// Shows the matrix or the Devices screen.
    pub fn set_screen(&mut self, screen: Screen) {
        self.screen = screen;
    }

    /// The gear finish chosen in Settings.
    /// How meters and names are shown, and the meter bridge.
    pub fn prefs(&self) -> &crate::prefs::ViewPrefs {
        &self.prefs
    }

    /// Docks the meter bridge back from its own window.
    pub fn close_popout(&mut self) {
        self.prefs.bridge.popped = false;
    }

    /// Restores the preferences saved last time (see [`crate::prefs::PREFS_KEY`]).
    pub fn set_prefs(&mut self, prefs: crate::prefs::ViewPrefs) {
        self.prefs = prefs;
    }

    /// The notes on screen (for tests).
    pub fn notices(&self) -> Vec<String> {
        self.notes.shown().iter().map(|n| n.text.clone()).collect()
    }

    /// This window started the engine (for tests).
    pub fn started_an_engine(&self) -> bool {
        self.launcher.pid().is_some()
    }

    /// The engine's state as last heard (for tests).
    pub fn state(&self) -> Option<&confluence_api::State> {
        self.view.state.as_deref()
    }

    pub fn finish(&self) -> Finish {
        self.finish
    }

    /// Restores the finish saved last time (see [`crate::settings::FINISH_KEY`]).
    pub fn set_finish(&mut self, finish: Finish) {
        self.finish = finish;
    }

    /// Reduce motion (Settings): tweens land at once.
    pub fn set_reduce_motion(&mut self, reduce: bool) {
        self.motion.reduce = reduce;
    }

    pub fn reduce_motion(&self) -> bool {
        self.motion.reduce
    }

    /// The Devices screen in the central panel.
    fn settings_screen(&mut self, ui: &mut egui::Ui) {
        let skin = self.skin();
        let (mut finish, mut reduce) = (self.finish, self.motion.reduce);
        let tail = self.view.state.as_ref().map(|s| s.tail).unwrap_or_default();
        let known = self.view.capabilities.contains(&Capability::EngineSettings);
        if known && self.live() && !self.engine_settings.asked {
            self.engine_settings.asked = true;
            self.worker.send(Edit::EngineSettings(Command::GetEngineSettings));
        }
        let engine = (known && self.live()).then_some(&self.engine_settings);
        let master = self.view.status.as_ref().map(|s| s.master.clone()).unwrap_or_default();
        let (prefs, motion, hotkeys) = (&mut self.prefs, &mut self.motion, &mut self.hotkeys);
        let around = crate::hotkeys::Around {
            state: self.view.state.as_deref(),
            selection: self.selection,
            bound: &self.bound,
            icon: self.tray_icon,
        };
        let edits = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            crate::settings::screen(
                ui,
                &skin,
                &mut finish,
                &mut reduce,
                prefs,
                motion,
                tail,
                engine,
                &master,
                hotkeys,
                &around,
            )
        });
        for e in edits.inner {
            self.send(e);
        }
        self.finish = finish;
        self.motion.reduce = reduce;
    }

    /// The matrix's scroll offset (grid points).
    pub fn matrix_scroll(&self) -> Vec2 {
        self.grid_state.offset
    }

    /// Light travels on the Flow screen (for tests).
    pub fn river_flowing(&self) -> bool {
        self.flow_state.flowing()
    }

    /// How many times the minimap has built its route dots (for tests).
    pub fn minimap_builds(&self) -> usize {
        self.grid_state.mini_dots.builds
    }

    /// The screen shown.
    pub fn screen(&self) -> Screen {
        self.screen
    }

    /// The Apps picker's list of running apps is being read.
    pub fn app_list_running(&self) -> bool {
        self.screen_state.apps.is_some()
    }

    fn devices_screen(&mut self, ui: &mut egui::Ui, view: &StoreView) {
        let editable = self.live();
        let skin = self.skin();
        let palette = self.look.skin.slot_colors.clone();
        self.screen_state.selected = match self.selection {
            Selection::Slot(id) => Some(id),
            _ => None,
        };
        let list = view.state.as_ref().map(|s| s.devices.clone()).unwrap_or_default();
        self.screen_state.undoes = self.undoes_removal();
        let (screen_state, motion, prefs) = (&mut self.screen_state, &mut self.motion, &mut self.prefs);
        let actions = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                paint::ground(ui.painter(), ui.max_rect(), &skin);
                let inner = ui.max_rect().shrink2(Vec2::new(0.0, 0.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                crate::devices_screen::show(
                    &mut child,
                    view,
                    &list,
                    &skin,
                    &palette,
                    screen_state,
                    motion,
                    prefs,
                    editable,
                )
            })
            .inner;
        for a in actions {
            match a {
                crate::devices_screen::ScreenAction::Edit(e) => self.send(e),
                crate::devices_screen::ScreenAction::Select(id) => self.selection = Selection::Slot(id),
            }
        }
    }

    /// Shows the plugin library; `deal` opens its deck.
    pub fn open_library(&mut self, deal: bool) {
        if self.screen != Screen::Library {
            self.library_from = self.screen;
        }
        self.screen = Screen::Library;
        self.library.deal(deal);
    }

    /// The plugin library (for tests and pictures).
    pub fn library_mut(&mut self) -> &mut crate::library::LibraryUi {
        &mut self.library
    }

    fn waiting_plugins(&self, view: &StoreView) -> u32 {
        view.state.as_ref().map_or(0, |s| s.library.undecided)
    }

    /// Asks for the library while a screen shows it and it changed.
    fn follow_library(&mut self, ctx: &egui::Context, view: &StoreView, now: Instant) {
        let known = view.capabilities.contains(&Capability::PluginLibrary) && self.live();
        let Some(state) = view.state.as_ref().filter(|_| known) else { return };
        // Fewer wait than were told of: the next one is news again.
        self.library_told = self.library_told.min(state.library.undecided);
        match self.screen {
            Screen::Library => self.library_told = state.library.undecided,
            Screen::Rack | Screen::Flow => {}
            _ => return,
        }
        if let Some(lib) = self.library.library() {
            crate::photos::follow(ctx, lib);
        }
        match self.library.wants(state.library.revision, now) {
            Ok(()) => self.worker.send(Edit::Library(Command::GetLibrary)),
            Err(Some(wait)) => ctx.request_repaint_after(wait),
            Err(None) => {}
        }
    }

    /// The plugin library: which plugins are scanned and offered.
    fn library_screen(&mut self, ui: &mut egui::Ui, view: &StoreView) {
        let skin = self.skin();
        let live = self.live();
        let status = view.state.as_ref().map(|s| s.library.clone()).unwrap_or_default();
        let known = view.capabilities.contains(&Capability::PluginLibrary);
        let keys = self.palette.is_none() && ui.ctx().memory(|m| m.top_modal_layer().is_none());
        let (library, motion) = (&mut self.library, &mut self.motion);
        let actions = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| library.show(ui, &status, live && known, keys, &skin, motion))
            .inner;
        for a in actions {
            match a {
                crate::library::Action::Send(e) => self.send(e),
                crate::library::Action::Close => self.screen = self.library_from,
                crate::library::Action::Say(text) => self.notes.info(text, Instant::now()),
            }
        }
    }

    /// The Rack screen: the buses' effects on their faceplates.
    fn rack_screen(&mut self, ui: &mut egui::Ui, view: &StoreView) {
        let skin = self.skin();
        let palette = self.palette_colors();
        // The rack shows the bus that is selected anywhere; selecting
        // something else leaves the rack where it is.
        if let (Selection::Slot(id), Some(state)) = (self.selection, &view.state) {
            if state.slots.iter().any(|s| s.id == id && s.is_bus()) {
                self.rack_state.bus = Some(id);
            }
        }
        let mut told = Vec::new();
        let actions = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                paint::ground(ui.painter(), ui.max_rect(), &skin);
                let Some(state) = &view.state else {
                    waiting(ui, &skin);
                    return Vec::new();
                };
                let views = crate::rack_screen::Views {
                    state,
                    meters: view.meters.as_ref(),
                    pending: &self.param_pending,
                    fx_pending: &self.fx_pending,
                    wires_pending: &self.wires_pending,
                    macros: view.capabilities.contains(&Capability::Macros),
                    modulated: &view.modulated,
                    effect_levels: &view.effect_levels,
                    chains: view.capabilities.contains(&Capability::EffectChains),
                    taking: view.capabilities.contains(&Capability::Instruments),
                    loading: self.plugin_loading,
                    palette: &palette,
                    builtins: view.capabilities.contains(&Capability::BuiltinEffects),
                    editable: matches!(self.view.conn, ConnState::Live),
                };
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(ui.max_rect()));
                let known = view.capabilities.contains(&Capability::PluginLibrary);
                let mut stock =
                    crate::rack_screen::stock::Stock::new(&mut self.prefs.rack, self.library.library(), known)
                        .photographing(state.library.photographing.is_some());
                let (rack, lib) = (&mut self.rack_state, &mut stock);
                let actions = crate::rack_screen::show(&mut child, &views, &skin, rack, lib, &mut self.motion);
                told = stock.commands;
                actions
            })
            .inner;
        for c in told {
            if let Command::StarPlugins { paths, on } = &c {
                self.library.starred(paths, *on);
            }
            self.send(Edit::Library(c));
        }
        for a in actions {
            match a {
                crate::rack_screen::RackAction::Edit(e) => self.send(e),
                crate::rack_screen::RackAction::Select(id) => self.selection = Selection::Slot(id),
            }
        }
    }

    /// The Flow screen: the signal path as a graph, the issues the state shows,
    /// and the outputs ranked by health.
    fn flow_screen(&mut self, ui: &mut egui::Ui, view: &StoreView) {
        let editable = self.live();
        let skin = self.skin();
        let palette = self.palette_colors();
        let selection = self.selection;
        let actions = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                paint::ground(ui.painter(), ui.max_rect(), &skin);
                let Some(state) = &view.state else {
                    waiting(ui, &skin);
                    return Vec::new();
                };
                // Levels from an engine that has gone quiet are old: nothing
                // may seem to flow.
                let heard = editable && view.last_event.is_some_and(|t| t.elapsed() < QUIET);
                let shown = self.pending.shown(&state.points);
                let pads = if self.soundboard_open { &state.soundboard.pads[..] } else { &[] };
                let of = |p: &confluence_api::SoundPad| p.shortcut.as_deref().and_then(crate::soundboard::shortcut_key);
                let taken: Vec<Key> = pads.iter().filter_map(of).collect();
                let known = view.capabilities.contains(&Capability::PluginLibrary);
                let stock = crate::rack_screen::stock::Stock::new(&mut self.prefs.rack, self.library.library(), known);
                let views = crate::flow::Views {
                    state,
                    points: &shown,
                    health: &view.health,
                    meters: view.meters.as_ref().filter(|_| heard),
                    effect_levels: if heard { &view.effect_levels } else { &[] },
                    loads: if heard { &view.effect_loads } else { &[] },
                    notes: if heard { &view.notes } else { &[] },
                    pending: &self.param_pending,
                    fx_pending: &self.fx_pending,
                    palette: &palette,
                    selection,
                    editable,
                    patching: view.capabilities.contains(&Capability::Patching),
                    taking: view.capabilities.contains(&Capability::Instruments),
                    builtins: view.capabilities.contains(&Capability::BuiltinEffects),
                    places: &self.prefs.layout.flow,
                    hidden: &self.prefs.layout.hidden,
                    shelf: self.prefs.layout.flow_shelf,
                    library: &stock,
                    taken: &taken,
                    silent: self.palette.is_some(),
                };
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(ui.max_rect()));
                crate::flow::show(&mut child, &views, &skin, &mut self.flow_state, &mut self.motion)
            })
            .inner;
        for a in actions {
            match a {
                crate::flow::FlowAction::Edit(e) => self.send(e),
                crate::flow::FlowAction::Together { label, edits } => self.send_together(label, edits),
                crate::flow::FlowAction::Select(s) => self.selection = s,
                crate::flow::FlowAction::Rack(bus) => {
                    self.selection = Selection::Slot(bus);
                    self.rack_state.bus = Some(bus);
                    self.screen = Screen::Rack;
                }
                crate::flow::FlowAction::Devices => self.screen = Screen::Devices,
                crate::flow::FlowAction::Places(p) => self.prefs.layout.flow = p,
                crate::flow::FlowAction::Hidden(h) => self.prefs.layout.hidden = h,
                crate::flow::FlowAction::TakeAway(pos) if self.undoes_removal() => {
                    self.send(Edit::ClearPosition { pos });
                }
                // Its routes are gone for good: the question is on its card.
                crate::flow::FlowAction::TakeAway(_) => self.screen = Screen::Devices,
                crate::flow::FlowAction::Shelf(on) => self.prefs.layout.flow_shelf = on,
                crate::flow::FlowAction::Used(key) => {
                    use crate::rack_screen::stock::Library;
                    self.prefs.rack.used(&key);
                }
            }
        }
    }

    /// Moves the show to `at` in the setlist.
    fn go(&mut self, view: &StoreView, at: crate::stage::Pos) {
        let Some(state) = &view.state else { return };
        if let Some((song, part)) = crate::stage::names(&state.setlist.songs, at) {
            self.stage.ask(song, part, Instant::now());
            self.send(Edit::SetSongPart { song: song.to_string(), part: part.to_string() });
        }
    }

    /// The Stage screen's keys. A held key moves once: a pedal kept down must
    /// not run through the set.
    fn stage_keys(&mut self, ui: &egui::Ui, view: &StoreView) {
        let ctx = ui.ctx();
        let taken = ctx.text_edit_focused() || ctx.memory(|m| m.top_modal_layer().is_some());
        let (Some(state), true) = (&view.state, self.live() && self.palette.is_none() && !taken) else { return };
        // A key tabbed to, or a slider, has Space and the arrows.
        let focused = ctx.memory(|m| m.focused().is_some());
        let pads = &state.soundboard.pads;
        let plays = |k: Key| {
            let of = |p: &confluence_api::SoundPad| p.shortcut.as_deref().and_then(crate::soundboard::shortcut_key);
            self.soundboard_open && pads.iter().any(|p| of(p) == Some(k))
        };
        let pressed: Vec<Key> = ui.input(|i| {
            let first = |e: &egui::Event| match e {
                egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. }
                    if !(modifiers.ctrl || modifiers.alt || modifiers.command) =>
                {
                    Some(*key)
                }
                _ => None,
            };
            i.events.iter().filter_map(first).collect()
        });
        let theirs = |k: Key| focused && matches!(k, Key::Space | Key::ArrowLeft | Key::ArrowRight);
        let moves: Vec<_> =
            pressed.into_iter().filter(|k| !theirs(*k) && !plays(*k)).filter_map(crate::stage::key_move).collect();
        for m in moves {
            let from = self.stage.from(&state.setlist);
            if let Some(to) = crate::stage::target(&state.setlist.songs, from, m) {
                self.go(view, to);
            }
        }
    }

    /// The Stage screen: the show, for whoever is performing it.
    fn stage_screen(&mut self, ui: &mut egui::Ui, view: &StoreView, full: bool) {
        let skin = self.skin();
        let editable = self.live();
        let (st, motion) = (&mut self.stage, &mut self.motion);
        let actions = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| match &view.state {
                Some(state) => crate::stage::show(ui, state, view.meters.as_ref(), st, &skin, motion, editable, full),
                None => {
                    paint::ground(ui.painter(), ui.max_rect(), &skin);
                    let (c, ink) = (ui.max_rect().center(), skin.ground_ink);
                    let text = "Waiting for the engine\u{2026}";
                    paint::etched_text(ui.painter(), c, Align2::CENTER_CENTER, text, &skin, ink, 13.0, false, 0.0, 0.7);
                    Vec::new()
                }
            })
            .inner;
        for a in actions {
            match a {
                crate::stage::StageAction::Go(at) => self.go(view, at),
                crate::stage::StageAction::OpenActions => self.actions_open = true,
                crate::stage::StageAction::FullScreen(on) => {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
                }
            }
        }
    }

    /// The Pairing screen. The lists change from the other machine, so they are
    /// asked for again once a second while it is open.
    fn pairing_screen(&mut self, ui: &mut egui::Ui, view: &StoreView) {
        let now = Instant::now();
        // One poll at a time, and slower once the engine has refused: its
        // answers wake us, so the screen never needs a forever repaint.
        if self.pairing_state.outstanding == 0 && self.pairing_state.next_refresh.is_none_or(|t| now >= t) {
            let wait = if self.pairing_state.error.is_some() { Duration::from_secs(5) } else { Duration::from_secs(1) };
            self.pairing_state.next_refresh = Some(now + wait);
            if view.state.is_some() {
                let found = view.capabilities.contains(&Capability::NetworkReach).then_some(Command::ListFoundPeers);
                for cmd in [Command::Identity, Command::ListPairings, Command::ListPaired].into_iter().chain(found) {
                    self.pairing_state.outstanding += 1;
                    self.send(Edit::Pairing(cmd));
                }
            }
        }
        if let Some(t) = self.pairing_state.next_refresh {
            ui.ctx().request_repaint_after(t.saturating_duration_since(now));
        }
        let skin = self.skin();
        let peers = view.state.as_ref().map(|s| s.peers.clone()).unwrap_or_default();
        let actions = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| crate::pairing_screen::show(ui, &skin, &mut self.pairing_state, &peers))
            .inner;
        for a in actions {
            match a {
                crate::pairing_screen::Action::Send(cmd) => {
                    self.pairing_state.outstanding += 1;
                    self.send(Edit::Pairing(cmd));
                }
            }
            // The lists just changed: ask again at once.
            self.pairing_state.next_refresh = None;
        }
    }

    fn side_panels(&mut self, ui: &mut egui::Ui, view: &StoreView, _now: Instant) {
        if !self.inspector_open {
            return;
        }
        let editable = self.live();
        let point = match self.selection {
            Selection::Cell { input, output } => self.point(input, output),
            _ => None,
        };
        let selection = self.selection;
        // A zone's size, and its routes.
        let zone = match selection {
            Selection::Zone { .. } => self.layout().and_then(|l| Zone::of(&l, &selection)).map(|z| {
                let n = z.routes(&self.shown_points()).len();
                (z, n)
            }),
            _ => None,
        };
        let can_paste = self.clip.is_some();
        let mut zone_op = None;
        // Only the inspected slot's history is copied, once per frame.
        let history = match selection {
            Selection::Slot(id) => self.store.history_of(id),
            _ => None,
        };
        let look = &self.look;
        let skin = self.skin();
        let motion = &mut self.motion;
        let actions = egui::Panel::right("inspector")
            .frame(egui::Frame::NONE)
            .resizable(true)
            .default_size(rack_panel_width(ui.ctx().content_rect().width()))
            .show_separator_line(false)
            .show(ui, |ui| {
                let r = ui.max_rect();
                // The panel keeps its width: its content is laid out in a child.
                ui.expand_to_include_rect(r);
                paint::ground(ui.painter(), r, &skin);
                paint::seam(
                    ui.painter(),
                    Pos2::new(r.left() + 0.5, r.top()),
                    Pos2::new(r.left() + 0.5, r.bottom()),
                    &skin,
                );
                desk::set_folds(ui.ctx(), &self.prefs.sections);
                let reveal = shell::reveal(motion, Id::new("inspector-reveal"));
                let (l1, l2) = view
                    .state
                    .as_ref()
                    .map(|s| match &zone {
                        Some((z, n)) => crate::zone::header(z, *n),
                        None => crate::inspector::header(s, &selection, point.as_ref()),
                    })
                    .unwrap_or_else(|| ("NO ENGINE".into(), "WAITING\u{2026}".into()));
                let oled = Rect::from_min_size(r.min + Vec2::new(16.0, 14.0), Vec2::new(r.width() - 32.0, 52.0));
                paint::oled(ui.painter(), oled, &skin, &l1, &l2, skin.muted(crate::gear::skins::OLED_CYAN));
                let body =
                    Rect::from_min_max(Pos2::new(r.left() + 16.0, oled.bottom() + 16.0), r.max - Vec2::new(12.0, 8.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body));
                child.set_opacity(reveal);
                egui::ScrollArea::vertical()
                    .show(&mut child, |ui| {
                        if let Some((_, n)) = &zone {
                            ui.add_enabled_ui(editable, |ui| zone_op = crate::zone::panel(ui, *n > 0, can_paste));
                        }
                        match selection {
                            Selection::Cell { input, output } => {
                                crate::inspector::route_head(ui, view, look, input, output, &skin, motion)
                            }
                            Selection::Slot(id) => crate::inspector::slot_head(ui, view, look, id, &skin, motion),
                            _ => {}
                        }
                        let plugin_ui =
                            crate::inspector::PluginUi { pending: &self.param_pending, loading: self.plugin_loading };
                        crate::inspector::show(
                            ui,
                            view,
                            look,
                            &selection,
                            point,
                            history.as_ref(),
                            editable,
                            &plugin_ui,
                            &mut self.monitor,
                        )
                    })
                    .inner
            })
            .inner;
        let folds = desk::folds(ui.ctx());
        if *folds != self.prefs.sections {
            self.prefs.sections = (*folds).clone();
        }
        if let Some(op) = zone_op {
            let ctx = ui.ctx().clone();
            self.zone_op(&ctx, op);
        }
        for a in actions {
            match a {
                crate::inspector::Action::Edit(e) => self.send(e),
                crate::inspector::Action::RemoveSlot(id) => self.confirm_remove = Some(id),
                crate::inspector::Action::Unfold { input, key } => {
                    let l = &mut self.prefs.layout;
                    if input { &mut l.folded_inputs } else { &mut l.folded_outputs }.remove(&key);
                }
                crate::inspector::Action::OpenInRack(bus) => {
                    self.rack_state.bus = Some(bus);
                    self.screen = Screen::Rack;
                }
                crate::inspector::Action::PickPlugin(bus) => {
                    self.picker = Some(crate::plugins::Picker { bus, filter: String::new() })
                }
            }
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context, view: &StoreView) {
        if let (true, Some(state)) = (self.scripts_open, view.state.as_ref()) {
            let editable = self.live();
            let scripts = &mut self.scripts;
            let edits =
                desk::window(ctx, "Scripts", Icon::Tag, &mut self.scripts_open, 0, Vec2::new(520.0, 220.0), |ui| {
                    crate::scripts::show(ui, state, scripts, editable)
                })
                .unwrap_or_default();
            for e in edits {
                self.send(e);
            }
        }
        if !view.capabilities.contains(&Capability::Scriptlets) {
            self.scriptlets_open = false;
        }
        if let (true, Some(state)) = (self.scriptlets_open, view.state.as_ref()) {
            let editable = self.live();
            let skin = self.skin();
            let edits = desk::window(
                ctx,
                "Scriptlets",
                Icon::Chip,
                &mut self.scriptlets_open,
                1,
                Vec2::new(520.0, 320.0),
                |ui| crate::scriptlets::show(ui, state, &skin, editable),
            )
            .unwrap_or_default();
            for e in edits {
                self.send(e);
            }
        }
        if !view.capabilities.contains(&Capability::Soundboard) {
            self.soundboard_open = false;
        }
        if let (true, Some(state)) = (self.soundboard_open, view.state.as_ref()) {
            let editable = self.live();
            let skin = self.skin();
            let sb = &mut self.soundboard;
            let edits = desk::window(
                ctx,
                "Soundboard",
                Icon::Pads,
                &mut self.soundboard_open,
                2,
                Vec2::new(600.0, 330.0),
                |ui| crate::soundboard::show(ui, state, sb, &skin, editable),
            )
            .unwrap_or_default();
            for e in edits {
                self.send(e);
            }
        }
        if let (true, Some(state)) = (self.actions_open, view.state.as_ref()) {
            let editable = self.live();
            let skin = self.skin();
            let actions = &mut self.actions;
            let edits =
                desk::window(ctx, "Actions", Icon::Key, &mut self.actions_open, 3, Vec2::new(560.0, 420.0), |ui| {
                    crate::actions::show(ui, state, actions, &skin, editable)
                })
                .unwrap_or_default();
            for e in edits {
                self.send(e);
            }
        }
        if let (Some(picker), Some(state)) = (self.picker.as_mut(), view.state.as_ref()) {
            let builtins = view.capabilities.contains(&Capability::BuiltinEffects);
            match crate::plugins::show(ctx, state, picker, builtins) {
                Some(crate::plugins::Choice::Load(edit)) => {
                    self.picker = None;
                    self.send(edit);
                }
                Some(crate::plugins::Choice::Close) => self.picker = None,
                None => {}
            }
        }
        let Some(id) = self.confirm_remove else { return };
        let Some(state) = &view.state else { return };
        let Some(slot) = state.slots.iter().find(|s| s.id == id) else {
            self.confirm_remove = None;
            return;
        };
        let routes = crate::inspector::routes_of(state, slot);
        let mut choice = None;
        let modal = egui::Modal::new(Id::new("confirm-remove")).show(ctx, |ui| {
            ui.label(format!("Remove {}? Its {routes} routes are removed too.", slot.name));
            ui.horizontal(|ui| {
                if ui.add(desk::key("Remove").lit(crate::gear::skins::RED, true)).clicked() {
                    choice = Some(true);
                }
                if ui.add(desk::key("Cancel")).clicked() {
                    choice = Some(false);
                }
            });
        });
        if modal.should_close() && choice.is_none() {
            choice = Some(false);
        }
        match choice {
            Some(true) => {
                self.confirm_remove = None;
                self.send(Edit::RemoveSlot { id });
            }
            Some(false) => self.confirm_remove = None,
            None => {}
        }
    }

    fn matrix(&mut self, ui: &mut egui::Ui, view: &StoreView) {
        let editable = self.live();
        let skin = self.skin();
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            if self.look.has_image("background") {
                self.look.paint_surface(ui.painter(), ui.max_rect(), "background", self.look.skin.colors.background);
            } else {
                paint::ground(ui.painter(), ui.max_rect(), &skin);
            }
            let reveal = shell::reveal(&mut self.motion, Id::new("matrix-reveal"));
            let Some(state) = &view.state else {
                paint::etched_text(
                    ui.painter(),
                    ui.max_rect().center(),
                    Align2::CENTER_CENTER,
                    "Waiting for the engine…",
                    &skin,
                    skin.ground_ink,
                    13.0,
                    false,
                    0.0,
                    0.7,
                );
                return;
            };
            if state.slots.is_empty() {
                paint::etched_text(
                    ui.painter(),
                    ui.max_rect().center(),
                    Align2::CENTER_CENTER,
                    "No slots yet: add a device on the Devices screen",
                    &skin,
                    skin.ground_ink,
                    13.0,
                    false,
                    0.0,
                    0.7,
                );
                return;
            }
            let mut inner = ui.max_rect().shrink(8.0);
            // Too low a window keeps its rows: the strips' menus have it all.
            let short = inner.height() < VIEW_BAR_FROM;
            let bar = inner.with_max_y(inner.top() + grid_view::VIEW_BAR);
            if !short {
                inner.min.y = bar.bottom() + 4.0;
            }
            self.matrix_area = inner.size() - grid_view::Margin::of(inner.size()).size();
            let mut layout = self.grid_of(state, self.cell);
            if self.cell_auto {
                let of = |a: &crate::matrix::Axis| (a.len, a.bands.len());
                let fit = roomy_cell(self.matrix_area, of(&layout.rows), of(&layout.cols));
                if fit != self.cell {
                    self.cell = fit;
                    layout = self.grid_of(state, fit);
                }
            }
            // A selected route whose band was folded becomes the folded cell's
            // block, and a block whose bands were unfolded becomes what its line now holds.
            if let Some((r, c)) = selection_cell(&layout, &self.selection) {
                let stale = match self.selection {
                    Selection::Cell { .. } => layout.folded(r, c),
                    Selection::Block { .. } => selection_at(&layout, r, c) != Some(self.selection),
                    _ => false,
                };
                if let Some(s) = selection_at(&layout, r, c).filter(|_| stale) {
                    self.selection = s;
                }
            }
            // A band's default colour is its position's, as on the cards.
            let by_slot: HashMap<u32, u32> = state
                .positions
                .iter()
                .flat_map(|p| p.slots.iter().map(move |s| (*s, crate::devices_screen::position_palette(p.pos))))
                .collect();
            for band in layout.rows.bands.iter_mut().chain(layout.cols.bands.iter_mut()) {
                if let Some(n) = by_slot.get(&band.slot) {
                    band.palette = *n;
                }
            }
            let by_point: HashMap<(u32, u32), &PointState> =
                state.points.iter().map(|p| ((p.input, p.output), p)).collect();
            let pending = &self.pending;
            let lookup = |p: (u32, u32)| (pending.effective(p, by_point.get(&p).copied()), pending.is_pending(p));
            // Routes that appeared since last frame pop in.
            let routed: HashSet<(u32, u32)> = state.points.iter().map(|p| (p.input, p.output)).collect();
            let fresh: HashSet<(u32, u32)> = routed.difference(&self.routes_seen).copied().collect();
            if !fresh.is_empty() || routed.len() != self.routes_seen.len() {
                self.grid_state.routes_version += 1;
            }
            self.routes_seen = routed;
            let scoped = view.capabilities.contains(&Capability::SceneRoutes);
            self.grid_state.recall_safe = scoped.then(|| state.recall_safe.clone());
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
            child.set_opacity(reveal);
            let mut asked = grid_view::GridActions::default();
            if !short {
                grid_view::view_bar(ui, bar, &layout.view, &skin, &mut asked);
            }
            let actions = grid_view::show(
                &mut child,
                &layout,
                &self.look,
                &skin,
                &mut self.motion,
                &mut self.grid_state,
                &lookup,
                &self.selection,
                &fresh,
                &self.routes_seen,
                editable,
                view.meters.as_ref(),
            );
            if let Some(z) = actions.zoom {
                self.cell = z.clamp(crate::matrix::CELL_MIN, crate::matrix::CELL_MAX);
                self.cell_auto = false;
            }
            if let Some(s) = actions.select {
                self.selection = s;
            }
            for e in actions.edits {
                self.send(e);
            }
            if let Some(op) = actions.zone_op {
                self.zone_op(ui.ctx(), op);
            }
            let l = &mut self.prefs.layout;
            for (input, key) in actions.fold {
                crate::arrange::toggle(if input { &mut l.folded_inputs } else { &mut l.folded_outputs }, &key);
            }
            for (input, key, to) in actions.moves {
                let axis = if input { &layout.rows } else { &layout.cols };
                let saved = if input { &mut l.matrix_inputs } else { &mut l.matrix_outputs };
                *saved = axis.moved(saved, &key, to);
            }
            if let Some((keys, open)) = actions.open_run {
                for k in keys {
                    if open {
                        l.open_chains.insert(k);
                    } else {
                        l.open_chains.remove(&k);
                    }
                }
            }
            if let Some(ends) = asked.chain_ends.or(actions.chain_ends) {
                l.chain_ends = ends;
            }
            if let Some(out) = asked.leave_out_hidden.or(actions.leave_out_hidden) {
                l.leave_out_hidden = out;
            }
            if let Some((input, fold)) = actions.fold_all {
                let axis = if input { &layout.rows } else { &layout.cols };
                let set = if input { &mut l.folded_inputs } else { &mut l.folded_outputs };
                for b in &axis.bands {
                    if fold {
                        set.insert(b.key.clone());
                    } else {
                        set.remove(&b.key);
                    }
                }
            }
        });
    }

    fn keyboard(&mut self, ui: &mut egui::Ui, view: &StoreView) {
        if self.palette.is_some() || ui.ctx().memory(|m| m.focused().is_some()) {
            return; // the palette, a text field or a slider has the keys
        }
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            self.selection = Selection::None;
            return;
        }
        let (Some(state), true) = (&view.state, self.live()) else {
            return;
        };
        let layout = self.grid_of(state, self.cell);
        // A route inside a chain shown by its ends is selected, but not seen:
        // the arrows lead away from it and the other keys leave it alone.
        let hidden = selection_cell(&layout, &self.selection).is_none();
        let Some(at) = crate::matrix::keys_from(&layout, &state.slots, &self.selection) else {
            return;
        };
        let clipboard = ui.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Copy => Some(crate::zone::Op::Copy),
                egui::Event::Cut => Some(crate::zone::Op::Cut),
                egui::Event::Paste(_) => Some(crate::zone::Op::Paste),
                _ => None,
            })
        });
        if let Some(op) = clipboard {
            self.zone_op(ui.ctx(), op);
        }
        let stretch = ui.input(|i| i.modifiers.shift);
        let (fine, keys, moves) = ui.input(|i| {
            let pressed: Vec<Key> = CELL_KEYS.iter().map(|(k, _)| *k).filter(|k| i.key_pressed(*k)).collect();
            let (keys, fine) = cell_keys(&pressed, i.modifiers);
            let moves: Vec<(i32, i32)> = [
                (Key::ArrowUp, (-1, 0)),
                (Key::ArrowDown, (1, 0)),
                (Key::ArrowLeft, (0, -1)),
                (Key::ArrowRight, (0, 1)),
            ]
            .into_iter()
            .filter(|(k, _)| i.key_pressed(*k))
            .map(|(_, d)| d)
            .collect();
            (fine, if hidden { Vec::new() } else { keys }, moves)
        });
        // Keys act on a route; a folded cell's block has none to act on.
        if let Selection::Cell { input, output } = self.selection {
            for key in &keys {
                let cur = self.point(input, output);
                if let Some(e) = key_edit((input, output), cur.as_ref(), *key, fine) {
                    self.send(e);
                }
            }
        }
        if let Selection::Zone { .. } = self.selection {
            use crate::zone::Op;
            let any = Zone::of(&layout, &self.selection).is_some_and(|z| {
                let at = self.shown_points();
                z.inputs.iter().any(|i| z.outputs.iter().any(|o| at(*i, *o).is_some()))
            });
            for key in keys {
                let step = crate::matrix::step(fine);
                let op = match key {
                    // Space patches an empty zone, and empties a patched one.
                    CellKey::Toggle if any => Op::Clear,
                    CellKey::Toggle => Op::OneToOne,
                    CellKey::Up => Op::Nudge(step),
                    CellKey::Down => Op::Nudge(-step),
                    CellKey::Mute => Op::Mute,
                    CellKey::Invert => Op::Invert,
                    CellKey::Remove => Op::Clear,
                };
                self.zone_op(ui.ctx(), op);
            }
        }
        if let Some(&(dr, dc)) = moves.last() {
            let next = move_selection(&layout, at, dr, dc);
            if let Some(to) = next.and_then(|(r, c)| layout.point(r, c)).filter(|_| stretch) {
                self.selection = crate::matrix::stretched(&self.selection, to);
            } else if let Some(s) = next.and_then(|(r, c)| selection_at(&layout, r, c)).filter(|_| !stretch) {
                self.selection = s;
            }
        }
    }

    fn notifications(&mut self, ctx: &egui::Context, view: &StoreView, now: Instant) {
        let skin = self.skin();
        let notices = view.state.as_ref().map(|s| s.notices.clone()).unwrap_or_default();
        let shown = self.notes.shown();
        let dismiss = shell::toasts(ctx, &skin, &mut self.motion, &shown, &notices, &mut self.notices_seen, now);
        if let Some(id) = dismiss {
            self.notes.dismiss(id);
        }
    }
}

impl eframe::App for ConfluenceApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
    }

    /// The icon and the hotkeys go with the window, not when Windows notices.
    fn on_exit(&mut self) {
        self.tray = None;
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string(INSPECTOR_KEY, self.inspector_open.to_string());
        storage.set_string(crate::settings::FINISH_KEY, self.finish.name().to_string());
        storage.set_string(crate::settings::REDUCE_MOTION_KEY, self.motion.reduce.to_string());
        storage.set_string(crate::prefs::PREFS_KEY, self.prefs.to_storage());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_follows_the_connection() {
        let now = Instant::now();
        assert_eq!(badge(&ConnState::Connecting, None, now), "Connecting…");
        assert_eq!(badge(&ConnState::Live, Some(now), now), "Live");
        let since = now - Duration::from_secs(12);
        assert_eq!(badge(&ConnState::Reconnecting { since }, Some(since), now), "Reconnecting (12 s)");
    }

    #[test]
    fn the_badge_reports_a_quiet_engine_as_not_responding() {
        let now = Instant::now();
        let quiet = now - Duration::from_millis(2500);
        assert_eq!(badge(&ConnState::Live, Some(quiet), now), "Not responding");
        assert_eq!(badge(&ConnState::Live, Some(now - Duration::from_millis(500)), now), "Live");
    }

    /// Without a repaint nothing would notice an engine going quiet: the window
    /// must look again when "Not responding" could become true.
    #[test]
    fn a_live_engine_is_rechecked_when_it_could_go_quiet() {
        let now = Instant::now();
        let heard = now - Duration::from_millis(500);
        let wait = next_check(&ConnState::Live, Some(heard), now).unwrap();
        assert!(wait >= Duration::from_millis(1500) && wait <= Duration::from_millis(1700), "{wait:?}");
        let quiet = now - Duration::from_secs(5);
        assert!(
            next_check(&ConnState::Live, Some(quiet), now).unwrap() <= Duration::from_millis(500),
            "keeps the badge's timer moving"
        );
        assert_eq!(next_check(&ConnState::Connecting, None, now), Some(Duration::from_millis(500)));
    }

    #[test]
    fn gain_keys_step_by_one_db_and_alt_makes_them_fine() {
        use egui::Modifiers;
        let shift = Modifiers { shift: true, ..Default::default() };
        let alt = Modifiers { alt: true, ..Default::default() };
        let ctrl = Modifiers { ctrl: true, command: true, ..Default::default() };
        assert_eq!(cell_keys(&[Key::Plus], shift), (vec![CellKey::Up], false), "typing + needs Shift: still 1 dB");
        assert_eq!(cell_keys(&[Key::Equals], Modifiers::NONE), (vec![CellKey::Up], false));
        assert_eq!(cell_keys(&[Key::Plus, Key::Equals], shift), (vec![CellKey::Up], false), "one step, not two");
        assert_eq!(cell_keys(&[Key::Minus], alt), (vec![CellKey::Down], true));
        assert_eq!(cell_keys(&[Key::Equals], ctrl), (vec![], false), "Ctrl+= is zoom, not gain");
        assert_eq!(cell_keys(&[Key::M, Key::Space], Modifiers::NONE), (vec![CellKey::Toggle, CellKey::Mute], false));
    }

    /// After a reconnect the engine's snapshot is the truth: edits pending
    /// against the old connection (or an engine that restarted at version 0)
    /// would otherwise stay outlined forever.
    #[test]
    fn a_fresh_snapshot_is_noticed_once() {
        let mut seen = 1;
        assert!(!fresh_snapshot(&mut seen, 1));
        assert!(fresh_snapshot(&mut seen, 2));
        assert!(!fresh_snapshot(&mut seen, 2));
    }

    #[test]
    fn a_startup_failure_explains_itself() {
        let text = startup_error_text(&"no suitable graphics adapter");
        assert!(text.contains("no suitable graphics adapter"), "{text}");
        assert!(text.contains("audio"), "says that audio is unaffected: {text}");
    }

    #[test]
    fn meters_repaint_only_while_they_are_on_screen() {
        let pace = Duration::from_millis(33);
        assert_eq!(repaint_for(Update::Meters, false, None), Repaint::Skip, "Settings shows no meters");
        assert_eq!(repaint_for(Update::Meters, false, Some(pace)), Repaint::After(pace), "the Devices screen does");
        assert_eq!(repaint_for(Update::State, false, None), Repaint::Now);
        assert_eq!(repaint_for(Update::Telemetry, false, None), Repaint::After(TELEMETRY_REPAINT));
        assert_eq!(repaint_for(Update::Telemetry, true, None), Repaint::Now);
    }

    #[test]
    fn telemetry_repaints_slowly_unless_live_graphs_are_shown() {
        assert_eq!(telemetry_repaint(false), Some(TELEMETRY_REPAINT), "top-bar figures: a few times a second");
        assert_eq!(telemetry_repaint(true), None, "live graphs: every sample");
        assert!(TELEMETRY_REPAINT >= Duration::from_millis(200));
    }

    #[test]
    fn xruns_flash_again_after_an_engine_restart() {
        let t0 = Instant::now();
        let seen = track_xruns((50, None), 50, t0);
        assert_eq!(seen, (50, None), "no new xruns: no flash");
        let restarted = track_xruns(seen, 0, t0);
        assert_eq!(restarted, (0, None), "a restarted engine counts from 0 again");
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(track_xruns(restarted, 3, t1), (3, Some(t1)), "new xruns flash");
    }

    #[test]
    fn flags_come_from_the_command_line() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(flag(&args(&["--pipe", "lab"]), "--pipe"), Some("lab".into()));
        assert_eq!(flag(&args(&["--skin=C:/skins/x", "--pipe", "lab"]), "--skin"), Some("C:/skins/x".into()));
        assert_eq!(flag(&args(&["--pipe", "lab"]), "--skin"), None);
        assert_eq!(flag(&args(&["--pipe"]), "--pipe"), None);
    }

    #[test]
    fn the_rack_panel_is_narrower_on_a_small_window() {
        assert_eq!(rack_panel_width(1920.0), 320.0);
        assert_eq!(rack_panel_width(520.0), 220.0);
        assert!((rack_panel_width(1200.0) - 264.0).abs() < 1e-3);
    }

    #[test]
    fn master_driver_requests_count_only_the_master_slot() {
        let slot = |id: u32, role: ClockRole| SlotState {
            id,
            name: format!("s{id}"),
            device: "asio:x".into(),
            role,
            online: true,
            first_input: 0,
            inputs: 2,
            first_output: 0,
            outputs: 2,
            color: None,
            input_names: Vec::new(),
            output_names: Vec::new(),
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
        };
        let health = |id: u32, requests: u64| SlotHealth {
            id,
            underruns: 0,
            overruns: 0,
            fill_frames: 0.0,
            target_frames: 0.0,
            device_ppm: 0.0,
            correction_ppm: 0.0,
            device_lost: false,
            device_faults: 0,
            driver_requests: requests,
            attached: None,
            idle_note: None,
            net: None,
        };
        let slots = [slot(1, ClockRole::Soft), slot(2, ClockRole::Master)];
        assert_eq!(
            master_driver_requests(&slots, &[health(1, 9), health(2, 0)]),
            0,
            "a soft device's requests are handled by reopening it"
        );
        assert_eq!(master_driver_requests(&slots, &[health(1, 0), health(2, 2)]), 2);
        assert_eq!(master_driver_requests(&slots, &[]), 0, "no health yet");
    }

    #[test]
    fn fit_picks_the_cell_that_shows_the_whole_grid() {
        assert_eq!(fit_cell(Vec2::new(800.0, 600.0), (20, 0), (30, 0)), 26.0, "limited by the width: 800 / 30");
        let strips = crate::matrix::SEP * 4.0;
        assert_eq!(
            fit_cell(Vec2::new(800.0 + strips, 600.0), (20, 1), (30, 4)),
            26.0,
            "the separator strips take their room first"
        );
        assert_eq!(fit_cell(Vec2::new(800.0, 200.0), (20, 0), (10, 0)), 12.0, "clamped at the minimum");
        assert_eq!(fit_cell(Vec2::new(8000.0, 6000.0), (2, 0), (2, 0)), crate::matrix::CELL_MAX);
        assert_eq!(fit_cell(Vec2::new(800.0, 600.0), (0, 0), (5, 0)), crate::matrix::CELL_DEFAULT);
        assert_eq!(roomy_cell(Vec2::new(800.0, 600.0), (64, 2), (64, 2)), 30.0, "a large one scrolls");
        assert_eq!(roomy_cell(Vec2::new(8000.0, 6000.0), (2, 1), (2, 1)), 44.0, "a small one does not sprawl");
    }
}
