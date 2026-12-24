//! The Confluence Control API: typed, versioned requests and responses, plus
//! length-prefixed `postcard` framing used on the named pipe and in the journal.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

pub mod chain;
pub mod library;
pub mod macros;
pub mod notes;
pub mod positions;
mod state;
pub mod taper;
pub mod travel;
pub use chain::*;
pub use library::*;
pub use macros::*;
pub use notes::*;
pub use positions::*;
pub use state::diff;

/// Protocol version. Bump the major part for incompatible changes.
pub const API_VERSION: u16 = 33;

/// The oldest protocol this build speaks. The pipe serves any client in
/// `MIN_API_VERSION..=API_VERSION` (a newer engine for an older client) and
/// replies at the client's own version; the journal replays older ones too.
/// A version belongs in the window only while every command it could send still
/// gets a reply its enum can decode (commands and responses are append-only).
pub const MIN_API_VERSION: u16 = 13;

/// A feature an engine may have. A client relies on one only when the engine
/// lists it in [`Welcome`]; unknown ones are ignored, so adding one is
/// compatible.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Capability {
    /// Live meters (`SubscribeMeters`).
    Meters,
    /// CLAP and VST3 plugin hosting on insert buses.
    Plugins,
    /// Scenes: save, morph and recall.
    Scenes,
    /// Luau scripts.
    Scripts,
    /// MIDI inputs, learn and bindings.
    Midi,
    /// RTP/UDP audio to and from other engines.
    NetworkAudio,
    /// Read-only audio taps over shared memory (`CreateTap`).
    AudioTap,
    /// Scriptlets: Luau MIDI processors chained on the MIDI input path.
    Scriptlets,
    /// The soundboard: clip pads mixed into their own matrix input channels.
    Soundboard,
    /// First-party built-in effects loaded with `LoadBuiltin`.
    BuiltinEffects,
    /// Start-up settings (rate, block, network reach) kept by the engine.
    EngineSettings,
    /// Undo and redo, and several edits as one step (`Batch`).
    History,
    /// Scenes that restore which routes exist, and channels safe from recall.
    SceneRoutes,
    /// Chains of effects on insert buses, per-effect bypass, and presets.
    EffectChains,
    /// Macros and modulators on insert buses, and MIDI controls bound to
    /// effect parameters, macros and bypass.
    Macros,
    /// Engines found on the LAN with their fingerprints, and VBAN streams.
    NetworkReach,
    /// The plugin library: choosing which plugin files are scanned and offered.
    PluginLibrary,
    /// Effects put into routes and buses taken out of them in one step
    /// (`SpliceEffect`, `HealBus`, `CloneBus`).
    Patching,
    /// Instrument plugins, note inputs per bus, MIDI triggers, effects taken
    /// from one bus to another, and panic.
    Instruments,
}

impl Capability {
    /// The API version that introduced it. A client below it must not be sent
    /// it: postcard fails the whole frame on an unknown variant, so an old
    /// client cannot ignore what it does not know.
    pub fn since(self) -> u16 {
        // Exhaustive on purpose: a new capability must say when it appeared.
        match self {
            Capability::Meters
            | Capability::Plugins
            | Capability::Scenes
            | Capability::Scripts
            | Capability::Midi
            | Capability::NetworkAudio => 13,
            Capability::AudioTap => 14,
            Capability::Scriptlets => 25,
            Capability::Soundboard => 27,
            Capability::BuiltinEffects => 28,
            Capability::EngineSettings => 29,
            Capability::History | Capability::SceneRoutes => 30,
            Capability::EffectChains => 31,
            Capability::Macros => 32,
            Capability::NetworkReach => 32,
            Capability::PluginLibrary => 32,
            Capability::Patching => 32,
            Capability::Instruments => 33,
        }
    }
}

/// Trims a reply to what a client at `version` can decode.
///
/// Commands and responses are append-only, so most replies need nothing. The
/// exceptions are enums nested inside a reply that an old client decodes as a
/// whole: each needs an entry here, or `MIN_API_VERSION` must rise above the
/// version that added it.
pub fn shape(resp: Response, version: u16) -> Response {
    match resp {
        Response::Welcome(mut w) => {
            w.capabilities.retain(|c| c.since() <= version);
            // The reply says which version it actually speaks.
            w.version = version;
            Response::Welcome(w)
        }
        // One undecodable change fails the whole event, and with it the
        // subscription: send only what this client knows.
        Response::Event(Event::Changed { version: v, mut changes }) => {
            changes.retain(|c| c.since() <= version);
            for c in &mut changes {
                match c {
                    Change::PositionsChanged(p) => known_positions(p, version),
                    Change::DevicesChanged(d) => known_devices(d, version),
                    Change::ActionsChanged(lists, _) => known_lists(lists, version),
                    _ => {}
                }
            }
            Response::Event(Event::Changed { version: v, changes })
        }
        Response::Devices(mut d) => {
            known_devices(&mut d, version);
            Response::Devices(d)
        }
        // An older client ignores what the state has at its end that it does
        // not know, but it counts towards the frame size it accepts: do not
        // send it.
        Response::Snapshot(mut st) if version < 33 => {
            known_positions(&mut st.positions, version);
            known_devices(&mut st.devices, version);
            known_lists(&mut st.action_lists, version);
            if version < Capability::EffectChains.since() {
                st.bus_chains.clear();
            }
            if version < 32 {
                st.bus_controls.clear();
                st.control_bindings.clear();
                st.control_learning = None;
                st.library = LibraryStatus::default();
            }
            st.playing = Playing::default();
            Response::Snapshot(st)
        }
        other => other,
    }
}

/// Leaves out positions a client at `version` cannot name.
fn known_positions(positions: &mut Vec<PositionState>, version: u16) {
    positions.retain(|p| p.pos.group.since() <= version);
}

/// Leaves out devices of a kind a client at `version` cannot decode.
fn known_devices(devices: &mut Vec<DeviceInfo>, version: u16) {
    devices.retain(|d| d.kind.since() <= version);
}

/// Leaves out action lists with a trigger a client at `version` cannot decode.
fn known_lists(lists: &mut Vec<ActionList>, version: u16) {
    lists.retain(|l| l.trigger.since() <= version);
}

/// What an engine says about itself when a client introduces itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    /// The protocol version this reply is written in.
    pub version: u16,
    /// The protocol versions this engine speaks.
    pub min_version: u16,
    pub max_version: u16,
    /// What it can do beyond the base protocol, in no particular order.
    pub capabilities: Vec<Capability>,
}

/// Largest accepted frame, guarding against corrupt or hostile length prefixes.
/// Roomy enough for a snapshot with chains of plugins that have thousands of
/// parameters each.
pub const MAX_FRAME_BYTES: u32 = 4 << 20;

/// Exit code of an engine that stopped because it was asked to restart
/// ([`Command::RestartEngine`]): its state was saved first, and a supervisor
/// (the GUI's launcher) may start it again.
pub const RESTART_EXIT_CODE: u8 = 75;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Command {
    /// Adds or updates a matrix point. Gain is in dB (−100 … +24; lower = silent).
    SetPoint {
        input: u32,
        output: u32,
        gain_db: f32,
        mute: bool,
        invert: bool,
    },
    /// Fades out and removes a matrix point.
    RemovePoint {
        input: u32,
        output: u32,
    },
    ListPoints,
    ListSlots,
    Health,
    /// Asks the engine process to exit cleanly.
    Shutdown,
    /// Lists audio devices the engine can open.
    ListDevices,
    /// Opens a device as one or more slots (an ASIO device becomes an input
    /// slot and an output slot). Replies `SlotsAdded`.
    AddDevice {
        kind: DeviceKind,
        name: String,
    },
    /// Closes a slot, removes the routes on its channels and frees them.
    RemoveSlot {
        id: u32,
    },
    // New commands go at the end: postcard encodes the variant index, and the
    // journal still replays records written by older versions.
    /// Turns this connection into an event stream: the reply is
    /// `Response::Snapshot`, then only `Response::Event` frames follow.
    Subscribe,
    /// Engine status (rate, block, load, xruns, master).
    Status,
    /// Creates an insert bus of `channels` channels: send columns that feed
    /// it and return rows that carry its output, in the same block. The
    /// placement fields restore a saved layout (clients pass `None`).
    /// Replies `Added`. Remove it with `RemoveSlot`.
    AddBus {
        name: String,
        channels: u32,
        first_input: Option<u32>,
        first_output: Option<u32>,
    },
    /// Lists the CLAP and VST3 plugins found on this PC. Replies `Plugins`.
    ListPlugins,
    /// Loads plugin `plugin_id` from the CLAP file or VST3 bundle `path` into
    /// an insert bus, replacing any plugin there. The file is checked in a
    /// separate process first.
    LoadPlugin {
        bus: BusRef,
        path: String,
        plugin_id: String,
    },
    /// Takes the plugin off a bus (it becomes a summing bus again).
    UnloadPlugin {
        bus: BusRef,
    },
    /// Sets a plugin parameter (clamped to its range).
    SetParam {
        bus: BusRef,
        param: u32,
        value: f64,
    },
    /// Loads a saved state chunk into a bus's plugin.
    SetPluginState {
        bus: BusRef,
        state: Vec<u8>,
    },
    /// Opens the editor of a bus's plugin (the engine owns the window), or
    /// brings it to the front.
    ShowEditor {
        bus: BusRef,
    },
    /// Closes the editor of a bus's plugin.
    HideEditor {
        bus: BusRef,
    },
    /// Captures the current routes and plugin parameters as scene `name`
    /// (replacing a scene of that name), with a morph time.
    SaveScene {
        name: String,
        morph_ms: u32,
    },
    /// Stores a scene as given (the journal's form of `SaveScene`).
    PutScene {
        scene: Scene,
    },
    DeleteScene {
        name: String,
    },
    SetSceneMorph {
        name: String,
        morph_ms: u32,
    },
    /// Glides to scene `name` over its morph time.
    RecallScene {
        name: String,
    },
    /// Replies `Scenes`.
    ListScenes,
    /// The next CC that arrives binds that control to this route's gain.
    LearnMidi {
        input: u32,
        output: u32,
    },
    CancelMidiLearn,
    /// Binds a control to a route's gain (replacing that control's binding).
    SetMidiBinding {
        binding: MidiBinding,
    },
    RemoveMidiBinding {
        device: String,
        channel: u8,
        cc: u8,
    },
    /// Handles `bytes` as a MIDI message received from `device` (diagnostics, tests).
    InjectMidi {
        device: String,
        bytes: Vec<u8>,
    },
    /// Stores a Luau script (replacing one with that name) and (re)starts it if enabled.
    SetScript {
        name: String,
        source: String,
        enabled: bool,
    },
    DeleteScript {
        name: String,
    },
    /// Colours slot `id`'s device (all its slots), or back to the default
    /// with `None`. Saved as [`Command::SetColor`] for the device.
    SetSlotColor {
        id: u32,
        color: Option<Rgb>,
    },
    /// Colours whatever has colour key `key` (see [`SlotState::color`]): what
    /// the journal keeps, since slot ids change between runs.
    SetColor {
        key: String,
        color: Option<Rgb>,
    },
    /// Fills a hardware position with a device of its kind (a filled one is swapped).
    FillPosition {
        pos: PosId,
        kind: DeviceKind,
        name: String,
    },
    /// Empties a position: its device is closed and its routes removed.
    ClearPosition {
        pos: PosId,
    },
    /// Turns a virtual position (VASIO, VAIO) on or off, or reshapes it.
    /// `shape` is (engine inputs, engine outputs) = (DAW outputs, DAW inputs).
    SetVirtual {
        pos: PosId,
        on: bool,
        shape: Option<(u32, u32)>,
    },
    /// The ASIO position to use as master from the next start (`None`: internal clock).
    SetMaster {
        pos: Option<PosId>,
    },
    /// As `Subscribe`, plus meter frames about 60 times a second.
    SubscribeMeters,
    /// Clears every latched clip indicator.
    ClearClip,
    /// Names a slot's device (`channel: None`; all its slots share the name)
    /// or one of its channels. `None` or a blank name clears it. Kept with
    /// the device's position, like its colour.
    SetSlotLabel {
        id: u32,
        channel: Option<ChannelRef>,
        name: Option<String>,
    },
    /// A name as the journal keeps it (`key`: as for `SetColor`, plus
    /// `/in/<n>` or `/out/<n>` for a channel, 1-based).
    SetLabel {
        key: String,
        name: Option<String>,
    },
    /// Switches a filled position off (its device closed; its position,
    /// channels and routes kept) or back on. A virtual position turns on or
    /// off as with `SetVirtual`.
    SetEnabled {
        pos: PosId,
        on: bool,
    },
    /// Introduces the client: the protocol versions it speaks. Replies
    /// [`Response::Welcome`]. Optional - a client that never sends it works as
    /// before - but it is how a client learns what this engine can do.
    Hello {
        min_version: u16,
        max_version: u16,
    },
    /// Creates a read-only audio tap: a shared-memory stream carrying
    /// `channels` engine channels starting at `first` (input rows or output
    /// columns). Replies [`Response::Tap`]. Runtime only: a tap is not saved
    /// and goes away with the engine; a client makes another when it needs one.
    CreateTap {
        source: TapSource,
        first: u32,
        channels: u32,
    },
    /// Removes a tap by id (its stream closes). Replies `Ok`.
    RemoveTap {
        id: u32,
    },
    /// Lists the taps. Replies [`Response::Taps`].
    ListTaps,
    /// Starts a first-contact pairing with the engine at `address`
    /// (`ip:port`). Both machines then approve the other's fingerprint with
    /// [`Command::ApprovePairing`]. Replies `Ok` once the handshake is on its way.
    StartPairing {
        address: String,
    },
    /// Approves the pairing with `address` for the peer whose static key is
    /// `peer` (as listed with its fingerprint in [`Response::Pairings`]): an
    /// approval never carries over to another peer that appears at the same
    /// address.
    ApprovePairing {
        address: String,
        peer: [u8; 32],
    },
    /// Refuses the pairing with `address`.
    DenyPairing {
        address: String,
    },
    /// Lists the pairings waiting for a person. Replies [`Response::Pairings`].
    ListPairings,
    /// Lists the peers both ends approved. Replies [`Response::Paired`].
    ListPaired,
    /// Forgets a paired peer by its static public key. Replies `Ok`.
    Unpair {
        peer: [u8; 32],
    },
    /// This engine's own identity and where pairing reaches it. Replies
    /// [`Response::Identity`].
    Identity,
    /// Answers first-contact pairing requests for `seconds` (0 closes it;
    /// otherwise 5 to 600). Reconnects to paired peers never need it.
    OpenPairingWindow {
        seconds: u32,
    },
    /// Creates a read-only audio tap like [`Command::CreateTap`], with its ring
    /// sized by `capacity` (clamped to at least one engine block and at most a
    /// few seconds). Replies [`Response::Tap`]. Runtime only, like `CreateTap`.
    CreateTapSized {
        source: TapSource,
        first: u32,
        channels: u32,
        capacity: TapCapacity,
    },
    /// Lists every tap's counters. Replies [`Response::TapStats`].
    ListTapStats,
    /// The longest plugin delay compensation the engine applies now, in
    /// frames. Replies [`Response::Latency`]. A reading: nothing is saved.
    Latency,
    /// Asks the engine process to save its state and exit with
    /// [`RESTART_EXIT_CODE`], so a supervisor can start it again: the master
    /// clock driver cannot be reopened in place while its callback drives the
    /// engine. The reply is `Ok` before it stops.
    RestartEngine,
    /// Sets the scaling curve a MIDI control's travel goes through before it
    /// drives its bound parameter (replacing that control's curve).
    SetMidiCurve {
        device: String,
        channel: u8,
        cc: u8,
        curve: ScaleCurve,
    },
    /// Forgets a control's curve (it goes back to linear).
    RemoveMidiCurve {
        device: String,
        channel: u8,
        cc: u8,
    },
    /// Adds or replaces a widget group (gang or radio) by name.
    SetWidgetGroup {
        group: WidgetGroup,
    },
    /// Removes a widget group by name.
    RemoveWidgetGroup {
        name: String,
    },
    /// Stores an action list (replacing one with that name).
    PutActionList {
        list: ActionList,
    },
    DeleteActionList {
        name: String,
    },
    /// Stores the setlist (replacing it whole).
    PutSetlist {
        setlist: Setlist,
    },
    /// Moves the setlist to a song's part; action lists triggered by it run.
    SetSongPart {
        song: String,
        part: String,
    },
    /// Runs the action lists triggered by marker `name`.
    FireMarker {
        name: String,
    },
    /// Empties the MIDI monitor (runtime only).
    ClearMidiMonitor,
    /// Lists the saved MIDI rigs. Replies [`Response::Rigs`].
    ListRigs,
    /// Saves the current MIDI setup (bindings, curves and widget groups) as
    /// rig `name`, replacing one of that name.
    SaveRig {
        name: String,
    },
    /// Applies rig `name`: its bindings, curves and groups replace the current
    /// ones. Controls of a device that is not connected stay bound (the rig is
    /// kept whole) and work again when it returns.
    RecallRig {
        name: String,
    },
    DeleteRig {
        name: String,
    },
    /// Stores a rig as given (the journal's form of `SaveRig`).
    PutRig {
        rig: Rig,
    },
    /// Sets the ordered scriptlet chain: file names in the scriptlet library
    /// that every MIDI input event runs through, in order.
    SetScriptletChain {
        chain: Vec<String>,
    },
    /// Reloads the scriptlet library from disk now (it also reloads by itself
    /// when a file changes). Runtime only.
    ReloadScriptlets,
    /// How a scene or rack change lets the outgoing path ring out: keep it
    /// running until it is silent (or the timeout cuts it), and how long that
    /// may take. Saved like other settings.
    SetTail {
        enabled: bool,
        timeout_ms: u32,
    },
    /// Loads (or replaces) a soundboard pad from a clip file: the file is
    /// decoded, resampled to the engine rate and kept in memory. `pad.id` 0
    /// makes a new pad. The PCM is not saved: the journal keeps the path and
    /// settings, and the file is read again at start-up.
    LoadSoundClip {
        pad: Box<SoundPad>,
    },
    /// Stores a pad as given (the journal's form of `LoadSoundClip`).
    PutSoundPad {
        pad: Box<SoundPad>,
    },
    /// Changes a loaded pad's settings (gain, trim, mode, routing…): the clip
    /// stays in memory.
    EditSoundPad {
        pad: Box<SoundPad>,
    },
    RemoveSoundClip {
        id: u32,
    },
    PlaySoundClip {
        id: u32,
    },
    StopSoundClip {
        id: u32,
    },
    StopAllClips,
    /// Lists the pads. Replies [`Response::SoundPads`].
    ListSoundPads,
    /// Ducking: while a ducking pad plays, these input channels are turned down.
    SetDucking {
        ducking: DuckSettings,
    },
    /// The next control change binds to pad `id` (its MIDI trigger).
    LearnSoundMidi {
        id: u32,
    },
    CancelSoundMidiLearn,
    /// Loads the built-in effect `name` (e.g. `prism-shifter`) into an insert
    /// bus, replacing whatever is there. It is hosted exactly like a plugin
    /// (its parameters are drawn by the same inspector, its latency is
    /// compensated) but needs no editor window and no file on disk.
    LoadBuiltin {
        bus: BusRef,
        name: String,
    },
    /// The settings the engine starts with. Replies [`Response::EngineSettings`].
    GetEngineSettings,
    /// Keeps the settings the engine starts with: they apply from its next
    /// start ([`Command::RestartEngine`]). Kept in their own file, not in the
    /// journal. Replies [`Response::EngineSettings`].
    SetEngineSettings {
        settings: EngineSettings,
    },
    /// Takes back the last change to the desk (see [`State::undo`]). A run of
    /// moves of one fader or knob is one step.
    Undo,
    /// Makes the change last taken back again.
    Redo,
    /// Several edits as one undo step, published together. Only edits that
    /// take effect at once ([`Command::fits_batch`]); the first that fails is
    /// reported and the rest still apply. The journal keeps the edits, not the batch.
    Batch {
        /// What the step is called in [`State::undo`].
        label: String,
        commands: Vec<Command>,
    },
    /// Whether recalling scene `name` also makes the routes it holds and
    /// removes the others (`true`, how scenes are saved now) or only sets the
    /// routes that exist (`false`, as before API 30).
    SetSceneRoutes {
        name: String,
        restore: bool,
    },
    /// Stores a scene that restores its routes, as given (the journal's form
    /// of `SaveScene` since API 30).
    PutFullScene {
        scene: Scene,
    },
    /// Which channels no scene recall touches (replacing the last choice).
    SetRecallSafe {
        safe: RecallSafe,
    },
    /// Puts an effect into a bus's chain so that it ends up at `position`
    /// (0-based; past the end: last). At most [`MAX_CHAIN`] effects. `bus`
    /// names the bus; an effect key in it is ignored. Clients leave `key`
    /// `None` and the engine picks one; the journal records the key picked.
    /// Replies [`Response::EffectAdded`].
    InsertEffect {
        bus: BusRef,
        position: u32,
        source: EffectSource,
        key: Option<u32>,
    },
    /// Moves the effect `bus` names to `position` in its chain (past the end:
    /// last). Its key, values and editor stay as they are.
    MoveEffect {
        bus: BusRef,
        position: u32,
    },
    /// Bypasses the effect `bus` names, or brings it back. The effect keeps
    /// running and its latency is kept, so nothing shifts in time.
    SetEffectBypass {
        bus: BusRef,
        bypass: bool,
    },
    /// Copies the effect `from` names, with its settings and bypass, into the
    /// chain of the bus `to` (the same one or another) at `position`. Replies
    /// [`Response::EffectAdded`].
    CopyEffect {
        from: BusRef,
        to: BusRef,
        position: u32,
    },
    /// Takes every effect off a bus.
    ClearChain {
        bus: BusRef,
    },
    /// Stores the values a scene has for effects [`SceneParam`] cannot name
    /// (the journal's form; it follows the scene's `PutScene`).
    PutSceneEffects {
        name: String,
        params: Vec<SceneEffectParam>,
    },
    /// Lists effect presets: those of `effect` (see
    /// [`EffectPresetInfo::effect`]), or all. Replies [`Response::EffectPresets`].
    ListEffectPresets {
        effect: Option<String>,
    },
    /// Saves the settings of the effect `bus` names as a preset of its type,
    /// replacing the user's preset of that name. Presets are files next to
    /// the journal, not part of the engine's state.
    SaveEffectPreset {
        bus: BusRef,
        name: String,
    },
    /// Gives the effect `bus` names the settings of a preset of its type.
    LoadEffectPreset {
        bus: BusRef,
        name: String,
    },
    /// Deletes a user's preset (a factory preset cannot be deleted).
    DeleteEffectPreset {
        effect: String,
        name: String,
    },
    /// Lists chain presets. Replies [`Response::ChainPresets`].
    ListChainPresets,
    /// Saves a bus's whole chain: its effects, their settings and bypass.
    SaveChainPreset {
        bus: BusRef,
        name: String,
    },
    /// Replaces a bus's whole chain with a chain preset.
    LoadChainPreset {
        bus: BusRef,
        name: String,
    },
    DeleteChainPreset {
        name: String,
    },
    /// Turns macro `index` of a bus to `value` (0..=1, clamped), and every
    /// parameter linked to it along.
    SetMacro {
        bus: BusRef,
        index: u8,
        value: f32,
    },
    /// Names a macro (`None`: by its number again) and says what it moves; its
    /// value and the parameters stay where they are. A parameter has one macro:
    /// another one's link to it goes. Links to effects or parameters that are
    /// not there are left out.
    EditMacro {
        bus: BusRef,
        index: u8,
        name: Option<String>,
        links: Vec<MacroLink>,
    },
    /// Stores a whole macro, its value included, without moving any parameter
    /// (the journal's form).
    PutMacro {
        bus: BusRef,
        index: u8,
        to: Macro,
    },
    /// Puts a modulator in place `index` of a bus, or changes the one there
    /// (one that changes keeps running), or takes it away with `None`. Links
    /// to effects or parameters that are not there are left out.
    PutModulator {
        bus: BusRef,
        index: u8,
        to: Option<Modulator>,
    },
    /// The next control change binds that control to `target`; `None` stops
    /// waiting. Only one thing waits at a time: this ends a [`Command::LearnMidi`]
    /// or [`Command::LearnSoundMidi`], and they end this.
    LearnControl {
        target: Option<ControlTarget>,
    },
    /// Binds a control to a parameter, a macro or a bypass. A control moves one
    /// thing: this replaces its binding to anything else, a route included.
    SetControlBinding {
        binding: ControlBinding,
    },
    /// Removes the binding made with [`Command::SetControlBinding`] or
    /// [`Command::LearnControl`].
    RemoveControlBinding {
        control: MidiControl,
    },
    /// Lists the engines found on the LAN with their key fingerprints (not
    /// saved). Replies [`Response::FoundPeers`].
    ListFoundPeers,
    /// Every plugin file on this PC and what was chosen for it. Replies
    /// [`Response::Library`]. Like the other library commands, not journaled:
    /// the library has files of its own.
    GetLibrary,
    /// Keeps, rests or sets back to undecided the named files, together. Files
    /// that are not in the library are left out.
    ChoosePlugins {
        choices: Vec<(String, Keep)>,
    },
    /// Puts stars on plugin files, or takes them off.
    StarPlugins {
        paths: Vec<String>,
        on: bool,
    },
    /// What becomes of plugins installed from now on.
    SetNewPlugins {
        policy: NewPlugins,
    },
    /// Makes shelf `name`, or replaces what is on it.
    PutShelf {
        name: String,
        paths: Vec<String>,
    },
    DeleteShelf {
        name: String,
    },
    /// Scans the named kept files again; none: looks at the plugin folders now.
    RescanPlugins {
        paths: Vec<String>,
    },
    /// Reads the music project files in `folders` (on this computer, and only
    /// reads) to learn which plugins they use. Replaces what was learnt before.
    LearnFromProjects {
        folders: Vec<String>,
    },
    /// Stops reading project files; what was known before stays.
    StopLearning,
    /// Puts an effect in between: makes an insert bus called `name` with the
    /// effect in it and moves `routes` (input, output) through it. What is
    /// heard keeps its gain, mute and polarity. The inputs `from` feed it too
    /// and the outputs `to` hear it, a lane each (one alone: every lane). With
    /// none of the three it is stereo and connected to nothing. One undo step;
    /// replies [`Response::Added`] with the bus.
    SpliceEffect {
        routes: Vec<(u32, u32)>,
        from: Vec<u32>,
        to: Vec<u32>,
        source: EffectSource,
        name: String,
    },
    /// Removes an insert bus and connects what fed it to where it went: gains
    /// add, a mute on either side mutes, two inverts cancel. Routes that would
    /// double another are summed into it. One undo step.
    HealBus {
        bus: BusRef,
    },
    /// Makes another bus called `name` with the same effects, settings, macros
    /// and feeds. Its returns go nowhere yet: they would double the sound.
    /// Replies [`Response::Added`] with the bus.
    CloneBus {
        bus: BusRef,
        name: String,
    },
    /// Opens kept plugins one after another, each in a process of its own and
    /// out of sight, and takes a photo of their editors: those in the files
    /// `paths`, or with none named every one that has no photo and was not
    /// tried before. Adds to the photos being taken already.
    TakePhotos {
        paths: Vec<String>,
    },
    /// Takes no more photos; those taken stay.
    StopPhotos,
    /// Which notes the effects of a bus are played with (`None`: as
    /// [`NoteInput::default`]). Notes held on the bus are let go.
    SetNoteInput {
        bus: BusRef,
        input: Option<NoteInput>,
    },
    /// Takes the effect `effect` names out of its chain and puts it on a new
    /// bus called `name`, connected as [`Command::SpliceEffect`] says (with no
    /// routes and channels at all: not connected). It is the same effect: it
    /// goes on running with its settings, its bypass and its editor, and its
    /// MIDI controls, scene values, macros and modulators go along. A macro or
    /// modulator that also moves something that stays is there twice then,
    /// each with its own links. An instrument keeps its keys (the note input
    /// of the bus it leaves). The bus it leaves stays. One undo step; replies
    /// [`Response::Added`] with the new bus.
    ExtractEffect {
        effect: BusRef,
        routes: Vec<(u32, u32)>,
        from: Vec<u32>,
        to: Vec<u32>,
        name: String,
    },
    /// Moves the effect `effect` names into the chain of the bus `to` so that
    /// it ends up at `position` (past the end: last), as whole as
    /// [`Command::ExtractEffect`] does. On its own bus this is
    /// [`Command::MoveEffect`]. One undo step; replies [`Response::EffectAdded`].
    MoveEffectTo {
        effect: BusRef,
        to: BusRef,
        position: u32,
    },
    /// The next key pressed, controller risen to 64 or program chosen becomes
    /// the trigger of the action list called `list`; `None` stops waiting. As
    /// with [`Command::LearnControl`], only one thing waits at a time.
    LearnTrigger {
        list: Option<String>,
    },
    /// Silences everything that hangs: lets go of every note and pedal on
    /// every bus and stops the soundboard. The routes stay as they are.
    Panic,
}

/// Channels a scene recall leaves alone: their routes keep their values, and
/// so do the parameters of a plugin whose send columns are listed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecallSafe {
    /// Input rows, sorted.
    pub inputs: Vec<u32>,
    /// Output columns, sorted.
    pub outputs: Vec<u32>,
}

impl RecallSafe {
    /// Whether the route `input` to `output` is left alone.
    pub fn covers(&self, input: u32, output: u32) -> bool {
        self.inputs.contains(&input) || self.outputs.contains(&output)
    }

    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty() && self.outputs.is_empty()
    }
}

/// Most edits one [`Command::Batch`] holds.
pub const MAX_BATCH: usize = 16_384;

/// Sample rates the internal clock offers.
pub const ENGINE_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
/// Block sizes the internal clock offers.
pub const ENGINE_BLOCKS: [u32; 6] = [32, 64, 128, 256, 512, 1024];

/// How the engine starts. An ASIO master clock brings its own rate and block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineSettings {
    /// The internal clock's sample rate, one of [`ENGINE_RATES`].
    pub rate: u32,
    /// The internal clock's block size, one of [`ENGINE_BLOCKS`].
    pub block: u32,
    /// Network audio and pairing reach other computers, not only this one.
    pub lan: bool,
}

impl Default for EngineSettings {
    fn default() -> Self {
        EngineSettings { rate: 48_000, block: 256, lan: false }
    }
}

impl EngineSettings {
    /// Why these settings cannot be used, if they cannot.
    pub fn check(&self) -> Result<(), String> {
        if !ENGINE_RATES.contains(&self.rate) {
            return Err(format!("{} Hz is not a rate the engine offers", self.rate));
        }
        if !ENGINE_BLOCKS.contains(&self.block) {
            return Err(format!("{} frames is not a block size the engine offers", self.block));
        }
        Ok(())
    }
}

/// One channel of a slot: an input or an output, 0-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRef {
    pub input: bool,
    pub index: u32,
}

/// The longest custom name, in characters.
pub const MAX_LABEL: usize = 64;

/// A custom name as kept: trimmed, at most [`MAX_LABEL`] characters; blank is none.
pub fn clean_label(name: Option<&str>) -> Option<String> {
    let t = name?.trim();
    if t.is_empty() {
        return None;
    }
    Some(t.chars().take(MAX_LABEL).collect())
}

/// A colour: red, green, blue.
pub type Rgb = [u8; 3];

/// Largest script source accepted.
pub const MAX_SCRIPT_BYTES: usize = 256 * 1024;
/// Largest total of all scripts' sources (state must fit a message).
pub const MAX_SCRIPTS_BYTES: usize = 512 * 1024;
/// Longest script name, in characters.
pub const MAX_SCRIPT_NAME: usize = 64;

/// Why a script can't be stored, if it can't: `others` is the size of every
/// other script (not one it replaces).
pub fn script_problem(name: &str, source: &str, others: usize) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return Some("a script needs a name".into());
    }
    if name.chars().count() > MAX_SCRIPT_NAME {
        return Some(format!("script names are at most {MAX_SCRIPT_NAME} characters"));
    }
    if name.chars().any(char::is_control) {
        return Some("script names are one line of text".into());
    }
    if source.len() > MAX_SCRIPT_BYTES {
        return Some("scripts are at most 256 KB".into());
    }
    if others + source.len() > MAX_SCRIPTS_BYTES {
        return Some("all scripts together are at most 512 KB".into());
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptStatus {
    Running,
    /// It failed to load, raised an error or ran out of time; saving or
    /// enabling it again starts it.
    Stopped(String),
    Disabled,
}

/// A Luau script as clients see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptInfo {
    pub name: String,
    pub source: String,
    pub enabled: bool,
    pub status: ScriptStatus,
    /// Its last log lines (`confluence.log`, `print`), oldest first.
    pub log: Vec<String>,
}

/// The longest scriptlet chain: a MIDI event runs through at most this many.
pub const MAX_SCRIPTLET_CHAIN: usize = 64;
/// The longest scriptlet file name, in characters.
pub const MAX_SCRIPTLET_NAME: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptletStatus {
    Running,
    /// It failed to load, raised an error or ran out of time; reloading it
    /// (or saving its file again) starts it.
    Stopped(String),
}

/// A scriptlet: a small Luau MIDI processor from the library, as clients see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptletInfo {
    /// Its file name in the library folder: what the chain lists.
    pub file: String,
    /// The manifest's fields (from the table the script returns).
    pub name: String,
    pub description: String,
    pub author: String,
    pub version: String,
    pub status: ScriptletStatus,
    /// Its last log lines (`confluence.log`, `print`), oldest first.
    pub log: Vec<String>,
}

/// A hardware control (a CC on a channel of a MIDI input) bound to a route's gain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiBinding {
    /// The MIDI input's name.
    pub device: String,
    /// 1 to 16.
    pub channel: u8,
    pub cc: u8,
    /// The route, by its channels.
    pub input: u32,
    pub output: u32,
}

impl MidiBinding {
    /// The control this binding listens to.
    pub fn control(&self) -> MidiControl {
        MidiControl { device: self.device.clone(), channel: self.channel, cc: self.cc }
    }
}

/// A MIDI control: a CC on a channel of an input.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MidiControl {
    /// The MIDI input's name.
    pub device: String,
    /// 1 to 16.
    pub channel: u8,
    pub cc: u8,
}

/// How a control's travel is shaped before it drives a parameter. The input is
/// the control's position, 0..=1; the output is the parameter's, 0..=1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScaleCurve {
    /// Straight through: the position is the value.
    #[default]
    Linear,
    /// Squared: finer near the bottom, coarser at the top.
    Exponential,
    /// Smoothstep: finer at both ends, steepest in the middle.
    SCurve,
}

impl ScaleCurve {
    /// Every curve, in the order a picker shows them.
    pub const ALL: [ScaleCurve; 3] = [ScaleCurve::Linear, ScaleCurve::Exponential, ScaleCurve::SCurve];

    /// The value this curve makes of a control position (`x` is clamped to 0..=1).
    pub fn apply(self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        match self {
            ScaleCurve::Linear => x,
            ScaleCurve::Exponential => x * x,
            ScaleCurve::SCurve => x * x * (3.0 - 2.0 * x),
        }
    }

    /// The control position that this curve maps to `y` (its inverse).
    pub fn invert(self, y: f32) -> f32 {
        let y = y.clamp(0.0, 1.0);
        match self {
            ScaleCurve::Linear => y,
            ScaleCurve::Exponential => y.sqrt(),
            ScaleCurve::SCurve => 0.5 - ((1.0 - 2.0 * y).clamp(-1.0, 1.0).asin() / 3.0).sin(),
        }
    }

    /// Its name, as a person reads it.
    pub fn label(self) -> &'static str {
        match self {
            ScaleCurve::Linear => "Linear",
            ScaleCurve::Exponential => "Exponential",
            ScaleCurve::SCurve => "S-curve",
        }
    }
}

/// A control's scaling curve, as the engine keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiCurve {
    pub control: MidiControl,
    pub curve: ScaleCurve,
}

/// What a widget group does when one of its controls moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WidgetKind {
    /// Every member follows: each with its own offset and scale.
    Gang,
    /// A set where exactly one is on: moving one member on turns the rest off.
    Radio,
}

impl WidgetKind {
    pub fn label(self) -> &'static str {
        match self {
            WidgetKind::Gang => "Gang",
            WidgetKind::Radio => "Radio",
        }
    }
}

/// One control in a widget group and how it follows the control that moved.
/// Its value is `moved * scale + offset`, clamped to 0..=1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WidgetMember {
    pub control: MidiControl,
    pub offset: f32,
    pub scale: f32,
}

impl WidgetMember {
    /// A member that follows exactly (scale 1, offset 0).
    pub fn direct(control: MidiControl) -> Self {
        WidgetMember { control, offset: 0.0, scale: 1.0 }
    }

    /// The value this member takes when the group's moved control is at `value`.
    pub fn follow(&self, value: f32) -> f32 {
        (value * self.scale + self.offset).clamp(0.0, 1.0)
    }
}

/// Controls ganged together, or a radio set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WidgetGroup {
    pub name: String,
    pub kind: WidgetKind,
    pub members: Vec<WidgetMember>,
}

impl WidgetGroup {
    /// A group of `kind` named `name` with one member.
    pub fn new(name: impl Into<String>, kind: WidgetKind, member: WidgetMember) -> Self {
        WidgetGroup { name: name.into(), kind, members: vec![member] }
    }

    /// The member for `control`, if it is one.
    pub fn member(&self, control: &MidiControl) -> Option<&WidgetMember> {
        self.members.iter().find(|m| &m.control == control)
    }
}

/// A named MIDI setup: the controller bindings, the controls' curves and the
/// widget groups, kept together so one can be switched in whole. A binding
/// names its device, so a rig keeps working (and stays whole) while a device
/// is unplugged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rig {
    pub name: String,
    /// One per control, as when it was saved.
    pub bindings: Vec<MidiBinding>,
    /// Sorted by control.
    pub curves: Vec<MidiCurve>,
    /// In the order they were made.
    pub groups: Vec<WidgetGroup>,
}

/// What clients see of a saved rig.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RigInfo {
    pub name: String,
    pub bindings: u32,
    pub curves: u32,
    pub groups: u32,
}

/// Most a morph can last.
pub const MAX_MORPH_MS: u32 = 10_000;

/// A saved mix: route values and plugin parameter values (parameter-only:
/// recalling it creates or removes nothing).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub name: String,
    pub morph_ms: u32,
    pub points: Vec<PointState>,
    pub params: Vec<SceneParam>,
}

/// One plugin parameter value in a scene; the bus is named by its first send column.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneParam {
    pub bus_at: u32,
    pub param: u32,
    pub value: f64,
}

/// What clients see of a scene.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneInfo {
    pub name: String,
    pub morph_ms: u32,
    pub routes: u32,
    pub params: u32,
}

/// What starts an action list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trigger {
    /// A scene was recalled.
    Scene(String),
    /// The setlist moved to this song's part.
    SongPart { song: String, part: String },
    /// A named marker was fired.
    Marker(String),
    /// A pad, a pedal or a program change (since API 33).
    Midi(MidiTrigger),
}

impl Trigger {
    /// The API version that introduced it: an older client cannot decode it.
    pub fn since(&self) -> u16 {
        match self {
            Trigger::Midi(_) => 33,
            _ => 13,
        }
    }
}

/// One step of an action list. A failing step is reported and the list goes on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Action {
    /// Recalls a scene. Unlike a client's [`Command::RecallScene`], it does not
    /// trigger action lists (no cascade).
    RecallScene { name: String },
    /// Sends a short MIDI message (1 to 3 bytes) to `device`'s output.
    Midi { device: String, bytes: Vec<u8> },
    /// Sets a loaded plugin's parameter (`bus_at`: the bus's first send column).
    SetParam { bus_at: u32, param: u32, value: f64 },
    /// Sets a route's gain, keeping its mute and phase.
    RouteGain { input: u32, output: u32, gain_db: f32 },
    /// Waits this long before the next action. Waits are not saved: an engine
    /// restart drops the rest of the run.
    Wait { ms: u32 },
}

/// Longest an action list waits between two actions.
pub const MAX_ACTION_WAIT_MS: u32 = 60_000;

/// A declarative list of actions run together on a trigger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionList {
    pub name: String,
    pub trigger: Trigger,
    pub actions: Vec<Action>,
}

/// A song in the setlist: named parts played in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Song {
    pub name: String,
    pub parts: Vec<String>,
}

/// The songs of a show.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setlist {
    pub songs: Vec<Song>,
}

/// The setlist and where in it the show is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetlistState {
    pub songs: Vec<Song>,
    pub song: Option<String>,
    pub part: Option<String>,
}

/// The kind of a received MIDI message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MidiKind {
    NoteOff,
    NoteOn,
    PolyPressure,
    ControlChange,
    ProgramChange,
    ChannelPressure,
    PitchBend,
    /// System messages (clock, active sensing…).
    System,
}

impl MidiKind {
    /// A short name for a list or a log.
    pub fn name(self) -> &'static str {
        match self {
            MidiKind::NoteOff => "note off",
            MidiKind::NoteOn => "note on",
            MidiKind::PolyPressure => "poly pressure",
            MidiKind::ControlChange => "CC",
            MidiKind::ProgramChange => "program",
            MidiKind::ChannelPressure => "pressure",
            MidiKind::PitchBend => "pitch bend",
            MidiKind::System => "system",
        }
    }
}

/// One received MIDI message, for the monitor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiMonitorEntry {
    /// Milliseconds since the engine started.
    pub at_ms: u64,
    /// The input's name, cut to [`MIDI_MONITOR_DEVICE_MAX`] bytes at a
    /// character boundary (the engine keeps the log allocation-free).
    pub device: String,
    /// 1 to 16 for channel messages, 0 otherwise.
    pub channel: u8,
    pub kind: MidiKind,
    /// The data byte 1 (note, controller, program…).
    pub number: u8,
    /// The data byte 2 (velocity, value…), 0 when there is none.
    pub value: u8,
}

/// Entries the MIDI monitor keeps: the oldest fall off.
pub const MIDI_MONITOR_CAPACITY: usize = 256;

/// Longest device name a monitor entry keeps, in bytes: a longer one is cut
/// at a character boundary (the engine stores entries in a fixed-size ring).
pub const MIDI_MONITOR_DEVICE_MAX: usize = 48;

/// Which insert bus, or which effect of its chain, a command means. For a
/// command about an effect, `Id` and `At` mean the first one in the chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BusRef {
    /// By slot id (what clients use; ids change between engine runs).
    Id(u32),
    /// By its first send column (stable across runs; what the journal uses).
    At(u32),
    /// The effect with this key on the bus with this slot id: `(bus, key)`.
    IdFx(u32, u32),
    /// The effect with this key on the bus with this first send column.
    AtFx(u32, u32),
}

impl BusRef {
    /// The effect key, when one is named.
    pub fn key(self) -> Option<u32> {
        match self {
            BusRef::Id(_) | BusRef::At(_) => None,
            BusRef::IdFx(_, key) | BusRef::AtFx(_, key) => Some(key),
        }
    }

    /// The same bus without an effect key.
    pub fn bus(self) -> BusRef {
        match self {
            BusRef::Id(id) | BusRef::IdFx(id, _) => BusRef::Id(id),
            BusRef::At(at) | BusRef::AtFx(at, _) => BusRef::At(at),
        }
    }

    /// The effect `key` on the same bus.
    pub fn effect(self, key: u32) -> BusRef {
        match self {
            BusRef::Id(id) | BusRef::IdFx(id, _) => BusRef::IdFx(id, key),
            BusRef::At(at) | BusRef::AtFx(at, _) => BusRef::AtFx(at, key),
        }
    }
}

impl Command {
    /// True for the edits a [`Command::Batch`] may hold.
    pub fn fits_batch(&self) -> bool {
        matches!(
            self,
            Command::SetPoint { .. }
                | Command::RemovePoint { .. }
                | Command::SetParam { .. }
                | Command::SetSlotColor { .. }
                | Command::SetColor { .. }
                | Command::SetSlotLabel { .. }
                | Command::SetLabel { .. }
                | Command::SetEffectBypass { .. }
                | Command::SetMacro { .. }
                | Command::EditMacro { .. }
                | Command::PutMacro { .. }
                | Command::PutModulator { .. }
                | Command::SetNoteInput { .. }
        )
    }

    /// True for commands that change engine state (and are journaled).
    pub fn is_mutation(&self) -> bool {
        matches!(
            self,
            Command::SetPoint { .. }
                | Command::RemovePoint { .. }
                | Command::LoadPlugin { .. }
                | Command::UnloadPlugin { .. }
                | Command::SetParam { .. }
                | Command::SetPluginState { .. }
                | Command::SaveScene { .. }
                | Command::PutScene { .. }
                | Command::DeleteScene { .. }
                | Command::SetSceneMorph { .. }
                | Command::RecallScene { .. }
                | Command::SetMidiBinding { .. }
                | Command::RemoveMidiBinding { .. }
                | Command::SetMidiCurve { .. }
                | Command::RemoveMidiCurve { .. }
                | Command::SetWidgetGroup { .. }
                | Command::RemoveWidgetGroup { .. }
                | Command::SetScript { .. }
                | Command::DeleteScript { .. }
                | Command::SetSlotColor { .. }
                | Command::SetColor { .. }
                | Command::SetSlotLabel { .. }
                | Command::SetLabel { .. }
                | Command::PutActionList { .. }
                | Command::DeleteActionList { .. }
                | Command::PutSetlist { .. }
                | Command::SetSongPart { .. }
                | Command::SaveRig { .. }
                | Command::RecallRig { .. }
                | Command::DeleteRig { .. }
                | Command::PutRig { .. }
                | Command::SetScriptletChain { .. }
                | Command::SetTail { .. }
                | Command::LoadSoundClip { .. }
                | Command::PutSoundPad { .. }
                | Command::EditSoundPad { .. }
                | Command::RemoveSoundClip { .. }
                | Command::SetDucking { .. }
                | Command::LoadBuiltin { .. }
                | Command::SetSceneRoutes { .. }
                | Command::PutFullScene { .. }
                | Command::SetRecallSafe { .. }
                | Command::InsertEffect { .. }
                | Command::MoveEffect { .. }
                | Command::SetEffectBypass { .. }
                | Command::CopyEffect { .. }
                | Command::ClearChain { .. }
                | Command::PutSceneEffects { .. }
                | Command::LoadEffectPreset { .. }
                | Command::LoadChainPreset { .. }
                | Command::SetMacro { .. }
                | Command::EditMacro { .. }
                | Command::PutMacro { .. }
                | Command::PutModulator { .. }
                | Command::SetControlBinding { .. }
                | Command::RemoveControlBinding { .. }
                | Command::SetNoteInput { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PointState {
    pub input: u32,
    pub output: u32,
    pub gain_db: f32,
    pub mute: bool,
    pub invert: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClockRole {
    Master,
    Strict,
    Soft,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlotState {
    pub id: u32,
    pub name: String,
    /// Device binding, e.g. `asio:MOTU Gen 5` (empty for none).
    pub device: String,
    pub role: ClockRole,
    /// False while the bound device is missing; its channels stay reserved.
    pub online: bool,
    /// First global input channel and count (0 if the slot has no inputs).
    pub first_input: u32,
    pub inputs: u32,
    /// First global output channel and count (0 if the slot has no outputs).
    pub first_output: u32,
    pub outputs: u32,
    /// The colour chosen for this slot's device (`None`: the default). A
    /// device's slots share it; it is kept per device (an insert bus: per its
    /// first send column).
    #[serde(default)]
    pub color: Option<Rgb>,
    /// The device's name for each input channel (e.g. an ASIO driver's).
    #[serde(default)]
    pub input_names: Vec<String>,
    /// The device's name for each output channel.
    #[serde(default)]
    pub output_names: Vec<String>,
    /// The custom name given to this slot's device.
    #[serde(default)]
    pub label: Option<String>,
    /// Custom names given to its input channels (one per channel).
    #[serde(default)]
    pub input_labels: Vec<Option<String>>,
    /// Custom names given to its output channels.
    #[serde(default)]
    pub output_labels: Vec<Option<String>>,
}

/// The `device` of an insert bus slot.
pub const BUS_DEVICE: &str = "bus";

impl SlotState {
    /// True for an insert bus (its inputs are the bus returns, its outputs the sends).
    pub fn is_bus(&self) -> bool {
        self.device == BUS_DEVICE
    }

    /// The key this slot's colour is kept under: its device (which all its
    /// slots share), an insert bus's first send column, or else its name.
    pub fn color_key(&self) -> String {
        if self.is_bus() {
            format!("bus:{}", self.first_output)
        } else if self.device.is_empty() {
            format!("slot:{}", self.name)
        } else {
            self.device.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlotHealth {
    pub id: u32,
    pub underruns: u64,
    pub overruns: u64,
    pub fill_frames: f64,
    pub target_frames: f64,
    pub device_ppm: f64,
    pub correction_ppm: f64,
    /// The device disappeared (unplugged or disabled); the slot keeps its channels.
    pub device_lost: bool,
    /// Callbacks whose handler faulted (the outputs were silenced instead).
    pub device_faults: u64,
    /// Reset, resync and rate-change requests from the driver. A soft device is
    /// closed and reopened automatically, keeping its slots and routes; the
    /// master clock is restarted with the engine ([`Command::RestartEngine`]).
    pub driver_requests: u64,
    /// For a slot served to another program (VASIO, VAIO): whether one is attached.
    /// `None` for slots where this does not apply.
    pub attached: Option<bool>,
    /// When `attached` is `Some(false)`: why, in the slot's own terms (e.g.
    /// "no app playing or recording" for VAIO).
    #[serde(default)]
    pub idle_note: Option<String>,
    /// For a network receive stream: what arrived.
    #[serde(default)]
    pub net: Option<NetStats>,
}

/// What a network receive stream has seen since it was added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetStats {
    pub packets: u64,
    /// Never arrived (concealed).
    pub lost: u64,
    /// Arrived after their place was concealed (dropped).
    pub late: u64,
    /// Arrived out of order and were put back in order.
    pub reordered: u64,
    /// Could not be read (dropped).
    pub malformed: u64,
    /// Time since the last packet this stream could play, in ms.
    pub silent_ms: u64,
    /// Readable, but at a sample rate or block size this stream does not take
    /// (dropped): the sender changed; add the stream again.
    #[serde(default)]
    pub mismatched: u64,
}

/// Another Confluence engine found on the network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub name: String,
    pub address: String,
    pub port: u16,
}

/// An engine found on the LAN, as it described itself: nothing of it is
/// proved until both ends have compared fingerprints in a pairing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundPeer {
    pub peer: Peer,
    /// The fingerprint its pairing request must show.
    pub fingerprint: String,
}

/// Kinds of device the engine can open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DeviceKind {
    Asio,
    WasapiRender,
    WasapiCapture,
    /// Per-application capture (process loopback); `name` is the process name or PID.
    AppCapture,
    /// A Confluence virtual ASIO driver instance for a DAW. `name` is `N`
    /// (instance N, 2 channels each way), `N:C` (C each way) or `N:IxO`
    /// (I DAW inputs, O DAW outputs).
    Vasio,
    /// The Confluence VAIO virtual Windows playback and recording device.
    /// `name` is `1` (there is one, stereo each way) or `1:PxR`: what apps play
    /// to it becomes P engine inputs, and they record R engine outputs from it.
    Vaio,
    /// Audio sent to another Confluence engine. `name` is
    /// `<peer>/<stream>[:<channels>]`; `<peer>` is an engine name or an IPv4
    /// address (with an optional `:port`).
    NetSend,
    /// Audio received from another Confluence engine, `<peer>/<stream>[:<channels>]`.
    NetReceive,
    /// Loopback capture of a Windows playback endpoint: what apps play to it
    /// becomes engine inputs. `name` is the endpoint's friendly name.
    WasapiLoopback,
    /// A VBAN stream taken from one address (not encrypted).
    /// `<ip>[:<listen port>]/<stream>[:<channels>]`; the port is 6980 unless
    /// given, and the sample rate and type follow the sender.
    VbanReceive,
    /// A VBAN stream sent to one address (not encrypted).
    /// `<ip>[:port]/<stream>[:<channels>[:<type>[:<rate>]]]`: type `s16`,
    /// `s24`, `s32` or `f32` (default `s16`), rate in Hz (default: the
    /// engine's).
    VbanSend,
}

impl DeviceKind {
    /// The API version that introduced it (see [`shape`]).
    pub fn since(self) -> u16 {
        match self {
            DeviceKind::VbanReceive | DeviceKind::VbanSend => 32,
            // Every other kind is older than what `shape` ever had to filter.
            _ => 13,
        }
    }

    /// Prefix used in device bindings (`asio:<name>`).
    pub fn prefix(self) -> &'static str {
        match self {
            DeviceKind::Asio => "asio",
            DeviceKind::WasapiRender => "wasapi-out",
            DeviceKind::WasapiCapture => "wasapi-in",
            DeviceKind::AppCapture => "app",
            DeviceKind::Vasio => "vasio",
            DeviceKind::Vaio => "vaio",
            DeviceKind::NetSend => "net-out",
            DeviceKind::NetReceive => "net-in",
            DeviceKind::WasapiLoopback => "wasapi-loop",
            DeviceKind::VbanReceive => "vban-in",
            DeviceKind::VbanSend => "vban-out",
        }
    }

    /// Parses a prefix produced by [`DeviceKind::prefix`].
    pub fn from_prefix(p: &str) -> Option<Self> {
        [
            DeviceKind::Asio,
            DeviceKind::WasapiRender,
            DeviceKind::WasapiCapture,
            DeviceKind::AppCapture,
            DeviceKind::Vasio,
            DeviceKind::Vaio,
            DeviceKind::NetSend,
            DeviceKind::NetReceive,
            DeviceKind::WasapiLoopback,
            DeviceKind::VbanReceive,
            DeviceKind::VbanSend,
        ]
        .into_iter()
        .find(|k| k.prefix() == p)
    }
}

/// A CLAP or VST3 plugin found on this PC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInfo {
    /// The `.clap` file, or the `.vst3` bundle (or module file).
    pub path: String,
    /// The CLAP plugin id, or the VST3 class id (32 hex digits).
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
}

/// One parameter of a loaded plugin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamState {
    pub id: u32,
    pub name: String,
    /// Grouping path the plugin gives (e.g. `Filter/Envelope`), may be empty.
    pub module: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub value: f64,
    /// The value as the plugin shows it (e.g. `-6.0 dB`).
    pub text: String,
    /// Takes whole-number values only.
    pub stepped: bool,
    /// The plugin reports it; it cannot be set.
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PluginStatus {
    Running,
    /// It reported an error or crashed while processing; its bus is silent
    /// until the plugin is loaded again.
    Faulted,
    /// It could not be loaded (e.g. its file is missing); its bus is silent.
    Failed(String),
}

/// The plugin on an insert bus.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoadedPlugin {
    /// The bus's slot id.
    pub bus: u32,
    pub info: PluginInfo,
    pub status: PluginStatus,
    /// Samples of delay the plugin reports. The engine delays the other paths
    /// by as much, so everything still arrives together.
    pub latency: u32,
    /// The plugin has an editor of its own.
    pub has_editor: bool,
    /// Its editor is open.
    pub editor_open: bool,
    pub params: Vec<ParamState>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub kind: DeviceKind,
    pub name: String,
    pub inputs: u32,
    pub outputs: u32,
}

// A full `State` (a subscription's first reply) is much larger than the other
// replies; replies are built once and moved rarely, so it is not boxed.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Response {
    Ok,
    Points(Vec<PointState>),
    Slots(Vec<SlotState>),
    /// `notices`: engine-wide conditions a user should know about (e.g.
    /// device changes not being saved).
    Health {
        blocks: u64,
        slots: Vec<SlotHealth>,
        notices: Vec<String>,
    },
    Error(String),
    Devices(Vec<DeviceInfo>),
    SlotsAdded(Vec<u32>),
    /// The full state, first reply on a subscription.
    Snapshot(State),
    /// One event on a subscription (envelope id 0).
    Event(Event),
    Status(EngineStatus),
    /// A mutation succeeded; `version` is the state version after it.
    Applied {
        version: u64,
    },
    /// `AddDevice` succeeded over the pipe: the new slots, and the version after it.
    Added {
        ids: Vec<u32>,
        version: u64,
    },
    Plugins(Vec<PluginInfo>),
    Scenes(Vec<SceneInfo>),
    /// The reply to [`Command::Hello`].
    Welcome(Welcome),
    /// The tap just created (the reply to [`Command::CreateTap`]).
    Tap(TapInfo),
    /// Every tap now (the reply to [`Command::ListTaps`]).
    Taps(Vec<TapInfo>),
    /// Pairings waiting for a person (the reply to [`Command::ListPairings`]).
    Pairings(Vec<PairingInfo>),
    /// Peers both ends approved (the reply to [`Command::ListPaired`]).
    Paired(Vec<PairedInfo>),
    /// This engine's own identity (the reply to [`Command::Identity`]).
    Identity(IdentityInfo),
    /// Every tap's counters (the reply to [`Command::ListTapStats`]).
    TapStats(Vec<TapStat>),
    /// The longest plugin delay compensation now applied, in frames (the reply
    /// to [`Command::Latency`]).
    Latency {
        frames: u32,
    },
    /// The saved MIDI rigs (the reply to [`Command::ListRigs`]).
    Rigs(Vec<RigInfo>),
    /// The soundboard's pads (the reply to [`Command::ListSoundPads`]).
    SoundPads(Vec<SoundPad>),
    /// The settings the engine starts with, and those it is running with now
    /// (they differ until a restart, and while start-up flags override them).
    EngineSettings {
        saved: EngineSettings,
        running: EngineSettings,
    },
    /// An effect joined a chain (the reply to [`Command::InsertEffect`] and
    /// [`Command::CopyEffect`]): its key, and the state version after it.
    EffectAdded {
        key: u32,
        version: u64,
    },
    /// The reply to [`Command::ListEffectPresets`]: per effect, factory
    /// presets first, then by name.
    EffectPresets(Vec<EffectPresetInfo>),
    /// The reply to [`Command::ListChainPresets`]: factory presets first.
    ChainPresets(Vec<ChainPresetInfo>),
    /// The reply to [`Command::ListFoundPeers`], sorted by name.
    FoundPeers(Vec<FoundPeer>),
    /// The reply to [`Command::GetLibrary`].
    Library(Box<Library>),
}

/// Live engine numbers: in snapshots and in every telemetry event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EngineStatus {
    /// The master clock's binding, e.g. `asio:GoXLR ASIO Driver`, or `internal`.
    pub master: String,
    pub sample_rate: f64,
    pub block: u32,
    /// Engine blocks run.
    pub blocks: u64,
    /// Smoothed fraction (0..=1) of the block period spent processing.
    pub dsp_load: f32,
    /// Sum of all slots' under- and overruns.
    pub xruns: u64,
}

/// The default longest tail, in milliseconds.
pub const DEFAULT_TAIL_MS: u32 = 10_000;
/// The longest tail a user can set, in milliseconds.
pub const MAX_TAIL_MS: u32 = 60_000;

/// How a scene or rack change treats the outgoing path's tail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailState {
    /// Keep the outgoing path running until it is silent (or times out);
    /// false cuts it at once.
    pub enabled: bool,
    /// Longest a tail may run, in milliseconds.
    pub timeout_ms: u32,
}

impl Default for TailState {
    fn default() -> Self {
        TailState { enabled: true, timeout_ms: DEFAULT_TAIL_MS }
    }
}

/// The matrix input channels the soundboard owns: it mixes clips into them
/// and they are routed like any other source. Even channels start a stereo
/// pair (a pad plays on one pair), so there are this many / 2 targets.
pub const SOUNDBOARD_CHANNELS: u32 = 16;
/// Most pads a soundboard holds.
pub const MAX_SOUND_PADS: usize = 64;
/// Longest pad name, in characters.
pub const MAX_SOUND_NAME: usize = 64;
/// Longest category name, in characters.
pub const MAX_SOUND_CATEGORY: usize = 32;

fn default_speed() -> f32 {
    1.0
}

/// What pressing a pad again does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayMode {
    /// Plays once; a press while it plays is ignored.
    #[default]
    OneShot,
    /// Plays until pressed again (a press stops it).
    PlayStop,
    /// A press starts it over from the beginning.
    Restart,
    /// Each press starts another copy on top.
    Overlap,
    /// Repeats until pressed again.
    Loop,
    /// Plays after the pad playing before it finishes.
    Queue,
}

impl PlayMode {
    /// Every mode, in the order a picker shows them.
    pub const ALL: [PlayMode; 6] =
        [PlayMode::OneShot, PlayMode::PlayStop, PlayMode::Restart, PlayMode::Overlap, PlayMode::Loop, PlayMode::Queue];

    /// Its name, as a person reads it.
    pub fn label(self) -> &'static str {
        match self {
            PlayMode::OneShot => "One shot",
            PlayMode::PlayStop => "Play/Stop",
            PlayMode::Restart => "Restart",
            PlayMode::Overlap => "Overlap",
            PlayMode::Loop => "Loop",
            PlayMode::Queue => "Queue",
        }
    }
}

/// One soundboard pad: a clip and how it plays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SoundPad {
    /// Unique; 0 in a request makes a new one.
    pub id: u32,
    pub name: String,
    /// The clip file (MP3, WAV, OGG, M4A/AAC, FLAC…).
    pub path: String,
    /// A short badge shown on the pad (an emoji or initials).
    #[serde(default)]
    pub emoji: String,
    /// An image shown on the pad instead of the emoji, if it loads.
    #[serde(default)]
    pub image: Option<String>,
    /// The group it is filed under (empty: none).
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub color: Option<Rgb>,
    pub gain_db: f32,
    /// -1 (left) to 1 (right).
    pub pan: f32,
    pub fade_in_ms: u32,
    pub fade_out_ms: u32,
    /// Trim: where it starts, and where it ends (`None`: the clip's end), in
    /// source frames.
    pub start_frame: u64,
    pub end_frame: Option<u64>,
    pub mode: PlayMode,
    /// Routing target: a stereo pair of the soundboard's input channels,
    /// counted from [`SOUNDBOARD_CHANNELS`]' first, 0-based.
    pub channel: u32,
    /// A keyboard shortcut, as its key's name (e.g. `1`, `Q`, `F5`).
    #[serde(default)]
    pub shortcut: Option<String>,
    /// A MIDI control that triggers it.
    #[serde(default)]
    pub midi: Option<MidiControl>,
    /// Also send it to this insert bus (its first send column), at `send_db`.
    #[serde(default)]
    pub send_bus: Option<u32>,
    #[serde(default)]
    pub send_db: f32,
    /// Playback speed, which also shifts pitch (1: as recorded).
    #[serde(default = "default_speed")]
    pub speed: f32,
    /// This pad's playback ducks the configured input.
    #[serde(default)]
    pub duck: bool,
    /// The clip's length in source frames (filled when it is loaded).
    #[serde(default)]
    pub frames: u64,
    /// A small waveform for the editor: 0..=255 per bucket (filled when loaded).
    #[serde(default)]
    pub peaks: Vec<u8>,
}

impl Default for SoundPad {
    /// A pad that plays at normal speed and gain (the fields a UI edits).
    fn default() -> Self {
        SoundPad {
            id: 0,
            name: String::new(),
            path: String::new(),
            emoji: String::new(),
            image: None,
            category: String::new(),
            color: None,
            gain_db: 0.0,
            pan: 0.0,
            fade_in_ms: 0,
            fade_out_ms: 0,
            start_frame: 0,
            end_frame: None,
            mode: PlayMode::OneShot,
            channel: 0,
            shortcut: None,
            midi: None,
            send_bus: None,
            send_db: 0.0,
            speed: 1.0,
            duck: false,
            frames: 0,
            peaks: Vec::new(),
        }
    }
}

impl SoundPad {
    /// A pad for `path` with the defaults a new pad gets.
    pub fn new(name: impl Into<String>, path: impl Into<String>) -> SoundPad {
        SoundPad {
            name: name.into(),
            path: path.into(),
            gain_db: 0.0,
            fade_in_ms: 0,
            fade_out_ms: 0,
            speed: 1.0,
            ..SoundPad::default()
        }
    }
}

/// How clips duck another input while they play.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DuckSettings {
    pub enabled: bool,
    /// The first input channel turned down.
    pub first_input: u32,
    /// How many input channels are turned down (1 to 64).
    pub channels: u32,
    /// How far down, in dB (negative; -60 to 0).
    pub depth_db: f32,
    /// How fast it goes down, in milliseconds.
    pub attack_ms: u32,
    /// How fast it comes back, in milliseconds.
    pub release_ms: u32,
}

impl Default for DuckSettings {
    fn default() -> Self {
        DuckSettings { enabled: false, first_input: 0, channels: 2, depth_db: -12.0, attack_ms: 50, release_ms: 300 }
    }
}

/// The soundboard as clients see it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SoundboardState {
    /// The pads, sorted by id.
    pub pads: Vec<SoundPad>,
    /// The pads with a voice playing now, sorted.
    pub playing: Vec<u32>,
    pub ducking: DuckSettings,
}

/// Everything a subscriber needs to rebuild the engine's state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub version: u64,
    pub status: EngineStatus,
    /// Sorted by id.
    pub slots: Vec<SlotState>,
    /// Sorted by (input, output).
    pub points: Vec<PointState>,
    /// Devices that can be added.
    pub devices: Vec<DeviceInfo>,
    pub notices: Vec<String>,
    /// CLAP and VST3 plugins found on this PC, sorted by name.
    pub plugins: Vec<PluginInfo>,
    /// Plugin files that failed the load check: (path, why).
    pub bad_plugins: Vec<(String, String)>,
    /// The first effect on each insert bus that has one, sorted by bus id
    /// (`bus_chains` has them all).
    pub bus_plugins: Vec<LoadedPlugin>,
    /// Scenes, in the order they were made.
    pub scenes: Vec<SceneInfo>,
    /// The scene last recalled, until something else changes the mix.
    pub current_scene: Option<String>,
    /// A recall is gliding to its scene.
    pub morphing: bool,
    /// MIDI inputs open now.
    pub midi_inputs: Vec<String>,
    pub midi_bindings: Vec<MidiBinding>,
    /// The route waiting for a control to be moved (MIDI Learn).
    pub midi_learning: Option<(u32, u32)>,
    /// Luau scripts, sorted by name.
    pub scripts: Vec<ScriptInfo>,
    /// Other Confluence engines found on the network, sorted by name.
    #[serde(default)]
    pub peers: Vec<Peer>,
    /// Every fixed slot position (spec: slot model).
    #[serde(default)]
    pub positions: Vec<PositionState>,
    /// Per-control scaling curves, sorted by control.
    #[serde(default)]
    pub midi_curves: Vec<MidiCurve>,
    /// Widget groups (gangs and radio sets), in the order they were made.
    #[serde(default)]
    pub widget_groups: Vec<WidgetGroup>,
    /// Action lists, in the order they were made.
    #[serde(default)]
    pub action_lists: Vec<ActionList>,
    /// The setlist and where in it the show is.
    #[serde(default)]
    pub setlist: SetlistState,
    /// The latest received MIDI messages, oldest first, at most
    /// [`MIDI_MONITOR_CAPACITY`].
    #[serde(default)]
    pub midi_monitor: Vec<MidiMonitorEntry>,
    /// Saved MIDI rigs, in the order they were made.
    #[serde(default)]
    pub rigs: Vec<RigInfo>,
    /// The rig last recalled, until the MIDI setup changes by other means.
    #[serde(default)]
    pub current_rig: Option<String>,
    /// The scriptlet library, sorted by file name.
    #[serde(default)]
    pub scriptlets: Vec<ScriptletInfo>,
    /// The scriptlet chain, in processing order: file names in the library.
    #[serde(default)]
    pub scriptlet_chain: Vec<String>,
    /// Tail handling for scene and rack changes.
    #[serde(default)]
    pub tail: TailState,
    /// The soundboard's pads, what plays, and its ducking.
    #[serde(default)]
    pub soundboard: SoundboardState,
    /// The scenes that restore which routes exist, by name.
    #[serde(default)]
    pub scene_routes: Vec<String>,
    /// Channels no scene recall touches.
    #[serde(default)]
    pub recall_safe: RecallSafe,
    /// What [`Command::Undo`] would take back (`None`: nothing).
    #[serde(default)]
    pub undo: Option<String>,
    /// What [`Command::Redo`] would make again.
    #[serde(default)]
    pub redo: Option<String>,
    /// The chain of each insert bus that has effects, sorted by bus id.
    #[serde(default)]
    pub bus_chains: Vec<BusChain>,
    /// The macros and modulators of each insert bus that has any set, sorted by
    /// bus id. One that is not here is as [`BusControls::new`] makes it.
    #[serde(default)]
    pub bus_controls: Vec<BusControls>,
    /// The MIDI controls bound to parameters, macros and bypass (those bound to
    /// routes are in `midi_bindings`).
    #[serde(default)]
    pub control_bindings: Vec<ControlBinding>,
    /// What [`Command::LearnControl`] waits to bind.
    #[serde(default)]
    pub control_learning: Option<ControlTarget>,
    /// The plugin library in short; `plugins` holds what is kept and scanned.
    #[serde(default)]
    pub library: LibraryStatus,
    /// Instruments and what plays them.
    #[serde(default)]
    pub playing: Playing,
}

/// One difference between two published states.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Change {
    /// The position table changed (sent whole: it is small).
    PositionsChanged(Vec<PositionState>),
    /// Added or modified.
    PointSet(PointState),
    PointRemoved {
        input: u32,
        output: u32,
    },
    SlotAdded(SlotState),
    /// Same id, some field changed (e.g. `online`).
    SlotChanged(SlotState),
    SlotRemoved {
        id: u32,
    },
    DevicesChanged(Vec<DeviceInfo>),
    NoticesChanged(Vec<String>),
    /// The discovered plugins and the files that failed the load check.
    PluginsChanged(Vec<PluginInfo>, Vec<(String, String)>),
    /// A bus's first effect was loaded, replaced, or changed other than by
    /// values, or another one became the first.
    BusPluginSet(LoadedPlugin),
    BusPluginRemoved {
        bus: u32,
    },
    /// The scenes, the current one, and whether a morph runs.
    ScenesChanged(Vec<SceneInfo>, Option<String>, bool),
    /// MIDI inputs, bindings, and the route being learned.
    MidiChanged(Vec<String>, Vec<MidiBinding>, Option<(u32, u32)>),
    ScriptsChanged(Vec<ScriptInfo>),
    PeersChanged(Vec<Peer>),
    /// Only a parameter's value (and its text) changed, on a bus's first effect.
    ParamChanged {
        bus: u32,
        id: u32,
        value: f64,
        text: String,
    },
    /// The per-control curves and the widget groups.
    WidgetsChanged(Vec<MidiCurve>, Vec<WidgetGroup>),
    /// The action lists and the setlist changed.
    ActionsChanged(Vec<ActionList>, SetlistState),
    /// The MIDI monitor changed as a whole: it was cleared or restarted.
    MidiMonitorChanged(Vec<MidiMonitorEntry>),
    /// New MIDI monitor entries were appended; the oldest fall off past
    /// [`MIDI_MONITOR_CAPACITY`].
    MidiMonitorAppended(Vec<MidiMonitorEntry>),
    /// The saved rigs and the one in force.
    RigsChanged(Vec<RigInfo>, Option<String>),
    /// The scriptlet library and the chain changed.
    ScriptletsChanged(Vec<ScriptletInfo>, Vec<String>),
    /// The tail setting changed.
    TailChanged(TailState),
    /// The pads were added, removed or changed (sent whole: a pad is small).
    SoundPadsChanged(Vec<SoundPad>),
    /// Which pads are playing changed.
    SoundPlayingChanged(Vec<u32>),
    /// The ducking settings changed.
    DuckingChanged(DuckSettings),
    /// Which scenes restore routes, and the channels recall leaves alone.
    SceneScopeChanged(Vec<String>, RecallSafe),
    /// What undo and redo would do now.
    HistoryChanged(Option<String>, Option<String>),
    /// A bus's chain changed other than by values: an effect joined, left,
    /// moved, was bypassed, faulted, and so on (sent whole).
    BusChainSet(BusChain),
    /// A bus has no effects any more.
    BusChainRemoved {
        bus: u32,
    },
    /// Only a parameter's value (and its text) changed, on any effect.
    EffectParamChanged {
        bus: u32,
        key: u32,
        id: u32,
        value: f64,
        text: String,
    },
    /// A bus's macros or modulators changed other than by a macro's value
    /// (sent whole).
    BusControlsSet(BusControls),
    /// A bus's macros and modulators are all blank again, or it is gone.
    BusControlsRemoved {
        bus: u32,
    },
    /// Only a macro's value changed.
    MacroMoved {
        bus: u32,
        index: u8,
        value: f32,
    },
    /// The controls bound to parameters, macros and bypass, and what waits to
    /// be bound.
    ControlBindingsChanged(Vec<ControlBinding>, Option<ControlTarget>),
    /// The library changed, or its work moved on.
    LibraryChanged(LibraryStatus),
    /// Which effects are instruments, what plays them, or what waits for a
    /// trigger changed (sent whole: it is small).
    PlayingChanged(Playing),
}

impl Change {
    /// The API version that introduced it. A client below it cannot decode
    /// the variant: postcard fails the whole frame on an unknown one, so
    /// [`shape`] drops it for such clients.
    pub fn since(&self) -> u16 {
        match self {
            Change::WidgetsChanged(..) => 22,
            Change::ActionsChanged(..) | Change::MidiMonitorChanged(..) | Change::MidiMonitorAppended(..) => 23,
            Change::RigsChanged(..) => 24,
            Change::ScriptletsChanged(..) => 25,
            Change::TailChanged(..) => 26,
            Change::SoundPadsChanged(..) | Change::SoundPlayingChanged(..) | Change::DuckingChanged(..) => 27,
            Change::SceneScopeChanged(..) | Change::HistoryChanged(..) => 30,
            Change::BusChainSet(..) | Change::BusChainRemoved { .. } | Change::EffectParamChanged { .. } => 31,
            Change::BusControlsSet(..)
            | Change::BusControlsRemoved { .. }
            | Change::MacroMoved { .. }
            | Change::ControlBindingsChanged(..)
            | Change::LibraryChanged(..) => 32,
            Change::PlayingChanged(..) => 33,
            // Every other change is in the oldest supported client's enum.
            _ => 13,
        }
    }
}

/// Peak and RMS of every slot channel, one byte each (see [`meter_byte`]).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct MeterFrame {
    /// `[peak, rms]` per input channel, from `first_input`.
    pub inputs: Vec<[u8; 2]>,
    /// `[peak, rms]` per output channel, from `first_output`.
    pub outputs: Vec<[u8; 2]>,
    pub first_input: u32,
    pub first_output: u32,
    /// Channels whose clip indicator is latched.
    pub clipped_in: Vec<u32>,
    pub clipped_out: Vec<u32>,
}

/// A meter value as one byte: -96..0 dBFS in 0.375 dB steps; 0 is silence (or below -96).
pub fn meter_byte(db: f32) -> u8 {
    if db.is_nan() || db <= -96.0 {
        return 0;
    }
    ((db.min(0.0) + 96.0) / 0.375).round().clamp(1.0, 255.0) as u8
}

/// The dBFS a meter byte stands for (`-inf` for 0).
pub fn byte_db(b: u8) -> f32 {
    if b == 0 {
        f32::NEG_INFINITY
    } else {
        -96.0 + b as f32 * 0.375
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    /// Levels, about 60 times a second, to `SubscribeMeters` clients only.
    Meters(MeterFrame),
    /// Versioned: `version` is the previous version + 1.
    Changed { version: u64, changes: Vec<Change> },
    /// Unversioned, about 10 Hz.
    Telemetry { status: EngineStatus, health: Vec<SlotHealth> },
    /// With every `Meters`, while a bus runs more than one effect (since API 32).
    EffectMeters(Vec<EffectLevel>),
    /// Where the modulators have every parameter they move, with every
    /// `Meters` while there are any, then once more with none (since API 32).
    Modulated(Vec<ModulatedParam>),
    /// What every effect costs, a few times a second to `SubscribeMeters`
    /// clients, when it changed (since API 33).
    EffectLoads(Vec<EffectLoad>),
    /// The notes of every bus that was given any, to `SubscribeMeters` clients
    /// only and only when they change: one that has not been told yet starts
    /// from none (since API 33).
    Notes(Vec<HeldNotes>),
}

impl Event {
    /// The API version that introduced it: an older client cannot decode it.
    pub fn since(&self) -> u16 {
        match self {
            Event::EffectMeters(_) | Event::Modulated(_) => 32,
            Event::EffectLoads(_) | Event::Notes(_) => 33,
            _ => 13,
        }
    }
}

/// The level coming out of one effect of a chain. The one before it is what
/// goes in; the first effect gets the bus's sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectLevel {
    pub bus: u32,
    pub key: u32,
    /// Its loudest channel's peak (see [`meter_byte`]).
    pub peak: u8,
}

/// What one effect costs the audio thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectLoad {
    pub bus: u32,
    pub key: u32,
    /// The share of a block's time it takes, in thousandths.
    pub permille: u16,
    /// It rests: nothing goes in and its tail is over.
    pub resting: bool,
}

/// The engine channel space a tap reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TapSource {
    /// Input rows: device inputs and insert-bus returns.
    Inputs,
    /// Output columns: the mix sent to devices.
    Outputs,
}

/// One read-only audio tap, as clients see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TapInfo {
    pub id: u32,
    pub source: TapSource,
    pub first: u32,
    pub channels: u32,
    /// Base name of the shared-memory stream
    /// (`confluence_shm::Client::connect`): interleaved f32 at the engine's
    /// rate, one block per engine block. The client sets the stream's
    /// `client_active` while it reads; the engine writes nothing while it is 0.
    pub name: String,
    /// A client is attached and consuming, as of this reply.
    pub attached: bool,
}

/// How much audio a tap's ring holds, as its creator asks for it. The engine
/// clamps it to whole engine blocks: at least one, at most a few seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TapCapacity {
    /// Frames at the engine's rate.
    Frames(u32),
    /// Milliseconds at the engine's rate.
    Millis(u32),
}

/// One tap's counters, as clients see them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TapStat {
    pub id: u32,
    /// Frames the ring holds, after the engine's clamp: how far a client may
    /// fall behind before blocks are dropped.
    pub capacity_frames: u32,
    /// Engine blocks dropped because the ring was full: the client did not
    /// read them in time. Blocks skipped while no client is attached do not
    /// count.
    pub dropped: u64,
}

/// How far a pairing has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PairingState {
    /// Handshake messages going both ways.
    Handshaking,
    /// The peer's key is known: compare the fingerprint with the other machine.
    Asking,
    /// Approved: the two ends are agreeing on keys.
    Seeding,
}

/// One pairing in progress.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingInfo {
    /// The peer's network address (`ip:port`).
    pub address: String,
    /// Its static public key.
    pub peer: [u8; 32],
    /// What to compare with the other machine's screen.
    pub fingerprint: String,
    pub state: PairingState,
}

/// A peer both ends approved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedInfo {
    /// Its static public key.
    pub peer: [u8; 32],
    /// Its fingerprint, as the other machine shows it.
    pub fingerprint: String,
    /// Where it was paired (`ip:port`).
    pub address: String,
}

/// This engine's identity, for a pairing screen: what to show next to the
/// peer's fingerprint, and where to reach it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityInfo {
    /// Its static public key.
    pub public: [u8; 32],
    /// What the other machine's screen must show the same of.
    pub fingerprint: String,
    /// `ip:port` pairing reaches it at (`None`: network audio is off).
    pub net: Option<String>,
}

/// Every message on the wire carries the protocol version and a request id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope<T> {
    pub version: u16,
    pub id: u32,
    pub body: T,
}

impl<T> Envelope<T> {
    pub fn new(id: u32, body: T) -> Self {
        Self { version: API_VERSION, id, body }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("i/o: {0}")]
    Io(#[from] io::Error),
    #[error("frame of {0} bytes exceeds the limit")]
    TooLarge(u32),
    #[error("decode: {0}")]
    Decode(#[from] postcard::Error),
    #[error("unsupported protocol version {0}")]
    Version(u16),
}

/// Writes `value` as a little-endian u32 length followed by postcard bytes.
pub fn write_frame<W: Write, T: Serialize>(w: &mut W, value: &T) -> Result<(), FrameError> {
    let bytes = postcard::to_stdvec(value)?;
    let len = u32::try_from(bytes.len()).map_err(|_| FrameError::TooLarge(u32::MAX))?;
    if len > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(len));
    }
    w.write_all(&len.to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()?;
    Ok(())
}

/// Reads one frame. Returns `Ok(None)` on a clean end of stream before a frame starts.
pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(r: &mut R) -> Result<Option<T>, FrameError> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_le_bytes(len);
    if len > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(len));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)?;
    Ok(Some(postcard::from_bytes(&buf)?))
}

/// Reads one enveloped frame and rejects other protocol versions.
pub fn read_envelope<R: Read, T: for<'de> Deserialize<'de>>(r: &mut R) -> Result<Option<Envelope<T>>, FrameError> {
    match read_frame::<R, Envelope<T>>(r)? {
        Some(env) if env.version != API_VERSION => Err(FrameError::Version(env.version)),
        other => Ok(other),
    }
}

/// As [`read_envelope`], but accepts any protocol version from `oldest` up to
/// [`API_VERSION`]. The journal uses it, so files written by an older engine
/// still replay (commands are only ever appended, never reordered).
pub fn read_envelope_since<R: Read, T: for<'de> Deserialize<'de>>(
    r: &mut R,
    oldest: u16,
) -> Result<Option<Envelope<T>>, FrameError> {
    match read_frame::<R, Envelope<T>>(r)? {
        Some(env) if env.version < oldest || env.version > API_VERSION => Err(FrameError::Version(env.version)),
        other => Ok(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_commands_come_after_the_older_ones() {
        let first = |c: &Command| postcard::to_allocvec(c).unwrap()[0];
        assert_eq!(first(&Command::Status), 10);
        let bus = BusRef::Id(3);
        let cmds = [
            Command::AddBus { name: "b".into(), channels: 2, first_input: None, first_output: None },
            Command::ListPlugins,
            Command::LoadPlugin { bus, path: "p.clap".into(), plugin_id: "x".into() },
            Command::UnloadPlugin { bus },
            Command::SetParam { bus, param: 1, value: -6.0 },
            Command::SetPluginState { bus: BusRef::At(8), state: vec![1, 2, 3] },
            Command::ShowEditor { bus },
            Command::HideEditor { bus },
            Command::SaveScene { name: "Verse".into(), morph_ms: 500 },
            Command::PutScene {
                scene: Scene {
                    name: "Verse".into(),
                    morph_ms: 500,
                    points: vec![PointState { input: 1, output: 2, gain_db: -3.0, mute: false, invert: false }],
                    params: vec![SceneParam { bus_at: 8, param: 1, value: -6.0 }],
                },
            },
            Command::DeleteScene { name: "Verse".into() },
            Command::SetSceneMorph { name: "Verse".into(), morph_ms: 2000 },
            Command::RecallScene { name: "Verse".into() },
            Command::ListScenes,
            Command::LearnMidi { input: 1, output: 2 },
            Command::CancelMidiLearn,
            Command::SetMidiBinding {
                binding: MidiBinding { device: "nanoKONTROL2".into(), channel: 1, cc: 7, input: 1, output: 2 },
            },
            Command::RemoveMidiBinding { device: "nanoKONTROL2".into(), channel: 1, cc: 7 },
            Command::InjectMidi { device: "nanoKONTROL2".into(), bytes: vec![0xB0, 7, 100] },
            Command::SetScript { name: "mute".into(), source: "-- hi".into(), enabled: true },
            Command::DeleteScript { name: "mute".into() },
        ];
        for (n, c) in cmds.iter().enumerate() {
            assert_eq!(first(c), 11 + n as u8, "{c:?}");
            let bytes = postcard::to_allocvec(c).unwrap();
            assert_eq!(&postcard::from_bytes::<Command>(&bytes).unwrap(), c);
        }
        assert!(cmds[2].is_mutation() && cmds[3].is_mutation() && cmds[4].is_mutation() && cmds[5].is_mutation());
        assert!(!cmds[1].is_mutation());
        assert!(!cmds[6].is_mutation() && !cmds[7].is_mutation(), "editors are not saved");
        assert!(cmds[8..13].iter().all(Command::is_mutation), "scene commands are saved");
        assert!(!cmds[13].is_mutation(), "listing is not");
        let saved: Vec<bool> = cmds[14..].iter().map(Command::is_mutation).collect();
        assert_eq!(
            saved,
            [false, false, true, true, false, true, true],
            "learn/cancel/inject not saved; bindings, scripts are"
        );
    }

    #[test]
    fn add_bus_round_trips_and_older_variants_keep_their_index() {
        let cmd = Command::AddBus { name: "Reverb".into(), channels: 2, first_input: Some(4), first_output: None };
        let bytes = postcard::to_allocvec(&cmd).unwrap();
        assert_eq!(postcard::from_bytes::<Command>(&bytes).unwrap(), cmd);
        // Older variants keep their index (Status is 10) and AddBus comes after
        // them, so old journals and clients decode unchanged.
        assert_eq!(postcard::to_allocvec(&Command::Status).unwrap(), vec![10]);
        assert_eq!(bytes[0], 11);
    }

    #[test]
    fn position_and_meter_commands_come_after_older_variants_and_round_trip() {
        let colour = postcard::to_allocvec(&Command::SetColor { key: String::new(), color: None }).unwrap()[0];
        let cmds = [
            Command::FillPosition { pos: "asio:2".parse().unwrap(), kind: DeviceKind::Asio, name: "MOTU".into() },
            Command::ClearPosition { pos: "win-out:1".parse().unwrap() },
            Command::SetVirtual { pos: "vasio:B".parse().unwrap(), on: true, shape: Some((8, 8)) },
            Command::SetMaster { pos: None },
            Command::SubscribeMeters,
            Command::ClearClip,
        ];
        for (i, c) in cmds.iter().enumerate() {
            let b = postcard::to_allocvec(c).unwrap();
            assert_eq!(b[0], colour + 1 + i as u8, "{c:?} keeps its index");
            assert_eq!(&postcard::from_bytes::<Command>(&b).unwrap(), c);
        }
        // Positions persist in devices.json (like AddDevice), not the journal.
        assert!(cmds.iter().all(|c| !c.is_mutation()));
    }

    #[test]
    fn label_commands_come_after_clear_clip_and_round_trip() {
        let clear = postcard::to_allocvec(&Command::ClearClip).unwrap()[0];
        let cmds = [
            Command::SetSlotLabel {
                id: 3,
                channel: Some(ChannelRef { input: true, index: 2 }),
                name: Some("Kick".into()),
            },
            Command::SetLabel { key: "pos:asio:1/in/3".into(), name: None },
        ];
        for (i, c) in cmds.iter().enumerate() {
            let b = postcard::to_allocvec(c).unwrap();
            assert_eq!(b[0], clear + 1 + i as u8, "{c:?} keeps its index");
            assert_eq!(&postcard::from_bytes::<Command>(&b).unwrap(), c);
        }
    }

    #[test]
    fn set_enabled_comes_after_the_label_commands_and_round_trips() {
        let label = postcard::to_allocvec(&Command::SetLabel { key: String::new(), name: None }).unwrap()[0];
        let c = Command::SetEnabled { pos: "win-out:3".parse().unwrap(), on: false };
        let b = postcard::to_allocvec(&c).unwrap();
        assert_eq!(b[0], label + 1, "appended: older journals still read");
        assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), c);
        assert!(!c.is_mutation(), "positions persist in devices.json");
        let s = PositionStatus::Disabled;
        assert_eq!(postcard::from_bytes::<PositionStatus>(&postcard::to_allocvec(&s).unwrap()).unwrap(), s);
        assert_eq!(API_VERSION, 33, "bump once per batch of appended API");
        assert_eq!(MIN_API_VERSION, 13, "a change filtered by shape() keeps the window open");
    }

    #[test]
    fn hello_is_appended_and_a_welcome_round_trips() {
        let enabled =
            postcard::to_allocvec(&Command::SetEnabled { pos: "win-out:3".parse().unwrap(), on: false }).unwrap()[0];
        let hello = Command::Hello { min_version: 12, max_version: 13 };
        let bytes = postcard::to_allocvec(&hello).unwrap();
        assert_eq!(bytes[0], enabled + 1, "appended: older journals still read");
        assert_eq!(postcard::from_bytes::<Command>(&bytes).unwrap(), hello);
        assert!(!hello.is_mutation(), "an introduction changes nothing");
        let welcome = Response::Welcome(Welcome {
            version: API_VERSION,
            min_version: MIN_API_VERSION,
            max_version: API_VERSION,
            capabilities: vec![Capability::Meters, Capability::Plugins],
        });
        let b = postcard::to_allocvec(&welcome).unwrap();
        assert_eq!(postcard::from_bytes::<Response>(&b).unwrap(), welcome);
    }

    #[test]
    fn tap_commands_are_appended_and_round_trip() {
        let hello = postcard::to_allocvec(&Command::Hello { min_version: 13, max_version: 13 }).unwrap()[0];
        let create = Command::CreateTap { source: TapSource::Outputs, first: 2, channels: 2 };
        let b = postcard::to_allocvec(&create).unwrap();
        assert_eq!(b[0], hello + 1, "appended: older journals still read");
        assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), create);
        assert!(!create.is_mutation(), "taps are runtime only, never journaled");
        let info = TapInfo {
            id: 1,
            source: TapSource::Outputs,
            first: 2,
            channels: 2,
            name: "confluence-tap-1-1".into(),
            attached: false,
        };
        for resp in [Response::Tap(info.clone()), Response::Taps(vec![info])] {
            let b = postcard::to_allocvec(&resp).unwrap();
            assert_eq!(postcard::from_bytes::<Response>(&b).unwrap(), resp);
        }
    }

    #[test]
    fn tap_sizing_and_stats_are_appended_and_round_trip() {
        let window = postcard::to_allocvec(&Command::OpenPairingWindow { seconds: 0 }).unwrap()[0];
        let create = Command::CreateTapSized {
            source: TapSource::Inputs,
            first: 1,
            channels: 2,
            capacity: TapCapacity::Millis(250),
        };
        let b = postcard::to_allocvec(&create).unwrap();
        assert!(b[0] > window, "appended: older journals still read");
        assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), create);
        assert!(!create.is_mutation(), "taps are runtime only, never journaled");
        let list = Command::ListTapStats;
        let b = postcard::to_allocvec(&list).unwrap();
        assert_eq!(b[0], window + 2, "appended after CreateTapSized");
        assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), list);
        assert!(!list.is_mutation(), "counting reads nothing");

        let stat = TapStat { id: 1, capacity_frames: 256, dropped: 3 };
        let stats = Response::TapStats(vec![stat]);
        let b = postcard::to_allocvec(&stats).unwrap();
        assert_eq!(postcard::from_bytes::<Response>(&b).unwrap(), stats);
        let identity = Response::Identity(IdentityInfo { public: [0; 32], fingerprint: String::new(), net: None });
        assert_eq!(b[0], postcard::to_allocvec(&identity).unwrap()[0] + 1, "appended after Identity");
    }

    #[test]
    fn a_reply_is_trimmed_to_the_clients_version() {
        let welcome = Welcome {
            version: API_VERSION,
            min_version: MIN_API_VERSION,
            max_version: API_VERSION,
            capabilities: vec![Capability::Meters, Capability::AudioTap, Capability::Scriptlets],
        };
        let Response::Welcome(old) = shape(Response::Welcome(welcome.clone()), 13) else { panic!() };
        assert_eq!(old.version, 13, "it says which version it speaks");
        assert_eq!(old.capabilities, [Capability::Meters], "nothing a v13 client cannot decode");
        let Response::Welcome(v23) = shape(Response::Welcome(welcome.clone()), 23) else { panic!() };
        assert_eq!(v23.capabilities, [Capability::Meters, Capability::AudioTap], "scriptlets are newer");
        let Response::Welcome(now) = shape(Response::Welcome(welcome), API_VERSION) else { panic!() };
        assert_eq!(now.capabilities.len(), 3);
        assert_eq!(shape(Response::Ok, 13), Response::Ok, "most replies need nothing");
        for c in [Capability::Meters, Capability::AudioTap, Capability::Scriptlets] {
            assert!(c.since() <= API_VERSION, "{c:?} must fit the current version");
        }
    }

    #[test]
    fn a_change_a_client_cannot_decode_is_trimmed_from_an_event() {
        let event = |changes| Response::Event(Event::Changed { version: 7, changes });
        let point = Change::PointRemoved { input: 0, output: 1 };
        let control = MidiControl { device: "Pad".into(), channel: 1, cc: 7 };
        let widgets = Change::WidgetsChanged(
            vec![MidiCurve { control: control.clone(), curve: ScaleCurve::SCurve }],
            vec![WidgetGroup::new("G", WidgetKind::Gang, WidgetMember::direct(control))],
        );
        let actions = Change::ActionsChanged(
            vec![ActionList {
                name: "Intro".into(),
                trigger: Trigger::Marker("End".into()),
                actions: vec![Action::Wait { ms: 1 }],
            }],
            SetlistState::default(),
        );
        let monitor = Change::MidiMonitorChanged(Vec::new());
        let appended = Change::MidiMonitorAppended(Vec::new());
        let rigs = Change::RigsChanged(Vec::new(), None);
        let scriptlets = Change::ScriptletsChanged(Vec::new(), Vec::new());
        let tail = Change::TailChanged(TailState::default());
        let all = || {
            vec![
                point.clone(),
                widgets.clone(),
                actions.clone(),
                monitor.clone(),
                appended.clone(),
                rigs.clone(),
                scriptlets.clone(),
                tail.clone(),
            ]
        };
        assert_eq!(
            shape(event(all()), 21),
            event(vec![point.clone()]),
            "a v21 client cannot decode WidgetsChanged: sending it would lose the subscription"
        );
        assert_eq!(
            shape(event(all()), 22),
            event(vec![point.clone(), widgets.clone()]),
            "a v22 client knows the widgets but not the action or monitor changes"
        );
        assert_eq!(
            shape(event(all()), 23),
            event(vec![point.clone(), widgets.clone(), actions.clone(), monitor.clone(), appended.clone()]),
            "a v23 client knows the actions and monitor but not the rigs, scriptlets or tail"
        );
        assert_eq!(
            shape(event(all()), 24),
            event(vec![
                point.clone(),
                widgets.clone(),
                actions.clone(),
                monitor.clone(),
                appended.clone(),
                rigs.clone()
            ]),
            "a v24 client knows the rigs but not the scriptlets or tail"
        );
        assert_eq!(
            shape(event(all()), 25),
            event(vec![
                point.clone(),
                widgets.clone(),
                actions.clone(),
                monitor.clone(),
                appended.clone(),
                rigs.clone(),
                scriptlets.clone()
            ]),
            "a v25 client knows the scriptlets but not the tail"
        );
        assert_eq!(shape(event(all()), API_VERSION), event(all()), "the current version knows them all");
    }

    #[test]
    fn effect_meters_are_appended_and_only_for_clients_that_know_them() {
        let e = Event::EffectMeters(vec![EffectLevel { bus: 1, key: 2, peak: 200 }]);
        let b = postcard::to_allocvec(&e).unwrap();
        assert_eq!(b[0], 3, "after Telemetry");
        assert_eq!(postcard::from_bytes::<Event>(&b).unwrap(), e);
        assert_eq!((e.since(), Event::Meters(MeterFrame::default()).since()), (32, 13));
        let e = Event::Modulated(vec![ModulatedParam { bus: 1, key: 2, param: 3, value: -4.5 }]);
        let b = postcard::to_allocvec(&e).unwrap();
        assert_eq!((b[0], e.since()), (4, 32), "after EffectMeters");
        assert_eq!(postcard::from_bytes::<Event>(&b).unwrap(), e);
    }

    #[test]
    fn change_variants_are_append_only() {
        let param =
            postcard::to_allocvec(&Change::ParamChanged { bus: 0, id: 0, value: 0.0, text: String::new() }).unwrap()[0];
        let widgets = postcard::to_allocvec(&Change::WidgetsChanged(Vec::new(), Vec::new())).unwrap()[0];
        let actions = postcard::to_allocvec(&Change::ActionsChanged(Vec::new(), SetlistState::default())).unwrap()[0];
        let monitor = postcard::to_allocvec(&Change::MidiMonitorChanged(Vec::new())).unwrap()[0];
        let appended = postcard::to_allocvec(&Change::MidiMonitorAppended(Vec::new())).unwrap()[0];
        let rigs = postcard::to_allocvec(&Change::RigsChanged(Vec::new(), None)).unwrap()[0];
        let scriptlets = postcard::to_allocvec(&Change::ScriptletsChanged(Vec::new(), Vec::new())).unwrap()[0];
        let tail = postcard::to_allocvec(&Change::TailChanged(TailState::default())).unwrap()[0];
        assert_eq!(
            (widgets, actions, monitor, appended, rigs, scriptlets, tail),
            (param + 1, param + 2, param + 3, param + 4, param + 5, param + 6, param + 7),
            "every change keeps its index: older events still decode"
        );
        assert_eq!((widgets_change().since(), actions_change().since(), rigs_change().since()), (22, 23, 24));
        assert_eq!(scriptlets_change().since(), 25);
        assert_eq!(tail_change().since(), 26);
        for c in [
            widgets_change(),
            actions_change(),
            monitor_change(),
            appended_change(),
            rigs_change(),
            scriptlets_change(),
            tail_change(),
        ] {
            assert!(c.since() <= API_VERSION, "{c:?} must fit the current version");
        }
    }

    fn widgets_change() -> Change {
        Change::WidgetsChanged(Vec::new(), Vec::new())
    }
    fn actions_change() -> Change {
        Change::ActionsChanged(Vec::new(), SetlistState::default())
    }
    fn monitor_change() -> Change {
        Change::MidiMonitorChanged(Vec::new())
    }
    fn appended_change() -> Change {
        Change::MidiMonitorAppended(Vec::new())
    }
    fn rigs_change() -> Change {
        Change::RigsChanged(Vec::new(), None)
    }
    fn scriptlets_change() -> Change {
        Change::ScriptletsChanged(Vec::new(), Vec::new())
    }
    fn tail_change() -> Change {
        Change::TailChanged(TailState::default())
    }

    #[test]
    fn pairing_commands_are_appended_and_round_trip() {
        let list_taps = postcard::to_allocvec(&Command::ListTaps).unwrap()[0];
        let start = Command::StartPairing { address: "127.0.0.1:6990".into() };
        let b = postcard::to_allocvec(&start).unwrap();
        assert_eq!(b[0], list_taps + 1, "appended: older journals still read");
        assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), start);
        assert!(!start.is_mutation(), "pairing is runtime only");
        let info = PairingInfo {
            address: "127.0.0.1:6990".into(),
            peer: [1; 32],
            fingerprint: "aaaa bbbb".into(),
            state: PairingState::Asking,
        };
        for resp in [
            Response::Pairings(vec![info.clone()]),
            Response::Paired(vec![PairedInfo {
                peer: info.peer,
                fingerprint: info.fingerprint.clone(),
                address: info.address,
            }]),
        ] {
            let b = postcard::to_allocvec(&resp).unwrap();
            assert_eq!(postcard::from_bytes::<Response>(&b).unwrap(), resp);
        }
    }

    #[test]
    fn latency_is_appended_and_round_trips() {
        let window = postcard::to_allocvec(&Command::OpenPairingWindow { seconds: 0 }).unwrap()[0];
        let latency = Command::Latency;
        let b = postcard::to_allocvec(&latency).unwrap();
        assert!(b[0] > window, "appended: older journals still read");
        assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), latency);
        assert!(!latency.is_mutation(), "a reading, not saved");
        let resp = Response::Latency { frames: 512 };
        let b = postcard::to_allocvec(&resp).unwrap();
        assert_eq!(postcard::from_bytes::<Response>(&b).unwrap(), resp);
    }

    #[test]
    fn restart_engine_is_appended_and_round_trips() {
        let window = postcard::to_allocvec(&Command::OpenPairingWindow { seconds: 5 }).unwrap()[0];
        let restart = Command::RestartEngine;
        let b = postcard::to_allocvec(&restart).unwrap();
        assert!(b[0] > window, "appended: older journals still read");
        assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), restart);
        assert!(!restart.is_mutation(), "a restart changes no state: it saves it");
    }

    #[test]
    fn action_and_monitor_types_are_appended_and_round_trip() {
        let restart = postcard::to_allocvec(&Command::RestartEngine).unwrap()[0];
        let list = ActionList {
            name: "Intro".into(),
            trigger: Trigger::Scene("Verse".into()),
            actions: vec![
                Action::RecallScene { name: "Quiet".into() },
                Action::Midi { device: "Pad".into(), bytes: vec![0xB0, 7, 100] },
                Action::SetParam { bus_at: 8, param: 1, value: -6.0 },
                Action::RouteGain { input: 1, output: 2, gain_db: -3.0 },
                Action::Wait { ms: 250 },
            ],
        };
        let cmds = [
            Command::PutActionList { list: list.clone() },
            Command::DeleteActionList { name: "Intro".into() },
            Command::PutSetlist {
                setlist: Setlist {
                    songs: vec![Song { name: "One".into(), parts: vec!["Verse".into(), "Chorus".into()] }],
                },
            },
            Command::SetSongPart { song: "One".into(), part: "Chorus".into() },
            Command::FireMarker { name: "End".into() },
            Command::ClearMidiMonitor,
        ];
        for (i, c) in cmds.iter().enumerate() {
            let b = postcard::to_allocvec(c).unwrap();
            assert_eq!(b[0], restart + 5 + i as u8, "{c:?} is appended after the widget commands");
            assert_eq!(&postcard::from_bytes::<Command>(&b).unwrap(), c);
        }
        assert!(cmds[..4].iter().all(Command::is_mutation), "lists, setlist and part are saved");
        assert!(
            !cmds[4].is_mutation() && !cmds[5].is_mutation(),
            "firing a marker or clearing the log changes no saved state"
        );
        // The tail setting is the newest command: after every scriptlet one.
        let reload = postcard::to_allocvec(&Command::ReloadScriptlets).unwrap()[0];
        let tail = Command::SetTail { enabled: true, timeout_ms: DEFAULT_TAIL_MS };
        let b = postcard::to_allocvec(&tail).unwrap();
        assert_eq!(b[0], reload + 1, "appended after the scriptlet commands");
        assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), tail);
        assert!(tail.is_mutation(), "the tail setting is saved");
        let entry = MidiMonitorEntry {
            at_ms: 12,
            device: "Pad".into(),
            channel: 1,
            kind: MidiKind::ControlChange,
            number: 7,
            value: 100,
        };
        let b = postcard::to_allocvec(&entry).unwrap();
        assert_eq!(postcard::from_bytes::<MidiMonitorEntry>(&b).unwrap(), entry);
    }

    #[test]
    fn scale_curves_shape_and_unshape_the_travel() {
        for c in ScaleCurve::ALL {
            assert_eq!(c.apply(0.0), 0.0, "{c:?}");
            assert_eq!(c.apply(1.0), 1.0, "{c:?}");
            let mut last = -1.0;
            for i in 0..=100 {
                let x = i as f32 / 100.0;
                let y = c.apply(x);
                assert!(y >= last && (0.0..=1.0).contains(&y), "{c:?} at {x}: {y}");
                last = y;
                assert!((c.invert(y) - x).abs() < 1e-3, "{c:?} inverts {x} -> {y}");
            }
        }
        assert_eq!(ScaleCurve::Linear.apply(0.5), 0.5);
        assert!(ScaleCurve::Exponential.apply(0.5) < 0.5, "finer near the bottom");
        assert!(ScaleCurve::SCurve.apply(0.25) < 0.25, "flat at the ends");
        assert!(ScaleCurve::SCurve.apply(0.75) > 0.75);
        assert_eq!(ScaleCurve::Exponential.invert(0.25), 0.5);
        assert_eq!(ScaleCurve::default(), ScaleCurve::Linear);
    }

    #[test]
    fn widget_commands_are_appended_and_round_trip() {
        let restart = postcard::to_allocvec(&Command::RestartEngine).unwrap()[0];
        let control = MidiControl { device: "nanoKONTROL2".into(), channel: 1, cc: 7 };
        let group = WidgetGroup::new(
            "Monitors",
            WidgetKind::Radio,
            WidgetMember { control: control.clone(), offset: 0.25, scale: 0.5 },
        );
        let cmds = [
            Command::SetMidiCurve { device: "nanoKONTROL2".into(), channel: 1, cc: 7, curve: ScaleCurve::SCurve },
            Command::RemoveMidiCurve { device: "nanoKONTROL2".into(), channel: 1, cc: 7 },
            Command::SetWidgetGroup { group: group.clone() },
            Command::RemoveWidgetGroup { name: "Monitors".into() },
        ];
        for (i, c) in cmds.iter().enumerate() {
            let b = postcard::to_allocvec(c).unwrap();
            assert_eq!(b[0], restart + 1 + i as u8, "{c:?} keeps its index");
            assert_eq!(&postcard::from_bytes::<Command>(&b).unwrap(), c);
            assert!(c.is_mutation(), "{c:?} is saved");
        }
        assert_eq!(group.member(&control).map(|m| m.follow(0.5)), Some(0.5));
        assert_eq!(WidgetMember::direct(control.clone()).follow(1.0), 1.0);
        assert_eq!(WidgetMember { control, offset: -1.0, scale: 2.0 }.follow(1.0), 1.0, "clamped");
    }

    #[test]
    fn rig_commands_are_appended_and_round_trip() {
        let clear = postcard::to_allocvec(&Command::ClearMidiMonitor).unwrap()[0];
        let rig = Rig {
            name: "Main".into(),
            bindings: vec![MidiBinding { device: "Pad".into(), channel: 1, cc: 7, input: 0, output: 0 }],
            curves: vec![MidiCurve {
                control: MidiControl { device: "Pad".into(), channel: 1, cc: 7 },
                curve: ScaleCurve::SCurve,
            }],
            groups: Vec::new(),
        };
        let cmds = [
            Command::ListRigs,
            Command::SaveRig { name: "Main".into() },
            Command::RecallRig { name: "Main".into() },
            Command::DeleteRig { name: "Main".into() },
            Command::PutRig { rig: rig.clone() },
        ];
        for (i, c) in cmds.iter().enumerate() {
            let b = postcard::to_allocvec(c).unwrap();
            assert_eq!(b[0], clear + 1 + i as u8, "{c:?} keeps its index");
            assert_eq!(&postcard::from_bytes::<Command>(&b).unwrap(), c);
        }
        assert!(!cmds[0].is_mutation(), "listing changes nothing");
        assert!(cmds[1..].iter().all(Command::is_mutation), "saving, recalling, deleting and restoring are");
        let b = postcard::to_allocvec(&rig).unwrap();
        assert_eq!(postcard::from_bytes::<Rig>(&b).unwrap(), rig);
        let info = RigInfo { name: "Main".into(), bindings: 1, curves: 1, groups: 0 };
        let resp = Response::Rigs(vec![info]);
        let b = postcard::to_allocvec(&resp).unwrap();
        assert_eq!(postcard::from_bytes::<Response>(&b).unwrap(), resp);
    }

    #[test]
    fn rig_changes_are_diffed_and_applied() {
        use crate::diff;
        let mut a = State {
            version: 0,
            status: EngineStatus {
                master: "internal".into(),
                sample_rate: 48_000.0,
                block: 256,
                blocks: 0,
                dsp_load: 0.0,
                xruns: 0,
            },
            slots: Vec::new(),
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
            setlist: SetlistState::default(),
            midi_monitor: Vec::new(),
            rigs: Vec::new(),
            current_rig: None,
            scriptlets: Vec::new(),
            scriptlet_chain: Vec::new(),
            tail: TailState::default(),
            soundboard: SoundboardState::default(),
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
        let mut b = a.clone();
        b.rigs = vec![RigInfo { name: "Main".into(), bindings: 2, curves: 1, groups: 0 }];
        b.current_rig = Some("Main".into());
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::RigsChanged(b.rigs.clone(), b.current_rig.clone())]);
        a.apply(&changes);
        assert_eq!(a, b);
        assert!(diff(&b, &b).is_empty());
    }

    #[test]
    fn widget_changes_are_diffed_and_applied() {
        use crate::diff;
        let a = State {
            version: 0,
            status: EngineStatus {
                master: "internal".into(),
                sample_rate: 48_000.0,
                block: 256,
                blocks: 0,
                dsp_load: 0.0,
                xruns: 0,
            },
            slots: Vec::new(),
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
            setlist: SetlistState::default(),
            midi_monitor: Vec::new(),
            rigs: Vec::new(),
            current_rig: None,
            scriptlets: Vec::new(),
            scriptlet_chain: Vec::new(),
            tail: TailState::default(),
            soundboard: SoundboardState::default(),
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
        let mut b = a.clone();
        let control = MidiControl { device: "Pad".into(), channel: 1, cc: 7 };
        b.midi_curves = vec![MidiCurve { control: control.clone(), curve: ScaleCurve::Exponential }];
        b.widget_groups = vec![WidgetGroup::new("G", WidgetKind::Gang, WidgetMember::direct(control))];
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::WidgetsChanged(b.midi_curves.clone(), b.widget_groups.clone())]);
        let mut applied = a;
        applied.apply(&changes);
        assert_eq!(applied, b);
        assert!(diff(&b, &b).is_empty());
    }

    #[test]
    fn slots_carry_channel_names_and_labels() {
        let s = SlotState {
            id: 1,
            name: "GoXLR".into(),
            device: "asio:GoXLR".into(),
            role: ClockRole::Soft,
            online: true,
            first_input: 0,
            inputs: 2,
            first_output: 0,
            outputs: 0,
            color: None,
            input_names: vec!["Mic".into(), "Chat".into()],
            output_names: Vec::new(),
            label: Some("Desk".into()),
            input_labels: vec![Some("Voice".into()), None],
            output_labels: Vec::new(),
        };
        let b = postcard::to_allocvec(&s).unwrap();
        assert_eq!(postcard::from_bytes::<SlotState>(&b).unwrap(), s);
    }

    #[test]
    fn labels_are_trimmed_capped_and_empty_means_none() {
        assert_eq!(clean_label(Some("  a  ")), Some("a".to_string()));
        assert_eq!(clean_label(Some("   ")), None);
        assert_eq!(clean_label(None), None);
        let long = "é".repeat(70);
        assert_eq!(clean_label(Some(&long)).unwrap().chars().count(), MAX_LABEL);
    }

    #[test]
    fn meter_bytes_cover_minus_96_to_0_db() {
        assert_eq!(meter_byte(f32::NEG_INFINITY), 0);
        assert_eq!(meter_byte(-200.0), 0);
        assert_eq!(meter_byte(0.0), 255);
        assert_eq!(meter_byte(6.0), 255, "clamped");
        assert!((byte_db(meter_byte(-12.0)) - -12.0).abs() <= 0.375);
        assert_eq!(byte_db(0), f32::NEG_INFINITY);
    }

    #[test]
    fn colour_commands_round_trip_are_saved_and_come_after_older_variants() {
        let by_slot = Command::SetSlotColor { id: 3, color: Some([0x40, 0xa0, 0xff]) };
        let by_key = Command::SetColor { key: "vasio:1".into(), color: None };
        for cmd in [&by_slot, &by_key] {
            let bytes = postcard::to_allocvec(cmd).unwrap();
            assert_eq!(&postcard::from_bytes::<Command>(&bytes).unwrap(), cmd);
            assert!(cmd.is_mutation(), "{cmd:?} is saved");
        }
        let script = postcard::to_allocvec(&Command::DeleteScript { name: String::new() }).unwrap()[0];
        assert!(postcard::to_allocvec(&by_slot).unwrap()[0] > script, "old journals decode unchanged");
    }

    #[test]
    fn a_bus_slot_is_recognised_by_its_device() {
        let s = SlotState {
            input_names: Vec::new(),
            output_names: Vec::new(),
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
            id: 1,
            name: "Reverb".into(),
            device: BUS_DEVICE.into(),
            role: ClockRole::Strict,
            online: true,
            first_input: 0,
            inputs: 2,
            first_output: 0,
            outputs: 2,
            color: None,
        };
        assert!(s.is_bus());
        assert!(!SlotState { device: "vasio:1".into(), ..s }.is_bus());
    }

    #[test]
    fn envelope_round_trips_through_frames() {
        let cmd = Envelope::new(7, Command::SetPoint { input: 1, output: 2, gain_db: -6.0, mute: false, invert: true });
        let mut wire = Vec::new();
        write_frame(&mut wire, &cmd).unwrap();
        write_frame(&mut wire, &Envelope::new(8, Command::ListPoints)).unwrap();
        let mut r = &wire[..];
        assert_eq!(read_envelope::<_, Command>(&mut r).unwrap(), Some(cmd));
        assert_eq!(read_envelope::<_, Command>(&mut r).unwrap().map(|e| e.id), Some(8));
        assert_eq!(read_envelope::<_, Command>(&mut r).unwrap(), None);
    }

    #[test]
    fn device_commands_round_trip() {
        let cmd = Envelope::new(3, Command::AddDevice { kind: DeviceKind::Asio, name: "MOTU Gen 5".into() });
        let mut wire = Vec::new();
        write_frame(&mut wire, &cmd).unwrap();
        assert_eq!(read_envelope::<_, Command>(&mut &wire[..]).unwrap(), Some(cmd));
        for k in [DeviceKind::Asio, DeviceKind::WasapiRender, DeviceKind::WasapiCapture, DeviceKind::AppCapture] {
            assert_eq!(DeviceKind::from_prefix(k.prefix()), Some(k));
        }
        assert_eq!(DeviceKind::from_prefix("nope"), None);
    }

    #[test]
    fn wasapi_loopback_is_appended_and_parses_from_its_prefix() {
        let last = postcard::to_allocvec(&DeviceKind::NetReceive).unwrap()[0];
        let loopback = postcard::to_allocvec(&DeviceKind::WasapiLoopback).unwrap()[0];
        assert_eq!(loopback, last + 1, "appended: older kinds keep their index");
        assert_eq!(DeviceKind::WasapiLoopback.prefix(), "wasapi-loop");
        assert_eq!(DeviceKind::from_prefix("wasapi-loop"), Some(DeviceKind::WasapiLoopback));
        let bytes = postcard::to_allocvec(&DeviceKind::WasapiLoopback).unwrap();
        assert_eq!(postcard::from_bytes::<DeviceKind>(&bytes).unwrap(), DeviceKind::WasapiLoopback);
    }

    #[test]
    fn oversized_length_prefix_is_rejected_without_allocating_it() {
        let mut wire = (MAX_FRAME_BYTES + 1).to_le_bytes().to_vec();
        wire.extend_from_slice(&[0; 8]);
        let err = read_frame::<_, Command>(&mut &wire[..]).unwrap_err();
        assert!(matches!(err, FrameError::TooLarge(_)));
    }

    #[test]
    fn other_versions_are_rejected() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &Envelope { version: 99, id: 1, body: Command::Health }).unwrap();
        assert!(matches!(read_envelope::<_, Command>(&mut &wire[..]), Err(FrameError::Version(99))));
    }

    #[test]
    fn truncated_frame_is_an_error_not_a_clean_end() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &Envelope::new(1, Command::ListSlots)).unwrap();
        wire.truncate(wire.len() - 1);
        assert!(read_frame::<_, Envelope<Command>>(&mut &wire[..]).is_err());
    }

    #[test]
    fn scriptlet_commands_changes_and_infos_are_appended_and_round_trip() {
        let reload = Command::ReloadScriptlets;
        let chain = Command::SetScriptletChain { chain: vec!["transpose.luau".into(), "filter.luau".into()] };
        let rb = postcard::to_allocvec(&reload).unwrap();
        let cb = postcard::to_allocvec(&chain).unwrap();
        assert_eq!(rb[0], cb[0] + 1, "appended after SetScriptletChain");
        assert_eq!(postcard::from_bytes::<Command>(&rb).unwrap(), reload);
        assert_eq!(postcard::from_bytes::<Command>(&cb).unwrap(), chain);
        assert!(!reload.is_mutation(), "reloading saves nothing");
        assert!(chain.is_mutation(), "the chain is saved");
        let info = ScriptletInfo {
            file: "transpose.luau".into(),
            name: "Transpose".into(),
            description: "Moves notes".into(),
            author: "Confluence".into(),
            version: "1.0.0".into(),
            status: ScriptletStatus::Stopped("boom".into()),
            log: vec!["hi".into()],
        };
        let change = Change::ScriptletsChanged(vec![info.clone()], vec![info.file.clone()]);
        let bytes = postcard::to_allocvec(&change).unwrap();
        assert_eq!(postcard::from_bytes::<Change>(&bytes).unwrap(), change);
        assert_eq!(change.since(), 25, "the scriptlet change came in v25, before the tail's v26");
        let status = ScriptletStatus::Running;
        assert_eq!(postcard::from_bytes::<ScriptletStatus>(&postcard::to_allocvec(&status).unwrap()).unwrap(), status);
    }

    #[test]
    fn scripts_are_checked_against_the_limits() {
        assert_eq!(script_problem("a", "", 0), None);
        assert_eq!(script_problem(" ", "", 0), Some("a script needs a name".into()));
        assert_eq!(script_problem(&"n".repeat(65), "", 0), Some("script names are at most 64 characters".into()));
        assert_eq!(
            script_problem(
                "a
b", "", 0
            ),
            Some("script names are one line of text".into())
        );
        let big = "-".repeat(MAX_SCRIPT_BYTES + 1);
        assert_eq!(script_problem("a", &big, 0), Some("scripts are at most 256 KB".into()));
        let half = "-".repeat(MAX_SCRIPT_BYTES / 2);
        assert_eq!(script_problem("a", &half, MAX_SCRIPTS_BYTES - half.len()), None);
        assert_eq!(
            script_problem("a", &half, MAX_SCRIPTS_BYTES - half.len() + 1),
            Some("all scripts together are at most 512 KB".into())
        );
    }

    fn a_pad() -> SoundPad {
        SoundPad {
            id: 3,
            name: "Air horn".into(),
            path: "horn.wav".into(),
            emoji: "📣".into(),
            image: None,
            category: "Funnies".into(),
            color: Some([0x40, 0xa0, 0xff]),
            gain_db: -3.0,
            pan: 0.25,
            fade_in_ms: 10,
            fade_out_ms: 200,
            start_frame: 100,
            end_frame: Some(20_000),
            mode: PlayMode::Overlap,
            channel: 1,
            shortcut: Some("Q".into()),
            midi: Some(MidiControl { device: "Pad".into(), channel: 1, cc: 36 }),
            send_bus: Some(8),
            send_db: -6.0,
            speed: 1.25,
            duck: true,
            frames: 30_000,
            peaks: vec![0, 128, 255],
        }
    }

    #[test]
    fn soundboard_commands_are_appended_and_round_trip() {
        let tail = postcard::to_allocvec(&Command::SetTail { enabled: true, timeout_ms: 1 }).unwrap()[0];
        let pad = a_pad();
        let ducking = DuckSettings::default();
        let cmds = [
            Command::LoadSoundClip { pad: Box::new(pad.clone()) },
            Command::PutSoundPad { pad: Box::new(pad.clone()) },
            Command::EditSoundPad { pad: Box::new(pad.clone()) },
            Command::RemoveSoundClip { id: 3 },
            Command::PlaySoundClip { id: 3 },
            Command::StopSoundClip { id: 3 },
            Command::StopAllClips,
            Command::ListSoundPads,
            Command::SetDucking { ducking },
            Command::LearnSoundMidi { id: 3 },
            Command::CancelSoundMidiLearn,
        ];
        for (i, c) in cmds.iter().enumerate() {
            let b = postcard::to_allocvec(c).unwrap();
            assert_eq!(b[0], tail + 1 + i as u8, "{c:?} is appended after SetTail");
            assert_eq!(&postcard::from_bytes::<Command>(&b).unwrap(), c);
        }
        let saved: Vec<bool> = cmds.iter().map(Command::is_mutation).collect();
        assert_eq!(
            saved,
            [true, true, true, true, false, false, false, false, true, false, false],
            "pads and ducking are saved; playing, listing and learning are not"
        );
        let resp = Response::SoundPads(vec![pad.clone()]);
        let b = postcard::to_allocvec(&resp).unwrap();
        assert_eq!(postcard::from_bytes::<Response>(&b).unwrap(), resp);
        assert_eq!(postcard::from_bytes::<SoundPad>(&postcard::to_allocvec(&pad).unwrap()).unwrap(), pad);
        assert_eq!(PlayMode::default(), PlayMode::OneShot);
        assert_eq!(PlayMode::ALL.len(), 6);
    }

    #[test]
    fn soundboard_changes_are_appended() {
        let tail = postcard::to_allocvec(&Change::TailChanged(TailState::default())).unwrap()[0];
        let pads = Change::SoundPadsChanged(vec![a_pad()]);
        let playing = Change::SoundPlayingChanged(vec![3]);
        let duck = Change::DuckingChanged(DuckSettings::default());
        for (i, c) in [&pads, &playing, &duck].into_iter().enumerate() {
            let b = postcard::to_allocvec(c).unwrap();
            assert_eq!(b[0], tail + 1 + i as u8, "{c:?} is appended after TailChanged");
            assert_eq!(&postcard::from_bytes::<Change>(&b).unwrap(), c);
            assert_eq!(c.since(), 27, "the soundboard changes came in v27");
            assert!(c.since() <= API_VERSION);
        }
        // An older client cannot decode them: shape() drops them.
        let event = Response::Event(Event::Changed { version: 1, changes: vec![pads.clone(), playing.clone()] });
        assert_eq!(shape(event, 26), Response::Event(Event::Changed { version: 1, changes: Vec::new() }));
        assert_eq!(Capability::Soundboard.since(), 27);
    }

    #[test]
    fn load_builtin_is_appended_and_round_trips() {
        let last = postcard::to_allocvec(&Command::CancelSoundMidiLearn).unwrap()[0];
        let load = Command::LoadBuiltin { bus: BusRef::At(8), name: "prism-shifter".into() };
        let b = postcard::to_allocvec(&load).unwrap();
        assert_eq!(b[0], last + 1, "appended: older journals and clients still read");
        assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), load);
        assert!(load.is_mutation(), "a loaded built-in is part of the saved state");
        assert_eq!(Capability::BuiltinEffects.since(), 28, "an engine must announce it");
        let welcome = Welcome {
            version: API_VERSION,
            min_version: MIN_API_VERSION,
            max_version: API_VERSION,
            capabilities: vec![Capability::Soundboard, Capability::BuiltinEffects],
        };
        let old = match shape(Response::Welcome(welcome), 27) {
            Response::Welcome(w) => w,
            other => panic!("not a welcome: {other:?}"),
        };
        assert_eq!(old.capabilities, [Capability::Soundboard], "a v27 client is not told about built-ins");
    }

    #[test]
    fn engine_settings_are_appended_checked_and_round_trip() {
        let last = postcard::to_allocvec(&Command::LoadBuiltin { bus: BusRef::At(0), name: String::new() }).unwrap()[0];
        assert_eq!(postcard::to_allocvec(&Command::GetEngineSettings).unwrap()[0], last + 1);
        let set = Command::SetEngineSettings { settings: EngineSettings { rate: 96_000, block: 128, lan: true } };
        let b = postcard::to_allocvec(&set).unwrap();
        assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), set);
        assert!(!set.is_mutation(), "kept in its own file, not the journal");
        assert!(EngineSettings::default().check().is_ok());
        assert!(EngineSettings { rate: 12_345, ..EngineSettings::default() }.check().is_err());
        assert!(EngineSettings { block: 100, ..EngineSettings::default() }.check().is_err());
        assert_eq!(Capability::EngineSettings.since(), 29);
    }

    #[test]
    fn effect_refs_are_appended_and_name_an_effect() {
        let byte = |r: BusRef| postcard::to_allocvec(&r).unwrap()[0];
        let refs = [BusRef::Id(7), BusRef::At(7), BusRef::IdFx(7, 2), BusRef::AtFx(7, 2)];
        assert_eq!(refs.map(byte), [0, 1, 2, 3], "older journals still name the same bus");
        assert_eq!(refs.map(BusRef::key), [None, None, Some(2), Some(2)]);
        assert_eq!(BusRef::IdFx(7, 2).bus(), BusRef::Id(7));
        assert_eq!(BusRef::At(7).effect(3), BusRef::AtFx(7, 3));
    }

    #[test]
    fn chain_commands_are_appended_in_order_and_round_trip() {
        let last = postcard::to_allocvec(&Command::SetRecallSafe { safe: Default::default() }).unwrap()[0];
        let bus = BusRef::IdFx(3, 1);
        let builtin = EffectSource::Builtin { name: "equalizer".into() };
        // Each with whether it is part of the saved state.
        let all = [
            (Command::InsertEffect { bus, position: 2, source: builtin, key: Some(4) }, true),
            (Command::MoveEffect { bus, position: 0 }, true),
            (Command::SetEffectBypass { bus, bypass: true }, true),
            (Command::CopyEffect { from: bus, to: BusRef::At(8), position: 1 }, true),
            (Command::ClearChain { bus }, true),
            (
                Command::PutSceneEffects {
                    name: "Verse".into(),
                    params: vec![SceneEffectParam { bus_at: 8, key: 1, param: 2, value: 0.5 }],
                },
                true,
            ),
            (Command::ListEffectPresets { effect: None }, false),
            (Command::SaveEffectPreset { bus, name: "Mine".into() }, false),
            (Command::LoadEffectPreset { bus, name: "Mine".into() }, true),
            (Command::DeleteEffectPreset { effect: "equalizer".into(), name: "Mine".into() }, false),
            (Command::ListChainPresets, false),
            (Command::SaveChainPreset { bus, name: "Mine".into() }, false),
            (Command::LoadChainPreset { bus, name: "Mine".into() }, true),
            (Command::DeleteChainPreset { name: "Mine".into() }, false),
        ];
        for (i, (c, saved)) in all.iter().enumerate() {
            let b = postcard::to_allocvec(c).unwrap();
            assert_eq!(b[0], last + 1 + i as u8, "appended in order: {c:?}");
            assert_eq!(&postcard::from_bytes::<Command>(&b).unwrap(), c);
            assert_eq!(c.is_mutation(), *saved, "{c:?}");
        }
    }

    #[test]
    fn chain_replies_changes_and_the_capability_are_appended() {
        let settings = EngineSettings::default();
        let last = postcard::to_allocvec(&Response::EngineSettings { saved: settings, running: settings }).unwrap()[0];
        let replies = [
            Response::EffectAdded { key: 3, version: 9 },
            Response::EffectPresets(vec![EffectPresetInfo {
                effect: "limiter".into(),
                name: "Loud".into(),
                factory: true,
            }]),
            Response::ChainPresets(vec![ChainPresetInfo {
                name: "Voice".into(),
                factory: true,
                effects: vec!["Limiter".into()],
            }]),
        ];
        for (i, r) in replies.iter().enumerate() {
            let b = postcard::to_allocvec(r).unwrap();
            assert_eq!(b[0], last + 1 + i as u8);
            assert_eq!(&postcard::from_bytes::<Response>(&b).unwrap(), r);
        }
        let last = postcard::to_allocvec(&Change::HistoryChanged(None, None)).unwrap()[0];
        let changes = [
            Change::BusChainSet(BusChain { bus: 1, latency: 0, effects: Vec::new() }),
            Change::BusChainRemoved { bus: 1 },
            Change::EffectParamChanged { bus: 1, key: 0, id: 0, value: 0.0, text: String::new() },
        ];
        for (i, c) in changes.iter().enumerate() {
            assert_eq!(postcard::to_allocvec(c).unwrap()[0], last + 1 + i as u8);
            assert_eq!(c.since(), 31);
        }
        let event = |changes| Response::Event(Event::Changed { version: 7, changes });
        assert_eq!(shape(event(changes.to_vec()), 30), event(Vec::new()), "a v30 client cannot decode them");
        assert_eq!(shape(event(changes.to_vec()), 31), event(changes.to_vec()));
        assert_eq!(Capability::EffectChains.since(), 31);
    }

    /// One of everything a bus's macros and modulators can hold.
    fn some_controls() -> BusControls {
        let link = MacroLink { key: 1, param: 2, from: 1.0, to: 0.25 };
        let sources = [
            ModSource::Lfo { shape: LfoShape::RandomHold, rate_hz: 2.0, phase: 0.25 },
            ModSource::Envelope { attack_ms: 5.0, release_ms: 200.0, sensitivity_db: 12.0 },
            ModSource::Steps { steps: vec![0.0, 1.0, 0.5], rate_hz: 4.0, smoothing: 0.5 },
        ];
        let mut c = BusControls::new(3);
        c.macros[1] = Macro { name: Some("Air".into()), value: 0.5, links: vec![link] };
        for (place, source) in c.modulators.iter_mut().zip(sources) {
            *place = Some(Modulator { on: true, source, links: vec![ModLink { key: 1, param: 2, depth: -0.5 }] });
        }
        c
    }

    #[test]
    fn macro_commands_are_appended_in_order_and_round_trip() {
        let last = postcard::to_allocvec(&Command::DeleteChainPreset { name: String::new() }).unwrap()[0];
        let (bus, effect) = (BusRef::At(8), BusRef::AtFx(8, 1));
        let c = some_controls();
        let control = MidiControl { device: "Pad".into(), channel: 1, cc: 7 };
        let target = ControlTarget::Param { effect, param: 2 };
        // Each with whether it is part of the saved state, and may be in a batch.
        let all = [
            (Command::SetMacro { bus, index: 1, value: 0.5 }, true, true),
            (Command::EditMacro { bus, index: 1, name: None, links: c.macros[1].links.clone() }, true, true),
            (Command::PutMacro { bus, index: 1, to: c.macros[1].clone() }, true, true),
            (Command::PutModulator { bus, index: 2, to: c.modulators[2].clone() }, true, true),
            (Command::LearnControl { target: Some(target) }, false, false),
            (Command::SetControlBinding { binding: ControlBinding { control: control.clone(), target } }, true, false),
            (Command::RemoveControlBinding { control }, true, false),
        ];
        for (i, (c, saved, batch)) in all.iter().enumerate() {
            let b = postcard::to_allocvec(c).unwrap();
            assert_eq!(b[0], last + 1 + i as u8, "appended in order: {c:?}");
            assert_eq!(&postcard::from_bytes::<Command>(&b).unwrap(), c);
            assert_eq!((c.is_mutation(), c.fits_batch()), (*saved, *batch), "{c:?}");
        }
        // These are journaled: what each encodes as is for good.
        let byte = |t: ControlTarget| postcard::to_allocvec(&t).unwrap()[0];
        let targets = [target, ControlTarget::Macro { bus, index: 0 }, ControlTarget::Bypass { effect }];
        assert_eq!(targets.map(byte), [0, 1, 2]);
        assert_eq!(LfoShape::ALL.map(|s| postcard::to_allocvec(&s).unwrap()[0]), [0, 1, 2, 3, 4]);
        let sources: Vec<u8> =
            c.modulators.iter().flatten().map(|m| postcard::to_allocvec(&m.source).unwrap()[0]).collect();
        assert_eq!(sources, [0, 1, 2]);
    }

    #[test]
    fn macro_changes_and_the_capability_are_appended_and_only_for_clients_that_know_them() {
        let e = Change::EffectParamChanged { bus: 1, key: 0, id: 0, value: 0.0, text: String::new() };
        let last = postcard::to_allocvec(&e).unwrap()[0];
        let changes = [
            Change::BusControlsSet(some_controls()),
            Change::BusControlsRemoved { bus: 1 },
            Change::MacroMoved { bus: 1, index: 2, value: 0.5 },
            Change::ControlBindingsChanged(Vec::new(), Some(ControlTarget::Macro { bus: BusRef::Id(1), index: 0 })),
        ];
        for (i, c) in changes.iter().enumerate() {
            let b = postcard::to_allocvec(c).unwrap();
            assert_eq!(b[0], last + 1 + i as u8);
            assert_eq!(&postcard::from_bytes::<Change>(&b).unwrap(), c);
            assert_eq!(c.since(), 32);
        }
        let event = |changes| Response::Event(Event::Changed { version: 7, changes });
        assert_eq!(shape(event(changes.to_vec()), 31), event(Vec::new()), "a v31 client cannot decode them");
        assert_eq!(shape(event(changes.to_vec()), 32), event(changes.to_vec()));
        let chains = postcard::to_allocvec(&Capability::EffectChains).unwrap()[0];
        assert_eq!(postcard::to_allocvec(&Capability::Macros).unwrap()[0], chains + 1);
        assert_eq!(Capability::Macros.since(), 32);
    }

    #[test]
    fn patching_is_appended() {
        let first = |b: Vec<u8>| b[0];
        let last = first(postcard::to_allocvec(&Command::StopLearning).unwrap());
        let bus = BusRef::Id(4);
        let source = EffectSource::Builtin { name: "equalizer".into() };
        let added = [
            Command::SpliceEffect {
                routes: vec![(0, 1), (2, 3)],
                from: vec![4],
                to: vec![],
                source,
                name: "EQ".into(),
            },
            Command::HealBus { bus },
            Command::CloneBus { bus, name: "EQ 2".into() },
            Command::TakePhotos { paths: vec!["C:/Plugins/Verb.clap".into()] },
            Command::StopPhotos,
        ];
        for (i, c) in added.into_iter().enumerate() {
            let b = postcard::to_allocvec(&c).unwrap();
            assert_eq!(b[0], last + 1 + i as u8);
            assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), c);
            assert!(!c.fits_batch());
        }
        let last = first(postcard::to_allocvec(&Capability::PluginLibrary).unwrap());
        assert_eq!(first(postcard::to_allocvec(&Capability::Patching).unwrap()), last + 1);
        assert_eq!(Capability::Patching.since(), 32);
    }

    #[test]
    fn instruments_are_appended_and_kept_from_older_clients() {
        let first = |b: Vec<u8>| b[0];
        let last = first(postcard::to_allocvec(&Command::StopPhotos).unwrap());
        let effect = BusRef::AtFx(8, 1);
        let input = NoteInput { device: Some("Keys".into()), high: 59, transpose: -12, ..Default::default() };
        let added = [
            (Command::SetNoteInput { bus: BusRef::At(8), input: Some(input.clone()) }, true),
            (
                Command::ExtractEffect {
                    effect,
                    routes: vec![(0, 1)],
                    from: vec![2],
                    to: vec![3],
                    name: "Verb".into(),
                },
                false,
            ),
            (Command::MoveEffectTo { effect, to: BusRef::At(10), position: 2 }, false),
            (Command::LearnTrigger { list: Some("Verse".into()) }, false),
            (Command::Panic, false),
        ];
        for (i, (c, saved)) in added.into_iter().enumerate() {
            let b = postcard::to_allocvec(&c).unwrap();
            assert_eq!(b[0], last + 1 + i as u8);
            assert_eq!(postcard::from_bytes::<Command>(&b).unwrap(), c);
            assert_eq!((c.is_mutation(), c.fits_batch()), (saved, saved), "{c:?}");
        }
        let last = first(postcard::to_allocvec(&Capability::Patching).unwrap());
        assert_eq!(first(postcard::to_allocvec(&Capability::Instruments).unwrap()), last + 1);
        assert_eq!(Capability::Instruments.since(), 33);

        // Journaled inside action lists: what each encodes as is for good.
        let midi = |on| Trigger::Midi(MidiTrigger { device: None, channel: Some(10), on });
        let on = [MidiTriggerOn::Note(36), MidiTriggerOn::Control(64), MidiTriggerOn::Program(5)];
        assert_eq!(
            on.map(|on| postcard::to_allocvec(&midi(on)).unwrap()),
            [[3, 0, 1, 10, 0, 36], [3, 0, 1, 10, 1, 64], [3, 0, 1, 10, 2, 5]]
        );

        let list = |trigger| ActionList { name: "a".into(), trigger, actions: Vec::new() };
        let lists = vec![list(Trigger::Marker("m".into())), list(midi(MidiTriggerOn::Note(1)))];
        let playing =
            Playing { instruments: vec![(7, 0)], inputs: vec![BusNotes { bus: 7, input }], learning: Some("a".into()) };
        let change = Change::PlayingChanged(playing);
        let library = Change::LibraryChanged(LibraryStatus::default());
        assert_eq!(first(postcard::to_allocvec(&change).unwrap()), first(postcard::to_allocvec(&library).unwrap()) + 1);
        let event = |changes| Response::Event(Event::Changed { version: 7, changes });
        let actions = |l: &[ActionList]| Change::ActionsChanged(l.to_vec(), SetlistState::default());
        let all = event(vec![actions(&lists), change]);
        assert_eq!(shape(all.clone(), 32), event(vec![actions(&lists[..1])]), "one unknown trigger fails the frame");
        assert_eq!(shape(all.clone(), 33), all);

        let notes = Event::Notes(vec![HeldNotes { bus: 7, held: 1, last: 60, played: 9 }]);
        let moved = first(postcard::to_allocvec(&Event::Modulated(Vec::new())).unwrap());
        let loads = first(postcard::to_allocvec(&Event::EffectLoads(Vec::new())).unwrap());
        assert_eq!((loads, Event::EffectLoads(Vec::new()).since()), (moved + 1, 33));
        let b = postcard::to_allocvec(&notes).unwrap();
        assert_eq!((b[0], notes.since()), (loads + 1, 33));
        assert_eq!(postcard::from_bytes::<Event>(&b).unwrap(), notes);
    }

    #[test]
    fn network_reach_is_appended_and_kept_from_older_clients() {
        let first = |b: Vec<u8>| b[0];
        let control = MidiControl { device: String::new(), channel: 1, cc: 0 };
        let last = first(postcard::to_allocvec(&Command::RemoveControlBinding { control }).unwrap());
        assert_eq!(first(postcard::to_allocvec(&Command::ListFoundPeers).unwrap()), last + 1);
        assert!(!Command::ListFoundPeers.is_mutation());
        let last = first(postcard::to_allocvec(&Response::ChainPresets(Vec::new())).unwrap());
        let found = Response::FoundPeers(vec![FoundPeer {
            peer: Peer { name: "Lilith".into(), address: "192.168.50.12".into(), port: 6990 },
            fingerprint: "0102 0304".into(),
        }]);
        let b = postcard::to_allocvec(&found).unwrap();
        assert_eq!(b[0], last + 1);
        assert_eq!(postcard::from_bytes::<Response>(&b).unwrap(), found);
        let last = first(postcard::to_allocvec(&Capability::Macros).unwrap());
        assert_eq!(first(postcard::to_allocvec(&Capability::NetworkReach).unwrap()), last + 1);
        let last = first(postcard::to_allocvec(&DeviceKind::WasapiLoopback).unwrap());
        for (i, k) in [DeviceKind::VbanReceive, DeviceKind::VbanSend].into_iter().enumerate() {
            assert_eq!(first(postcard::to_allocvec(&k).unwrap()), last + 1 + i as u8);
            assert_eq!(DeviceKind::from_prefix(k.prefix()), Some(k));
            assert!(k.since() == 32 && PosGroup::for_kind(k).since() == 32);
        }
        assert_eq!(Capability::NetworkReach.since(), 32);

        let device = |kind| DeviceInfo { kind, name: "x".into(), inputs: 2, outputs: 0 };
        let devices = |with: bool| {
            let mut d = vec![device(DeviceKind::NetReceive)];
            d.extend(with.then(|| device(DeviceKind::VbanReceive)));
            d
        };
        let positions = |with: bool| -> Vec<PositionState> {
            all_positions()
                .into_iter()
                .filter(|p| with || p.group.since() < 32)
                .map(|pos| PositionState {
                    pos,
                    status: PositionStatus::Empty,
                    device: None,
                    shape: None,
                    daw: None,
                    master: false,
                    color: None,
                    slots: Vec::new(),
                })
                .collect()
        };
        assert_eq!(positions(true).len(), positions(false).len() + 16);
        let all = |with| {
            [
                Response::Devices(devices(with)),
                Response::Event(Event::Changed {
                    version: 1,
                    changes: vec![Change::PositionsChanged(positions(with)), Change::DevicesChanged(devices(with))],
                }),
            ]
        };
        for (new, old) in all(true).into_iter().zip(all(false)) {
            assert_eq!(shape(new.clone(), 32), new);
            assert_eq!(shape(new, 31), old, "one unknown name would fail the whole frame");
        }
    }

    #[test]
    fn the_library_is_appended_and_kept_from_older_clients() {
        let first = |b: Vec<u8>| b[0];
        let last = first(postcard::to_allocvec(&Command::ListFoundPeers).unwrap());
        let path = || "C:/VST3/Verb.vst3".to_string();
        let all = [
            Command::GetLibrary,
            Command::ChoosePlugins { choices: vec![(path(), Keep::Resting)] },
            Command::StarPlugins { paths: vec![path()], on: true },
            Command::SetNewPlugins { policy: NewPlugins::KeepKnownMakers },
            Command::PutShelf { name: "Vocals".into(), paths: vec![path()] },
            Command::DeleteShelf { name: "Vocals".into() },
            Command::RescanPlugins { paths: Vec::new() },
            Command::LearnFromProjects { folders: vec!["C:/Music".into()] },
            Command::StopLearning,
        ];
        for (i, c) in all.iter().enumerate() {
            let b = postcard::to_allocvec(c).unwrap();
            assert_eq!(b[0], last + 1 + i as u8, "appended in order: {c:?}");
            assert_eq!(&postcard::from_bytes::<Command>(&b).unwrap(), c);
            assert!(!c.is_mutation() && !c.fits_batch(), "the library is not in the journal: {c:?}");
        }
        let library = Library {
            revision: 3,
            chosen: true,
            plugins: vec![LibraryPlugin {
                path: path(),
                kinds: vec!["Fx".into(), "Reverb".into()],
                scan: FileScan::Failed("crashed".into()),
                in_use: vec!["FX 1".into()],
                photos: vec![PluginPhoto { id: "verb".into(), stamp: 9, missed: Some("it has no editor".into()) }],
                ..Default::default()
            }],
            shelves: vec![LibraryShelf { name: "Vocals".into(), plugins: vec![0] }],
            ..Default::default()
        };
        let reply = Response::Library(Box::new(library));
        let b = postcard::to_allocvec(&reply).unwrap();
        assert_eq!(b[0], first(postcard::to_allocvec(&Response::FoundPeers(Vec::new())).unwrap()) + 1);
        assert_eq!(postcard::from_bytes::<Response>(&b).unwrap(), reply);

        let work = LibraryWork { done: 12, total: 43, name: "Verb".into() };
        let status = LibraryStatus { revision: 3, kept: 43, scanning: Some(work), ..Default::default() };
        let change = Change::LibraryChanged(status);
        let bindings = Change::ControlBindingsChanged(Vec::new(), None);
        assert_eq!(
            first(postcard::to_allocvec(&change).unwrap()),
            first(postcard::to_allocvec(&bindings).unwrap()) + 1
        );
        let event = |changes| Response::Event(Event::Changed { version: 7, changes });
        assert_eq!(shape(event(vec![change.clone()]), 31), event(Vec::new()));
        assert_eq!(shape(event(vec![change.clone()]), 32), event(vec![change]));
        assert_eq!(
            first(postcard::to_allocvec(&Capability::PluginLibrary).unwrap()),
            first(postcard::to_allocvec(&Capability::NetworkReach).unwrap()) + 1
        );
        assert_eq!(Capability::PluginLibrary.since(), 32);
        // The numbers stored on disk by name, and sent by place.
        assert_eq!([Keep::Kept, Keep::Resting, Keep::Undecided].map(|k| k as u8), [0, 1, 2]);
    }

    #[test]
    fn a_shelfs_name_is_plain_and_short() {
        assert_eq!(shelf_name("  Vocals "), Ok("Vocals".into()));
        for bad in ["", "   ", "a\nb"] {
            assert!(shelf_name(bad).is_err(), "{bad:?}");
        }
        assert!(shelf_name(&"x".repeat(MAX_SHELF_NAME + 1)).is_err());
    }

    #[test]
    fn a_full_library_fits_a_frame() {
        let plugin = LibraryPlugin {
            path: format!("C:/Program Files/Common Files/VST3/{}.vst3", "x".repeat(60)),
            name: "x".repeat(40),
            maker: "y".repeat(30),
            version: "1.2.3.4".into(),
            folder: "z".repeat(30),
            bytes: u64::MAX,
            modified: 1 << 40,
            kinds: vec!["Fx".into(), "Reverb".into(), "Delay".into()],
            added: 1 << 40,
            last_used: 1 << 40,
            projects: 9999,
            photos: vec![PluginPhoto { id: "A".repeat(32), stamp: u64::MAX, missed: None }],
            ..Default::default()
        };
        let library = Library { plugins: vec![plugin; MAX_LIBRARY], ..Default::default() };
        let mut out = Vec::new();
        write_frame(&mut out, &Response::Library(Box::new(library))).unwrap();
        assert!(out.len() < MAX_FRAME_BYTES as usize, "{}", out.len());
    }
}
