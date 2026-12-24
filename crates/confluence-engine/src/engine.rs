//! The control half of the engine: slot registry, channel allocation, matrix
//! control and Control API command handling. Not real-time; call [`Engine::tick`]
//! every 10–20 ms from the control thread.
//!
//! Plugin delay compensation lines parallel paths up by delaying dry inputs and
//! bus returns to the longest chain. Parallel buses line up exactly; chained
//! buses are best effort, because a shorter path into a shared bus cannot be
//! separated from the longest one feeding it.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use confluence_api::{
    BusRef, ClockRole, Command, DuckSettings, LoadedPlugin, ParamState, PluginInfo, PluginStatus, PointState, Response,
    SlotHealth, SlotState, SoundPad, SoundboardState, TapCapacity, TapInfo, TapSource, TapStat, BUS_DEVICE,
};
use confluence_core::asrc::AsrcQuality;
use confluence_core::bridge::{soft_input, soft_output, BridgeConfig, BridgeStats, InputDeviceSide, OutputDeviceSide};
use confluence_core::buffer::PlanarBuffer;
use confluence_core::gain::PointParams;
use confluence_core::mailbox::{self, Receiver, Sender};
use confluence_core::matrix::{matrix, MatrixController};
use confluence_core::plan::{compile, order, plan, BusSpan, PlanController};
use confluence_core::processor::Processor;

use crate::alloc::ChannelAllocator;
use crate::tap;

mod actions;
mod builtin;
mod colours;
mod labels;
mod midi_map;
mod monitor;
mod racks;
mod rigs;
mod scenes;
mod scripts;
mod widgets;
use crate::audio::{
    AudioEngine, AudioMsg, BusEntry, Delay, DelayBank, InputEntry, LoadMeter, MeterRanges, Metering, OutputEntry,
    Returned, StrictEntry, StrictSide, MAX_BUSES, MAX_SLOTS,
};
use confluence_api::{meter_byte, ChannelRef, MeterFrame};
use confluence_core::meter::{rms_coeff, MeterBank};

/// Time constant of the RMS meters, in seconds.
const RMS_TIME_CONSTANT_S: f64 = 0.3;

#[derive(Clone, Copy, Debug)]
pub struct EngineConfig {
    pub sample_rate: f64,
    pub block: usize,
    pub max_inputs: usize,
    pub max_outputs: usize,
    pub ramp: Duration,
    /// Safety margin for soft-slot rings, in frames (spec default 2 ms).
    pub margin_frames: usize,
}

impl EngineConfig {
    /// Spec defaults: 1024 × 1024 channels, 10 ms ramps, 2 ms margin.
    pub fn new(sample_rate: f64, block: usize) -> Self {
        Self {
            sample_rate,
            block,
            max_inputs: 1024,
            max_outputs: 1024,
            ramp: Duration::from_millis(10),
            margin_frames: (sample_rate * 0.002).round() as usize,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum EngineError {
    #[error("not enough free {0} channels")]
    ChannelsExhausted(&'static str),
    #[error("{0} channels {1}..{2} are already in use")]
    ChannelsTaken(&'static str, u32, u32),
    #[error("too many soft slots")]
    TooManySlots,
    #[error("no slot with id {0}")]
    NoSuchSlot(u32),
    #[error("point outside the matrix")]
    OutOfRange,
    #[error("resampler: {0}")]
    Asrc(String),
    #[error("audio side is not accepting messages")]
    Busy,
    #[error("the engine already has a master slot")]
    MasterExists,
    #[error("the master slot cannot be removed while the engine runs")]
    MasterInUse,
    #[error("slot {0} is not offline")]
    NotOffline(u32),
    #[error("{0}")]
    Device(String),
    #[error("this route would feed an insert bus back into itself")]
    BusLoop,
    #[error("an insert bus has 1 to 64 channels")]
    BusChannels,
    #[error("too many insert buses")]
    TooManyBuses,
    #[error("slot {0} is not an insert bus")]
    NotABus(u32),
    #[error("no insert bus at channel {0}")]
    NoBusAt(u32),
    #[error("a scene needs a name")]
    SceneName,
    #[error("morph time is 0 to 10 s")]
    MorphTime,
    #[error("no scene named {0}")]
    NoScene(String),
    #[error("no route from input {0} to output {1}")]
    NoRoute(u32, u32),
    #[error("no MIDI binding for CC {2} on channel {1} of {0}")]
    NoMidiBinding(String, u8, u8),
    #[error("no curve for CC {2} on channel {1} of {0}")]
    NoMidiCurve(String, u8, u8),
    #[error("a widget group needs a name")]
    WidgetName,
    #[error("a widget group needs at least one member")]
    WidgetMembers,
    #[error("a radio group needs at least two members: it keeps exactly one on")]
    WidgetRadioMembers,
    #[error("a widget group has a control only once: CC {2} on channel {1} of {0}")]
    WidgetDuplicate(String, u8, u8),
    #[error("a widget member's offset and scale must be finite numbers")]
    WidgetNotFinite,
    #[error("no widget group named {0}")]
    NoWidgetGroup(String),
    #[error("a rig needs a name")]
    RigName,
    #[error("no rig named {0}")]
    NoRig(String),
    #[error("MIDI messages are 1 to 3 bytes")]
    MidiLength,
    // Kept in words: thiserror reads `{...}` as a field of the variant.
    #[error("a tap has 1 to 64 channels")]
    TapChannels,
    #[error("too many taps")]
    TooManyTaps,
    #[error("no tap with id {0}")]
    NoSuchTap(u32),
    #[error("tap: {0}")]
    Tap(String),
    #[error("an action list needs a name")]
    ActionName,
    #[error("an action trigger needs a name")]
    ActionTrigger,
    #[error("an action waits 0 to 60 s")]
    ActionWait,
    #[error("an action's value must be a finite number")]
    ActionNotFinite,
    #[error("no action list named {0}")]
    NoActionList(String),
    #[error("a setlist song needs a name")]
    SetlistName,
    #[error("song {0} is listed twice")]
    SetlistSong(String),
    #[error("song {0} has no parts")]
    SetlistPart(String),
    #[error("no part {1} in song {0}")]
    NoSongPart(String, String),
    #[error("the tail timeout is 0 to 60 s")]
    TailTime,
    #[error("a sound pad's name is at most 64 characters")]
    SoundName,
    #[error("a sound category is at most 32 characters")]
    SoundCategory,
    #[error("a sound pad needs a clip file")]
    SoundPath,
    #[error("a sound pad's {0} is out of range")]
    SoundValue(&'static str),
    #[error("a sound pad plays on a stereo pair of the soundboard's channels")]
    SoundChannel,
    #[error("too many sound pads")]
    TooManySoundPads,
    #[error("the clip could not be read: {0}")]
    SoundFile(String),
    #[error("the soundboard's clip memory is full")]
    SoundMemory,
    #[error("no sound pad with id {0}")]
    NoSoundPad(u32),
    #[error("ducking: depth -60 to 0 dB, attack and release 0 to 5 s, 1 to 64 channels inside the input space")]
    SoundDucking,
}

/// The engine's handle on the plugin of an insert bus (its audio side runs as
/// the bus's [`Processor`]). Implemented by the engine process over the plugin
/// host; tests use fakes.
pub trait PluginControl: Send {
    fn info(&self) -> PluginInfo;
    /// Samples of delay the plugin reports.
    fn latency(&self) -> u32;
    /// Parameters with their latest values and texts.
    fn params(&self) -> Vec<ParamState>;
    fn set_param(&mut self, id: u32, value: f64) -> Result<(), String>;
    /// Takes in values the plugin reported itself; true if any changed.
    fn poll(&mut self) -> bool;
    fn save_state(&mut self) -> Result<Vec<u8>, String>;
    fn load_state(&mut self, state: &[u8]) -> Result<(), String>;

    /// The plugin has an editor of its own.
    fn has_editor(&self) -> bool {
        false
    }
    fn editor_open(&self) -> bool {
        false
    }
    /// Opens its editor in a window titled `title` (or brings it to the front).
    fn show_editor(&mut self, _title: &str) -> Result<(), String> {
        Err(format!("{} has no editor", self.info().name))
    }
    fn hide_editor(&mut self) {}
    /// Values the plugin changed itself (in its editor) since the last call.
    fn take_edited(&mut self) -> Vec<(u32, f64)> {
        Vec::new()
    }
    /// The registry name when this is a built-in effect rather than a hosted
    /// plugin: the journal saves it as `LoadBuiltin`, not `LoadPlugin`.
    fn builtin(&self) -> Option<&'static str> {
        None
    }
}

/// A loaded plugin: the engine's control of it and its processor for the bus.
pub type PluginParts = (Box<dyn PluginControl>, Box<dyn Processor>);

/// What is on an insert bus besides its routes.
enum BusPlugin {
    Loaded {
        control: Box<dyn PluginControl>,
        /// The bus's fault count when this plugin was installed.
        faults_before: u64,
    },
    /// Could not be loaded: the bus is silent; the reference, the last state
    /// and the last value set per parameter are kept, so the plugin comes back
    /// as it was when it can be loaded again.
    Failed { info: PluginInfo, why: String, state: Option<Vec<u8>>, values: std::collections::BTreeMap<u32, f64> },
}

/// A parameter changed in a plugin's editor is saved at most this often.
pub const EDIT_SAVE_INTERVAL: Duration = Duration::from_secs(2);

/// Room left in a journal record around a plugin state chunk.
const STATE_HEADROOM: usize = 4096;

/// Most channels an insert bus can have.
pub const MAX_BUS_CHANNELS: u32 = 64;

/// Parameters of an insert bus.
#[derive(Clone, Debug)]
pub struct BusSpec {
    pub name: String,
    pub channels: u32,
    /// Place the returns at this first input channel (restoring a saved layout); `None` = first fit.
    pub first_input: Option<u32>,
    /// Place the sends at this first output channel; `None` = first fit.
    pub first_output: Option<u32>,
}

/// Parameters of a soft-clocked device slot.
#[derive(Clone, Debug)]
pub struct SoftSlotSpec {
    pub name: String,
    /// Device binding, e.g. `asio:GoXLR ASIO Driver`.
    pub device: String,
    pub channels: usize,
    pub device_rate: f64,
    pub device_block: usize,
    pub quality: AsrcQuality,
    /// Place the slot at this first channel (restoring a saved layout); `None` = first fit.
    pub first_channel: Option<u32>,
    /// Safety margin of the slot's bridge; `None` = the engine's (2 ms).
    pub margin_frames: Option<usize>,
    /// How far the bridge's latency may grow; `None` = 8 device blocks.
    pub max_growth_frames: Option<usize>,
}

/// Parameters of the master slot: the device whose callback drives the engine.
#[derive(Clone, Debug)]
pub struct MasterSlotSpec {
    pub name: String,
    pub device: String,
    pub inputs: usize,
    pub outputs: usize,
    pub first_input: Option<u32>,
    pub first_output: Option<u32>,
}

/// Where a master slot's channels live in the engine's channel space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MasterChannels {
    pub first_input: usize,
    pub inputs: usize,
    pub first_output: usize,
    pub outputs: usize,
}

/// A slot whose device is missing: its channels stay reserved so every other
/// slot (and every route) keeps its channel numbers.
#[derive(Clone, Debug)]
pub struct OfflineSlotSpec {
    pub name: String,
    pub device: String,
    pub role: ClockRole,
    pub first_input: u32,
    pub inputs: u32,
    pub first_output: u32,
    pub outputs: u32,
}

/// A slot moving to other channels: (old first, new first, count) per direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelMove {
    pub inputs: Option<(u32, u32, u32)>,
    pub outputs: Option<(u32, u32, u32)>,
}

impl ChannelMove {
    fn map(range: Option<(u32, u32, u32)>, c: u32) -> u32 {
        match range {
            Some((old, new, len)) if c >= old && c < old + len => new + (c - old),
            _ => c,
        }
    }

    /// Where input channel `c` goes (unchanged if it does not move).
    pub fn input(&self, c: u32) -> u32 {
        Self::map(self.inputs, c)
    }

    /// Where output channel `c` goes (unchanged if it does not move).
    pub fn output(&self, c: u32) -> u32 {
        Self::map(self.outputs, c)
    }
}

/// Counters a strict slot's device exposes to the control side.
pub trait StrictStats: Send + Sync {
    /// (blocks the device delivered late, blocks it did not take).
    fn xruns(&self) -> (u64, u64);

    /// Whether the program this slot serves (e.g. a DAW) is attached, if that applies.
    fn attached(&self) -> Option<bool> {
        None
    }

    /// What to tell the user while nothing is attached (e.g. "no app playing").
    fn idle_note(&self) -> Option<&'static str> {
        None
    }
}

/// Parameters of a strict slot (a device on the engine's own clock).
#[derive(Clone, Debug)]
pub struct StrictSlotSpec {
    pub name: String,
    pub device: String,
    pub inputs: usize,
    pub outputs: usize,
    pub first_input: Option<u32>,
    pub first_output: Option<u32>,
}

enum SlotStats {
    None,
    Bridge(Arc<BridgeStats>),
    Master,
    Strict(Arc<dyn StrictStats>),
    /// An insert bus: its processor's caught panics.
    Bus(Arc<AtomicU64>),
}

/// A slot's channel names: the device's where given, else numbered ("In 3";
/// an insert bus: "Return 3" / "Send 3").
fn channel_names(s: &SlotState) -> (Vec<String>, Vec<String>) {
    let (inp, out) = if s.is_bus() { ("Return", "Send") } else { ("In", "Out") };
    let fill = |given: &[String], n: u32, word: &str| -> Vec<String> {
        (0..n as usize)
            .map(|i| {
                given.get(i).filter(|g| !g.trim().is_empty()).cloned().unwrap_or_else(|| format!("{word} {}", i + 1))
            })
            .collect()
    };
    (fill(&s.input_names, s.inputs, inp), fill(&s.output_names, s.outputs, out))
}

struct SlotRecord {
    state: SlotState,
    stats: SlotStats,
    /// Overrides the colour key (a device slot's position, `pos:asio:3`).
    color_key: Option<String>,
}

/// A read-only tap as the control side knows it; the audio side holds its
/// stream (see [`crate::tap`]).
struct TapRecord {
    id: u32,
    source: TapSource,
    first: u32,
    channels: u32,
    name: String,
    /// Frames the ring holds.
    capacity_frames: u32,
    /// Set by the audio side while a client is attached.
    attached: Arc<AtomicBool>,
    /// Counted by the audio side when the ring is full.
    dropped: Arc<AtomicU64>,
}

impl TapRecord {
    fn info(&self) -> TapInfo {
        TapInfo {
            id: self.id,
            source: self.source,
            first: self.first,
            channels: self.channels,
            name: self.name.clone(),
            attached: self.attached.load(Ordering::Relaxed),
        }
    }

    fn stat(&self) -> TapStat {
        TapStat { id: self.id, capacity_frames: self.capacity_frames, dropped: self.dropped.load(Ordering::Relaxed) }
    }
}

pub struct Engine {
    cfg: EngineConfig,
    matrix: MatrixController,
    to_audio: Sender<AudioMsg>,
    returns: Receiver<Returned>,
    slots: Vec<SlotRecord>,
    next_id: u32,
    inputs: ChannelAllocator,
    outputs: ChannelAllocator,
    soft_inputs: usize,
    soft_outputs: usize,
    strict: usize,
    buses: usize,
    plan: PlanController,
    /// Buses or the routes between them changed: compile a new plan on `tick`.
    plan_dirty: bool,
    /// Processors the audio side gave back, for their owner to dispose of.
    returned_processors: Vec<Box<dyn Processor>>,
    /// Plugins on insert buses, by bus id.
    plugins: std::collections::BTreeMap<u32, BusPlugin>,
    /// Plugin trouble the user should know about, by bus id.
    plugin_notices: std::collections::BTreeMap<u32, String>,
    /// Scenes and the running morph.
    scenes: scenes::Scenes,
    /// MIDI bindings and learn.
    midi: midi_map::Midi,
    /// Saved MIDI rigs and the one in force.
    rigs: rigs::Rigs,
    /// Scaling curves and widget groups.
    widgets: widgets::Widgets,
    /// Action lists, the setlist and what they run.
    actions: actions::Actions,
    /// The bounded log of received MIDI.
    monitor: monitor::Monitor,
    /// Luau scripts.
    scripts: confluence_script::ScriptHost,
    /// Scriptlets: Luau MIDI processors chained on the input path.
    scriptlets: confluence_script::ScriptletHost,
    /// Colours chosen for devices and buses.
    colours: colours::Colours,
    /// Custom names for devices and channels.
    labels: labels::Labels,
    /// Editor changes not saved yet, by (send column, param).
    edits_held: std::collections::BTreeMap<(u32, u32), f64>,
    /// When each (send column, param) was last saved.
    edits_saved: std::collections::HashMap<(u32, u32), std::time::Instant>,
    blocks: Arc<AtomicU64>,
    master_ppm: Arc<AtomicU64>,
    dsp_load: Arc<AtomicU32>,
    meters_in: Arc<MeterBank>,
    meters_out: Arc<MeterBank>,
    /// The ranges the audio thread was last told to meter.
    meter_ranges: MeterRanges,
    /// Read-only taps to other programs (runtime only, never journaled).
    taps: Vec<TapRecord>,
    next_tap_id: u32,
    /// Longest compensation last sent to the audio side (0: none).
    delay_max: usize,
    /// How scene and rack changes treat an outgoing path's tail.
    tail: confluence_api::TailState,
    /// The rack state of each insert bus with a processor, by bus id.
    racks: std::collections::BTreeMap<u32, RackState>,
    /// The drain generation of each rack: a `RackDrained` for an older one is
    /// stale (the rack was recalled back and out again since).
    rack_drains: std::collections::BTreeMap<u32, u64>,
    /// Held notes, by (device, channel 1-16, note): the buses that received
    /// the note-on. A note-off goes to them even after a scene recall moved
    /// new notes elsewhere (patch persist).
    held_notes: std::collections::HashMap<(String, u8, u8), Vec<u32>>,
    /// Clip pads, what plays, ducking and MIDI learn (see [`crate::soundboard`]).
    soundboard: crate::soundboard::Soundboard,
}

/// Where a rack (an insert bus and its processor) is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RackState {
    /// In the current scene: processing its inputs.
    Active,
    /// Out of the scene: its inputs are muted and it rings out.
    Draining,
    /// Drained: instantiated, not processing, until a scene needs it again.
    Suspended,
}

impl Engine {
    /// Builds a connected control/audio pair.
    pub fn new(cfg: EngineConfig) -> (Engine, AudioEngine) {
        // The soundboard's channels sit after every device channel: they are
        // extra matrix input rows, never handed out to a slot, so devices keep
        // their numbering whatever the soundboard holds.
        let sound_first = cfg.max_inputs as u32;
        let total_inputs = cfg.max_inputs + crate::soundboard::CHANNELS;
        let (matrix_ctl, router) = matrix(total_inputs, cfg.max_outputs, cfg.ramp, cfg.sample_rate as f32);
        let (plan_ctl, plan_run) = plan(cfg.max_outputs as u32);
        let (to_audio, inbox) = mailbox::channel(4 * (MAX_SLOTS + MAX_BUSES));
        let (returns_tx, returns) = mailbox::channel(4 * (MAX_SLOTS + MAX_BUSES));
        let blocks = Arc::new(AtomicU64::new(0));
        let master_ppm = Arc::new(AtomicU64::new(0f64.to_bits()));
        let dsp_load = Arc::new(AtomicU32::new(0));
        let mut inputs = PlanarBuffer::new(total_inputs, cfg.block);
        let mut outputs = PlanarBuffer::new(cfg.max_outputs, cfg.block);
        inputs.set_frames(cfg.block);
        outputs.set_frames(cfg.block);
        let meters_in = MeterBank::new(total_inputs);
        let meters_out = MeterBank::new(cfg.max_outputs);
        let audio = AudioEngine {
            router,
            inputs,
            outputs,
            soft_inputs: Vec::with_capacity(MAX_SLOTS),
            soft_outputs: Vec::with_capacity(MAX_SLOTS),
            strict: Vec::with_capacity(MAX_SLOTS),
            buses: Vec::with_capacity(MAX_BUSES),
            taps: Vec::with_capacity(tap::MAX_TAPS),
            soundboard: crate::soundboard::SoundboardAudio::new(
                sound_first as usize,
                crate::soundboard::CHANNELS,
                &confluence_api::DuckSettings::default(),
                cfg.max_inputs,
                cfg.sample_rate,
            ),
            delays: Box::default(),
            plan: plan_run,
            inbox,
            returns: returns_tx,
            blocks: blocks.clone(),
            sample_rate: cfg.sample_rate,
            master_est: None,
            master_ppm: master_ppm.clone(),
            load: LoadMeter::new(dsp_load.clone()),
            meters: Metering {
                inputs: meters_in.clone(),
                outputs: meters_out.clone(),
                // The soundboard's rows are metered too: they are part of the
                // engine's input space, after every device channel.
                ms_in: vec![0.0; total_inputs].into_boxed_slice(),
                ms_out: vec![0.0; cfg.max_outputs].into_boxed_slice(),
                coeff: rms_coeff(cfg.block, cfg.sample_rate, RMS_TIME_CONSTANT_S),
                ranges: None,
            },
            tail_enabled: true,
            tail_timeout_frames: (cfg.sample_rate * confluence_api::DEFAULT_TAIL_MS as f64 / 1000.0) as u64,
            tail_silence_frames: (cfg.sample_rate * crate::audio::TAIL_SILENCE_S) as u64,
            tail_silence_level: 10f32.powf(crate::audio::TAIL_SILENCE_DB / 20.0),
        };
        let soundboard = crate::soundboard::Soundboard::new(cfg.sample_rate, sound_first);
        let engine = Engine {
            cfg,
            matrix: matrix_ctl,
            to_audio,
            returns,
            slots: Vec::new(),
            next_id: 1,
            inputs: ChannelAllocator::new(cfg.max_inputs as u32),
            outputs: ChannelAllocator::new(cfg.max_outputs as u32),
            soft_inputs: 0,
            soft_outputs: 0,
            strict: 0,
            buses: 0,
            plan: plan_ctl,
            plan_dirty: false,
            returned_processors: Vec::new(),
            plugins: std::collections::BTreeMap::new(),
            plugin_notices: std::collections::BTreeMap::new(),
            edits_held: std::collections::BTreeMap::new(),
            scenes: scenes::Scenes::default(),
            midi: midi_map::Midi::default(),
            rigs: rigs::Rigs::default(),
            widgets: widgets::Widgets::default(),
            actions: actions::Actions::default(),
            monitor: monitor::Monitor::new(),
            scripts: confluence_script::ScriptHost::new(),
            scriptlets: confluence_script::ScriptletHost::new(),
            colours: colours::Colours::default(),
            labels: labels::Labels::default(),
            edits_saved: std::collections::HashMap::new(),
            blocks,
            master_ppm,
            dsp_load,
            meters_in,
            meters_out,
            meter_ranges: MeterRanges::default(),
            taps: Vec::new(),
            next_tap_id: 1,
            delay_max: 0,
            tail: confluence_api::TailState::default(),
            racks: std::collections::BTreeMap::new(),
            rack_drains: std::collections::BTreeMap::new(),
            held_notes: std::collections::HashMap::new(),
            soundboard,
        };
        (engine, audio)
    }

    pub fn config(&self) -> &EngineConfig {
        &self.cfg
    }

    /// Master blocks processed so far.
    pub fn blocks(&self) -> u64 {
        self.blocks.load(Ordering::Relaxed)
    }

    /// Smoothed fraction (0..=1) of the block period the audio thread spends processing.
    pub fn dsp_load(&self) -> f32 {
        f32::from_bits(self.dsp_load.load(Ordering::Relaxed))
    }

    /// The hardware master's measured deviation from nominal (0 on the internal clock).
    pub fn master_ppm(&self) -> f64 {
        f64::from_bits(self.master_ppm.load(Ordering::Relaxed))
    }

    /// Adds a soft-clocked capture slot. The returned device side belongs in the
    /// device's callback; its channels appear as matrix inputs.
    pub fn add_soft_input(&mut self, spec: &SoftSlotSpec) -> Result<(u32, InputDeviceSide), EngineError> {
        if self.soft_inputs >= MAX_SLOTS {
            return Err(EngineError::TooManySlots);
        }
        let first = claim(&mut self.inputs, spec.first_channel, spec.channels as u32, "input")?;
        let built = soft_input(self.bridge_config(spec));
        let (device, side, stats) = match built {
            Ok(parts) => parts,
            Err(e) => {
                self.inputs.free(first, spec.channels as u32);
                return Err(EngineError::Asrc(e.to_string()));
            }
        };
        let id = self.next_id;
        let entry = Box::new(InputEntry { id, first_channel: first as usize, channels: spec.channels, side });
        if self.to_audio.try_send(AudioMsg::AddInput(entry)).is_err() {
            self.inputs.free(first, spec.channels as u32);
            return Err(EngineError::Busy);
        }
        self.next_id += 1;
        self.soft_inputs += 1;
        let state = self.state(id, &spec.name, &spec.device, ClockRole::Soft, (first, spec.channels as u32), (0, 0));
        self.slots.push(SlotRecord { state, stats: SlotStats::Bridge(stats), color_key: None });
        Ok((id, device))
    }

    /// Adds a soft-clocked playback slot; its channels appear as matrix outputs.
    pub fn add_soft_output(&mut self, spec: &SoftSlotSpec) -> Result<(u32, OutputDeviceSide), EngineError> {
        if self.soft_outputs >= MAX_SLOTS {
            return Err(EngineError::TooManySlots);
        }
        let first = claim(&mut self.outputs, spec.first_channel, spec.channels as u32, "output")?;
        let built = soft_output(self.bridge_config(spec));
        let (side, device, stats) = match built {
            Ok(parts) => parts,
            Err(e) => {
                self.outputs.free(first, spec.channels as u32);
                return Err(EngineError::Asrc(e.to_string()));
            }
        };
        let id = self.next_id;
        let entry = Box::new(OutputEntry { id, first_channel: first as usize, side });
        if self.to_audio.try_send(AudioMsg::AddOutput(entry)).is_err() {
            self.outputs.free(first, spec.channels as u32);
            return Err(EngineError::Busy);
        }
        self.next_id += 1;
        self.soft_outputs += 1;
        let state = self.state(id, &spec.name, &spec.device, ClockRole::Soft, (0, 0), (first, spec.channels as u32));
        self.slots.push(SlotRecord { state, stats: SlotStats::Bridge(stats), color_key: None });
        Ok((id, device))
    }

    /// Registers the master slot: the device whose callback will copy its inputs
    /// into, and its outputs out of, the returned channel ranges around
    /// `AudioEngine::process_master_block`. A saved placement that is now
    /// taken (by a bus, or because the driver reports more channels) gives way
    /// to first fit: the engine must start.
    pub fn add_master_slot(&mut self, spec: &MasterSlotSpec) -> Result<(u32, MasterChannels), EngineError> {
        if self.slots.iter().any(|s| s.state.role == ClockRole::Master) {
            return Err(EngineError::MasterExists);
        }
        let first_input = claim_or_fit(&mut self.inputs, spec.first_input, spec.inputs as u32, "input")?;
        let first_output = match claim_or_fit(&mut self.outputs, spec.first_output, spec.outputs as u32, "output") {
            Ok(f) => f,
            Err(e) => {
                self.inputs.free(first_input, spec.inputs as u32);
                return Err(e);
            }
        };
        let id = self.next_id;
        self.next_id += 1;
        let state = self.state(
            id,
            &spec.name,
            &spec.device,
            ClockRole::Master,
            (first_input, spec.inputs as u32),
            (first_output, spec.outputs as u32),
        );
        self.slots.push(SlotRecord { state, stats: SlotStats::Master, color_key: None });
        let ch = MasterChannels {
            first_input: first_input as usize,
            inputs: spec.inputs,
            first_output: first_output as usize,
            outputs: spec.outputs,
        };
        Ok((id, ch))
    }

    /// Adds a strict slot. `make` receives the channels it was given and
    /// builds the audio-thread side for them.
    pub fn add_strict_slot<F>(&mut self, spec: &StrictSlotSpec, make: F) -> Result<(u32, MasterChannels), EngineError>
    where
        F: FnOnce(MasterChannels) -> Result<(Box<dyn StrictSide>, Arc<dyn StrictStats>), String>,
    {
        if self.strict >= MAX_SLOTS {
            return Err(EngineError::TooManySlots);
        }
        let first_input = claim_maybe(&mut self.inputs, spec.first_input, spec.inputs as u32, "input")?;
        let first_output = match claim_maybe(&mut self.outputs, spec.first_output, spec.outputs as u32, "output") {
            Ok(f) => f,
            Err(e) => {
                self.inputs.free(first_input, spec.inputs as u32);
                return Err(e);
            }
        };
        let release = |e: &mut Engine| {
            e.inputs.free(first_input, spec.inputs as u32);
            e.outputs.free(first_output, spec.outputs as u32);
        };
        let ch = MasterChannels {
            first_input: first_input as usize,
            inputs: spec.inputs,
            first_output: first_output as usize,
            outputs: spec.outputs,
        };
        let (side, stats) = match make(ch) {
            Ok(parts) => parts,
            Err(e) => {
                release(self);
                return Err(EngineError::Device(e));
            }
        };
        let id = self.next_id;
        let entry = Box::new(StrictEntry { id, first_input: ch.first_input, inputs: ch.inputs, side });
        if self.to_audio.try_send(AudioMsg::AddStrict(entry)).is_err() {
            release(self);
            return Err(EngineError::Busy);
        }
        self.next_id += 1;
        self.strict += 1;
        let state = self.state(
            id,
            &spec.name,
            &spec.device,
            ClockRole::Strict,
            (first_input, spec.inputs as u32),
            (first_output, spec.outputs as u32),
        );
        self.slots.push(SlotRecord { state, stats: SlotStats::Strict(stats), color_key: None });
        Ok((id, ch))
    }

    /// Adds a summing insert bus (its returns carry what its sends receive).
    pub fn add_bus(&mut self, spec: &BusSpec) -> Result<u32, EngineError> {
        self.add_bus_with(spec, None)
    }

    /// Adds an insert bus running `processor` (`None`: a summing bus). Its
    /// sends are output columns and its returns input rows, `spec.channels`
    /// each; returns reach outputs in the same block.
    pub fn add_bus_with(&mut self, spec: &BusSpec, processor: Option<Box<dyn Processor>>) -> Result<u32, EngineError> {
        if !(1..=MAX_BUS_CHANNELS).contains(&spec.channels) {
            return Err(EngineError::BusChannels);
        }
        if self.buses >= MAX_BUSES {
            return Err(EngineError::TooManyBuses);
        }
        let ch = spec.channels;
        let first_input = claim(&mut self.inputs, spec.first_input, ch, "input")?;
        let first_output = match claim(&mut self.outputs, spec.first_output, ch, "output") {
            Ok(f) => f,
            Err(e) => {
                self.inputs.free(first_input, ch);
                return Err(e);
            }
        };
        let faults = Arc::new(AtomicU64::new(0));
        let id = self.next_id;
        let has_processor = processor.is_some();
        let entry = Box::new(BusEntry {
            id,
            first_send: first_output as usize,
            first_return: first_input as usize,
            channels: ch as usize,
            processor,
            faults: faults.clone(),
            faulted: false,
            silent: false,
            draining: false,
            suspended: false,
            drain_frames: 0,
            silent_frames: 0,
            drain_generation: 0,
        });
        if self.to_audio.try_send(AudioMsg::AddBus(entry)).is_err() {
            self.inputs.free(first_input, ch);
            self.outputs.free(first_output, ch);
            return Err(EngineError::Busy);
        }
        // Routes left on these (free) channels would otherwise become the
        // bus's routes, possibly a loop: a new bus starts unrouted.
        let (ins, outs) = (first_input..first_input + ch, first_output..first_output + ch);
        for (input, output, _) in self.matrix.points() {
            if ins.contains(&input) || outs.contains(&output) {
                // In range by construction; removal cannot fail.
                let _ = self.matrix.remove_point(input, output);
            }
        }
        self.next_id += 1;
        self.buses += 1;
        self.plan_dirty = true;
        if has_processor {
            self.racks.insert(id, RackState::Active);
        }
        let state = self.state(id, &spec.name, BUS_DEVICE, ClockRole::Strict, (first_input, ch), (first_output, ch));
        self.slots.push(SlotRecord { state, stats: SlotStats::Bus(faults), color_key: None });
        Ok(id)
    }

    /// Replaces a bus's processor (`None`: a summing bus). The old one is
    /// stopped on the audio side and comes back through
    /// [`take_returned_processors`](Self::take_returned_processors). Clears a fault.
    pub fn set_bus_processor(&mut self, bus: u32, processor: Option<Box<dyn Processor>>) -> Result<(), EngineError> {
        self.check_bus(bus)?;
        let has = processor.is_some();
        self.to_audio.try_send(AudioMsg::SetProcessor { bus, processor }).map_err(|_| EngineError::Busy)?;
        if has {
            self.racks.insert(bus, RackState::Active);
        } else {
            // The bus stays: keep its drain generation for a processor later.
            self.clear_rack(bus);
        }
        Ok(())
    }

    /// A silent bus passes nothing (a plugin that could not be loaded must not
    /// send the dry signal on).
    pub fn set_bus_silent(&mut self, bus: u32, silent: bool) -> Result<(), EngineError> {
        self.check_bus(bus)?;
        self.to_audio.try_send(AudioMsg::SetSilent { bus, silent }).map_err(|_| EngineError::Busy)
    }

    /// Processors the audio side has given back since the last call (replaced,
    /// or from removed buses). Call after `tick`.
    pub fn take_returned_processors(&mut self) -> Vec<Box<dyn Processor>> {
        std::mem::take(&mut self.returned_processors)
    }

    /// Installs a plugin on a bus (its control and its processor), replacing
    /// whatever was there, or takes it off (`None`: a summing bus again).
    pub fn set_plugin(&mut self, bus: u32, plugin: Option<PluginParts>) -> Result<(), EngineError> {
        self.check_bus(bus)?;
        let (control, processor) = match plugin {
            Some((c, p)) => (Some(c), Some(p)),
            None => (None, None),
        };
        self.set_bus_processor(bus, processor)?;
        self.set_bus_silent(bus, false)?;
        self.scenes.bus_changed(bus);
        match control {
            Some(control) => {
                let faults_before = self.bus_faults(bus);
                self.plugins.insert(bus, BusPlugin::Loaded { control, faults_before });
            }
            None => {
                self.plugins.remove(&bus);
            }
        }
        // A plugin's latency changes every path through its bus.
        self.plan_dirty = true;
        Ok(())
    }

    /// Records a plugin that could not be loaded: the bus goes silent, and the
    /// plugin's reference (and any state loaded for it) is kept.
    pub fn set_failed_plugin(&mut self, bus: u32, info: PluginInfo, why: String) -> Result<(), EngineError> {
        self.check_bus(bus)?;
        self.set_bus_processor(bus, None)?;
        self.set_bus_silent(bus, true)?;
        self.scenes.bus_changed(bus);
        self.plugins.insert(bus, BusPlugin::Failed { info, why, state: None, values: Default::default() });
        Ok(())
    }

    /// The bus a [`BusRef`] names.
    pub fn resolve_bus(&self, r: &BusRef) -> Result<u32, EngineError> {
        match *r {
            BusRef::Id(id) => self.check_bus(id).map(|()| id),
            BusRef::At(first) => self
                .slots
                .iter()
                .find(|s| matches!(s.stats, SlotStats::Bus(_)) && s.state.first_output == first)
                .map(|s| s.state.id)
                .ok_or(EngineError::NoBusAt(first)),
        }
    }

    /// The plugin on each bus that has one, sorted by bus id, with the values
    /// the plugins reported since the last call taken in.
    pub fn bus_plugins(&mut self) -> Vec<LoadedPlugin> {
        let buses: Vec<u32> = self.plugins.keys().copied().collect();
        let mut out = Vec::with_capacity(buses.len());
        for bus in buses {
            let faults = self.bus_faults(bus);
            let Some(p) = self.plugins.get_mut(&bus) else { continue };
            out.push(match p {
                BusPlugin::Loaded { control, faults_before } => {
                    control.poll();
                    LoadedPlugin {
                        bus,
                        info: control.info(),
                        status: if faults > *faults_before { PluginStatus::Faulted } else { PluginStatus::Running },
                        latency: control.latency(),
                        has_editor: control.has_editor(),
                        editor_open: control.editor_open(),
                        params: control.params(),
                    }
                }
                BusPlugin::Failed { info, why, .. } => LoadedPlugin {
                    bus,
                    info: info.clone(),
                    status: PluginStatus::Failed(why.clone()),
                    latency: 0,
                    has_editor: false,
                    editor_open: false,
                    params: Vec::new(),
                },
            });
        }
        out
    }

    /// The commands that recreate every bus's plugin as it is now, for the
    /// journal: per bus (by send column) `LoadPlugin`, its state chunk when the
    /// plugin has one that fits a journal record, then every settable
    /// parameter's value. The values come last: a state read from the plugin
    /// may not have taken in the latest values yet, and a plugin may have no
    /// state at all. A state too large to save raises a notice.
    pub fn plugin_commands(&mut self) -> Vec<Command> {
        self.plugin_commands_of(None)
    }

    /// As [`Engine::plugin_commands`], for the bus at one send column only.
    pub fn plugin_commands_of(&mut self, only: Option<u32>) -> Vec<Command> {
        let places: Vec<(u32, u32)> = {
            let mut v: Vec<(u32, u32)> = self
                .slots
                .iter()
                .filter(|s| matches!(s.stats, SlotStats::Bus(_)))
                .map(|s| (s.state.first_output, s.state.id))
                .filter(|(at, _)| only.is_none_or(|o| o == *at))
                .collect();
            v.sort();
            v
        };
        let mut out = Vec::new();
        /// What the journal needs of one bus's plugin: how it is shown, its
        /// state chunk, its parameter values, and its built-in name (if any).
        type Saved = (PluginInfo, Option<Vec<u8>>, Vec<(u32, f64)>, Option<&'static str>);
        for (at, bus) in places {
            let Some(p) = self.plugins.get_mut(&bus) else { continue };
            let (info, state, values, builtin): Saved = match p {
                BusPlugin::Loaded { control, .. } => {
                    let values = control
                        .params()
                        .iter()
                        .filter(|q| !q.read_only)
                        .map(|q| (q.id, self.scenes.param_target(bus, q.id).unwrap_or(q.value)))
                        .collect();
                    (control.info(), control.save_state().ok(), values, control.builtin())
                }
                BusPlugin::Failed { info, state, values, .. } => {
                    (info.clone(), state.clone(), values.iter().map(|(k, v)| (*k, *v)).collect(), None)
                }
            };
            out.push(match builtin {
                Some(name) => Command::LoadBuiltin { bus: BusRef::At(at), name: name.to_string() },
                None => {
                    Command::LoadPlugin { bus: BusRef::At(at), path: info.path.clone(), plugin_id: info.id.clone() }
                }
            });
            match state {
                Some(state) if state.len() + STATE_HEADROOM <= confluence_api::MAX_FRAME_BYTES as usize => {
                    self.plugin_notices.remove(&bus);
                    out.push(Command::SetPluginState { bus: BusRef::At(at), state });
                }
                Some(state) => {
                    self.plugin_notices.insert(
                        bus,
                        format!(
                            "{}: its settings are too large to save ({} KB); only its parameter values are saved",
                            info.name,
                            state.len() / 1024
                        ),
                    );
                }
                None => {
                    self.plugin_notices.remove(&bus);
                }
            }
            out.extend(values.into_iter().map(|(param, value)| Command::SetParam {
                bus: BusRef::At(at),
                param,
                value,
            }));
        }
        out
    }

    /// Every settable parameter's value (where a morph is taking it), without
    /// asking plugins for their state.
    pub fn param_commands(&self) -> Vec<Command> {
        let mut out = Vec::new();
        for (bus, p) in &self.plugins {
            let BusPlugin::Loaded { control, .. } = p else { continue };
            let Some(at) = self.bus_column(&BusRef::Id(*bus)) else { continue };
            out.extend(control.params().into_iter().filter(|q| !q.read_only).map(|q| Command::SetParam {
                bus: BusRef::At(at),
                param: q.id,
                value: self.scenes.param_target(*bus, q.id).unwrap_or(q.value),
            }));
        }
        out
    }

    /// The first send column of an insert bus: its name across restarts.
    pub fn bus_column(&self, bus: &BusRef) -> Option<u32> {
        let id = self.resolve_bus(bus).ok()?;
        self.slots.iter().find(|s| s.state.id == id).map(|s| s.state.first_output)
    }

    /// Takes in values plugins changed themselves (in their editors): held
    /// for saving, and a change to a parameter a morph is moving stops that
    /// glide (the user's value is sent to the plugin again, in case a glide
    /// step overtook it).
    fn collect_plugin_edits(&mut self) {
        let places: Vec<(u32, u32)> = self
            .slots
            .iter()
            .filter(|s| matches!(s.stats, SlotStats::Bus(_)))
            .map(|s| (s.state.id, s.state.first_output))
            .collect();
        for (bus, at) in places {
            let Some(BusPlugin::Loaded { control, .. }) = self.plugins.get_mut(&bus) else { continue };
            control.poll();
            for (param, value) in control.take_edited() {
                self.edits_held.insert((at, param), value);
                if self.scenes.is_gliding(bus, param) {
                    let _ = control.set_param(param, value);
                }
                self.scenes.param_changed(bus, param);
            }
        }
    }

    /// Values plugins changed themselves (in their editors), as journal
    /// records (buses by send column). A parameter is saved at most once per
    /// [`EDIT_SAVE_INTERVAL`]: a plugin moving its own parameter all the time
    /// must not flood the journal; the latest value is held and saved when due.
    pub fn take_edited_values(&mut self, now: std::time::Instant) -> Vec<Command> {
        let places: Vec<(u32, u32)> = self
            .slots
            .iter()
            .filter(|s| matches!(s.stats, SlotStats::Bus(_)))
            .map(|s| (s.state.id, s.state.first_output))
            .collect();
        let _ = places;
        let mut out = Vec::new();
        self.collect_plugin_edits();
        let due: Vec<(u32, u32)> = self
            .edits_held
            .keys()
            .filter(|k| {
                self.edits_saved.get(*k).is_none_or(|t| now.saturating_duration_since(*t) >= EDIT_SAVE_INTERVAL)
            })
            .copied()
            .collect();
        for (at, param) in due {
            if let Some(value) = self.edits_held.remove(&(at, param)) {
                self.edits_saved.insert((at, param), now);
                out.push(Command::SetParam { bus: BusRef::At(at), param, value });
            }
        }
        out
    }

    /// Plugin trouble the user should know about.
    pub fn plugin_notices(&self) -> Vec<String> {
        self.plugin_notices.values().cloned().collect()
    }

    /// A bus's plugin and its current state chunk (for saving the project).
    pub fn plugin_snapshot(&mut self, bus: u32) -> Option<(PluginInfo, Option<Vec<u8>>)> {
        match self.plugins.get_mut(&bus)? {
            BusPlugin::Loaded { control, .. } => Some((control.info(), control.save_state().ok())),
            BusPlugin::Failed { info, state, .. } => Some((info.clone(), state.clone())),
        }
    }

    fn bus_faults(&self, bus: u32) -> u64 {
        self.slots
            .iter()
            .find(|s| s.state.id == bus)
            .and_then(|s| match &s.stats {
                SlotStats::Bus(f) => Some(f.load(Ordering::Relaxed)),
                _ => None,
            })
            .unwrap_or(0)
    }

    fn plugin_command(&mut self, cmd: &Command) -> Result<(), String> {
        match cmd {
            Command::LoadBuiltin { bus, name } => {
                let bus = self.resolve_bus(bus).map_err(|e| e.to_string())?;
                let channels =
                    self.slots.iter().find(|s| s.state.id == bus).map(|s| s.state.outputs as usize).unwrap_or(0);
                let (control, processor) = builtin::load(name, self.cfg.sample_rate, self.cfg.block, channels)
                    .ok_or_else(|| format!("no built-in effect named {name}"))?;
                self.set_plugin(bus, Some((Box::new(control), processor))).map_err(|e| e.to_string())
            }
            Command::UnloadPlugin { bus } => {
                let bus = self.resolve_bus(bus).map_err(|e| e.to_string())?;
                self.set_plugin(bus, None).map_err(|e| e.to_string())
            }
            Command::SetParam { bus, param, value } => {
                let bus = self.resolve_bus(bus).map_err(|e| e.to_string())?;
                match self.plugins.get_mut(&bus) {
                    Some(BusPlugin::Loaded { control, .. }) => {
                        let r = control.set_param(*param, *value);
                        if r.is_ok() {
                            self.scenes.param_changed(bus, *param);
                            if let Some(at) =
                                self.slots.iter().find(|s| s.state.id == bus).map(|s| s.state.first_output)
                            {
                                self.edits_held.remove(&(at, *param));
                            }
                        }
                        r
                    }
                    Some(BusPlugin::Failed { values, .. }) => {
                        values.insert(*param, *value);
                        Ok(())
                    }
                    None => Err(format!("insert bus {bus} has no plugin")),
                }
            }
            Command::SetPluginState { bus, state } => {
                let bus = self.resolve_bus(bus).map_err(|e| e.to_string())?;
                self.scenes.bus_changed(bus);
                self.scenes.mix_changed();
                match self.plugins.get_mut(&bus) {
                    Some(BusPlugin::Loaded { control, .. }) => control.load_state(state),
                    Some(BusPlugin::Failed { state: kept, .. }) => {
                        *kept = Some(state.clone());
                        Ok(())
                    }
                    None => Err(format!("insert bus {bus} has no plugin")),
                }
            }
            Command::ShowEditor { bus } | Command::HideEditor { bus } => {
                let bus = self.resolve_bus(bus).map_err(|e| e.to_string())?;
                let title_bus = self.slots.iter().find(|s| s.state.id == bus).map(|s| s.state.name.clone());
                match self.plugins.get_mut(&bus) {
                    Some(BusPlugin::Loaded { control, .. }) => {
                        if matches!(cmd, Command::HideEditor { .. }) {
                            control.hide_editor();
                            return Ok(());
                        }
                        if !control.has_editor() {
                            return Err(format!("{} has no editor", control.info().name));
                        }
                        let title = format!("{} — {}", control.info().name, title_bus.unwrap_or_default());
                        control.show_editor(&title)
                    }
                    Some(BusPlugin::Failed { info, .. }) => Err(format!("{} is not loaded", info.name)),
                    None => Err(format!("insert bus {bus} has no plugin")),
                }
            }
            _ => Err("plugins are loaded by the engine process".into()),
        }
    }

    fn check_bus(&self, bus: u32) -> Result<(), EngineError> {
        match self.slots.iter().find(|s| s.state.id == bus) {
            Some(s) if matches!(s.stats, SlotStats::Bus(_)) => Ok(()),
            Some(_) => Err(EngineError::NotABus(bus)),
            None => Err(EngineError::NoSuchSlot(bus)),
        }
    }

    fn bus_spans(&self) -> Vec<BusSpan> {
        self.slots
            .iter()
            .filter(|s| matches!(s.stats, SlotStats::Bus(_)))
            .map(|s| BusSpan {
                id: s.state.id,
                sends: s.state.first_output..s.state.first_output + s.state.outputs,
                returns: s.state.first_input..s.state.first_input + s.state.inputs,
            })
            .collect()
    }

    /// Adds or updates a point; a new point that would loop a bus is refused.
    fn set_point(&mut self, input: u32, output: u32, p: PointParams) -> Result<(), EngineError> {
        let new = self.matrix.point(input, output).is_none();
        if new && self.buses > 0 {
            let spans = self.bus_spans();
            let points = self.matrix.points().into_iter().map(|(i, o, _)| (i, o)).chain([(input, output)]);
            if order(&spans, points).is_err() {
                return Err(EngineError::BusLoop);
            }
        }
        self.matrix.set_point(input, output, p).map_err(|_| EngineError::OutOfRange)?;
        if new && self.buses > 0 {
            self.plan_dirty = true;
        }
        // A route change can bring a rack back or take it out of the path.
        self.reconcile_racks();
        Ok(())
    }

    /// The first free block of `count` input (or output) channels.
    pub fn free_block(&self, inputs: bool, count: u32) -> Option<u32> {
        if inputs {
            self.inputs.first_fit(count)
        } else {
            self.outputs.first_fit(count)
        }
    }

    /// Whether input (or output) channels `first .. first + count` are free.
    pub fn channels_free(&self, inputs: bool, first: u32, count: u32) -> bool {
        if inputs {
            self.inputs.is_free(first, count)
        } else {
            self.outputs.is_free(first, count)
        }
    }

    /// Moves every route, scene point, MIDI binding and saved rig binding on a
    /// slot's old channels to its new ones (a swap or reshape that needed a
    /// new place).
    pub fn remap_channels(&mut self, mv: &ChannelMove) {
        let moved: Vec<(u32, u32, PointParams)> =
            self.matrix.points().into_iter().filter(|&(i, o, _)| mv.input(i) != i || mv.output(o) != o).collect();
        for &(i, o, _) in &moved {
            let _ = self.matrix.remove_point_now(i, o);
        }
        for &(i, o, p) in &moved {
            let _ = self.matrix.set_point(mv.input(i), mv.output(o), p);
        }
        self.scenes.remap(mv);
        self.midi.remap(mv);
        self.rigs.remap(mv);
        self.plan_dirty |= self.buses > 0;
    }

    /// Routes with an input or output in the given (first, count) ranges.
    pub fn points_in(&self, inputs: Option<(u32, u32)>, outputs: Option<(u32, u32)>) -> Vec<PointState> {
        let within = |r: Option<(u32, u32)>, c: u32| r.is_some_and(|(f, n)| c >= f && c < f + n);
        self.settled_points().into_iter().filter(|p| within(inputs, p.input) || within(outputs, p.output)).collect()
    }

    /// Removes the routes on channels `first + keep .. first + len` of each
    /// (first, len, keep) range: what a slot loses when it shrinks.
    pub fn drop_points_outside(&mut self, inputs: Option<(u32, u32, u32)>, outputs: Option<(u32, u32, u32)>) {
        let lost = |r: Option<(u32, u32, u32)>, c: u32| r.is_some_and(|(f, n, keep)| c >= f + keep && c < f + n);
        for p in self.settled_points() {
            if lost(inputs, p.input) || lost(outputs, p.output) {
                let _ = self.matrix.remove_point(p.input, p.output);
                self.scenes.route_changed(p.input, p.output);
            }
        }
    }

    /// Compiles the plan for the current buses and routes.
    fn replan(&mut self) {
        let spans = self.bus_spans();
        let points = self.matrix.points().into_iter().map(|(i, o, _)| (i, o));
        // `set_point` never lets a loop in; if one appeared anyway, run the
        // buses by id: one stale block somewhere, never a hang.
        let ids = order(&spans, points).unwrap_or_else(|_| spans.iter().map(|b| b.id).collect());
        self.plan.set(compile(&spans, &ids, self.cfg.max_outputs as u32));
    }

    /// The latency of the plugin on `bus`, in frames.
    fn bus_latency(&self, bus: u32) -> u32 {
        match self.plugins.get(&bus) {
            Some(BusPlugin::Loaded { control, .. }) => control.latency(),
            _ => 0,
        }
    }

    /// The latency at each bus's return: its plugin's plus the longest path
    /// feeding it. Buses come in plan order, so upstream ones are known.
    fn bus_chains(&self, spans: &[BusSpan], ids: &[u32]) -> std::collections::BTreeMap<u32, u32> {
        let points: Vec<(u32, u32)> = self.matrix.points().into_iter().map(|(i, o, _)| (i, o)).collect();
        let mut chain = std::collections::BTreeMap::new();
        for id in ids {
            let Some(span) = spans.iter().find(|b| b.id == *id) else { continue };
            let upstream = points
                .iter()
                .filter(|(_, out)| span.sends.contains(out))
                .filter_map(|(inp, _)| {
                    spans.iter().filter(|u| u.returns.contains(inp)).filter_map(|u| chain.get(&u.id).copied()).max()
                })
                .max()
                .unwrap_or(0);
            chain.insert(*id, upstream + self.bus_latency(*id));
        }
        chain
    }

    /// What each input channel waits so parallel paths meet: a bus return waits
    /// for the rest of the longest chain, every other channel waits for the
    /// longest chain of all. The audio side applies this after every bus has
    /// run and before the dry mix, so sends are tapped undelayed. Chained buses
    /// are best effort (a shorter path into a shared bus is not separated from
    /// the longest one); parallel paths line up exactly.
    fn delay_bank(&self) -> DelayBank {
        const MAX_COMPENSATION_S: f64 = 2.0;
        let spans = self.bus_spans();
        if spans.is_empty() {
            return DelayBank::default();
        }
        let points: Vec<(u32, u32)> = self.matrix.points().into_iter().map(|(i, o, _)| (i, o)).collect();
        let Ok(ids) = order(&spans, points.iter().copied()) else { return DelayBank::default() };
        let chain = self.bus_chains(&spans, &ids);
        let max = chain.values().copied().max().unwrap_or(0);
        let cap = (self.cfg.sample_rate * MAX_COMPENSATION_S) as u32;
        if max == 0 || max > cap {
            // Too long to hold (or nothing to align): no compensation is better
            // than a wrong one.
            return DelayBank::default();
        }
        let mut lines: Vec<Option<Box<Delay>>> = (0..self.cfg.max_inputs).map(|_| None).collect();
        let mut pre = Vec::new();
        for s in &self.slots {
            if s.state.inputs == 0 || matches!(s.stats, SlotStats::Bus(_)) {
                continue;
            }
            for ch in s.state.first_input..s.state.first_input + s.state.inputs {
                if let Some(line) = lines.get_mut(ch as usize) {
                    if line.is_none() {
                        *line = Some(Box::new(Delay::new(max as usize)));
                        pre.push(ch);
                    }
                }
            }
        }
        let mut post = Vec::new();
        for b in &spans {
            let wait = max - chain.get(&b.id).copied().unwrap_or(0);
            if wait > 0 {
                for ch in b.returns.start..b.returns.end {
                    if let Some(line) = lines.get_mut(ch as usize) {
                        *line = Some(Box::new(Delay::new(wait as usize)));
                        post.push(ch);
                    }
                }
            }
        }
        DelayBank::new(lines, pre, post)
    }

    /// Hands the audio side the compensation for the current graph.
    fn recompute_delays(&mut self) {
        let bank = self.delay_bank();
        let max = bank.max_frames();
        if max == 0 && self.delay_max == 0 {
            return; // nothing to send, nothing to clear
        }
        if self.to_audio.try_send(AudioMsg::SetDelays(Box::new(bank))).is_err() {
            // Busy: the next tick (still dirty) tries again.
            self.plan_dirty = true;
            return;
        }
        self.delay_max = max;
    }

    /// Reserves the channels of a slot whose device is currently missing.
    pub fn add_offline_slot(&mut self, spec: &OfflineSlotSpec) -> Result<u32, EngineError> {
        let first_input = claim_maybe(&mut self.inputs, Some(spec.first_input), spec.inputs, "input")?;
        if let Err(e) = claim_maybe(&mut self.outputs, Some(spec.first_output), spec.outputs, "output") {
            self.inputs.free(first_input, spec.inputs);
            return Err(e);
        }
        let id = self.next_id;
        self.next_id += 1;
        let mut state = self.state(
            id,
            &spec.name,
            &spec.device,
            spec.role,
            (spec.first_input, spec.inputs),
            (spec.first_output, spec.outputs),
        );
        state.online = false;
        self.slots.push(SlotRecord { state, stats: SlotStats::None, color_key: None });
        Ok(id)
    }

    /// Frees an offline slot's channels without touching the routes on them,
    /// so the device can come back online on the same channels (routes intact).
    pub fn release_offline_slot(&mut self, id: u32) -> Result<(), EngineError> {
        let idx = self.slots.iter().position(|s| s.state.id == id).ok_or(EngineError::NoSuchSlot(id))?;
        if self.slots[idx].state.online {
            return Err(EngineError::NotOffline(id));
        }
        let s = self.slots.remove(idx).state;
        self.inputs.free(s.first_input, s.inputs);
        self.outputs.free(s.first_output, s.outputs);
        Ok(())
    }

    /// Detaches a slot: its channels go silent, routes touching them fade out
    /// and are removed, and the channels become free for reuse.
    pub fn remove_slot(&mut self, id: u32) -> Result<(), EngineError> {
        self.detach(id, true)
    }

    /// Detaches a slot but keeps the routes on its channels (a device that
    /// failed to come back hands its channels, routes and all, back to its
    /// offline slot).
    pub fn detach_slot(&mut self, id: u32) -> Result<(), EngineError> {
        self.detach(id, false)
    }

    fn detach(&mut self, id: u32, drop_routes: bool) -> Result<(), EngineError> {
        let idx = self.slots.iter().position(|s| s.state.id == id).ok_or(EngineError::NoSuchSlot(id))?;
        let rec = &self.slots[idx];
        if rec.state.role == ClockRole::Master && rec.state.online {
            return Err(EngineError::MasterInUse);
        }
        if matches!(rec.stats, SlotStats::Bridge(_)) {
            self.to_audio.try_send(AudioMsg::Remove(id)).map_err(|_| EngineError::Busy)?;
            if rec.state.inputs > 0 {
                self.soft_inputs -= 1;
            }
            if rec.state.outputs > 0 {
                self.soft_outputs -= 1;
            }
        }
        if matches!(rec.stats, SlotStats::Strict(_)) {
            self.to_audio.try_send(AudioMsg::Remove(id)).map_err(|_| EngineError::Busy)?;
            self.strict -= 1;
        }
        if matches!(rec.stats, SlotStats::Bus(_)) {
            let column = rec.state.first_output;
            self.to_audio.try_send(AudioMsg::Remove(id)).map_err(|_| EngineError::Busy)?;
            self.buses -= 1;
            self.plan_dirty = true;
            self.plugins.remove(&id);
            self.plugin_notices.remove(&id);
            self.forget_rack(id);
            // Pads that sent to it forget it: its send column is gone, and a
            // compacted journal must not bring a phantom route back.
            self.soundboard.clear_send(column);
        }
        // Routes on the slot's channels go: edges between buses may change.
        self.plan_dirty |= self.buses > 0;
        let rec = self.slots.remove(idx);
        let s = &rec.state;
        let ins = s.first_input..s.first_input + s.inputs;
        let outs = s.first_output..s.first_output + s.outputs;
        for (input, output, _) in self.matrix.points() {
            if drop_routes && (ins.contains(&input) || outs.contains(&output)) {
                // In range by construction; removal cannot fail.
                let _ = self.matrix.remove_point(input, output);
            }
        }
        if drop_routes {
            self.scenes.channels_gone(ins, outs);
        }
        self.inputs.free(s.first_input, s.inputs);
        self.outputs.free(s.first_output, s.outputs);
        Ok(())
    }

    /// Housekeeping: publishes matrix changes and frees state returned by the audio side.
    pub fn tick(&mut self) {
        // The plan goes first, so a new bus route's plan and routing snapshot
        // normally reach the audio thread at the same block start.
        if self.plan_dirty {
            self.replan();
            // Latency compensation follows the same graph: a new route, bus or
            // plugin can change every path's length.
            self.recompute_delays();
            self.plan_dirty = false;
        }
        self.plan.tick();
        let now = std::time::Instant::now();
        self.advance_morph(now);
        self.advance_actions(now);
        self.matrix.tick();
        // Routes moved (a morph, a script): racks follow without a recall.
        self.reconcile_racks();
        self.send_meter_ranges();
        self.drain_returns();
    }

    /// Tells the audio thread which channels to meter, when the slots changed.
    fn send_meter_ranges(&mut self) {
        let mut r = MeterRanges::default();
        for s in &self.slots {
            if s.state.inputs > 0 {
                r.inputs.push((s.state.first_input as usize, s.state.inputs as usize));
            }
            if s.state.outputs > 0 {
                r.outputs.push((s.state.first_output as usize, s.state.outputs as usize));
            }
        }
        if self.soundboard.active() {
            r.inputs.push((self.soundboard.first_input() as usize, crate::soundboard::CHANNELS));
        }
        if r != self.meter_ranges && self.to_audio.try_send(AudioMsg::SetMeterRanges(Box::new(r.clone()))).is_ok() {
            self.meter_ranges = r;
        }
    }

    /// Opens a read-only tap on `channels` channels from `first` in `source`'s
    /// channel space, and returns it. The caller connects to `info.name` with
    /// the shared-memory client and sets its `client_active` while reading.
    pub fn create_tap(&mut self, source: TapSource, first: u32, channels: u32) -> Result<TapInfo, EngineError> {
        let frames = u32::try_from(tap::DEFAULT_RING_BLOCKS.saturating_mul(self.cfg.block)).unwrap_or(u32::MAX);
        self.create_tap_sized(source, first, channels, TapCapacity::Frames(frames))
    }

    /// As [`Engine::create_tap`], with the ring sized by `capacity` (clamped to
    /// whole engine blocks, at least one and at most a couple of seconds).
    pub fn create_tap_sized(
        &mut self,
        source: TapSource,
        first: u32,
        channels: u32,
        capacity: TapCapacity,
    ) -> Result<TapInfo, EngineError> {
        if !(1..=tap::MAX_TAP_CHANNELS).contains(&channels) {
            return Err(EngineError::TapChannels);
        }
        let max = match source {
            TapSource::Inputs => self.cfg.max_inputs + crate::soundboard::CHANNELS,
            TapSource::Outputs => self.cfg.max_outputs,
        } as u32;
        if first.checked_add(channels).is_none_or(|end| end > max) {
            return Err(EngineError::OutOfRange);
        }
        if self.taps.len() >= tap::MAX_TAPS {
            return Err(EngineError::TooManyTaps);
        }
        // A tap removed a moment ago may still hold an audio-side place.
        self.drain_returns();
        let id = self.next_tap_id;
        let name = tap::stream_name();
        let capacity_frames = tap::ring_frames(capacity, self.cfg.sample_rate, self.cfg.block);
        let req = tap::TapRequest {
            id,
            source,
            first: first as usize,
            channels: channels as usize,
            name: name.clone(),
            capacity_frames,
        };
        let (side, shared) = tap::open(req, self.cfg.sample_rate, self.cfg.block).map_err(EngineError::Tap)?;
        if self.to_audio.try_send(AudioMsg::AddTap(side)).is_err() {
            // Dropped here, on the control side: safe to unmap.
            return Err(EngineError::Busy);
        }
        self.next_tap_id = self.next_tap_id.wrapping_add(1).max(1);
        let info = TapInfo {
            id,
            source,
            first,
            channels,
            name: name.clone(),
            attached: shared.attached.load(Ordering::Relaxed),
        };
        self.taps.push(TapRecord {
            id,
            source,
            first,
            channels,
            name,
            capacity_frames,
            attached: shared.attached,
            dropped: shared.dropped,
        });
        Ok(info)
    }

    /// Removes tap `id`: its stream closes once the audio side has let go.
    pub fn remove_tap(&mut self, id: u32) -> Result<(), EngineError> {
        let Some(i) = self.taps.iter().position(|t| t.id == id) else {
            return Err(EngineError::NoSuchTap(id));
        };
        self.to_audio.try_send(AudioMsg::RemoveTap(id)).map_err(|_| EngineError::Busy)?;
        self.taps.remove(i);
        Ok(())
    }

    /// Every tap, with whether a client is attached right now.
    pub fn taps(&self) -> Vec<TapInfo> {
        self.taps.iter().map(TapRecord::info).collect()
    }

    /// Every tap's ring size and dropped-block count.
    pub fn tap_stats(&self) -> Vec<TapStat> {
        self.taps.iter().map(TapRecord::stat).collect()
    }

    /// Takes back what the audio side returned and frees it here. Never on the
    /// audio thread.
    fn drain_returns(&mut self) {
        while let Some(r) = self.returns.try_recv() {
            match r {
                Returned::Input(entry) => drop(entry),
                Returned::Output(entry) => drop(entry),
                Returned::Strict(entry) => drop(entry),
                Returned::Bus(mut entry) => {
                    if let Some(p) = entry.processor.take() {
                        self.returned_processors.push(p);
                    }
                }
                Returned::Processor(p) => self.returned_processors.push(p),
                Returned::MeterRanges(r) => drop(r),
                Returned::Tap(t) => drop(t),
                Returned::Delays(d) => drop(d),
                Returned::RackDrained { bus, drain } => {
                    // Only the drain in progress may end: one from before an
                    // activate (or a newer drain) is stale.
                    if self.racks.get(&bus) == Some(&RackState::Draining)
                        && self.rack_drains.get(&bus).copied().unwrap_or(0) == drain
                    {
                        self.racks.insert(bus, RackState::Suspended);
                    }
                }
                Returned::SoundClip(c) => drop(c),
                Returned::SoundStarted { pad, gen } => self.soundboard.started(pad, gen),
                Returned::SoundFinished { pad, gen, remaining } => self.soundboard.finished(pad, gen, remaining),
            }
        }
    }

    /// Every slot channel's level since the last call (peak) and now (RMS),
    /// with the clipped channels (spec: slot model §4).
    pub fn meter_frame(&self) -> MeterFrame {
        let span = |ranges: Vec<(u32, u32)>| {
            let first = ranges.iter().map(|r| r.0).min().unwrap_or(0);
            let end = ranges.iter().map(|r| r.0 + r.1).max().unwrap_or(0);
            (first, end, ranges)
        };
        let read = |bank: &MeterBank, (first, end, ranges): (u32, u32, Vec<(u32, u32)>)| {
            let live = |c: u32| ranges.iter().any(|&(f, n)| c >= f && c < f + n);
            let db = |x: f32| meter_byte(20.0 * x.max(1e-9).log10());
            let levels = (first..end)
                .map(|c| if live(c) { [db(bank.take_peak(c as usize)), db(bank.rms(c as usize))] } else { [0, 0] })
                .collect();
            let clipped = (first..end).filter(|&c| live(c) && bank.clipped(c as usize)).collect();
            (first, levels, clipped)
        };
        let mut in_ranges: Vec<(u32, u32)> =
            self.slots.iter().filter(|s| s.state.inputs > 0).map(|s| (s.state.first_input, s.state.inputs)).collect();
        if self.soundboard.active() {
            in_ranges.push((self.soundboard.first_input(), confluence_api::SOUNDBOARD_CHANNELS));
        }
        let out_ranges: Vec<(u32, u32)> = self
            .slots
            .iter()
            .filter(|s| s.state.outputs > 0)
            .map(|s| (s.state.first_output, s.state.outputs))
            .collect();
        let (first_input, inputs, clipped_in) = read(&self.meters_in, span(in_ranges));
        let (first_output, outputs, clipped_out) = read(&self.meters_out, span(out_ranges));
        MeterFrame { inputs, outputs, first_input, first_output, clipped_in, clipped_out }
    }

    /// Current slot list (same data as `Command::ListSlots`). The soundboard
    /// is shown as a slot while it has pads: its channels are routed like any
    /// source's.
    pub fn slots(&self) -> Vec<SlotState> {
        let mut out: Vec<SlotState> = self
            .slots
            .iter()
            .map(|s| {
                let (input_names, output_names) = channel_names(&s.state);
                let key = Self::key_of(s);
                let named = |input: bool, n: u32| -> Vec<Option<String>> {
                    (0..n).map(|i| self.labels.of(&labels::channel_key(&key, input, i)).map(str::to_string)).collect()
                };
                SlotState {
                    color: self.colours.of_key(&key),
                    input_names,
                    output_names,
                    label: self.labels.of(&key).map(str::to_string),
                    input_labels: named(true, s.state.inputs),
                    output_labels: named(false, s.state.outputs),
                    ..s.state.clone()
                }
            })
            .collect();
        out.extend(self.sound_slot());
        out
    }

    /// Names slot `id`'s channels as its device does (missing ones get
    /// numbered defaults when published).
    pub fn set_channel_names(&mut self, id: u32, inputs: Vec<String>, outputs: Vec<String>) {
        if let Some(s) = self.slots.iter_mut().find(|s| s.state.id == id) {
            s.state.input_names = inputs;
            s.state.output_names = outputs;
        }
    }

    fn key_of(s: &SlotRecord) -> String {
        s.color_key.clone().unwrap_or_else(|| colours::key(&s.state))
    }

    /// The key slot `id`'s colour is kept under (see [`Command::SetColor`]).
    pub fn color_key(&self, id: u32) -> Option<String> {
        self.slots.iter().find(|s| s.state.id == id).map(Self::key_of)
    }

    /// Moves colours from old keys to new ones (a migration re-keying them).
    pub fn rekey_colors(&mut self, map: &[(String, String)]) {
        for (old, new) in map {
            self.colours.rename(old, new);
        }
    }

    /// Keys slot `id`'s colour by `key` (its position) instead of its device.
    pub fn set_color_key(&mut self, id: u32, key: Option<String>) {
        if let Some(s) = self.slots.iter_mut().find(|s| s.state.id == id) {
            s.color_key = key;
        }
    }

    /// The key slot `id`'s name (`channel: None`) or one of its channels'
    /// names is kept under; `None` if there is no such slot or channel.
    pub fn label_key(&self, id: u32, channel: Option<ChannelRef>) -> Option<String> {
        let s = self.slots.iter().find(|s| s.state.id == id)?;
        let base = Self::key_of(s);
        match channel {
            None => Some(base),
            Some(c) => {
                let count = if c.input { s.state.inputs } else { s.state.outputs };
                (c.index < count).then(|| labels::channel_key(&base, c.input, c.index))
            }
        }
    }

    /// The commands that recreate every custom name (for the journal).
    pub fn label_commands(&self) -> Vec<Command> {
        self.labels.commands()
    }

    /// The commands that recreate every colour chosen (for the journal).
    pub fn color_commands(&self) -> Vec<Command> {
        self.colours.commands()
    }

    /// Loads a pad: its PCM goes to the audio side and its send route follows.
    /// `strict`: a missing or unreadable file is an error (a person asked);
    /// at replay the pad is kept silent instead. `decoded`: the clip, already
    /// decoded outside the state lock.
    fn load_sound_pad(
        &mut self,
        pad: SoundPad,
        strict: bool,
        decoded: Option<Result<crate::soundboard::DecodedClip, String>>,
    ) -> Result<SoundPad, EngineError> {
        let old = self.soundboard.pad(pad.id).cloned();
        let saved = self.soundboard.put(pad, decoded, &mut self.to_audio, strict)?;
        self.sync_sound_send(old.as_ref(), Some(&saved));
        Ok(saved)
    }

    fn edit_sound_pad(
        &mut self,
        pad: SoundPad,
        decoded: Option<Result<crate::soundboard::DecodedClip, String>>,
    ) -> Result<(), EngineError> {
        let old = self.soundboard.pad(pad.id).cloned();
        self.soundboard.edit(pad, decoded, &mut self.to_audio)?;
        let now = old.as_ref().and_then(|p| self.soundboard.pad(p.id)).cloned();
        self.sync_sound_send(old.as_ref(), now.as_ref());
        Ok(())
    }

    fn remove_sound_pad(&mut self, id: u32) -> Result<(), EngineError> {
        let old = self.soundboard.pad(id).cloned();
        self.soundboard.remove(id, &mut self.to_audio)?;
        self.sync_sound_send(old.as_ref(), None);
        Ok(())
    }

    /// The send route a pad asks for, as a matrix point from its channel to
    /// the bus's first send column: the sound reaches the plugin like any
    /// other source. The old one is removed when it moves or goes.
    fn sync_sound_send(&mut self, old: Option<&SoundPad>, new: Option<&SoundPad>) {
        // Only a live bus's send column is a target: a pad pointing at a
        // column that is not one gets no route (and no phantom one returns
        // from the journal).
        let is_bus = |column: u32| self.slots.iter().any(|s| s.state.is_bus() && s.state.first_output == column);
        let point = |p: &SoundPad| p.send_bus.filter(|c| is_bus(*c)).map(|bus| (self.soundboard.pad_input(p), bus));
        let before = old.and_then(point);
        let after = new.and_then(point);
        if before == after {
            return;
        }
        if let Some((input, output)) = before {
            let _ = self.matrix.remove_point(input, output);
        }
        if let Some((input, output)) = after {
            let gain_db = new.map_or(0.0, |p| p.send_db);
            let _ = self.matrix.set_point(input, output, PointParams { gain_db, mute: false, invert: false });
        }
        self.plan_dirty |= self.buses > 0;
    }

    /// The soundboard's place in the matrix, shown as a slot while it has pads.
    fn sound_slot(&self) -> Option<SlotState> {
        if !self.soundboard.active() {
            return None;
        }
        let first = self.soundboard.first_input();
        let n = confluence_api::SOUNDBOARD_CHANNELS;
        Some(SlotState {
            // Never a real slot's id: the soundboard has no SlotRecord and
            // sorts after every device in the grid.
            id: u32::MAX,
            name: "Soundboard".into(),
            device: "soundboard".into(),
            role: ClockRole::Soft,
            online: true,
            first_input: first,
            inputs: n,
            first_output: 0,
            outputs: 0,
            color: self.colours.of_key("soundboard"),
            input_names: (0..n).map(|k| format!("Pad {} {}", k / 2 + 1, if k % 2 == 0 { "L" } else { "R" })).collect(),
            output_names: Vec::new(),
            label: self.labels.of("soundboard").map(str::to_string),
            input_labels: (0..n)
                .map(|k| self.labels.of(&labels::channel_key("soundboard", true, k)).map(str::to_string))
                .collect(),
            output_labels: Vec::new(),
        })
    }

    /// The pad `id`, as stored.
    pub fn soundboard_pad(&self, id: u32) -> Option<&SoundPad> {
        self.soundboard.pad(id)
    }

    /// The pad a load made for `request`: by id when it has one, else the last
    /// pad with its path (a request of id 0 gets the next id).
    pub fn soundboard_saved(&self, request: &SoundPad) -> Option<&SoundPad> {
        if request.id != 0 {
            return self.soundboard.pad(request.id);
        }
        self.soundboard.pads().iter().rev().find(|p| p.path == request.path)
    }

    /// Every pad, sorted by id.
    pub fn soundboard_pads(&self) -> &[SoundPad] {
        self.soundboard.pads()
    }

    /// The soundboard's part of the published state.
    pub fn soundboard_state(&self) -> SoundboardState {
        self.soundboard.state()
    }

    /// Every pad and the ducking setting, as journal records.
    pub fn soundboard_commands(&self) -> Vec<Command> {
        self.soundboard.commands()
    }

    pub fn soundboard_ducking(&self) -> DuckSettings {
        self.soundboard.ducking()
    }

    pub fn soundboard_learning(&self) -> Option<u32> {
        self.soundboard.learning()
    }

    /// Clips that could not be read at replay, and why.
    pub fn soundboard_notices(&self) -> Vec<String> {
        self.soundboard.notices().to_vec()
    }

    /// The file a sound command would decode, for decoding outside the state
    /// lock (a long clip takes seconds, and MIDI and every other client wait
    /// on that lock): the request's path, or an edit's new path only when it
    /// changed.
    pub fn sound_decode_path(&self, cmd: &Command) -> Option<String> {
        match cmd {
            Command::LoadSoundClip { pad } | Command::PutSoundPad { pad } => Some(pad.path.clone()),
            Command::EditSoundPad { pad } => {
                let old = self.soundboard.pad(pad.id)?;
                (old.path != pad.path).then(|| pad.path.clone())
            }
            _ => None,
        }
    }

    /// [`Engine::handle`] for a sound command whose file was already decoded
    /// outside the state lock (`decoded` is that clip, or why it failed).
    pub fn handle_decoded(
        &mut self,
        cmd: &Command,
        decoded: Option<Result<crate::soundboard::DecodedClip, String>>,
    ) -> Response {
        match cmd {
            Command::LoadSoundClip { pad } => self
                .load_sound_pad((**pad).clone(), true, decoded)
                .map_or_else(|e| Response::Error(e.to_string()), |_| Response::Ok),
            Command::PutSoundPad { pad } => match self.load_sound_pad((**pad).clone(), false, decoded) {
                Ok(_) => Response::Ok,
                Err(e) => Response::Error(e.to_string()),
            },
            Command::EditSoundPad { pad } => self
                .edit_sound_pad((**pad).clone(), decoded)
                .map_or_else(|e| Response::Error(e.to_string()), |()| Response::Ok),
            _ => self.handle(cmd),
        }
    }

    /// Executes one Control API command. Device commands (`ListDevices`,
    /// `AddDevice`, `RemoveSlot` of a device) are handled by the process that
    /// owns the device providers; here `RemoveSlot` only detaches the slot.
    pub fn handle(&mut self, cmd: &Command) -> Response {
        match *cmd {
            Command::SetPoint { gain_db, .. } if !gain_db.is_finite() => {
                Response::Error(format!("gain must be a number of dB, not {gain_db}"))
            }
            Command::SetPoint { input, output, gain_db, mute, invert } => {
                match self.set_point(input, output, PointParams { gain_db, mute, invert }) {
                    Ok(()) => {
                        self.scenes.route_changed(input, output);
                        Response::Ok
                    }
                    Err(e) => Response::Error(e.to_string()),
                }
            }
            Command::RemovePoint { input, output } => match self.matrix.remove_point(input, output) {
                Ok(()) => {
                    self.plan_dirty |= self.buses > 0;
                    self.scenes.route_changed(input, output);
                    self.reconcile_racks();
                    Response::Ok
                }
                Err(_) => Response::Error(EngineError::OutOfRange.to_string()),
            },
            Command::ListPoints => Response::Points(
                self.matrix
                    .points()
                    .into_iter()
                    .map(|(input, output, p)| PointState {
                        input,
                        output,
                        gain_db: p.gain_db,
                        mute: p.mute,
                        invert: p.invert,
                    })
                    .collect(),
            ),
            Command::ListSlots => Response::Slots(self.slots()),
            Command::Health => Response::Health {
                blocks: self.blocks(),
                slots: self.slots.iter().filter_map(|s| self.health(s)).collect(),
                notices: Vec::new(),
            },
            Command::RemoveSlot { id } => match self.remove_slot(id) {
                Ok(()) => Response::Ok,
                Err(e) => Response::Error(e.to_string()),
            },
            Command::ListDevices | Command::AddDevice { .. } => {
                Response::Error("device commands are handled by the engine process".into())
            }
            Command::Subscribe | Command::Status => {
                Response::Error("subscriptions and status are served by the engine process".into())
            }
            Command::Latency => Response::Latency { frames: self.delay_max as u32 },
            Command::Shutdown => Response::Ok,
            Command::RestartEngine => Response::Ok,
            Command::GetEngineSettings | Command::SetEngineSettings { .. } => {
                Response::Error("engine settings are kept by the engine process".into())
            }
            Command::Undo | Command::Redo | Command::Batch { .. } => {
                Response::Error("undo and batches are handled by the engine process".into())
            }
            Command::Hello { min_version, max_version } => crate::handshake::welcome(min_version, max_version),
            Command::SetScript { .. } | Command::DeleteScript { .. } => self.script_command(cmd),
            Command::SetScriptletChain { .. } | Command::ReloadScriptlets => self.scriptlet_command(cmd),
            Command::FillPosition { .. }
            | Command::ClearPosition { .. }
            | Command::SetVirtual { .. }
            | Command::SetEnabled { .. }
            | Command::SetMaster { .. } => Response::Error("positions are handled by the engine process".into()),
            Command::StartPairing { .. }
            | Command::ApprovePairing { .. }
            | Command::DenyPairing { .. }
            | Command::ListPairings
            | Command::ListPaired
            | Command::Unpair { .. }
            | Command::Identity
            | Command::OpenPairingWindow { .. } => Response::Error("pairing is handled by the engine process".into()),
            Command::SubscribeMeters => Response::Error("subscriptions are served by the engine process".into()),
            Command::SetSlotLabel { id, channel, ref name } => match self.label_key(id, channel) {
                Some(key) => self.labels.set(&key, name.as_deref()).map_or_else(Response::Error, |()| Response::Ok),
                None if channel.is_some() && self.slots.iter().any(|s| s.state.id == id) => {
                    Response::Error(format!("slot {id} has no such channel"))
                }
                None => Response::Error(format!("there is no slot {id}")),
            },
            Command::SetLabel { ref key, ref name } => {
                self.labels.set(key, name.as_deref()).map_or_else(Response::Error, |()| Response::Ok)
            }
            Command::ClearClip => {
                self.meters_in.clear_clips();
                self.meters_out.clear_clips();
                Response::Ok
            }
            Command::ClearMidiMonitor => {
                self.clear_midi_monitor();
                Response::Ok
            }
            Command::SetTail { .. } => self.rack_command(cmd),
            Command::LoadSoundClip { .. } | Command::PutSoundPad { .. } | Command::EditSoundPad { .. } => {
                self.handle_decoded(cmd, None)
            }
            Command::RemoveSoundClip { id } => {
                self.remove_sound_pad(id).map_or_else(|e| Response::Error(e.to_string()), |()| Response::Ok)
            }
            Command::PlaySoundClip { id } => self
                .soundboard
                .play(id, &mut self.to_audio)
                .map_or_else(|e| Response::Error(e.to_string()), |()| Response::Ok),
            Command::StopSoundClip { id } => self
                .soundboard
                .stop(id, &mut self.to_audio)
                .map_or_else(|e| Response::Error(e.to_string()), |()| Response::Ok),
            Command::StopAllClips => {
                self.soundboard.stop_all(&mut self.to_audio);
                Response::Ok
            }
            Command::ListSoundPads => Response::SoundPads(self.soundboard.pads().to_vec()),
            Command::SetDucking { ducking } => self
                .soundboard
                .set_ducking(ducking, &mut self.to_audio, self.cfg.max_inputs)
                .map_or_else(|e| Response::Error(e.to_string()), |()| Response::Ok),
            Command::LearnSoundMidi { id } => {
                self.soundboard.learn(id).map_or_else(|e| Response::Error(e.to_string()), |()| Response::Ok)
            }
            Command::CancelSoundMidiLearn => {
                self.soundboard.cancel_learn();
                Response::Ok
            }
            Command::SetSlotColor { id, color } => match self.color_key(id) {
                Some(key) => self.colours.set(&key, color).map_or_else(Response::Error, |()| Response::Ok),
                None => Response::Error(format!("there is no slot {id}")),
            },
            Command::SetColor { ref key, color } => {
                self.colours.set(key, color).map_or_else(Response::Error, |()| Response::Ok)
            }
            Command::LearnMidi { .. }
            | Command::CancelMidiLearn
            | Command::SetMidiBinding { .. }
            | Command::RemoveMidiBinding { .. }
            | Command::InjectMidi { .. } => self.midi_command(cmd),
            Command::SetMidiCurve { .. }
            | Command::RemoveMidiCurve { .. }
            | Command::SetWidgetGroup { .. }
            | Command::RemoveWidgetGroup { .. } => self.widget_command(cmd),
            Command::ListRigs
            | Command::SaveRig { .. }
            | Command::RecallRig { .. }
            | Command::DeleteRig { .. }
            | Command::PutRig { .. } => self.rig_command(cmd),
            Command::SaveScene { .. }
            | Command::PutScene { .. }
            | Command::DeleteScene { .. }
            | Command::SetSceneMorph { .. }
            | Command::RecallScene { .. }
            | Command::SetSceneRoutes { .. }
            | Command::PutFullScene { .. }
            | Command::SetRecallSafe { .. }
            | Command::ListScenes => self.scene_command(cmd),
            Command::PutActionList { .. }
            | Command::DeleteActionList { .. }
            | Command::PutSetlist { .. }
            | Command::SetSongPart { .. }
            | Command::FireMarker { .. } => self.action_command(cmd),
            Command::ListPlugins
            | Command::LoadBuiltin { .. }
            | Command::LoadPlugin { .. }
            | Command::UnloadPlugin { .. }
            | Command::SetParam { .. }
            | Command::SetPluginState { .. }
            | Command::ShowEditor { .. }
            | Command::HideEditor { .. } => match self.plugin_command(cmd) {
                Ok(()) => Response::Ok,
                Err(e) => Response::Error(e),
            },
            Command::AddBus { ref name, channels, first_input, first_output } => {
                let spec = BusSpec { name: name.clone(), channels, first_input, first_output };
                match self.add_bus(&spec) {
                    Ok(id) => Response::SlotsAdded(vec![id]),
                    Err(e) => Response::Error(e.to_string()),
                }
            }
            Command::CreateTap { source, first, channels } => match self.create_tap(source, first, channels) {
                Ok(t) => Response::Tap(t),
                Err(e) => Response::Error(e.to_string()),
            },
            Command::RemoveTap { id } => match self.remove_tap(id) {
                Ok(()) => Response::Ok,
                Err(e) => Response::Error(e.to_string()),
            },
            Command::ListTaps => Response::Taps(self.taps()),
            Command::CreateTapSized { source, first, channels, capacity } => {
                match self.create_tap_sized(source, first, channels, capacity) {
                    Ok(t) => Response::Tap(t),
                    Err(e) => Response::Error(e.to_string()),
                }
            }
            Command::ListTapStats => Response::TapStats(self.tap_stats()),
        }
    }

    fn health(&self, s: &SlotRecord) -> Option<SlotHealth> {
        let id = s.state.id;
        match &s.stats {
            SlotStats::Bridge(stats) => {
                let h = stats.snapshot();
                Some(SlotHealth {
                    id,
                    underruns: h.underruns,
                    overruns: h.overruns,
                    fill_frames: h.fill_frames,
                    target_frames: h.target_frames,
                    device_ppm: h.device_ppm,
                    correction_ppm: h.correction_ppm,
                    device_lost: false,
                    device_faults: 0,
                    driver_requests: 0,
                    attached: None,
                    idle_note: None,
                    net: None,
                })
            }
            SlotStats::Master => Some(SlotHealth {
                id,
                underruns: 0,
                overruns: 0,
                fill_frames: 0.0,
                target_frames: 0.0,
                device_ppm: self.master_ppm(),
                correction_ppm: 0.0,
                device_lost: false,
                device_faults: 0,
                driver_requests: 0,
                attached: None,
                idle_note: None,
                net: None,
            }),
            SlotStats::Strict(stats) => {
                let (underruns, overruns) = stats.xruns();
                let attached = stats.attached();
                Some(SlotHealth {
                    id,
                    underruns,
                    overruns,
                    fill_frames: 0.0,
                    target_frames: 0.0,
                    device_ppm: 0.0,
                    correction_ppm: 0.0,
                    device_lost: false,
                    device_faults: 0,
                    driver_requests: 0,
                    attached,
                    idle_note: (attached == Some(false)).then(|| stats.idle_note()).flatten().map(String::from),
                    net: None,
                })
            }
            SlotStats::Bus(faults) => Some(SlotHealth {
                id,
                underruns: 0,
                overruns: 0,
                fill_frames: 0.0,
                target_frames: 0.0,
                device_ppm: 0.0,
                correction_ppm: 0.0,
                device_lost: false,
                device_faults: faults.load(Ordering::Relaxed),
                driver_requests: 0,
                attached: None,
                idle_note: None,
                net: None,
            }),
            SlotStats::None => None,
        }
    }

    fn state(
        &self,
        id: u32,
        name: &str,
        device: &str,
        role: ClockRole,
        (first_input, inputs): (u32, u32),
        (first_output, outputs): (u32, u32),
    ) -> SlotState {
        SlotState {
            input_names: Vec::new(),
            output_names: Vec::new(),
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
            id,
            name: name.to_string(),
            device: device.to_string(),
            role,
            online: true,
            first_input,
            inputs,
            first_output,
            outputs,
            color: None,
        }
    }

    fn bridge_config(&self, spec: &SoftSlotSpec) -> BridgeConfig {
        BridgeConfig {
            channels: spec.channels,
            device_rate: spec.device_rate,
            device_block: spec.device_block,
            master_rate: self.cfg.sample_rate,
            master_block: self.cfg.block,
            quality: spec.quality,
            margin_frames: spec.margin_frames.unwrap_or(self.cfg.margin_frames),
            max_growth_frames: spec.max_growth_frames,
        }
    }
}

/// Claims `len > 0` channels, at `at` if given, else first fit.
fn claim(a: &mut ChannelAllocator, at: Option<u32>, len: u32, what: &'static str) -> Result<u32, EngineError> {
    if len == 0 {
        return Err(EngineError::ChannelsExhausted(what));
    }
    match at {
        Some(start) if a.reserve(start, len) => Ok(start),
        Some(start) => Err(EngineError::ChannelsTaken(what, start, start + len)),
        None => a.alloc(len).ok_or(EngineError::ChannelsExhausted(what)),
    }
}

/// As [`claim_maybe`], but a placement that is taken falls back to first fit.
fn claim_or_fit(a: &mut ChannelAllocator, at: Option<u32>, len: u32, what: &'static str) -> Result<u32, EngineError> {
    match claim_maybe(a, at, len, what) {
        Err(EngineError::ChannelsTaken(..)) => claim_maybe(a, None, len, what),
        other => other,
    }
}

/// As [`claim`], but a zero-length request succeeds and reserves nothing.
fn claim_maybe(a: &mut ChannelAllocator, at: Option<u32>, len: u32, what: &'static str) -> Result<u32, EngineError> {
    if len == 0 {
        Ok(at.unwrap_or(0))
    } else {
        claim(a, at, len, what)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_core::processor::{BusIo, ProcessError, Processor};
    use std::sync::Mutex;
    use std::time::Instant;

    fn small() -> (Engine, AudioEngine) {
        let mut cfg = EngineConfig::new(48_000.0, 64);
        cfg.max_inputs = 16;
        cfg.max_outputs = 16;
        Engine::new(cfg)
    }

    fn bus(name: &str, channels: u32) -> BusSpec {
        BusSpec { name: name.into(), channels, first_input: None, first_output: None }
    }

    fn bus_at(name: &str, channels: u32, at: u32) -> BusSpec {
        BusSpec { name: name.into(), channels, first_input: Some(at), first_output: Some(at) }
    }

    fn route(e: &mut Engine, input: u32, output: u32) -> Response {
        e.handle(&Command::SetPoint { input, output, gain_db: 0.0, mute: false, invert: false })
    }

    /// Runs one block with `x` on every frame of input 0; returns output `o`'s first sample.
    fn block(e: &mut Engine, a: &mut AudioEngine, x: f32, o: usize) -> f32 {
        e.tick();
        a.inputs_mut().channel_mut(0).fill(x);
        a.process_block(0.0);
        a.outputs().channel(o)[0]
    }

    /// The journal replays buses before the ASIO master is placed. A master
    /// whose saved placement now overlaps a bus (its driver reports more
    /// channels than last time) must still start, elsewhere, not fail the
    /// engine on every restart.
    #[test]
    fn a_master_whose_saved_place_is_taken_by_a_bus_still_starts() {
        let (mut e, _a) = Engine::new(EngineConfig::new(48_000.0, 64));
        e.add_bus(&bus_at("Verb", 2, 8)).unwrap();
        let spec = MasterSlotSpec { first_input: Some(0), first_output: Some(0), ..master(10, 10) };
        let (_, ch) = e.add_master_slot(&spec).expect("the master starts");
        assert_eq!((ch.inputs, ch.outputs), (10, 10));
        let overlaps = |first: usize, n: usize| first < 10 && 8 < first + n;
        assert!(!overlaps(ch.first_input, ch.inputs) && !overlaps(ch.first_output, ch.outputs), "{ch:?}");
        // A placement that fits is still honoured.
        let (mut e, _a) = small();
        let spec = MasterSlotSpec { first_input: Some(2), first_output: Some(3), ..master(2, 2) };
        let (_, ch) = e.add_master_slot(&spec).unwrap();
        assert_eq!((ch.first_input, ch.first_output), (2, 3));
    }

    #[test]
    fn a_bus_return_reaches_an_output_in_the_same_block() {
        let (mut e, mut a) = small();
        let b = e.add_bus(&bus_at("Verb", 2, 8)).unwrap();
        assert_eq!(route(&mut e, 0, 8), Response::Ok, "input 0 to send 1");
        assert_eq!(route(&mut e, 8, 3), Response::Ok, "return 1 to output 3");
        // Settle the 10 ms fade-ins with silence, then a step must arrive at once.
        for _ in 0..20 {
            block(&mut e, &mut a, 0.0, 3);
        }
        assert_eq!(block(&mut e, &mut a, 1.0, 3), 1.0, "same block, no added latency");
        let s = e.slots().into_iter().find(|s| s.id == b).unwrap();
        assert!(s.is_bus());
        assert_eq!((s.first_input, s.inputs, s.first_output, s.outputs), (8, 2, 8, 2));
    }

    /// The whole tap path: the control side publishes a shared-memory stream,
    /// the audio thread copies the chosen channels into it, and removing it
    /// closes the stream once the audio side has let go.
    #[cfg(windows)]
    #[test]
    fn a_tap_carries_a_mix_to_its_client_and_closes_when_removed() {
        use std::sync::atomic::Ordering;

        let (mut e, mut a) = small();
        let info = e.create_tap(TapSource::Inputs, 0, 2).unwrap();
        assert_eq!((info.source, info.first, info.channels), (TapSource::Inputs, 0, 2));
        assert!(!info.attached, "nobody has connected yet");
        let client = confluence_shm::Client::connect(&info.name).unwrap().expect("the tap is published");
        assert_eq!(client.layout().to_client_channels, 2);
        client.header().client_active.store(1, Ordering::Release);
        // SAFETY: `client` outlives the ends, which are dropped first.
        let (mut reader, _writer) = unsafe { client.ends() };

        block(&mut e, &mut a, 0.5, 0);
        assert_eq!(reader.available(), a.block() as u64, "one engine block arrived");
        let mut got = Vec::new();
        assert!(reader.read_frames(a.block(), |ch, _f, s| got.push((ch, s))));
        assert!(got.iter().filter(|(ch, _)| *ch == 0).all(|(_, s)| (*s - 0.5).abs() < 1e-6), "left carries the mix");
        assert!(got.iter().filter(|(ch, _)| *ch == 1).all(|(_, s)| *s == 0.0), "right is silent");

        e.remove_tap(info.id).unwrap();
        assert!(e.taps().is_empty());
        block(&mut e, &mut a, 0.0, 0); // the audio side lets go of the stream
        e.tick(); // and the control side drains it
        assert!(confluence_shm::Client::connect(&info.name).unwrap().is_none(), "the stream is closed");
    }

    /// A client that stops reading makes its tap drop blocks (counted, never
    /// waited on); once it reads again the ring takes new blocks.
    #[cfg(windows)]
    #[test]
    fn a_slow_tap_client_drops_blocks_and_catches_up() {
        use std::sync::atomic::Ordering;

        let (mut e, mut a) = small();
        let frames = a.block() as u32;
        let info = e.create_tap_sized(TapSource::Inputs, 0, 1, TapCapacity::Frames(frames)).unwrap();
        assert_eq!(e.tap_stats()[0].capacity_frames, frames, "one block is the floor");
        let client = confluence_shm::Client::connect(&info.name).unwrap().expect("the tap is published");
        client.header().client_active.store(1, Ordering::Release);
        // SAFETY: `client` outlives the reader, which is dropped first.
        let (mut reader, _writer) = unsafe { client.ends() };

        // Six blocks with nobody reading: one fits, five are dropped.
        for _ in 0..6 {
            block(&mut e, &mut a, 0.25, 0);
        }
        assert_eq!(e.tap_stats()[0].dropped, 5);

        // Catch up: the ring kept the first block, and then takes new ones.
        assert_eq!(reader.available(), u64::from(frames));
        assert!(reader.read_frames(frames as usize, |_, _, _| {}));
        block(&mut e, &mut a, 0.5, 0);
        assert_eq!(reader.available(), u64::from(frames), "the ring took a new block");
        assert_eq!(e.tap_stats()[0].dropped, 5, "no drop while the client reads");
    }

    /// The ring's size is the creator's choice, clamped to sane bounds, and a
    /// bigger one drops less when the client falls behind.
    #[cfg(windows)]
    #[test]
    fn a_bigger_tap_ring_drops_less() {
        use std::sync::atomic::Ordering;

        let (mut e, mut a) = small();
        let frames = a.block() as u32;
        let small_tap = e.create_tap_sized(TapSource::Inputs, 0, 1, TapCapacity::Frames(frames)).unwrap();
        let big_tap = e.create_tap_sized(TapSource::Inputs, 0, 1, TapCapacity::Millis(100)).unwrap();
        // Clamped at both ends: zero is one block, u32::MAX ms is a couple of seconds.
        let floor = e.create_tap_sized(TapSource::Inputs, 0, 1, TapCapacity::Millis(0)).unwrap();
        let ceiling = e.create_tap_sized(TapSource::Inputs, 0, 1, TapCapacity::Millis(u32::MAX)).unwrap();
        let capacities = e.tap_stats();
        let capacity = |id| capacities.iter().find(|s| s.id == id).unwrap().capacity_frames;
        assert_eq!(capacity(small_tap.id), frames);
        assert_eq!(capacity(big_tap.id), 4800, "100 ms at 48 kHz, in whole blocks");
        assert_eq!(capacity(floor.id), frames);
        assert_eq!(capacity(ceiling.id), 96_000, "two seconds at 48 kHz");

        let mut clients = Vec::new();
        for info in [&small_tap, &big_tap] {
            let client = confluence_shm::Client::connect(&info.name).unwrap().expect("the tap is published");
            client.header().client_active.store(1, Ordering::Release);
            clients.push(client);
        }
        for _ in 0..6 {
            block(&mut e, &mut a, 0.25, 0);
        }
        let stats = e.tap_stats();
        let dropped = |id| stats.iter().find(|s| s.id == id).unwrap().dropped;
        assert_eq!(dropped(small_tap.id), 5);
        assert_eq!(dropped(big_tap.id), 0, "the bigger ring held every block");
    }

    #[test]
    fn chained_buses_run_in_dependency_order() {
        let (mut e, mut a) = small();
        // B is created first (lower id) but is fed by A.
        e.add_bus(&bus_at("B", 1, 4)).unwrap();
        e.add_bus(&bus_at("A", 1, 6)).unwrap();
        assert_eq!(route(&mut e, 0, 6), Response::Ok, "input to A send");
        assert_eq!(route(&mut e, 6, 4), Response::Ok, "A return to B send");
        assert_eq!(route(&mut e, 4, 2), Response::Ok, "B return to output 2");
        for _ in 0..20 {
            block(&mut e, &mut a, 0.0, 2);
        }
        assert_eq!(block(&mut e, &mut a, 1.0, 2), 1.0);
    }

    #[test]
    fn a_route_that_loops_a_bus_is_refused_and_changes_nothing() {
        let (mut e, _a) = small();
        e.add_bus(&bus_at("A", 1, 4)).unwrap();
        e.add_bus(&bus_at("B", 1, 6)).unwrap();
        let err = Response::Error("this route would feed an insert bus back into itself".into());
        assert_eq!(route(&mut e, 4, 4), err, "into itself");
        assert_eq!(route(&mut e, 4, 6), Response::Ok, "A to B");
        assert_eq!(route(&mut e, 6, 4), err, "B to A closes the loop");
        let Response::Points(p) = e.handle(&Command::ListPoints) else { panic!() };
        assert_eq!(p.len(), 1);
        // Changing the existing route's gain is not a new edge.
        let gain = Command::SetPoint { input: 4, output: 6, gain_db: -6.0, mute: false, invert: false };
        assert_eq!(e.handle(&gain), Response::Ok);
    }

    #[test]
    fn reversing_a_bus_chain_is_accepted_at_once() {
        let (mut e, _a) = small();
        e.add_bus(&bus_at("A", 1, 4)).unwrap();
        e.add_bus(&bus_at("B", 1, 6)).unwrap();
        assert_eq!(route(&mut e, 4, 6), Response::Ok);
        assert_eq!(e.handle(&Command::RemovePoint { input: 4, output: 6 }), Response::Ok);
        assert_eq!(route(&mut e, 6, 4), Response::Ok, "the fading route no longer counts");
    }

    #[test]
    fn removing_a_bus_drops_its_routes_and_silences_its_returns() {
        let (mut e, mut a) = small();
        let b = e.add_bus(&bus_at("Verb", 1, 8)).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        for _ in 0..20 {
            block(&mut e, &mut a, 1.0, 3);
        }
        assert_eq!(e.handle(&Command::RemoveSlot { id: b }), Response::Ok);
        let Response::Points(p) = e.handle(&Command::ListPoints) else { panic!() };
        assert!(p.is_empty());
        block(&mut e, &mut a, 1.0, 3);
        assert_eq!(a.inputs_mut().channel(8)[0], 0.0, "returns silent once the bus is gone");
        for _ in 0..40 {
            block(&mut e, &mut a, 1.0, 3);
        }
        assert_eq!(block(&mut e, &mut a, 1.0, 3), 0.0);
        assert!(!e.slots().iter().any(|s| s.id == b));
    }

    #[test]
    fn a_new_bus_does_not_inherit_routes_left_on_its_channels() {
        let (mut e, _a) = small();
        route(&mut e, 8, 8); // a leftover route on free channels
        route(&mut e, 0, 1); // unrelated
        e.add_bus(&bus_at("Verb", 1, 8)).unwrap();
        let Response::Points(p) = e.handle(&Command::ListPoints) else { panic!() };
        assert_eq!(p.iter().map(|p| (p.input, p.output)).collect::<Vec<_>>(), vec![(0, 1)]);
    }

    #[test]
    fn bus_sizes_and_counts_are_limited() {
        let (mut e, _a) = Engine::new(EngineConfig::new(48_000.0, 64));
        assert_eq!(e.add_bus(&bus("x", 0)), Err(EngineError::BusChannels));
        assert_eq!(e.add_bus(&bus("x", 65)), Err(EngineError::BusChannels));
        for _ in 0..MAX_BUSES {
            e.add_bus(&bus("x", 1)).unwrap();
        }
        assert_eq!(e.add_bus(&bus("x", 1)), Err(EngineError::TooManyBuses));
        assert_eq!(EngineError::BusChannels.to_string(), "an insert bus has 1 to 64 channels");
        assert_eq!(EngineError::TooManyBuses.to_string(), "too many insert buses");
    }

    #[test]
    fn add_bus_over_the_api_replies_with_its_slot() {
        let (mut e, _a) = small();
        let cmd = Command::AddBus { name: "Verb".into(), channels: 2, first_input: None, first_output: None };
        let Response::SlotsAdded(ids) = e.handle(&cmd) else { panic!() };
        assert_eq!(e.slots().iter().find(|s| s.id == ids[0]).map(|s| s.name.as_str()), Some("Verb"));
    }

    struct Panics;
    impl Processor for Panics {
        fn process(&mut self, _io: BusIo<'_>) -> Result<(), ProcessError> {
            panic!("test plugin crash");
        }
    }

    /// Counts its calls; fails the first `fail` of them; multiplies by `gain`.
    #[derive(Default)]
    struct Counter {
        calls: Arc<AtomicU64>,
        stopped: Arc<AtomicU64>,
        fail: u64,
        gain: f32,
    }

    impl Processor for Counter {
        fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
            let n = self.calls.fetch_add(1, Ordering::Relaxed);
            if n < self.fail {
                return Err(ProcessError);
            }
            io.passthrough();
            for c in 0..io.channels() {
                for x in io.ret(c) {
                    *x *= self.gain;
                }
            }
            Ok(())
        }

        fn stop(&mut self) {
            self.stopped.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_faulted_processor_is_not_called_again() {
        let (mut e, mut a) = small();
        let calls = Arc::new(AtomicU64::new(0));
        let p = Counter { calls: calls.clone(), fail: 1, gain: 1.0, ..Counter::default() };
        let b = e.add_bus_with(&bus_at("Bad", 1, 8), Some(Box::new(p))).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        for _ in 0..30 {
            assert_eq!(block(&mut e, &mut a, 1.0, 3), 0.0, "silent after the fault");
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1, "never called again");
        let Response::Health { slots, .. } = e.handle(&Command::Health) else { panic!() };
        assert_eq!(slots.iter().find(|h| h.id == b).unwrap().device_faults, 1);
    }

    #[test]
    fn a_new_processor_replaces_the_old_and_the_old_comes_back() {
        let (mut e, mut a) = small();
        let stopped = Arc::new(AtomicU64::new(0));
        let first = Counter { stopped: stopped.clone(), fail: 1, gain: 1.0, ..Counter::default() };
        let b = e.add_bus_with(&bus_at("Verb", 1, 8), Some(Box::new(first))).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        for _ in 0..30 {
            block(&mut e, &mut a, 1.0, 3); // faults on the first block
        }
        e.set_bus_processor(b, Some(Box::new(Counter { gain: 0.5, ..Counter::default() }))).unwrap();
        block(&mut e, &mut a, 1.0, 3);
        assert_eq!(block(&mut e, &mut a, 1.0, 3), 0.5, "the new processor runs: the fault was cleared");
        let back = e.take_returned_processors();
        assert_eq!(back.len(), 1);
        assert_eq!(stopped.load(Ordering::Relaxed), 1, "stopped on the audio side before coming back");
        e.set_bus_processor(b, None).unwrap();
        block(&mut e, &mut a, 1.0, 3);
        assert_eq!(block(&mut e, &mut a, 1.0, 3), 1.0, "no processor: a summing bus again");
        assert_eq!(e.take_returned_processors().len(), 1);
    }

    #[test]
    fn a_silent_bus_passes_nothing() {
        let (mut e, mut a) = small();
        let b = e.add_bus(&bus_at("Missing", 1, 8)).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        e.set_bus_silent(b, true).unwrap();
        for _ in 0..30 {
            assert_eq!(block(&mut e, &mut a, 1.0, 3), 0.0);
        }
        e.set_bus_silent(b, false).unwrap();
        for _ in 0..30 {
            block(&mut e, &mut a, 1.0, 3);
        }
        assert_eq!(block(&mut e, &mut a, 1.0, 3), 1.0);
    }

    /// A plugin as the engine sees it, without a plugin.
    struct FakePlugin {
        gain: f64,
        state: Arc<Mutex<Vec<u8>>>,
        latency: u32,
    }

    impl PluginControl for FakePlugin {
        fn info(&self) -> PluginInfo {
            PluginInfo {
                path: "f.clap".into(),
                id: "fake".into(),
                name: "Fake".into(),
                vendor: String::new(),
                version: String::new(),
            }
        }
        fn latency(&self) -> u32 {
            self.latency
        }
        fn params(&self) -> Vec<ParamState> {
            vec![ParamState {
                id: 1,
                name: "Gain".into(),
                module: String::new(),
                min: -60.0,
                max: 12.0,
                default: 0.0,
                value: self.gain,
                text: format!("{:.1} dB", self.gain),
                stepped: false,
                read_only: false,
            }]
        }
        fn set_param(&mut self, id: u32, value: f64) -> Result<(), String> {
            if id != 1 {
                return Err(format!("Fake has no parameter {id}"));
            }
            self.gain = value;
            Ok(())
        }
        fn poll(&mut self) -> bool {
            false
        }
        fn save_state(&mut self) -> Result<Vec<u8>, String> {
            Ok(self.gain.to_le_bytes().to_vec())
        }
        fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
            *self.state.lock().unwrap() = state.to_vec();
            Ok(())
        }
    }

    fn fake() -> Box<dyn PluginControl> {
        fake_latency(12)
    }

    fn fake_latency(frames: u32) -> Box<dyn PluginControl> {
        Box::new(FakePlugin { gain: 0.0, state: Arc::new(Mutex::new(Vec::new())), latency: frames })
    }

    fn halves() -> Box<dyn Processor> {
        Box::new(Counter { gain: 0.5, ..Counter::default() })
    }

    #[test]
    fn a_plugin_runs_on_its_bus_and_replacing_it_returns_the_old_processor() {
        let (mut e, mut a) = small();
        let b = e.add_bus(&bus_at("Verb", 1, 8)).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        e.set_plugin(b, Some((fake(), halves()))).unwrap();
        for _ in 0..30 {
            block(&mut e, &mut a, 1.0, 3);
        }
        assert_eq!(block(&mut e, &mut a, 1.0, 3), 0.5);
        let shown = e.bus_plugins();
        assert_eq!(shown.len(), 1);
        assert_eq!((shown[0].bus, shown[0].info.name.as_str(), shown[0].latency), (b, "Fake", 12));
        assert_eq!(shown[0].status, PluginStatus::Running);
        e.set_plugin(b, Some((fake(), halves()))).unwrap();
        block(&mut e, &mut a, 1.0, 3);
        e.tick();
        assert_eq!(e.take_returned_processors().len(), 1, "the replaced one comes back");
        e.set_plugin(b, None).unwrap();
        block(&mut e, &mut a, 1.0, 3);
        e.tick();
        assert_eq!(e.take_returned_processors().len(), 1);
        assert!(e.bus_plugins().is_empty());
    }

    #[test]
    fn a_builtin_loads_on_a_bus_with_its_params_latency_and_state() {
        let (mut e, mut a) = small();
        let b = e.add_bus(&bus_at("Prism", 2, 8)).unwrap();
        let load = |name: &str| Command::LoadBuiltin { bus: BusRef::Id(b), name: name.into() };
        assert_eq!(e.handle(&load("prism-shifter")), Response::Ok);
        let shown = e.bus_plugins();
        assert_eq!(shown.len(), 1);
        let p = &shown[0];
        assert_eq!((p.bus, p.info.name.as_str(), p.info.vendor.as_str()), (b, "Prism Shifter", "Confluence"));
        assert!(p.info.path.is_empty(), "a built-in has no file");
        assert_eq!(p.latency, 2048);
        assert_eq!(p.status, PluginStatus::Running);
        assert!(!p.has_editor, "the inspector draws its parameters");
        let ids: Vec<u32> = p.params.iter().map(|q| q.id).collect();
        assert_eq!(ids, (0..9).collect::<Vec<_>>());

        // Its latency joins plugin delay compensation like any plugin's: a
        // device input feeding the bus waits for it on the dry path.
        e.add_offline_slot(&OfflineSlotSpec {
            name: "in".into(),
            device: String::new(),
            role: ClockRole::Soft,
            first_input: 0,
            inputs: 1,
            first_output: 0,
            outputs: 0,
        })
        .unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        assert_eq!(e.delay_bank().max_frames(), 2048, "the graph carries the latency");
        e.tick();
        // The audio side takes the queued bus and plugin messages first; the
        // delay bank follows on the next tick.
        a.process_block(0.0);
        e.tick();
        assert_eq!(e.handle(&Command::Latency), Response::Latency { frames: 2048 });

        // A value set over the same command a plugin uses, and its state.
        assert_eq!(e.handle(&Command::SetParam { bus: BusRef::Id(b), param: 0, value: 12.0 }), Response::Ok);
        assert_eq!(e.bus_plugins()[0].params[0].value, 12.0);
        let (info, state) = e.plugin_snapshot(b).unwrap();
        assert_eq!(info.id, "confluence.prism-shifter");
        let state = state.unwrap();

        // Reloaded (replacing it) and restored from the state chunk.
        assert_eq!(e.handle(&load("prism-shifter")), Response::Ok);
        assert_eq!(e.handle(&Command::SetPluginState { bus: BusRef::Id(b), state }), Response::Ok);
        assert_eq!(e.bus_plugins()[0].params[0].value, 12.0, "the state round-trips");

        // Unloading leaves a plain summing bus.
        assert_eq!(e.handle(&Command::UnloadPlugin { bus: BusRef::Id(b) }), Response::Ok);
        assert!(e.bus_plugins().is_empty());
        e.tick();
        assert_eq!(e.handle(&Command::Latency), Response::Latency { frames: 0 });
    }

    #[test]
    fn an_unknown_builtin_is_refused_and_changes_nothing() {
        let (mut e, _a) = small();
        let b = e.add_bus(&bus_at("Prism", 2, 8)).unwrap();
        let r = e.handle(&Command::LoadBuiltin { bus: BusRef::Id(b), name: "no-such-effect".into() });
        assert!(matches!(r, Response::Error(ref why) if why.contains("no-such-effect")), "{r:?}");
        assert!(e.bus_plugins().is_empty());
    }

    #[test]
    fn a_builtins_journal_record_is_load_builtin_not_load_plugin() {
        let (mut e, _a) = small();
        let b = e.add_bus(&bus_at("Prism", 2, 8)).unwrap();
        e.handle(&Command::LoadBuiltin { bus: BusRef::Id(b), name: "prism-shifter".into() });
        let cmds = e.plugin_commands();
        assert!(
            matches!(cmds.first(), Some(Command::LoadBuiltin { bus: BusRef::At(8), name }) if name == "prism-shifter"),
            "{cmds:?}"
        );
        assert!(cmds.iter().any(|c| matches!(c, Command::SetPluginState { bus: BusRef::At(8), .. })), "{cmds:?}");
        assert!(!cmds.iter().any(|c| matches!(c, Command::LoadPlugin { .. })), "never replays as a file plugin");
    }

    #[test]
    fn a_plugins_latency_delays_the_dry_path_and_shorter_buses() {
        let (mut e, mut a) = small();
        e.add_soft_input(&spec("in", 2)).unwrap();
        let bus_a = e.add_bus(&bus_at("A", 1, 8)).unwrap();
        let bus_b = e.add_bus(&bus_at("B", 1, 10)).unwrap();
        e.set_plugin(bus_a, Some((fake(), halves()))).unwrap(); // says 12 frames
        e.set_plugin(bus_b, Some((fake(), halves()))).unwrap();
        // A's return feeds B's send: B's chain is 24.
        route(&mut e, 8, 10);
        let bank = e.delay_bank();
        assert_eq!(bank.max_frames(), 24, "the longest chain");
        assert_eq!(bank.frames_at(0), 24, "the dry input waits for it");
        assert_eq!(bank.frames_at(8), 12, "A's return waits for the rest");
        assert_eq!(bank.frames_at(10), 0, "B's return is the longest: no wait");
        // The tick hands it to the audio side, which applies it from the next block.
        e.tick();
        a.process_block(0.0);
        assert_eq!(a.delays.max_frames(), 24);
        assert_eq!(e.handle(&Command::Latency), Response::Latency { frames: 24 }, "a client can read it back");
    }

    /// A processor that really delays its bus by `frames`, like a plugin that
    /// reports the latency it actually has.
    struct Delaying {
        lines: Vec<std::collections::VecDeque<f32>>,
    }

    impl Delaying {
        fn new(channels: usize, frames: usize) -> Self {
            Self { lines: (0..channels).map(|_| std::collections::VecDeque::from(vec![0.0; frames])).collect() }
        }
    }

    impl Processor for Delaying {
        fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
            io.passthrough();
            for c in 0..io.channels() {
                let line = &mut self.lines[c];
                for x in io.ret(c) {
                    line.push_back(*x);
                    *x = line.pop_front().unwrap_or(0.0);
                }
            }
            Ok(())
        }
    }

    /// PDC heard, not just computed: a plugin that really delays its bus by N
    /// frames, with the same input also routed dry to the same output, must
    /// come out as one impulse at N (the two paths summed), not two peaks N apart.
    #[test]
    fn a_delaying_plugin_and_the_dry_path_line_up_at_the_output() {
        const N: usize = 5;
        let (mut e, mut a) = small();
        // An offline slot reserves input 0 so the dry path is a device input;
        // its channels are written directly, with no device side to overwrite them.
        e.add_offline_slot(&OfflineSlotSpec {
            name: "in".into(),
            device: String::new(),
            role: ClockRole::Soft,
            first_input: 0,
            inputs: 1,
            first_output: 0,
            outputs: 0,
        })
        .unwrap();
        let bus = e.add_bus(&bus_at("Delay", 1, 8)).unwrap();
        e.set_plugin(bus, Some((fake_latency(N as u32), Box::new(Delaying::new(1, N))))).unwrap();
        route(&mut e, 0, 0); // dry
        route(&mut e, 0, 8); // into the bus
        route(&mut e, 8, 0); // and back to the same output

        // The 10 ms route ramps must settle before an impulse means anything.
        for _ in 0..40 {
            block(&mut e, &mut a, 0.0, 0);
        }
        let mut out = Vec::new();
        for b in 0..4 {
            e.tick();
            a.inputs_mut().channel_mut(0).fill(0.0);
            if b == 0 {
                a.inputs_mut().channel_mut(0)[0] = 1.0;
            }
            a.process_block(0.0);
            out.extend_from_slice(a.outputs().channel(0));
        }
        let peaks: Vec<(usize, f32)> = out.iter().copied().enumerate().filter(|(_, x)| x.abs() > 1e-6).collect();
        assert_eq!(peaks.len(), 1, "one event, not two: {peaks:?}");
        assert_eq!(peaks[0].0, N, "at the plugin's latency");
        assert!((peaks[0].1 - 2.0).abs() < 1e-6, "both paths, summed: {}", peaks[0].1);
    }

    /// Taking the plugin off the bus removes the compensation with it: the
    /// bank empties and the dry path stops being delayed.
    #[test]
    fn unloading_the_plugin_clears_the_compensation() {
        const N: usize = 5;
        let (mut e, mut a) = small();
        e.add_offline_slot(&OfflineSlotSpec {
            name: "in".into(),
            device: String::new(),
            role: ClockRole::Soft,
            first_input: 0,
            inputs: 1,
            first_output: 0,
            outputs: 0,
        })
        .unwrap();
        let bus = e.add_bus(&bus_at("Delay", 1, 8)).unwrap();
        e.set_plugin(bus, Some((fake_latency(N as u32), Box::new(Delaying::new(1, N))))).unwrap();
        route(&mut e, 0, 0);
        route(&mut e, 0, 8);
        route(&mut e, 8, 0);
        e.tick();
        a.process_block(0.0);
        assert_eq!(e.delay_bank().frames_at(0), N, "the dry path waits for the plugin");
        assert_eq!(e.handle(&Command::Latency), Response::Latency { frames: N as u32 });
        assert_eq!(a.delays.frames_at(0), N);
        e.set_plugin(bus, None).unwrap();
        e.tick();
        a.process_block(0.0);
        assert_eq!(e.delay_bank().max_frames(), 0, "nothing left to line up");
        assert_eq!(e.handle(&Command::Latency), Response::Latency { frames: 0 });
        assert_eq!(a.delays.max_frames(), 0, "the dry path is no longer delayed");
    }

    #[test]
    fn parameters_and_state_go_to_the_plugin() {
        let (mut e, _a) = small();
        let b = e.add_bus(&bus_at("Verb", 1, 8)).unwrap();
        e.set_plugin(b, Some((fake(), halves()))).unwrap();
        let set = |param| Command::SetParam { bus: BusRef::Id(b), param, value: -6.0 };
        assert_eq!(e.handle(&set(1)), Response::Ok);
        assert_eq!(e.bus_plugins()[0].params[0].value, -6.0);
        assert_eq!(e.handle(&set(9)), Response::Error("Fake has no parameter 9".into()));
        let by_channel = Command::SetParam { bus: BusRef::At(8), param: 1, value: -3.0 };
        assert_eq!(e.handle(&by_channel), Response::Ok, "a bus can be named by its first send column");
        assert_eq!(e.plugin_snapshot(b).unwrap().1, Some((-3.0f64).to_le_bytes().to_vec()));
        let nowhere = Command::SetParam { bus: BusRef::At(2), param: 1, value: 0.0 };
        assert_eq!(e.handle(&nowhere), Response::Error("no insert bus at channel 2".into()));
        let (id, _) = e.add_soft_input(&spec("in", 2)).unwrap();
        let not_bus = Command::UnloadPlugin { bus: BusRef::Id(id) };
        assert_eq!(e.handle(&not_bus), Response::Error(format!("slot {id} is not an insert bus")));
        assert_eq!(e.handle(&Command::UnloadPlugin { bus: BusRef::Id(b) }), Response::Ok);
        assert!(e.bus_plugins().is_empty());
    }

    #[test]
    fn removing_a_bus_takes_its_plugin_with_it() {
        let (mut e, mut a) = small();
        let b = e.add_bus(&bus_at("Verb", 1, 8)).unwrap();
        e.set_plugin(b, Some((fake(), halves()))).unwrap();
        block(&mut e, &mut a, 0.0, 3);
        e.remove_slot(b).unwrap();
        block(&mut e, &mut a, 0.0, 3);
        e.tick();
        assert_eq!(e.take_returned_processors().len(), 1);
        assert!(e.bus_plugins().is_empty());
    }

    #[test]
    fn a_plugin_that_could_not_load_keeps_its_bus_silent_and_its_state() {
        let (mut e, mut a) = small();
        let b = e.add_bus(&bus_at("Verb", 1, 8)).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        let info = fake().info();
        e.set_failed_plugin(b, info.clone(), "f.clap was not found".into()).unwrap();
        let st = Command::SetPluginState { bus: BusRef::At(8), state: vec![7, 7] };
        assert_eq!(e.handle(&st), Response::Ok, "kept for when the plugin is back");
        for _ in 0..30 {
            assert_eq!(block(&mut e, &mut a, 1.0, 3), 0.0, "silent, not the dry signal");
        }
        let shown = e.bus_plugins();
        assert_eq!(shown[0].status, PluginStatus::Failed("f.clap was not found".into()));
        assert_eq!(e.plugin_snapshot(b), Some((info, Some(vec![7, 7]))));
        let set = Command::SetParam { bus: BusRef::Id(b), param: 1, value: -9.0 };
        assert_eq!(e.handle(&set), Response::Ok, "kept for when the plugin is back");
        let cmds = e.plugin_commands();
        assert!(cmds.contains(&set_param_at(8, 1, -9.0)), "{cmds:?}");
    }

    #[test]
    fn a_plugin_that_fails_while_processing_shows_as_faulted() {
        let (mut e, mut a) = small();
        let b = e.add_bus(&bus_at("Verb", 1, 8)).unwrap();
        let bad = Box::new(Counter { fail: 1, gain: 1.0, ..Counter::default() });
        e.set_plugin(b, Some((fake(), bad))).unwrap();
        block(&mut e, &mut a, 1.0, 3);
        assert_eq!(e.bus_plugins()[0].status, PluginStatus::Faulted);
        e.set_plugin(b, Some((fake(), halves()))).unwrap();
        block(&mut e, &mut a, 1.0, 3);
        assert_eq!(e.bus_plugins()[0].status, PluginStatus::Running, "loading again clears it");
    }

    fn set_param_at(at: u32, param: u32, value: f64) -> Command {
        Command::SetParam { bus: BusRef::At(at), param, value }
    }

    /// Saves a fixed state, whatever its values: like a plugin whose state was
    /// read before the audio side applied the latest values.
    struct StaleState(FakePlugin, Option<Vec<u8>>);

    impl PluginControl for StaleState {
        fn info(&self) -> PluginInfo {
            self.0.info()
        }
        fn latency(&self) -> u32 {
            0
        }
        fn params(&self) -> Vec<ParamState> {
            self.0.params()
        }
        fn set_param(&mut self, id: u32, value: f64) -> Result<(), String> {
            self.0.set_param(id, value)
        }
        fn poll(&mut self) -> bool {
            false
        }
        fn save_state(&mut self) -> Result<Vec<u8>, String> {
            self.1.clone().ok_or_else(|| "this plugin cannot save its state".to_string())
        }
        fn load_state(&mut self, _state: &[u8]) -> Result<(), String> {
            Ok(())
        }
    }

    fn stale(state: Option<Vec<u8>>) -> Box<dyn PluginControl> {
        Box::new(StaleState(FakePlugin { gain: 0.0, state: Arc::new(Mutex::new(Vec::new())), latency: 12 }, state))
    }

    #[test]
    fn a_plugins_values_are_saved_after_its_state() {
        let (mut e, _a) = small();
        let b = e.add_bus(&bus_at("Verb", 1, 8)).unwrap();
        e.set_plugin(b, Some((stale(Some(b"old".to_vec())), halves()))).unwrap();
        e.handle(&Command::SetParam { bus: BusRef::Id(b), param: 1, value: -6.0 });
        let cmds = e.plugin_commands();
        let load = Command::LoadPlugin { bus: BusRef::At(8), path: "f.clap".into(), plugin_id: "fake".into() };
        let state = Command::SetPluginState { bus: BusRef::At(8), state: b"old".to_vec() };
        assert_eq!(cmds, vec![load, state, set_param_at(8, 1, -6.0)], "values win over a stale state");
    }

    #[test]
    fn a_plugin_without_a_state_still_has_its_values_saved() {
        let (mut e, _a) = small();
        let b = e.add_bus(&bus_at("Verb", 1, 8)).unwrap();
        e.set_plugin(b, Some((stale(None), halves()))).unwrap();
        e.handle(&Command::SetParam { bus: BusRef::Id(b), param: 1, value: -3.0 });
        let cmds = e.plugin_commands();
        assert!(cmds.contains(&set_param_at(8, 1, -3.0)), "{cmds:?}");
        assert!(!cmds.iter().any(|c| matches!(c, Command::SetPluginState { .. })));
    }

    #[test]
    fn a_state_too_large_to_save_is_reported_and_its_values_are_kept() {
        let (mut e, _a) = small();
        let b = e.add_bus(&bus_at("Verb", 1, 8)).unwrap();
        let huge = vec![0u8; confluence_api::MAX_FRAME_BYTES as usize];
        e.set_plugin(b, Some((stale(Some(huge)), halves()))).unwrap();
        e.handle(&Command::SetParam { bus: BusRef::Id(b), param: 1, value: -1.0 });
        let cmds = e.plugin_commands();
        assert!(!cmds.iter().any(|c| matches!(c, Command::SetPluginState { .. })), "too large for the journal");
        assert!(cmds.contains(&set_param_at(8, 1, -1.0)));
        let notices = e.plugin_notices();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("Fake") && notices[0].contains("too large to save"), "{notices:?}");
        e.set_plugin(b, Some((stale(Some(vec![1])), halves()))).unwrap();
        e.plugin_commands();
        assert!(e.plugin_notices().is_empty(), "cleared once it fits");
    }

    /// A plugin with an editor: records the titles it was shown with, and
    /// reports `edited` values as if changed in its editor.
    struct WithEditor {
        inner: FakePlugin,
        open: bool,
        titles: Arc<Mutex<Vec<String>>>,
        edited: Vec<(u32, f64)>,
    }

    impl PluginControl for WithEditor {
        fn info(&self) -> PluginInfo {
            self.inner.info()
        }
        fn latency(&self) -> u32 {
            0
        }
        fn params(&self) -> Vec<ParamState> {
            self.inner.params()
        }
        fn set_param(&mut self, id: u32, value: f64) -> Result<(), String> {
            self.inner.set_param(id, value)
        }
        fn poll(&mut self) -> bool {
            false
        }
        fn save_state(&mut self) -> Result<Vec<u8>, String> {
            Ok(Vec::new())
        }
        fn load_state(&mut self, _state: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn has_editor(&self) -> bool {
            true
        }
        fn editor_open(&self) -> bool {
            self.open
        }
        fn show_editor(&mut self, title: &str) -> Result<(), String> {
            self.titles.lock().unwrap().push(title.to_string());
            self.open = true;
            Ok(())
        }
        fn hide_editor(&mut self) {
            self.open = false;
        }
        fn take_edited(&mut self) -> Vec<(u32, f64)> {
            std::mem::take(&mut self.edited)
        }
    }

    #[test]
    fn a_plugins_editor_opens_titled_after_plugin_and_bus() {
        let (mut e, _a) = small();
        let b = e.add_bus(&bus_at("Vocal FX", 1, 8)).unwrap();
        let titles = Arc::new(Mutex::new(Vec::new()));
        let plugin = WithEditor {
            inner: FakePlugin { gain: 0.0, state: Arc::new(Mutex::new(Vec::new())), latency: 12 },
            open: false,
            titles: titles.clone(),
            edited: vec![(1, -12.0)],
        };
        e.set_plugin(b, Some((Box::new(plugin), halves()))).unwrap();
        assert!(e.bus_plugins()[0].has_editor && !e.bus_plugins()[0].editor_open);
        assert_eq!(e.handle(&Command::ShowEditor { bus: BusRef::Id(b) }), Response::Ok);
        assert_eq!(*titles.lock().unwrap(), ["Fake — Vocal FX"]);
        assert!(e.bus_plugins()[0].editor_open);
        let now = std::time::Instant::now();
        assert_eq!(e.take_edited_values(now), vec![set_param_at(8, 1, -12.0)], "saved by send column");
        assert!(e.take_edited_values(now).is_empty());
        assert_eq!(e.handle(&Command::HideEditor { bus: BusRef::At(8) }), Response::Ok);
        assert!(!e.bus_plugins()[0].editor_open);
    }

    /// A plugin whose editor reports whatever the test pushes.
    struct Editing(FakePlugin, Arc<Mutex<Vec<(u32, f64)>>>);

    impl PluginControl for Editing {
        fn info(&self) -> PluginInfo {
            self.0.info()
        }
        fn latency(&self) -> u32 {
            0
        }
        fn params(&self) -> Vec<ParamState> {
            self.0.params()
        }
        fn set_param(&mut self, id: u32, value: f64) -> Result<(), String> {
            self.0.set_param(id, value)
        }
        fn poll(&mut self) -> bool {
            false
        }
        fn save_state(&mut self) -> Result<Vec<u8>, String> {
            Ok(Vec::new())
        }
        fn load_state(&mut self, _state: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn take_edited(&mut self) -> Vec<(u32, f64)> {
            std::mem::take(&mut *self.1.lock().unwrap())
        }
    }

    /// A plugin moving its own parameter all the time must not flood the
    /// journal: at most one record per parameter every couple of seconds,
    /// and the latest value always gets saved.
    #[test]
    fn values_changed_in_an_editor_are_saved_at_a_bounded_rate() {
        let (mut e, _a) = small();
        let b = e.add_bus(&bus_at("FX", 1, 8)).unwrap();
        let feed = Arc::new(Mutex::new(Vec::new()));
        let plugin =
            Editing(FakePlugin { gain: 0.0, state: Arc::new(Mutex::new(Vec::new())), latency: 12 }, feed.clone());
        e.set_plugin(b, Some((Box::new(plugin), halves()))).unwrap();
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        feed.lock().unwrap().push((1, -1.0));
        assert_eq!(e.take_edited_values(at(0)), vec![set_param_at(8, 1, -1.0)], "the first change at once");
        for (n, ms) in (1..=10).zip((100..).step_by(100)) {
            feed.lock().unwrap().push((1, -1.0 - n as f64));
            assert!(e.take_edited_values(at(ms)).is_empty(), "held back at {ms} ms");
        }
        assert!(e.take_edited_values(at(1900)).is_empty());
        assert_eq!(e.take_edited_values(at(2000)), vec![set_param_at(8, 1, -11.0)], "then the latest value");
        assert!(e.take_edited_values(at(5000)).is_empty(), "nothing new: nothing saved");
    }

    #[test]
    fn editors_need_a_loaded_plugin_with_one() {
        let (mut e, _a) = small();
        let b = e.add_bus(&bus_at("FX", 1, 8)).unwrap();
        let show = Command::ShowEditor { bus: BusRef::Id(b) };
        assert_eq!(e.handle(&show), Response::Error(format!("insert bus {b} has no plugin")));
        e.set_plugin(b, Some((fake(), halves()))).unwrap();
        assert!(!e.bus_plugins()[0].has_editor);
        assert_eq!(e.handle(&show), Response::Error("Fake has no editor".into()));
        e.set_failed_plugin(b, fake().info(), "gone".into()).unwrap();
        assert_eq!(e.handle(&show), Response::Error("Fake is not loaded".into()));
    }

    fn set(e: &mut Engine, input: u32, output: u32, gain_db: f32, mute: bool) {
        let r = e.handle(&Command::SetPoint { input, output, gain_db, mute, invert: false });
        assert_eq!(r, Response::Ok);
    }

    /// (gain dB, muted) of a route.
    fn level(e: &mut Engine, input: u32, output: u32) -> (f32, bool) {
        let Response::Points(p) = e.handle(&Command::ListPoints) else { panic!() };
        let p = p.iter().find(|p| (p.input, p.output) == (input, output)).expect("the route");
        (p.gain_db, p.mute)
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.5
    }

    /// Saves a scene that only sets routes that exist.
    fn save(e: &mut Engine, name: &str, morph_ms: u32) {
        save_full(e, name, morph_ms);
        e.set_scene_routes(name, false).unwrap();
    }

    /// Saves a scene as a person does: it restores its routes.
    fn save_full(e: &mut Engine, name: &str, morph_ms: u32) {
        assert_eq!(e.handle(&Command::SaveScene { name: name.into(), morph_ms }), Response::Ok);
    }

    #[test]
    fn a_scene_is_saved_and_recalled() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -6.0, false);
        save(&mut e, "A", 0);
        set(&mut e, 0, 1, -20.0, false);
        assert_eq!(e.handle(&Command::RecallScene { name: "A".into() }), Response::Ok);
        assert_eq!(level(&mut e, 0, 1), (-6.0, false));
        assert_eq!(e.current_scene(), Some("A"));
        let infos = e.scene_infos();
        assert_eq!(infos, vec![confluence_api::SceneInfo { name: "A".into(), morph_ms: 0, routes: 1, params: 0 }]);
        assert_eq!(e.handle(&Command::ListScenes), Response::Scenes(infos));
    }

    #[test]
    fn a_morph_glides_in_db() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -40.0, false);
        save(&mut e, "Quiet", 1000);
        set(&mut e, 0, 1, 0.0, false);
        let t0 = std::time::Instant::now();
        e.recall_scene_at("Quiet", t0, false).unwrap();
        assert!(e.morphing());
        e.advance_morph(t0 + Duration::from_millis(500));
        assert!(near(level(&mut e, 0, 1).0, -20.0), "{:?}", level(&mut e, 0, 1));
        e.advance_morph(t0 + Duration::from_millis(1000));
        assert_eq!(level(&mut e, 0, 1), (-40.0, false));
        assert!(!e.morphing());
    }

    fn gains(e: &Engine) -> Vec<(u32, u32, f32)> {
        e.settled_points().into_iter().map(|p| (p.input, p.output, p.gain_db)).collect()
    }

    #[test]
    fn a_scene_brings_its_routes_back_and_takes_the_others_away() {
        let (mut e, _a) = small();
        // Something to route: a bus on rows and columns 0 and 1.
        e.add_bus(&bus_at("FX", 2, 0)).unwrap();
        e.add_bus(&bus_at("FY", 2, 4)).unwrap();
        set(&mut e, 0, 4, -6.0, false);
        save_full(&mut e, "Verse", 1000);
        assert_eq!(e.scene_routes(), ["Verse"]);
        assert_eq!(e.handle(&Command::RemovePoint { input: 0, output: 4 }), Response::Ok);
        set(&mut e, 1, 5, 0.0, false);
        let t0 = std::time::Instant::now();
        e.recall_scene_at("Verse", t0, false).unwrap();
        assert_eq!(gains(&e), [(0, 4, -6.0)], "saved as it will end");
        e.advance_morph(t0 + Duration::from_millis(500));
        assert!(level(&mut e, 0, 4).0 < -40.0, "coming in from silence");
        assert!(near(level(&mut e, 1, 5).0, -50.0), "on its way out");
        e.advance_morph(t0 + Duration::from_millis(1000));
        let Response::Points(p) = e.handle(&Command::ListPoints) else { panic!() };
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!((p[0].input, p[0].output, p[0].gain_db), (0, 4, -6.0));
        assert_eq!(e.current_scene(), Some("Verse"));
        // Set back to how scenes were: only routes that exist change.
        assert_eq!(e.handle(&Command::SetSceneRoutes { name: "Verse".into(), restore: false }), Response::Ok);
        set(&mut e, 1, 5, 0.0, false);
        e.recall_scene_at("Verse", t0, true).unwrap();
        assert_eq!(gains(&e).len(), 2);
    }

    #[test]
    fn safe_channels_keep_their_routes_whatever_is_recalled() {
        let (mut e, _a) = small();
        e.add_bus(&bus_at("FX", 2, 0)).unwrap();
        let fy = e.add_bus(&bus_at("FY", 2, 4)).unwrap();
        set(&mut e, 0, 4, -6.0, false);
        set(&mut e, 0, 5, -6.0, false);
        save_full(&mut e, "A", 0);
        let safe = confluence_api::RecallSafe { inputs: vec![], outputs: vec![5, 5] };
        assert_eq!(e.handle(&Command::SetRecallSafe { safe }), Response::Ok);
        set(&mut e, 0, 4, -20.0, false);
        set(&mut e, 0, 5, -20.0, false);
        set(&mut e, 1, 5, -3.0, false);
        e.recall_scene_at("A", std::time::Instant::now(), false).unwrap();
        assert_eq!(gains(&e), [(0, 4, -6.0), (0, 5, -20.0), (1, 5, -3.0)]);
        // The channel goes: whatever takes its place is an ordinary one.
        e.remove_slot(fy).unwrap();
        assert!(e.recall_safe().is_empty());
        let far = confluence_api::RecallSafe { inputs: vec![1 << 20], outputs: vec![] };
        assert!(matches!(e.handle(&Command::SetRecallSafe { safe: far }), Response::Error(_)));
    }

    #[test]
    fn a_scene_turns_a_chain_of_buses_around() {
        let (mut e, _a) = small();
        e.add_bus(&bus_at("A", 1, 0)).unwrap();
        e.add_bus(&bus_at("B", 1, 1)).unwrap();
        set(&mut e, 0, 1, 0.0, false); // A into B
        save_full(&mut e, "AB", 1000);
        assert_eq!(e.handle(&Command::RemovePoint { input: 0, output: 1 }), Response::Ok);
        set(&mut e, 1, 0, 0.0, false); // B into A: the other way would loop
        e.recall_scene_at("AB", std::time::Instant::now(), false).unwrap();
        assert_eq!(gains(&e), [(0, 1, 0.0)]);
    }

    #[test]
    fn how_a_scene_recalls_survives_the_journal() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -6.0, false);
        save_full(&mut e, "New", 0);
        save(&mut e, "Old", 0);
        e.set_scene_routes("Old", false).unwrap();
        e.set_recall_safe(confluence_api::RecallSafe { inputs: vec![3], outputs: vec![] }).unwrap();
        let (mut back, _b) = small();
        for c in e.scene_commands() {
            assert_eq!(back.handle(&c), Response::Ok);
        }
        assert_eq!(back.scene_routes(), ["New"]);
        assert_eq!(back.recall_safe().inputs, [3]);
        assert_eq!(back.scene_commands(), e.scene_commands());
    }

    #[test]
    fn muting_and_unmuting_glide_through_silence() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, 0.0, false);
        save(&mut e, "On", 1000);
        set(&mut e, 0, 1, 0.0, true);
        save(&mut e, "Off", 1000);
        set(&mut e, 0, 1, 0.0, false);
        let t0 = std::time::Instant::now();
        e.recall_scene_at("Off", t0, false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(500));
        let (g, m) = level(&mut e, 0, 1);
        assert!(near(g, -50.0) && !m, "gliding down, not yet muted: {g} {m}");
        e.advance_morph(t0 + Duration::from_millis(1000));
        assert_eq!(level(&mut e, 0, 1), (0.0, true), "muted at the end, its gain kept");
        let t1 = t0 + Duration::from_millis(2000);
        e.recall_scene_at("On", t1, false).unwrap();
        let (g, m) = level(&mut e, 0, 1);
        assert!(g <= -99.0 && !m, "unmuted at silence first: {g} {m}");
        e.advance_morph(t1 + Duration::from_millis(500));
        assert!(near(level(&mut e, 0, 1).0, -50.0));
        e.advance_morph(t1 + Duration::from_millis(1000));
        assert_eq!(level(&mut e, 0, 1), (0.0, false));
    }

    #[test]
    fn recall_skips_routes_gone_and_leaves_others_alone() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -6.0, false);
        set(&mut e, 0, 2, -6.0, false);
        save(&mut e, "S", 0);
        set(&mut e, 0, 1, -30.0, false);
        e.handle(&Command::RemovePoint { input: 0, output: 2 });
        set(&mut e, 0, 3, -5.0, false);
        assert_eq!(e.handle(&Command::RecallScene { name: "S".into() }), Response::Ok);
        assert_eq!(level(&mut e, 0, 1), (-6.0, false));
        assert_eq!(level(&mut e, 0, 3), (-5.0, false), "not in the scene: untouched");
        let Response::Points(p) = e.handle(&Command::ListPoints) else { panic!() };
        assert!(!p.iter().any(|p| (p.input, p.output) == (0, 2)), "nothing is created");
    }

    #[test]
    fn a_route_changed_during_a_morph_stays_where_it_was_put() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -40.0, false);
        set(&mut e, 0, 2, -40.0, false);
        save(&mut e, "Q", 1000);
        set(&mut e, 0, 1, 0.0, false);
        set(&mut e, 0, 2, 0.0, false);
        let t0 = std::time::Instant::now();
        e.recall_scene_at("Q", t0, false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(300));
        set(&mut e, 0, 1, -10.0, false);
        assert_eq!(e.current_scene(), None, "the mix no longer matches the scene");
        e.advance_morph(t0 + Duration::from_millis(1000));
        assert_eq!(level(&mut e, 0, 1), (-10.0, false), "the user's value");
        assert_eq!(level(&mut e, 0, 2), (-40.0, false), "the others carry on");
    }

    #[test]
    fn a_new_recall_takes_over_from_where_the_mix_is() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -40.0, false);
        save(&mut e, "Q", 1000);
        set(&mut e, 0, 1, 0.0, false);
        save(&mut e, "L", 1000);
        let t0 = std::time::Instant::now();
        e.recall_scene_at("Q", t0, false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(500)); // at −20
        e.recall_scene_at("L", t0 + Duration::from_millis(500), false).unwrap();
        assert!(near(level(&mut e, 0, 1).0, -20.0), "no jump");
        e.advance_morph(t0 + Duration::from_millis(1000));
        assert!(near(level(&mut e, 0, 1).0, -10.0), "halfway from −20 to 0");
        assert_eq!(e.current_scene(), Some("L"));
    }

    #[test]
    fn plugin_parameters_glide_too() {
        let (mut e, _a) = small();
        let b = e.add_bus(&bus_at("FX", 1, 8)).unwrap();
        e.set_plugin(b, Some((fake(), halves()))).unwrap();
        e.handle(&Command::SetParam { bus: BusRef::Id(b), param: 1, value: -12.0 });
        save(&mut e, "P", 1000);
        assert_eq!(e.scene_infos()[0].params, 1);
        e.handle(&Command::SetParam { bus: BusRef::Id(b), param: 1, value: 0.0 });
        let t0 = std::time::Instant::now();
        e.recall_scene_at("P", t0, false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(500));
        assert!((e.bus_plugins()[0].params[0].value + 6.0).abs() < 0.1);
        e.advance_morph(t0 + Duration::from_millis(1000));
        assert_eq!(e.bus_plugins()[0].params[0].value, -12.0);
    }

    #[test]
    fn saving_mid_morph_saves_where_the_mix_is_going() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -40.0, false);
        let b = e.add_bus(&bus_at("FX", 1, 8)).unwrap();
        e.set_plugin(b, Some((fake(), halves()))).unwrap();
        e.handle(&Command::SetParam { bus: BusRef::Id(b), param: 1, value: -12.0 });
        save(&mut e, "Q", 1000);
        set(&mut e, 0, 1, 0.0, false);
        e.handle(&Command::SetParam { bus: BusRef::Id(b), param: 1, value: 0.0 });
        let t0 = std::time::Instant::now();
        e.recall_scene_at("Q", t0, false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(500));
        let settled = e.settled_points();
        assert_eq!(settled.iter().find(|p| (p.input, p.output) == (0, 1)).unwrap().gain_db, -40.0);
        assert!(e.plugin_commands().contains(&set_param_at(8, 1, -12.0)), "the parameter's target");
        let puts: Vec<Command> = e.scene_commands();
        assert!(matches!(&puts[..], [Command::PutScene { scene }] if scene.name == "Q"));
    }

    #[test]
    fn a_morph_never_brings_back_a_route_that_was_removed() {
        let (mut e, _a) = small();
        let (slot, _dev) = e.add_soft_input(&spec("in", 2)).unwrap(); // inputs 0..2
        set(&mut e, 0, 5, -40.0, false);
        save(&mut e, "Q", 1000);
        set(&mut e, 0, 5, 0.0, false);
        let t0 = std::time::Instant::now();
        e.recall_scene_at("Q", t0, false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(300));
        e.remove_slot(slot).unwrap(); // takes its routes with it
        e.advance_morph(t0 + Duration::from_millis(600));
        e.advance_morph(t0 + Duration::from_millis(1000));
        let Response::Points(p) = e.handle(&Command::ListPoints) else { panic!() };
        assert!(p.is_empty(), "the removed route stays removed: {p:?}");
    }

    /// A plugin whose `set_param` calls are counted, failing on demand.
    struct Counting {
        inner: FakePlugin,
        sets: Arc<Mutex<Vec<f64>>>,
        refuse: Arc<std::sync::atomic::AtomicBool>,
        feed: Arc<Mutex<Vec<(u32, f64)>>>,
    }

    impl PluginControl for Counting {
        fn info(&self) -> PluginInfo {
            self.inner.info()
        }
        fn latency(&self) -> u32 {
            0
        }
        fn params(&self) -> Vec<ParamState> {
            self.inner.params()
        }
        fn set_param(&mut self, id: u32, value: f64) -> Result<(), String> {
            if self.refuse.load(Ordering::Relaxed) {
                return Err("Fake is not taking changes this fast".into());
            }
            self.sets.lock().unwrap().push(value);
            self.inner.set_param(id, value)
        }
        fn poll(&mut self) -> bool {
            false
        }
        fn save_state(&mut self) -> Result<Vec<u8>, String> {
            Ok(Vec::new())
        }
        fn load_state(&mut self, _state: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn take_edited(&mut self) -> Vec<(u32, f64)> {
            let edits = std::mem::take(&mut *self.feed.lock().unwrap());
            for (id, v) in &edits {
                let _ = self.inner.set_param(*id, *v); // what the editor did to the plugin
            }
            edits
        }
    }

    struct PluginProbe {
        sets: Arc<Mutex<Vec<f64>>>,
        refuse: Arc<std::sync::atomic::AtomicBool>,
        feed: Arc<Mutex<Vec<(u32, f64)>>>,
    }

    fn counting() -> (Box<dyn PluginControl>, PluginProbe) {
        let sets = Arc::new(Mutex::new(Vec::new()));
        let refuse = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let feed = Arc::new(Mutex::new(Vec::new()));
        let c = Counting {
            inner: FakePlugin { gain: 0.0, state: Arc::new(Mutex::new(Vec::new())), latency: 12 },
            sets: sets.clone(),
            refuse: refuse.clone(),
            feed: feed.clone(),
        };
        (Box::new(c), PluginProbe { sets, refuse, feed })
    }

    /// A bus with a counting plugin, Gain saved at −12 in scene "P" (1 s).
    fn scene_on_plugin() -> (Engine, AudioEngine, u32, PluginProbe) {
        let (mut e, a) = small();
        let b = e.add_bus(&bus_at("FX", 1, 8)).unwrap();
        let (control, probe) = counting();
        e.set_plugin(b, Some((control, halves()))).unwrap();
        e.handle(&Command::SetParam { bus: BusRef::Id(b), param: 1, value: -12.0 });
        save(&mut e, "P", 1000);
        e.handle(&Command::SetParam { bus: BusRef::Id(b), param: 1, value: 0.0 });
        probe.sets.lock().unwrap().clear();
        (e, a, b, probe)
    }

    #[test]
    fn a_change_made_in_the_plugins_editor_wins_over_a_morph() {
        let (mut e, _a, _b, probe) = scene_on_plugin();
        let t0 = std::time::Instant::now();
        e.recall_scene_at("P", t0, false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(200));
        probe.feed.lock().unwrap().push((1, -3.0)); // the user turns the knob in the editor
        e.advance_morph(t0 + Duration::from_millis(400));
        e.advance_morph(t0 + Duration::from_millis(1000));
        assert_eq!(e.bus_plugins()[0].params[0].value, -3.0, "the editor's value stays");
        assert_eq!(e.current_scene(), None);
        assert!(e.take_edited_values(t0 + Duration::from_millis(1000)).contains(&set_param_at(8, 1, -3.0)));
    }

    #[test]
    fn a_held_editor_edit_is_not_saved_over_a_later_recall() {
        let (mut e, _a, _b, probe) = scene_on_plugin();
        let t0 = std::time::Instant::now();
        probe.feed.lock().unwrap().push((1, -1.0));
        assert_eq!(e.take_edited_values(t0), vec![set_param_at(8, 1, -1.0)]);
        probe.feed.lock().unwrap().push((1, -2.0));
        assert!(e.take_edited_values(t0 + Duration::from_millis(100)).is_empty(), "held");
        e.recall_scene_at("P", t0 + Duration::from_millis(200), true).unwrap();
        let later = e.take_edited_values(t0 + Duration::from_millis(3000));
        assert!(!later.contains(&set_param_at(8, 1, -2.0)), "the recall superseded it: {later:?}");
    }

    #[test]
    fn a_morph_sends_only_what_changes_and_finishes_what_it_could_not_send() {
        let (mut e, _a, _b, probe) = scene_on_plugin();
        let t0 = std::time::Instant::now();
        e.recall_scene_at("P", t0, false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(500));
        e.advance_morph(t0 + Duration::from_millis(500));
        let sent = probe.sets.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "the same value is not sent twice: {sent:?}");
        probe.refuse.store(true, Ordering::Relaxed);
        e.advance_morph(t0 + Duration::from_millis(1000));
        assert!(e.morphing(), "the final value did not go through: still morphing");
        probe.refuse.store(false, Ordering::Relaxed);
        e.advance_morph(t0 + Duration::from_millis(1010));
        assert!(!e.morphing());
        assert_eq!(e.bus_plugins()[0].params[0].value, -12.0);
        // A scene value equal to the current one is not glided at all.
        probe.sets.lock().unwrap().clear();
        e.recall_scene_at("P", t0 + Duration::from_millis(2000), false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(2500));
        assert!(probe.sets.lock().unwrap().is_empty());
    }

    #[test]
    fn a_new_plugin_on_the_bus_is_not_moved_by_the_old_morph() {
        let (mut e, _a, b, _probe) = scene_on_plugin();
        let t0 = std::time::Instant::now();
        e.recall_scene_at("P", t0, false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(300));
        e.set_plugin(b, Some((fake(), halves()))).unwrap();
        e.advance_morph(t0 + Duration::from_millis(1000));
        assert_eq!(e.bus_plugins()[0].params[0].value, 0.0, "the new plugin keeps its value");
    }

    #[test]
    fn a_second_recall_finishes_what_the_first_was_moving_and_it_does_not_cover() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, 0.0, false);
        save(&mut e, "B", 1000); // has only 0→1
        set(&mut e, 0, 2, 0.0, false);
        set(&mut e, 0, 1, -40.0, false);
        set(&mut e, 0, 2, 0.0, true);
        save(&mut e, "A", 1000); // 0→2 muted
        set(&mut e, 0, 1, 0.0, false);
        set(&mut e, 0, 2, 0.0, false);
        let t0 = std::time::Instant::now();
        e.recall_scene_at("A", t0, false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(500)); // 0→2 at −50, unmuted
        e.recall_scene_at("B", t0 + Duration::from_millis(500), false).unwrap();
        assert_eq!(level(&mut e, 0, 2), (0.0, true), "finished where A was taking it, not left at −50");
    }

    fn cc(device: &str, channel: u8, cc: u8, value: u8) -> crate::midi::MidiEvent {
        crate::midi::MidiEvent { device: device.into(), bytes: vec![0xB0 | (channel - 1), cc, value] }
    }

    fn binding(device: &str, channel: u8, cc: u8, input: u32, output: u32) -> confluence_api::MidiBinding {
        confluence_api::MidiBinding { device: device.into(), channel, cc, input, output }
    }

    fn script(e: &mut Engine, name: &str, source: &str) {
        let r = e.handle(&Command::SetScript { name: name.into(), source: source.into(), enabled: true });
        assert_eq!(r, Response::Ok);
    }

    fn note(device: &str, note: u8) -> crate::midi::MidiEvent {
        crate::midi::MidiEvent { device: device.into(), bytes: vec![0x90, note, 100] }
    }

    #[test]
    fn a_script_sets_routes_on_midi_and_its_edits_are_journaled() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -6.0, false);
        e.handle(&Command::SaveScene { name: "Live".into(), morph_ms: 0 });
        script(
            &mut e,
            "toggle",
            "function on_midi(m)
            if m.kind == 'note_on' and m.note == 36 then
                local r = confluence.route(0, 1)
                confluence.set_route(0, 1, r.gain, not r.mute)
                confluence.set_route(2, 3, -12)
            end
        end",
        );
        let journal = e.midi_event(&note("Pad", 36));
        assert_eq!(
            journal,
            vec![
                Command::SetPoint { input: 0, output: 1, gain_db: -6.0, mute: true, invert: false },
                Command::SetPoint { input: 2, output: 3, gain_db: -12.0, mute: false, invert: false },
            ]
        );
        assert_eq!(level(&mut e, 0, 1), (-6.0, true));
        assert_eq!(level(&mut e, 2, 3), (-12.0, false), "a new route");
        assert_eq!(e.current_scene(), None, "a user edit");
        assert!(e.midi_event(&note("Pad", 37)).is_empty(), "other notes: nothing");
    }

    #[test]
    fn a_script_cannot_loop_a_bus() {
        let (mut e, _a) = small();
        e.add_bus(&bus_at("A", 1, 4)).unwrap();
        script(
            &mut e,
            "loop",
            "function on_midi(m)
            local ok, err = pcall(confluence.set_route, 4, 4, 0)
            confluence.log(tostring(ok), err)
        end",
        );
        assert!(e.midi_event(&note("Pad", 1)).is_empty(), "nothing journaled");
        let Response::Points(p) = e.handle(&Command::ListPoints) else { panic!() };
        assert!(p.is_empty(), "nothing changed");
        let info = &e.script_infos()[0];
        assert_eq!(info.status, confluence_api::ScriptStatus::Running);
        assert!(info.log[0].contains("back into itself"), "{:?}", info.log);
    }

    #[test]
    fn learning_takes_the_message_before_scripts() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, 0.0, false);
        script(&mut e, "s", "function on_midi(m) confluence.set_route(5, 5, 0) end");
        e.learn_midi(0, 1).unwrap();
        let journal = e.midi_event(&cc("Pad", 1, 7, 64));
        assert!(matches!(journal[..], [Command::SetMidiBinding { .. }]), "{journal:?}");
        assert!(e.matrix.point(5, 5).is_none(), "the script did not see it");
        assert_eq!(e.midi_event(&cc("Pad", 1, 9, 1)).len(), 1, "afterwards scripts run");
    }

    #[test]
    fn scripts_are_managed_and_saved() {
        let (mut e, _a) = small();
        let bad = Command::SetScript { name: " ".into(), source: String::new(), enabled: true };
        assert_eq!(e.handle(&bad), Response::Error("a script needs a name".into()));
        assert_eq!(e.handle(&Command::DeleteScript { name: "x".into() }), Response::Error("no script named x".into()));
        script(&mut e, "b", "-- b");
        let off = Command::SetScript { name: "a".into(), source: "-- a".into(), enabled: false };
        assert_eq!(e.handle(&off), Response::Ok);
        assert_eq!(
            e.script_commands(),
            vec![off.clone(), Command::SetScript { name: "b".into(), source: "-- b".into(), enabled: true }]
        );
        assert_eq!(e.handle(&Command::DeleteScript { name: "b".into() }), Response::Ok);
        assert_eq!(e.script_commands(), vec![off]);
    }

    #[test]
    fn scriptlets_are_managed_and_saved() {
        let (mut e, _a) = small();
        assert_eq!(e.scriptlet_commands(), vec![], "an empty chain saves nothing");
        let chain = Command::SetScriptletChain { chain: vec!["first.luau".into(), "second.luau".into()] };
        assert_eq!(e.handle(&chain), Response::Ok);
        assert_eq!(e.scriptlet_commands(), vec![chain]);
        assert_eq!(
            e.handle(&Command::SetScriptletChain { chain: vec!["a".into(), "a".into()] }),
            Response::Error("a is in the chain twice".into())
        );
        assert_eq!(e.scriptlet_chain().len(), 2, "a refused chain changes nothing");
        assert_eq!(e.handle(&Command::ReloadScriptlets), Response::Ok, "nothing to reload is fine");
        e.handle(&Command::SetScriptletChain { chain: Vec::new() });
        assert_eq!(e.scriptlet_commands(), vec![]);
    }

    /// Writes `file` into a fresh library and chains it.
    fn scriptlet_chain(e: &mut Engine, files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (file, source) in files {
            std::fs::write(dir.path().join(file), source).unwrap();
        }
        e.open_scriptlets(dir.path()).unwrap();
        let chain = files.iter().map(|(f, _)| f.to_string()).collect();
        assert_eq!(e.handle(&Command::SetScriptletChain { chain }), Response::Ok);
        dir
    }

    #[test]
    fn a_scriptlet_chain_processes_midi_before_scripts() {
        let (mut e, _a) = small();
        scriptlet_chain(
            &mut e,
            &[(
                "up.luau",
                "return { process = function(ev)
                    if ev.kind == 'note_on' then ev.number = ev.number + 12 end
                    return { ev }
                end }",
            )],
        );
        script(
            &mut e,
            "catch",
            "function on_midi(m) if m.kind == 'note_on' and m.note == 60 then confluence.set_route(0, 1, -12) end end",
        );
        let journal = e.midi_event(&note("Pad", 48));
        assert_eq!(
            journal,
            vec![Command::SetPoint { input: 0, output: 1, gain_db: -12.0, mute: false, invert: false }]
        );
        assert!(e.midi_event(&note("Pad", 47)).is_empty(), "48 is the one raised to 60");
    }

    #[test]
    fn a_scriptlet_can_filter_what_bindings_see() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -6.0, false);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        let _dir = scriptlet_chain(
            &mut e,
            &[("drop.luau", "return { process = function(ev) if ev.kind == 'cc' and ev.number == 7 then return {} end return { ev } end }")],
        );
        assert!(e.midi_event(&cc("Pad", 1, 7, 127)).is_empty(), "filtered: no binding ran");
        assert_eq!(level(&mut e, 0, 1).0, -6.0);
        e.handle(&Command::SetScriptletChain { chain: Vec::new() });
        assert_eq!(e.midi_event(&cc("Pad", 1, 7, 127)).len(), 1, "without the chain the binding runs");
    }

    #[test]
    fn a_failing_scriptlet_is_reported_and_midi_carries_on() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -6.0, false);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        let _dir = scriptlet_chain(&mut e, &[("boom.luau", "return { process = function(ev) error('boom') end }")]);
        assert!(e.midi_event(&cc("Pad", 1, 7, 127)).is_empty(), "the failing one passes nothing");
        let info = &e.scriptlet_infos()[0];
        assert!(
            matches!(&info.status, confluence_api::ScriptletStatus::Stopped(why) if why.contains("boom")),
            "{:?}",
            info.status
        );
        // MIDI is not dead: the stopped scriptlet is bypassed, so the same
        // control reaches the binding on the next event.
        assert_eq!(e.midi_event(&cc("Pad", 1, 7, 127)).len(), 1);
        e.handle(&Command::SetScriptletChain { chain: Vec::new() });
        assert_eq!(e.midi_event(&cc("Pad", 1, 7, 127)).len(), 1);
    }

    #[test]
    fn learning_happens_after_the_scriptlet_chain() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -6.0, false);
        assert_eq!(e.handle(&Command::LearnMidi { input: 0, output: 1 }), Response::Ok);
        let _dir = scriptlet_chain(
            &mut e,
            &[(
                "drop.luau",
                "return { process = function(ev) if ev.kind == 'cc' and ev.number == 7 then return {} end return { ev } end }",
            )],
        );
        assert!(e.midi_event(&cc("Pad", 1, 7, 90)).is_empty(), "eaten by the chain: nothing to learn");
        assert_eq!(e.midi_learning(), Some((0, 1)), "still waiting");
        assert!(e.midi_bindings().is_empty());
        e.handle(&Command::SetScriptletChain { chain: Vec::new() });
        let recorded = e.midi_event(&cc("Pad", 1, 7, 90));
        assert_eq!(recorded, vec![Command::SetMidiBinding { binding: binding("Pad", 1, 7, 0, 1) }]);
        assert_eq!(e.midi_learning(), None);
    }

    #[test]
    fn midi_learn_binds_the_next_control_moved() {
        let (mut e, _a) = small();
        assert_eq!(
            e.handle(&Command::LearnMidi { input: 0, output: 1 }),
            Response::Error("no route from input 0 to output 1".into())
        );
        set(&mut e, 0, 1, -6.0, false);
        assert_eq!(e.handle(&Command::LearnMidi { input: 0, output: 1 }), Response::Ok);
        assert_eq!(e.midi_learning(), Some((0, 1)));
        assert!(
            e.midi_event(&crate::midi::MidiEvent { device: "Pad".into(), bytes: vec![0x90, 60, 100] }).is_empty(),
            "a note does not bind"
        );
        let recorded = e.midi_event(&cc("Pad", 2, 7, 90));
        assert_eq!(recorded, vec![Command::SetMidiBinding { binding: binding("Pad", 2, 7, 0, 1) }]);
        assert_eq!(e.midi_learning(), None);
        assert_eq!(e.midi_bindings(), [binding("Pad", 2, 7, 0, 1)]);
        assert_eq!(level(&mut e, 0, 1), (-6.0, false), "binding does not move the gain");
    }

    #[test]
    fn a_bound_control_sets_the_gain_through_the_fader_taper() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -6.0, false);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        let recorded = e.midi_event(&cc("Pad", 1, 7, 127));
        assert_eq!(level(&mut e, 0, 1), (12.0, false));
        assert_eq!(
            recorded,
            vec![Command::SetPoint { input: 0, output: 1, gain_db: 12.0, mute: false, invert: false }]
        );
        e.midi_event(&cc("Pad", 1, 7, 0));
        assert_eq!(level(&mut e, 0, 1).0, -100.0, "the bottom is silence");
        set(&mut e, 0, 1, -6.0, true);
        e.midi_event(&cc("Pad", 1, 7, 64));
        assert!(level(&mut e, 0, 1).1, "mute is kept");
        assert!(e.midi_event(&cc("Pad", 2, 7, 64)).is_empty(), "another channel");
        assert!(e.midi_event(&cc("Keys", 1, 7, 64)).is_empty(), "another device");
        assert!(e.midi_event(&cc("Pad", 1, 8, 64)).is_empty(), "another control");
        for v in [10, 40, 90, 100] {
            e.midi_event(&cc("Pad", 1, 7, v));
        }
        assert_eq!(level(&mut e, 0, 1).0, confluence_api::taper::cc_to_db(100), "the last value wins");
    }

    #[test]
    fn a_soundboard_pad_takes_its_midi_control_from_the_routes() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -6.0, false);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        let pad = SoundPad::new("Horn", "Z:/nowhere/horn.wav");
        assert_eq!(e.handle(&Command::PutSoundPad { pad: Box::new(pad) }), Response::Ok);
        let id = e.soundboard_pads()[0].id;
        assert_eq!(e.handle(&Command::LearnSoundMidi { id }), Response::Ok);
        let recorded = e.midi_event(&cc("Pad", 1, 7, 100));
        assert!(recorded.iter().any(|c| matches!(c, Command::PutSoundPad { .. })), "{recorded:?}");
        assert_eq!(level(&mut e, 0, 1).0, -6.0, "the learned control did not move the route");
        // Triggering it stays the pad's: the route is not moved either.
        e.midi_event(&cc("Pad", 1, 7, 127));
        assert_eq!(level(&mut e, 0, 1).0, -6.0);
    }

    fn widget_control(device: &str, channel: u8, cc: u8) -> confluence_api::MidiControl {
        confluence_api::MidiControl { device: device.into(), channel, cc }
    }

    #[test]
    fn a_curve_shapes_a_control_and_a_gang_moves_its_members() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, 0.0, false);
        set(&mut e, 0, 2, 0.0, false);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        e.set_midi_binding(binding("Keys", 1, 7, 0, 2));
        let pad = widget_control("Pad", 1, 7);
        let keys = widget_control("Keys", 1, 7);
        assert_eq!(
            e.handle(&Command::SetMidiCurve {
                device: "Pad".into(),
                channel: 1,
                cc: 7,
                curve: confluence_api::ScaleCurve::Exponential,
            }),
            Response::Ok
        );
        let group = confluence_api::WidgetGroup {
            name: "G".into(),
            kind: confluence_api::WidgetKind::Gang,
            members: vec![
                confluence_api::WidgetMember::direct(pad),
                confluence_api::WidgetMember { control: keys, offset: 0.25, scale: 0.5 },
            ],
        };
        assert_eq!(e.handle(&Command::SetWidgetGroup { group }), Response::Ok);
        e.midi_event(&cc("Pad", 1, 7, 64));
        let x = 64.0_f32 / 127.0;
        let shaped = x * x;
        let want = (confluence_api::taper::fader_db(shaped) * 10.0).round() / 10.0;
        assert_eq!(level(&mut e, 0, 1).0, want, "the exponential curve");
        let followed = shaped * 0.5 + 0.25;
        let want_keys = (confluence_api::taper::fader_db(followed) * 10.0).round() / 10.0;
        assert_eq!(level(&mut e, 0, 2).0, want_keys, "the gang member with its offset and scale");
        // Another member moved drives the first one too: Pad follows with its
        // own offset and scale (here direct, so the full value).
        e.midi_event(&cc("Keys", 1, 7, 127));
        let want_pad = (confluence_api::taper::fader_db(1.0) * 10.0).round() / 10.0;
        assert_eq!(level(&mut e, 0, 1).0, want_pad);
    }

    #[test]
    fn a_radio_group_leaves_exactly_one_on() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, 0.0, false);
        set(&mut e, 0, 2, 0.0, false);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        e.set_midi_binding(binding("Keys", 1, 7, 0, 2));
        let group = confluence_api::WidgetGroup {
            name: "R".into(),
            kind: confluence_api::WidgetKind::Radio,
            members: vec![
                confluence_api::WidgetMember::direct(widget_control("Pad", 1, 7)),
                confluence_api::WidgetMember::direct(widget_control("Keys", 1, 7)),
            ],
        };
        assert_eq!(e.handle(&Command::SetWidgetGroup { group }), Response::Ok);
        e.midi_event(&cc("Pad", 1, 7, 127));
        assert_eq!(level(&mut e, 0, 1).0, 12.0);
        assert_eq!(level(&mut e, 0, 2).0, -100.0, "the other went off");
        e.midi_event(&cc("Keys", 1, 7, 127));
        assert_eq!(level(&mut e, 0, 1).0, -100.0);
        assert_eq!(level(&mut e, 0, 2).0, 12.0);
        e.midi_event(&cc("Keys", 1, 7, 0));
        assert_eq!(level(&mut e, 0, 2).0, -100.0, "turning it down changes nothing else");
    }

    fn radio_group(name: &str) -> confluence_api::WidgetGroup {
        confluence_api::WidgetGroup {
            name: name.into(),
            kind: confluence_api::WidgetKind::Radio,
            members: vec![
                confluence_api::WidgetMember::direct(widget_control("Pad", 1, 7)),
                confluence_api::WidgetMember::direct(widget_control("Keys", 1, 7)),
            ],
        }
    }

    #[test]
    fn a_radio_set_settles_when_made_and_after_a_scene_recall() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, 3.0, false);
        set(&mut e, 0, 2, 0.0, false);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        e.set_midi_binding(binding("Keys", 1, 7, 0, 2));
        // Both were on: making the set leaves only the higher one on.
        assert_eq!(e.handle(&Command::SetWidgetGroup { group: radio_group("R") }), Response::Ok);
        assert_eq!(level(&mut e, 0, 1), (3.0, false), "the higher stays");
        assert_eq!(level(&mut e, 0, 2).0, -100.0, "the other went off");

        // A scene that turns both on settles again when recalled.
        set(&mut e, 0, 1, 6.0, false);
        set(&mut e, 0, 2, 0.0, false);
        e.save_scene("both", 0).unwrap();
        set(&mut e, 0, 1, -20.0, false);
        set(&mut e, 0, 2, -20.0, false);
        e.recall_scene_at("both", std::time::Instant::now(), false).unwrap();
        assert_eq!(level(&mut e, 0, 1).0, 6.0, "the higher of the two");
        assert_eq!(level(&mut e, 0, 2).0, -100.0);
    }

    #[test]
    fn a_restored_radio_settles_after_the_points_replay() {
        let (mut e, _a) = small();
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        e.set_midi_binding(binding("Keys", 1, 7, 0, 2));
        // The compacted journal writes groups before the points they govern.
        assert_eq!(e.handle(&Command::SetWidgetGroup { group: radio_group("R") }), Response::Ok);
        for (input, output, gain_db) in [(0, 1, 6.0), (0, 2, 0.0)] {
            e.handle(&Command::SetPoint { input, output, gain_db, mute: false, invert: false });
        }
        assert_eq!(e.settle_radios().len(), 1, "the replay's end settle");
        assert_eq!(level(&mut e, 0, 1).0, 6.0);
        assert_eq!(level(&mut e, 0, 2).0, -100.0);
        assert!(e.settle_radios().is_empty(), "settled once");
    }

    #[test]
    fn widget_groups_are_validated() {
        let (mut e, _a) = small();
        let member = |cc| confluence_api::WidgetMember::direct(widget_control("A", 1, cc));
        let group = |kind, members| confluence_api::WidgetGroup { name: "G".into(), kind, members };
        let set = |e: &mut Engine, group| e.handle(&Command::SetWidgetGroup { group });
        assert_eq!(
            set(&mut e, group(confluence_api::WidgetKind::Gang, vec![])),
            Response::Error("a widget group needs at least one member".into())
        );
        assert_eq!(
            set(&mut e, group(confluence_api::WidgetKind::Radio, vec![member(1)])),
            Response::Error("a radio group needs at least two members: it keeps exactly one on".into())
        );
        assert_eq!(
            set(&mut e, group(confluence_api::WidgetKind::Gang, vec![member(1), member(1)])),
            Response::Error("a widget group has a control only once: CC 1 on channel 1 of A".into())
        );
        let mut bad = group(confluence_api::WidgetKind::Gang, vec![member(1)]);
        bad.members[0].offset = f32::NAN;
        assert_eq!(
            set(&mut e, bad),
            Response::Error("a widget member's offset and scale must be finite numbers".into())
        );
        let mut named = group(confluence_api::WidgetKind::Gang, vec![member(1)]);
        named.name = "  ".into();
        assert_eq!(set(&mut e, named), Response::Error("a widget group needs a name".into()));
        assert_eq!(
            set(&mut e, group(confluence_api::WidgetKind::Gang, vec![member(1)])),
            Response::Ok,
            "a one-member gang is a set of one"
        );
    }

    #[test]
    fn feedback_reaches_group_fellows_through_their_curves() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, 0.0, false);
        set(&mut e, 0, 2, 0.0, false);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        e.set_midi_binding(binding("Keys", 1, 7, 0, 2));
        assert_eq!(e.midi_feedback().len(), 2, "both brought in line");
        let group = confluence_api::WidgetGroup {
            name: "G".into(),
            kind: confluence_api::WidgetKind::Gang,
            members: vec![
                confluence_api::WidgetMember::direct(widget_control("Pad", 1, 7)),
                confluence_api::WidgetMember::direct(widget_control("Keys", 1, 7)),
            ],
        };
        assert_eq!(e.handle(&Command::SetWidgetGroup { group }), Response::Ok);
        assert_eq!(
            e.handle(&Command::SetMidiCurve {
                device: "Keys".into(),
                channel: 1,
                cc: 7,
                curve: confluence_api::ScaleCurve::Exponential,
            }),
            Response::Ok
        );
        e.midi_event(&cc("Pad", 1, 7, 64));
        let fb = e.midi_feedback();
        assert!(fb.iter().all(|(d, _)| d != "Pad"), "the moved control is not echoed: {fb:?}");
        let (_, keys) = fb.iter().find(|(d, _)| d == "Keys").expect("the fellow gets its LED update");
        let followed = 64.0_f32 / 127.0;
        let shown = f32::from(confluence_api::taper::db_to_cc(
            (confluence_api::taper::fader_db(followed) * 10.0).round() / 10.0,
            false,
        )) / 127.0;
        let want = (confluence_api::ScaleCurve::Exponential.invert(shown) * 127.0).round() as u8;
        assert_eq!(keys[2], want, "the fellow's curve is inverted for feedback");
    }

    #[test]
    fn widget_curves_and_groups_are_saved_and_replay() {
        let (mut e, _a) = small();
        let group = confluence_api::WidgetGroup {
            name: "G".into(),
            kind: confluence_api::WidgetKind::Gang,
            members: vec![confluence_api::WidgetMember::direct(widget_control("Pad", 1, 7))],
        };
        let curve = Command::SetMidiCurve {
            device: "Pad".into(),
            channel: 1,
            cc: 7,
            curve: confluence_api::ScaleCurve::SCurve,
        };
        assert_eq!(e.handle(&curve), Response::Ok);
        assert_eq!(e.handle(&Command::SetWidgetGroup { group: group.clone() }), Response::Ok);
        let saved = e.widget_commands();
        assert_eq!(saved, vec![curve, Command::SetWidgetGroup { group: group.clone() }]);
        let (mut back, _b) = small();
        for c in &saved {
            assert_eq!(back.handle(c), Response::Ok);
        }
        assert_eq!(back.midi_curves(), e.midi_curves());
        assert_eq!(back.widget_groups().to_vec(), vec![group]);
        let rm = Command::RemoveWidgetGroup { name: "G".into() };
        assert_eq!(back.handle(&rm), Response::Ok);
        assert_eq!(back.handle(&rm), Response::Error("no widget group named G".into()));
        let rm = Command::RemoveMidiCurve { device: "Pad".into(), channel: 1, cc: 7 };
        assert_eq!(back.handle(&rm), Response::Ok);
        assert_eq!(back.handle(&rm), Response::Error("no curve for CC 7 on channel 1 of Pad".into()));
    }

    #[test]
    fn feedback_follows_other_changes_but_does_not_echo_the_control() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, 0.0, false);
        e.set_midi_binding(binding("Pad", 3, 7, 0, 1));
        let first = e.midi_feedback();
        let v0 = confluence_api::taper::db_to_cc(0.0, false);
        assert_eq!(first, vec![("Pad".to_string(), [0xB2, 7, v0])], "the control is brought in line at once");
        assert!(e.midi_feedback().is_empty(), "nothing new");
        e.midi_event(&cc("Pad", 3, 7, 50));
        assert!(e.midi_feedback().is_empty(), "the control's own value is not sent back");
        set(&mut e, 0, 1, -20.0, false);
        let v = confluence_api::taper::db_to_cc(-20.0, false);
        assert_eq!(e.midi_feedback(), vec![("Pad".to_string(), [0xB2, 7, v])]);
        set(&mut e, 0, 1, -20.0, true);
        assert_eq!(e.midi_feedback(), vec![("Pad".to_string(), [0xB2, 7, 0])], "muted shows as the bottom");
    }

    #[test]
    fn bindings_are_replaced_removed_and_wait_for_their_route() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, 0.0, false);
        set(&mut e, 0, 2, 0.0, false);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        e.set_midi_binding(binding("Pad", 1, 7, 0, 2));
        assert_eq!(e.midi_bindings(), [binding("Pad", 1, 7, 0, 2)], "one binding per control");
        e.handle(&Command::RemovePoint { input: 0, output: 2 });
        assert!(e.midi_event(&cc("Pad", 1, 7, 100)).is_empty(), "its route is gone: nothing happens");
        assert!(e.midi_feedback().is_empty());
        set(&mut e, 0, 2, 0.0, false);
        e.midi_event(&cc("Pad", 1, 7, 127));
        assert_eq!(level(&mut e, 0, 2).0, 12.0, "back with its route");
        let rm = Command::RemoveMidiBinding { device: "Pad".into(), channel: 1, cc: 7 };
        assert_eq!(e.handle(&rm), Response::Ok);
        assert!(e.midi_bindings().is_empty());
        assert_eq!(e.handle(&rm), Response::Error("no MIDI binding for CC 7 on channel 1 of Pad".into()));
        let bad = Command::InjectMidi { device: "Pad".into(), bytes: vec![] };
        assert_eq!(e.handle(&bad), Response::Error("MIDI messages are 1 to 3 bytes".into()));
    }

    #[test]
    fn a_fader_on_a_muted_route_is_not_pulled_down() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, 0.0, true);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        let _ = e.midi_feedback(); // brought in line: 0 (muted)
        e.midi_event(&cc("Pad", 1, 7, 64));
        assert!(e.midi_feedback().is_empty(), "the motor must not fight the hand");
        set(&mut e, 0, 1, confluence_api::taper::cc_to_db(64), false);
        assert_eq!(e.midi_feedback(), vec![("Pad".to_string(), [0xB0, 7, 64])], "unmuted: the real position");
    }

    #[test]
    fn feedback_waits_for_an_absent_device_and_resyncs_when_it_returns() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, 0.0, false);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        e.set_midi_inputs(vec!["Keys".into()]); // Pad is unplugged
        assert!(e.midi_feedback().is_empty(), "nowhere to send");
        set(&mut e, 0, 1, -20.0, false);
        assert!(e.midi_feedback().is_empty());
        e.set_midi_inputs(vec!["Keys".into(), "Pad".into()]); // back
        let v = confluence_api::taper::db_to_cc(-20.0, false);
        assert_eq!(e.midi_feedback(), vec![("Pad".to_string(), [0xB0, 7, v])], "brought in line on return");
        // A replug that keeps the name (reopened by the hub) resyncs too.
        assert!(e.midi_feedback().is_empty());
        e.midi_reopened(&["Pad".to_string()]);
        assert_eq!(e.midi_feedback().len(), 1);
        // A send that failed is tried again.
        set(&mut e, 0, 1, -10.0, false);
        let fb = e.midi_feedback();
        e.midi_unsent(&fb[0].0, fb[0].1);
        assert_eq!(e.midi_feedback(), fb, "sent again");
    }

    #[test]
    fn a_control_moved_during_a_morph_wins() {
        let (mut e, _a) = small();
        set(&mut e, 0, 1, -40.0, false);
        save(&mut e, "Q", 1000);
        set(&mut e, 0, 1, 0.0, false);
        e.set_midi_binding(binding("Pad", 1, 7, 0, 1));
        let t0 = std::time::Instant::now();
        e.recall_scene_at("Q", t0, false).unwrap();
        e.advance_morph(t0 + Duration::from_millis(300));
        e.midi_event(&cc("Pad", 1, 7, 127));
        e.advance_morph(t0 + Duration::from_millis(1000));
        assert_eq!(level(&mut e, 0, 1).0, 12.0);
        assert_eq!(e.current_scene(), None);
    }

    #[test]
    fn scene_mistakes_are_refused() {
        let (mut e, _a) = small();
        let err = |e: &mut Engine, c: Command| match e.handle(&c) {
            Response::Error(m) => m,
            other => panic!("{other:?}"),
        };
        assert_eq!(err(&mut e, Command::SaveScene { name: "  ".into(), morph_ms: 0 }), "a scene needs a name");
        assert_eq!(err(&mut e, Command::SaveScene { name: "X".into(), morph_ms: 10_001 }), "morph time is 0 to 10 s");
        assert_eq!(err(&mut e, Command::RecallScene { name: "Nope".into() }), "no scene named Nope");
        assert_eq!(err(&mut e, Command::DeleteScene { name: "Nope".into() }), "no scene named Nope");
        save(&mut e, "X", 0);
        assert_eq!(e.handle(&Command::SetSceneMorph { name: "X".into(), morph_ms: 2500 }), Response::Ok);
        assert_eq!(e.scene_infos()[0].morph_ms, 2500);
        save(&mut e, "X", 100);
        assert_eq!(e.scene_infos().len(), 1, "saving under a name replaces that scene");
        assert_eq!(e.handle(&Command::DeleteScene { name: "X".into() }), Response::Ok);
        assert!(e.scene_infos().is_empty());
    }

    #[test]
    fn only_buses_take_processors() {
        let (mut e, _a) = small();
        let (id, _) = e.add_soft_input(&spec("in", 2)).unwrap();
        assert_eq!(e.set_bus_processor(id, None), Err(EngineError::NotABus(id)));
        assert_eq!(EngineError::NotABus(7).to_string(), "slot 7 is not an insert bus");
    }

    #[test]
    fn a_panicking_processor_silences_its_bus_and_counts_a_fault() {
        let (mut e, mut a) = small();
        let b = e.add_bus_with(&bus_at("Bad", 1, 8), Some(Box::new(Panics))).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        for _ in 0..3 {
            assert_eq!(block(&mut e, &mut a, 1.0, 3), 0.0);
        }
        let Response::Health { slots, .. } = e.handle(&Command::Health) else { panic!() };
        let h = slots.iter().find(|h| h.id == b).expect("a bus reports health");
        assert_eq!(h.device_faults, 1, "a fault stops the processor: one panic, not one per block ({h:?})");
    }

    /// A NaN gain never equals itself: it would look changed in every state
    /// diff (a new version every 100 ms) and come back from the journal.
    #[test]
    fn a_gain_that_is_not_a_number_is_refused() {
        let (mut engine, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        for gain_db in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let cmd = Command::SetPoint { input: 0, output: 0, gain_db, mute: false, invert: false };
            assert!(matches!(engine.handle(&cmd), Response::Error(_)), "{gain_db}");
        }
        assert_eq!(engine.handle(&Command::ListPoints), Response::Points(Vec::new()));
    }

    fn spec(name: &str, channels: usize) -> SoftSlotSpec {
        SoftSlotSpec {
            name: name.into(),
            device: String::new(),
            channels,
            device_rate: 48_000.0,
            device_block: 128,
            quality: AsrcQuality::Sinc64,
            first_channel: None,
            margin_frames: None,
            max_growth_frames: None,
        }
    }

    fn master(inputs: usize, outputs: usize) -> MasterSlotSpec {
        MasterSlotSpec {
            name: "master".into(),
            device: "asio:test".into(),
            inputs,
            outputs,
            first_input: None,
            first_output: None,
        }
    }

    #[test]
    fn slots_get_contiguous_channel_ranges() {
        let (mut e, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let (a, _) = e.add_soft_input(&spec("a", 2)).unwrap();
        let (b, _) = e.add_soft_input(&spec("b", 8)).unwrap();
        let (c, _) = e.add_soft_output(&spec("c", 4)).unwrap();
        let Response::Slots(slots) = e.handle(&Command::ListSlots) else { panic!() };
        let get = |id| slots.iter().find(|s| s.id == id).unwrap().clone();
        assert_eq!((get(a).first_input, get(a).inputs), (0, 2));
        assert_eq!((get(b).first_input, get(b).inputs), (2, 8));
        assert_eq!((get(c).first_output, get(c).outputs), (0, 4));
    }

    #[test]
    fn channel_space_exhaustion_is_an_error() {
        let mut cfg = EngineConfig::new(48_000.0, 256);
        cfg.max_inputs = 4;
        let (mut e, _audio) = Engine::new(cfg);
        e.add_soft_input(&spec("a", 4)).unwrap();
        assert_eq!(e.add_soft_input(&spec("b", 1)).err(), Some(EngineError::ChannelsExhausted("input")));
    }

    #[test]
    fn points_round_trip_through_commands() {
        let (mut e, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let set = Command::SetPoint { input: 3, output: 5, gain_db: -6.0, mute: false, invert: true };
        assert_eq!(e.handle(&set), Response::Ok);
        let Response::Points(p) = e.handle(&Command::ListPoints) else { panic!() };
        assert_eq!(p, vec![PointState { input: 3, output: 5, gain_db: -6.0, mute: false, invert: true }]);
        let bad = Command::SetPoint { input: 5000, output: 0, gain_db: 0.0, mute: false, invert: false };
        assert!(matches!(e.handle(&bad), Response::Error(_)));
    }

    fn action_list(
        name: &str,
        trigger: confluence_api::Trigger,
        actions: Vec<confluence_api::Action>,
    ) -> confluence_api::ActionList {
        confluence_api::ActionList { name: name.into(), trigger, actions }
    }

    #[test]
    fn a_scene_recall_runs_its_action_list_and_the_changes_are_journaled() {
        use confluence_api::{Action, Trigger};
        let (mut e, _audio) = small();
        route(&mut e, 0, 1);
        e.handle(&Command::SaveScene { name: "Verse".into(), morph_ms: 0 });
        e.put_action_list(action_list(
            "on verse",
            Trigger::Scene("Verse".into()),
            vec![Action::RouteGain { input: 0, output: 1, gain_db: -6.0 }],
        ))
        .unwrap();
        assert_eq!(e.handle(&Command::RecallScene { name: "Verse".into() }), Response::Ok);
        assert_eq!(e.matrix.point(0, 1).unwrap().gain_db, -6.0, "the action ran after the recall");
        assert!(e.take_action_commands().contains(&Command::SetPoint {
            input: 0,
            output: 1,
            gain_db: -6.0,
            mute: false,
            invert: false
        }));
    }

    #[test]
    fn a_scene_recalled_by_an_action_does_not_cascade() {
        use confluence_api::{Action, Trigger};
        let (mut e, _audio) = small();
        route(&mut e, 0, 1);
        e.handle(&Command::SaveScene { name: "A".into(), morph_ms: 0 });
        e.handle(&Command::SaveScene { name: "B".into(), morph_ms: 0 });
        e.put_action_list(action_list(
            "from a",
            Trigger::Scene("A".into()),
            vec![Action::RecallScene { name: "B".into() }],
        ))
        .unwrap();
        e.put_action_list(action_list(
            "from b",
            Trigger::Scene("B".into()),
            vec![Action::RouteGain { input: 0, output: 1, gain_db: -6.0 }],
        ))
        .unwrap();
        assert_eq!(e.handle(&Command::RecallScene { name: "A".into() }), Response::Ok);
        assert_eq!(e.current_scene(), Some("B"), "A's list recalled B");
        assert_eq!(
            e.matrix.point(0, 1).unwrap().gain_db,
            0.0,
            "B's own trigger did not run: an action recall does not cascade"
        );
    }

    #[test]
    fn a_song_part_change_runs_its_list_and_a_wait_holds_only_that_list() {
        use confluence_api::{Action, Setlist, Song, Trigger};
        let (mut e, _audio) = small();
        route(&mut e, 0, 1);
        e.put_setlist(Setlist { songs: vec![Song { name: "One".into(), parts: vec!["A".into(), "B".into()] }] })
            .unwrap();
        e.put_action_list(action_list(
            "part b",
            Trigger::SongPart { song: "One".into(), part: "B".into() },
            vec![
                Action::RouteGain { input: 0, output: 1, gain_db: -12.0 },
                Action::Wait { ms: 50 },
                Action::RouteGain { input: 0, output: 1, gain_db: -24.0 },
            ],
        ))
        .unwrap();
        let t0 = Instant::now();
        e.set_song_part("One", "B", t0).unwrap();
        assert_eq!((e.matrix.point(0, 1).unwrap().gain_db, e.setlist_state().part.as_deref()), (-12.0, Some("B")));
        e.advance_actions(t0 + Duration::from_millis(25));
        assert_eq!(e.matrix.point(0, 1).unwrap().gain_db, -12.0, "waiting");
        e.advance_actions(t0 + Duration::from_millis(50));
        assert_eq!(e.matrix.point(0, 1).unwrap().gain_db, -24.0, "the wait is over");
        assert_eq!(
            e.set_song_part("One", "Nope", t0).err(),
            Some(EngineError::NoSongPart("One".into(), "Nope".into()))
        );
    }

    #[test]
    fn a_marker_runs_its_list_and_a_failing_step_does_not_stop_the_rest() {
        use confluence_api::{Action, Trigger};
        let (mut e, _audio) = small();
        route(&mut e, 0, 1);
        e.put_action_list(action_list(
            "marker",
            Trigger::Marker("Go".into()),
            vec![
                Action::RouteGain { input: 9, output: 9, gain_db: 0.0 }, // no such route
                Action::RouteGain { input: 0, output: 1, gain_db: -3.0 },
                Action::Midi { device: "Pad".into(), bytes: vec![0xB0, 7, 100] },
            ],
        ))
        .unwrap();
        e.fire_marker("Go", Instant::now());
        assert_eq!(e.matrix.point(0, 1).unwrap().gain_db, -3.0, "after the failure");
        assert_eq!(e.take_action_failures().len(), 1);
        let notices = e.action_notices();
        assert_eq!(notices.len(), 1, "the failure is shown, not only logged: {notices:?}");
        assert!(notices[0].contains("failed") && notices[0].contains("no route"), "{notices:?}");
        assert_eq!(e.take_action_midi(), vec![("Pad".to_string(), vec![0xB0, 7, 100])]);
    }

    #[test]
    fn action_lists_and_the_setlist_are_validated() {
        use confluence_api::{Action, ActionList, Trigger, MAX_ACTION_WAIT_MS};
        let (mut e, _audio) = small();
        let err = |e: &mut Engine, l: ActionList| e.put_action_list(l).unwrap_err().to_string();
        assert_eq!(
            err(&mut e, action_list(" ", Trigger::Marker("x".into()), Vec::new())),
            "an action list needs a name"
        );
        assert_eq!(
            err(&mut e, action_list("a", Trigger::Marker("  ".into()), Vec::new())),
            "an action trigger needs a name"
        );
        assert_eq!(
            err(&mut e, action_list("a", Trigger::SongPart { song: "One".into(), part: " ".into() }, Vec::new())),
            "an action trigger needs a name"
        );
        assert_eq!(
            err(
                &mut e,
                action_list(
                    "a",
                    Trigger::Marker("x".into()),
                    vec![Action::RouteGain { input: 0, output: 1, gain_db: f32::NAN }]
                )
            ),
            "an action's value must be a finite number"
        );
        assert_eq!(
            err(
                &mut e,
                action_list(
                    "a",
                    Trigger::Marker("x".into()),
                    vec![Action::SetParam { bus_at: 0, param: 1, value: f64::INFINITY }]
                )
            ),
            "an action's value must be a finite number"
        );
        e.put_action_list(action_list(" kept ", Trigger::Marker("x".into()), Vec::new())).unwrap();
        assert_eq!(e.action_lists()[0].name, "kept", "names are stored trimmed");
        e.delete_action_list(" kept ").unwrap();
        assert!(e.action_lists().is_empty(), "delete finds it by its trimmed name");
        assert_eq!(
            err(
                &mut e,
                action_list("a", Trigger::Marker("x".into()), vec![Action::Wait { ms: MAX_ACTION_WAIT_MS + 1 }])
            ),
            "an action waits 0 to 60 s"
        );
        assert_eq!(
            err(
                &mut e,
                action_list(
                    "a",
                    Trigger::Marker("x".into()),
                    vec![Action::Midi { device: "P".into(), bytes: vec![1, 2, 3, 4] }]
                )
            ),
            "MIDI messages are 1 to 3 bytes"
        );
        assert_eq!(e.delete_action_list("nope").err().map(|x| x.to_string()), Some("no action list named nope".into()));
        use confluence_api::{Setlist, Song};
        assert_eq!(
            e.put_setlist(Setlist { songs: vec![Song { name: " ".into(), parts: vec!["A".into()] }] })
                .unwrap_err()
                .to_string(),
            "a setlist song needs a name"
        );
        assert_eq!(
            e.put_setlist(Setlist { songs: vec![Song { name: "One".into(), parts: vec![" ".into()] }] })
                .unwrap_err()
                .to_string(),
            "song One has no parts"
        );
        assert_eq!(
            e.put_setlist(Setlist {
                songs: vec![
                    Song { name: "One".into(), parts: vec!["A".into()] },
                    Song { name: "One".into(), parts: vec!["B".into()] }
                ]
            })
            .unwrap_err()
            .to_string(),
            "song One is listed twice"
        );
    }

    #[test]
    fn action_lists_and_the_current_part_come_back_from_their_commands() {
        use confluence_api::{Action, Setlist, Song, Trigger};
        let (mut e, _audio) = small();
        e.put_action_list(action_list("list", Trigger::Marker("Go".into()), vec![Action::Wait { ms: 10 }])).unwrap();
        e.put_setlist(Setlist { songs: vec![Song { name: "One".into(), parts: vec!["A".into(), "B".into()] }] })
            .unwrap();
        e.set_song_part("One", "B", Instant::now()).unwrap();
        let cmds = e.action_commands();
        assert!(matches!(cmds[0], Command::PutActionList { .. }));
        assert!(matches!(cmds[1], Command::PutSetlist { .. }));
        assert_eq!(cmds[2], Command::SetSongPart { song: "One".into(), part: "B".into() });

        let (mut e2, _audio) = small();
        for c in &cmds {
            match c {
                Command::SetSongPart { song, part } => e2.restore_song_part(song, part).unwrap(),
                _ => {
                    e2.handle(c);
                }
            }
        }
        assert_eq!(e2.action_lists(), e.action_lists());
        assert_eq!(e2.setlist_state(), e.setlist_state());
    }

    #[test]
    fn received_midi_lands_in_the_monitor_and_clearing_empties_it() {
        use confluence_api::MidiKind;
        let (mut e, _audio) = small();
        e.midi_event(&crate::midi::MidiEvent { device: "Pad".into(), bytes: vec![0xB2, 7, 64] });
        let got = e.midi_monitor();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].device.as_str(), got[0].channel, got[0].kind, got[0].number, got[0].value),
            ("Pad", 3, MidiKind::ControlChange, 7, 64)
        );
        assert_eq!(e.handle(&Command::ClearMidiMonitor), Response::Ok);
        assert!(e.midi_monitor().is_empty());
    }

    #[test]
    fn removed_slot_state_comes_back_to_control_side() {
        let (mut e, mut audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let (id, _dev) = e.add_soft_input(&spec("a", 2)).unwrap();
        audio.process_block(0.0);
        assert_eq!(audio.soft_inputs.len(), 1);
        e.remove_slot(id).unwrap();
        audio.process_block(0.005);
        assert!(audio.soft_inputs.is_empty());
        e.tick();
        assert!(e.returns.try_recv().is_none(), "returned entry was drained by tick");
        assert_eq!(e.remove_slot(id), Err(EngineError::NoSuchSlot(id)));
    }

    #[test]
    fn removed_input_slot_goes_silent_instead_of_looping_its_last_block() {
        let (mut e, mut audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let (_, _dev_a) = e.add_soft_input(&spec("a", 2)).unwrap();
        let (b, _dev_b) = e.add_soft_input(&spec("b", 2)).unwrap();
        e.handle(&Command::SetPoint { input: 2, output: 0, gain_db: 0.0, mute: false, invert: false });
        e.tick();
        audio.process_block(0.0);
        // The last block slot `b` delivered before it was unplugged.
        audio.inputs.channel_mut(2).fill(0.5);
        audio.inputs.channel_mut(3).fill(0.5);
        e.remove_slot(b).unwrap();
        for n in 1..40 {
            audio.process_block(n as f64 * 0.005);
        }
        assert!(audio.inputs.channel(2).iter().chain(audio.inputs.channel(3)).all(|&s| s == 0.0));
        assert!(audio.outputs.channel(0).iter().all(|&s| s == 0.0), "no stale audio reaches outputs");
    }

    /// A strict device that plays `level` into the engine and records the last
    /// sample the engine sent it; `dropped` flips when the engine lets go of it.
    struct Probe {
        ch: MasterChannels,
        level: f32,
        heard: Arc<std::sync::Mutex<f32>>,
        dropped: Arc<std::sync::atomic::AtomicBool>,
    }

    impl StrictSide for Probe {
        fn receive(&mut self, inputs: &mut PlanarBuffer) {
            for c in 0..self.ch.inputs {
                inputs.channel_mut(self.ch.first_input + c).fill(self.level);
            }
        }
        fn send(&mut self, outputs: &PlanarBuffer) {
            *self.heard.lock().unwrap() = outputs.channel(self.ch.first_output)[0];
        }
    }

    impl Drop for Probe {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::Release);
        }
    }

    struct NoXruns;
    impl StrictStats for NoXruns {
        fn xruns(&self) -> (u64, u64) {
            (0, 0)
        }
    }

    #[test]
    fn a_strict_slot_exchanges_a_block_each_way_and_is_released_on_removal() {
        let (mut e, mut audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let (_, _dev) = e.add_soft_input(&spec("a", 2)).unwrap();
        let heard = Arc::new(std::sync::Mutex::new(0.0));
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let spec = StrictSlotSpec {
            name: "VASIO 1".into(),
            device: "vasio:1".into(),
            inputs: 2,
            outputs: 2,
            first_input: None,
            first_output: None,
        };
        let (h, d) = (heard.clone(), dropped.clone());
        let (id, ch) = e
            .add_strict_slot(&spec, move |ch| {
                let side = Probe { ch, level: 0.5, heard: h, dropped: d };
                Ok((Box::new(side) as Box<dyn StrictSide>, Arc::new(NoXruns) as Arc<dyn StrictStats>))
            })
            .unwrap();
        assert_eq!((ch.first_input, ch.first_output), (2, 0), "strict slots share the channel space");
        let slot = e.slots().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(slot.role, ClockRole::Strict);
        // Its own input 1 routed to its own output 1: a loop through the matrix.
        e.handle(&Command::SetPoint { input: 2, output: 0, gain_db: 0.0, mute: false, invert: false });
        e.tick();
        for n in 0..10 {
            audio.process_block(n as f64 * 0.005);
        }
        assert_eq!(*heard.lock().unwrap(), 0.5, "what it played came back through the matrix");
        let Response::Health { slots, .. } = e.handle(&Command::Health) else { panic!() };
        assert!(slots.iter().any(|h| h.id == id));
        e.remove_slot(id).unwrap();
        audio.process_block(1.0);
        assert!(audio.inputs.channel(2).iter().all(|&s| s == 0.0), "its inputs go silent");
        e.tick();
        assert!(dropped.load(Ordering::Acquire), "released on the control side");
        let err = e.add_strict_slot(&StrictSlotSpec { name: "bad".into(), ..spec.clone() }, |_| Err("no".into()));
        assert_eq!(err.err(), Some(EngineError::Device("no".into())));
        assert_eq!(e.slots().len(), 1, "a failed strict slot leaves nothing behind");
    }

    #[test]
    fn removing_a_slot_frees_its_channels_and_its_routes() {
        let (mut e, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let (a, _) = e.add_soft_input(&spec("a", 2)).unwrap();
        let (_b, _) = e.add_soft_input(&spec("b", 2)).unwrap();
        e.handle(&Command::SetPoint { input: 1, output: 0, gain_db: 0.0, mute: false, invert: false });
        e.handle(&Command::SetPoint { input: 2, output: 0, gain_db: 0.0, mute: false, invert: false });
        e.remove_slot(a).unwrap();
        let Response::Points(p) = e.handle(&Command::ListPoints) else { panic!() };
        assert_eq!(p.len(), 1, "only the route on the removed slot's channels is gone: {p:?}");
        assert_eq!(p[0].input, 2);
        let (c, _) = e.add_soft_input(&spec("c", 2)).unwrap();
        let slot = e.slots().into_iter().find(|s| s.id == c).unwrap();
        assert_eq!(slot.first_input, 0, "freed channels are reused");
    }

    #[test]
    fn fixed_placement_restores_a_layout_and_rejects_clashes() {
        let (mut e, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let mut s = spec("late", 2);
        s.first_channel = Some(10);
        let (id, _) = e.add_soft_input(&s).unwrap();
        assert_eq!(e.slots().into_iter().find(|x| x.id == id).unwrap().first_input, 10);
        let mut clash = spec("clash", 4);
        clash.first_channel = Some(8);
        assert_eq!(e.add_soft_input(&clash).err(), Some(EngineError::ChannelsTaken("input", 8, 12)));
        assert_eq!(e.slots().len(), 1, "a failed add leaves nothing behind");
    }

    #[test]
    fn offline_slots_hold_their_channels_and_report_offline() {
        let (mut e, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let off = OfflineSlotSpec {
            name: "unplugged".into(),
            device: "asio:gone".into(),
            role: ClockRole::Soft,
            first_input: 0,
            inputs: 4,
            first_output: 0,
            outputs: 0,
        };
        let id = e.add_offline_slot(&off).unwrap();
        let (b, _) = e.add_soft_input(&spec("b", 2)).unwrap();
        let slots = e.slots();
        assert!(!slots.iter().find(|s| s.id == id).unwrap().online);
        assert_eq!(slots.iter().find(|s| s.id == b).unwrap().first_input, 4, "reserved range skipped");
        let Response::Health { slots: health, .. } = e.handle(&Command::Health) else { panic!() };
        assert!(health.iter().all(|h| h.id != id), "offline slots have no stream health");
        assert_eq!(e.handle(&Command::RemoveSlot { id }), Response::Ok);
    }

    #[test]
    fn one_master_slot_whose_channels_come_from_the_shared_space() {
        let (mut e, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let (_, _) = e.add_soft_input(&spec("a", 2)).unwrap();
        let (m, ch) = e.add_master_slot(&master(8, 6)).unwrap();
        assert_eq!(ch, MasterChannels { first_input: 2, inputs: 8, first_output: 0, outputs: 6 });
        assert_eq!(e.add_master_slot(&master(2, 2)).err(), Some(EngineError::MasterExists));
        assert_eq!(e.remove_slot(m), Err(EngineError::MasterInUse));
        let slot = e.slots().into_iter().find(|s| s.id == m).unwrap();
        assert_eq!(slot.role, ClockRole::Master);
    }

    /// An offline slot of `device` (channels from `first_input`/`first_output`).
    fn offline(e: &mut Engine, name: &str, device: &str, ins: (u32, u32), outs: (u32, u32)) -> u32 {
        let spec = OfflineSlotSpec {
            name: name.into(),
            device: device.into(),
            role: ClockRole::Soft,
            first_input: ins.0,
            inputs: ins.1,
            first_output: outs.0,
            outputs: outs.1,
        };
        e.add_offline_slot(&spec).unwrap()
    }

    fn colour_of(e: &Engine, id: u32) -> Option<confluence_api::Rgb> {
        e.slots().into_iter().find(|s| s.id == id).unwrap().color
    }

    #[test]
    fn a_colour_is_kept_per_device_and_shown_on_all_its_slots() {
        let (mut e, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let a_in = offline(&mut e, "VASIO 1 in", "vasio:1", (0, 2), (0, 0));
        let a_out = offline(&mut e, "VASIO 1 out", "vasio:1", (0, 0), (0, 2));
        let b = offline(&mut e, "Game", "wasapi-out:Game", (0, 0), (2, 2));
        assert_eq!(e.handle(&Command::SetSlotColor { id: a_out, color: Some([1, 2, 3]) }), Response::Ok);
        assert_eq!((colour_of(&e, a_in), colour_of(&e, a_out)), (Some([1, 2, 3]), Some([1, 2, 3])));
        assert_eq!(colour_of(&e, b), None, "another device keeps the default");
        assert_eq!(e.color_key(a_in).as_deref(), Some("vasio:1"));
        assert_eq!(e.color_commands(), vec![Command::SetColor { key: "vasio:1".into(), color: Some([1, 2, 3]) }]);
        // Back to the default.
        assert_eq!(e.handle(&Command::SetSlotColor { id: a_in, color: None }), Response::Ok);
        assert_eq!((colour_of(&e, a_in), colour_of(&e, a_out)), (None, None));
        assert!(e.color_commands().is_empty());
        assert!(matches!(e.handle(&Command::SetSlotColor { id: 99, color: None }), Response::Error(_)));
    }

    #[test]
    fn a_saved_colour_comes_back_with_its_device() {
        let (mut e, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        // Replayed from the journal before the device is restored.
        let saved = Command::SetColor { key: "vasio:1".into(), color: Some([9, 8, 7]) };
        assert_eq!(e.handle(&saved), Response::Ok);
        let a = offline(&mut e, "VASIO 1 in", "vasio:1", (0, 2), (0, 0));
        assert_eq!(colour_of(&e, a), Some([9, 8, 7]));
        // A removed device keeps its colour for when it is added again.
        assert_eq!(e.handle(&Command::RemoveSlot { id: a }), Response::Ok);
        assert_eq!(e.color_commands(), vec![saved]);
    }

    #[test]
    fn an_insert_bus_is_coloured_by_its_first_send_column() {
        let (mut e, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let cmd = Command::AddBus { name: "Verb".into(), channels: 2, first_input: None, first_output: None };
        let Response::SlotsAdded(ids) = e.handle(&cmd) else { panic!() };
        let bus = e.slots().into_iter().find(|s| s.id == ids[0]).unwrap();
        assert_eq!(e.handle(&Command::SetSlotColor { id: bus.id, color: Some([5, 5, 5]) }), Response::Ok);
        assert_eq!(colour_of(&e, bus.id), Some([5, 5, 5]));
        let key = format!("bus:{}", bus.first_output);
        assert_eq!(e.color_commands(), vec![Command::SetColor { key, color: Some([5, 5, 5]) }]);
    }
    #[test]
    fn remapping_moves_routes_scenes_and_midi_with_a_slot() {
        let (mut e, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        let set = |e: &mut Engine, i, o, g| {
            assert_eq!(
                e.handle(&Command::SetPoint { input: i, output: o, gain_db: g, mute: false, invert: true }),
                Response::Ok
            )
        };
        set(&mut e, 4, 10, -6.0); // in the moved input range (4..6)
        set(&mut e, 0, 20, -3.0); // output in the moved output range (20..22)
        set(&mut e, 1, 1, 0.0); // untouched
        assert_eq!(e.handle(&Command::SaveScene { name: "Verse".into(), morph_ms: 0 }), Response::Ok);
        let bind = confluence_api::MidiBinding { device: "Pad".into(), channel: 1, cc: 7, input: 5, output: 21 };
        assert_eq!(e.handle(&Command::SetMidiBinding { binding: bind }), Response::Ok);

        e.remap_channels(&ChannelMove { inputs: Some((4, 40, 2)), outputs: Some((20, 60, 2)) });

        let mut pts: Vec<_> = e.settled_points().iter().map(|p| (p.input, p.output, p.gain_db, p.invert)).collect();
        pts.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(pts, vec![(0, 60, -3.0, true), (1, 1, 0.0, true), (40, 10, -6.0, true)]);
        let scene = e.scene("Verse").unwrap();
        let mut sp: Vec<_> = scene.points.iter().map(|p| (p.input, p.output)).collect();
        sp.sort();
        assert_eq!(sp, vec![(0, 60), (1, 1), (40, 10)], "scene points move too");
        let Command::SetMidiBinding { binding } = e.midi_commands().into_iter().next().unwrap() else { panic!() };
        assert_eq!((binding.input, binding.output), (41, 61), "MIDI bindings move too");
    }

    #[test]
    fn a_shrunk_slot_loses_only_the_routes_on_its_lost_channels() {
        let (mut e, _audio) = Engine::new(EngineConfig::new(48_000.0, 256));
        for o in [8u32, 9, 10, 11] {
            e.handle(&Command::SetPoint { input: 0, output: o, gain_db: 0.0, mute: false, invert: false });
        }
        assert_eq!(e.points_in(None, Some((8, 4))).len(), 4);
        e.drop_points_outside(None, Some((8, 4, 2)));
        let mut outs: Vec<u32> = e.settled_points().iter().map(|p| p.output).collect();
        outs.sort();
        assert_eq!(outs, vec![8, 9]);
    }

    /// A feedback delay: `y[n] = x[n] + feedback * y[n - delay]`. Counts its
    /// calls and its stop, so a test can tell draining from suspended.
    struct FeedbackDelay {
        line: Vec<f32>,
        at: usize,
        feedback: f32,
        calls: Arc<AtomicU64>,
        stopped: Arc<AtomicU64>,
    }

    impl FeedbackDelay {
        fn new(delay: usize, feedback: f32) -> Self {
            FeedbackDelay {
                line: vec![0.0; delay.max(1)],
                at: 0,
                feedback,
                calls: Arc::new(AtomicU64::new(0)),
                stopped: Arc::new(AtomicU64::new(0)),
            }
        }
    }

    impl Processor for FeedbackDelay {
        fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let frames = io.frames();
            for c in 0..io.channels() {
                for i in 0..frames {
                    let x = io.send(c)[i];
                    let y = x + self.feedback * self.line[self.at];
                    self.line[self.at] = y;
                    self.at = (self.at + 1) % self.line.len();
                    io.ret(c)[i] = y;
                }
            }
            Ok(())
        }

        fn stop(&mut self) {
            self.stopped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Emits a constant level, never silent: only a timeout ends it.
    struct Constant {
        level: f32,
        calls: Arc<AtomicU64>,
        stopped: Arc<AtomicU64>,
    }

    impl Processor for Constant {
        fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            for c in 0..io.channels() {
                io.ret(c).fill(self.level);
            }
            Ok(())
        }

        fn stop(&mut self) {
            self.stopped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Records every MIDI message its rack receives.
    struct NoteSink {
        notes: Arc<Mutex<Vec<[u8; 3]>>>,
    }

    impl Processor for NoteSink {
        fn process(&mut self, _io: BusIo<'_>) -> Result<(), ProcessError> {
            Ok(())
        }

        fn midi(&mut self, msg: &[u8]) {
            self.notes.lock().unwrap().push([msg[0], msg[1], msg.get(2).copied().unwrap_or(0)]);
        }
    }

    fn peak(a: &AudioEngine, ch: usize) -> f32 {
        a.outputs().channel(ch).iter().fold(0.0f32, |m, &s| m.max(s.abs()))
    }

    #[test]
    fn the_tail_setting_round_trips_and_is_checked() {
        let (mut e, _a) = small();
        assert_eq!(e.tail(), confluence_api::TailState::default());
        assert_eq!(e.handle(&Command::SetTail { enabled: false, timeout_ms: 2500 }), Response::Ok);
        assert_eq!(e.tail(), confluence_api::TailState { enabled: false, timeout_ms: 2500 });
        let too_long = Command::SetTail { enabled: true, timeout_ms: confluence_api::MAX_TAIL_MS + 1 };
        assert!(matches!(e.handle(&too_long), Response::Error(_)));
        assert_eq!(e.tail().timeout_ms, 2500, "a refused value changes nothing");
    }

    /// A rack with a feedback tail, a scene that feeds it and one that does
    /// not: recalling the second drains it to silence, then suspends it.
    #[test]
    fn a_recall_drains_a_rack_to_silence_and_suspends_it() {
        let (mut e, mut a) = small();
        let tail = FeedbackDelay::new(1, 0.9);
        let (calls, stopped) = (tail.calls.clone(), tail.stopped.clone());
        let b = e.add_bus_with(&bus_at("Verb", 1, 8), Some(Box::new(tail))).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        e.save_scene("on", 0).unwrap();
        e.handle(&Command::SetPoint { input: 0, output: 8, gain_db: 0.0, mute: true, invert: false });
        e.save_scene("off", 0).unwrap();
        assert!(e.rack_state(b).is_some(), "a processor is a rack");

        e.recall_scene_at("on", Instant::now(), true).unwrap();
        e.tick();
        a.inputs_mut().channel_mut(0)[0] = 1.0; // an impulse into the tail
        a.process_block(0.0);
        assert!(peak(&a, 3) > 0.0, "the tail is ringing");

        e.recall_scene_at("off", Instant::now(), true).unwrap();
        assert_eq!(e.rack_state(b), Some(RackState::Draining));
        let before = calls.load(Ordering::Relaxed);
        for n in 0..12 {
            e.tick();
            a.process_block(1.0 + n as f64 * 0.002);
        }
        assert!(calls.load(Ordering::Relaxed) > before, "it keeps processing while draining");
        assert_eq!(e.rack_state(b), Some(RackState::Draining), "not cut yet");

        for n in 0..400 {
            e.tick();
            a.process_block(2.0 + n as f64 * 0.002);
        }
        assert_eq!(e.rack_state(b), Some(RackState::Suspended), "silent long enough: suspended");
        assert_eq!(stopped.load(Ordering::Relaxed), 0, "nothing is stopped on the audio thread");
        assert_eq!(peak(&a, 3), 0.0, "a suspended rack sends nothing");
        let after = calls.load(Ordering::Relaxed);
        for n in 0..10 {
            e.tick();
            a.process_block(3.0 + n as f64 * 0.002);
        }
        assert_eq!(calls.load(Ordering::Relaxed), after, "never called again until a scene needs it");
    }

    #[test]
    fn a_tail_timeout_cuts_a_rack_that_never_goes_silent() {
        let (mut e, mut a) = small();
        let drone = Constant { level: 0.5, calls: Arc::new(AtomicU64::new(0)), stopped: Arc::new(AtomicU64::new(0)) };
        let (calls, stopped) = (drone.calls.clone(), drone.stopped.clone());
        let b = e.add_bus_with(&bus_at("Drone", 1, 8), Some(Box::new(drone))).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        e.save_scene("on", 0).unwrap();
        e.handle(&Command::SetPoint { input: 0, output: 8, gain_db: 0.0, mute: true, invert: false });
        e.save_scene("off", 0).unwrap();
        assert_eq!(e.handle(&Command::SetTail { enabled: true, timeout_ms: 100 }), Response::Ok);
        e.recall_scene_at("on", Instant::now(), true).unwrap();
        e.recall_scene_at("off", Instant::now(), true).unwrap();
        // 100 ms of 64-frame blocks at 48 kHz is 75 blocks.
        for n in 0..120 {
            e.tick();
            a.process_block(n as f64 * 0.002);
        }
        assert_eq!(e.rack_state(b), Some(RackState::Suspended), "the timeout ended it");
        assert!(calls.load(Ordering::Relaxed) <= 80, "cut at the timeout: {}", calls.load(Ordering::Relaxed));
        assert_eq!(stopped.load(Ordering::Relaxed), 0, "nothing is stopped on the audio thread");
        assert_eq!(peak(&a, 3), 0.0, "the cut leaves silence");
    }

    #[test]
    fn tail_off_cuts_at_once() {
        let (mut e, mut a) = small();
        let drone = Constant { level: 0.5, calls: Arc::new(AtomicU64::new(0)), stopped: Arc::new(AtomicU64::new(0)) };
        let calls = drone.calls.clone();
        let b = e.add_bus_with(&bus_at("Drone", 1, 8), Some(Box::new(drone))).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        e.save_scene("on", 0).unwrap();
        e.handle(&Command::SetPoint { input: 0, output: 8, gain_db: 0.0, mute: true, invert: false });
        e.save_scene("off", 0).unwrap();
        assert_eq!(e.handle(&Command::SetTail { enabled: false, timeout_ms: 10_000 }), Response::Ok);
        e.recall_scene_at("on", Instant::now(), true).unwrap();
        e.recall_scene_at("off", Instant::now(), true).unwrap();
        e.tick();
        a.process_block(0.0);
        e.tick();
        assert_eq!(e.rack_state(b), Some(RackState::Suspended), "one block with the tail off");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_held_note_reaches_its_old_rack_after_a_recall_and_a_new_note_the_new_one() {
        let (mut e, mut a) = small();
        let a_notes = Arc::new(Mutex::new(Vec::new()));
        let b_notes = Arc::new(Mutex::new(Vec::new()));
        let a_bus = e.add_bus_with(&bus_at("A", 1, 8), Some(Box::new(NoteSink { notes: a_notes.clone() }))).unwrap();
        let b_bus = e.add_bus_with(&bus_at("B", 1, 12), Some(Box::new(NoteSink { notes: b_notes.clone() }))).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 0, 12);
        // Scene "a" feeds A; scene "b" feeds B (the other route is muted).
        e.handle(&Command::SetPoint { input: 0, output: 12, gain_db: 0.0, mute: true, invert: false });
        e.save_scene("a", 0).unwrap();
        e.handle(&Command::SetPoint { input: 0, output: 8, gain_db: 0.0, mute: true, invert: false });
        e.handle(&Command::SetPoint { input: 0, output: 12, gain_db: 0.0, mute: false, invert: false });
        e.save_scene("b", 0).unwrap();
        let note = |bytes: [u8; 3]| crate::midi::MidiEvent { device: "Keys".into(), bytes: bytes.to_vec() };
        let run = |e: &mut Engine, a: &mut AudioEngine| {
            e.tick();
            a.process_block(0.0);
        };

        // Scene "a": only rack A is in it.
        e.recall_scene_at("a", Instant::now(), true).unwrap();
        run(&mut e, &mut a);
        assert_eq!((e.rack_state(a_bus), e.rack_state(b_bus)), (Some(RackState::Active), Some(RackState::Draining)));
        e.midi_event(&note([0x90, 60, 100]));
        run(&mut e, &mut a);

        // Recall "b" while 60 is held, then let go of it and play a new note.
        e.recall_scene_at("b", Instant::now(), true).unwrap();
        e.midi_event(&note([0x80, 60, 0]));
        e.midi_event(&note([0x90, 61, 100]));
        run(&mut e, &mut a);

        assert_eq!(
            *a_notes.lock().unwrap(),
            vec![[0x90, 60, 100], [0x80, 60, 0]],
            "the held note's off reaches the rack that got its on"
        );
        assert_eq!(*b_notes.lock().unwrap(), vec![[0x90, 61, 100]], "a new note reaches the new rack, not the old one");
    }

    #[test]
    fn a_suspended_rack_revives_when_a_route_feeds_it_again() {
        let (mut e, mut a) = small();
        let drone = Constant { level: 0.5, calls: Arc::new(AtomicU64::new(0)), stopped: Arc::new(AtomicU64::new(0)) };
        let b = e.add_bus_with(&bus_at("Drone", 1, 8), Some(Box::new(drone))).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        e.save_scene("on", 0).unwrap();
        e.handle(&Command::SetPoint { input: 0, output: 8, gain_db: 0.0, mute: true, invert: false });
        e.save_scene("off", 0).unwrap();
        e.handle(&Command::SetTail { enabled: false, timeout_ms: 10_000 });
        e.recall_scene_at("off", Instant::now(), true).unwrap();
        e.tick();
        a.process_block(0.0);
        e.tick();
        assert_eq!(e.rack_state(b), Some(RackState::Suspended), "drained and suspended");

        // No recall: unmuting the route alone brings it back.
        e.handle(&Command::SetPoint { input: 0, output: 8, gain_db: 0.0, mute: false, invert: false });
        e.tick();
        assert_eq!(e.rack_state(b), Some(RackState::Active), "fed again: active");
        a.inputs_mut().channel_mut(0).fill(1.0);
        a.process_block(0.0);
        assert!(peak(&a, 3) > 0.0, "and audible");
    }

    #[test]
    fn a_stale_drain_end_does_not_overwrite_a_live_rack() {
        let (mut e, mut a) = small();
        let drone = Constant { level: 0.5, calls: Arc::new(AtomicU64::new(0)), stopped: Arc::new(AtomicU64::new(0)) };
        let b = e.add_bus_with(&bus_at("Drone", 1, 8), Some(Box::new(drone))).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        e.save_scene("on", 0).unwrap();
        e.handle(&Command::SetPoint { input: 0, output: 8, gain_db: 0.0, mute: true, invert: false });
        e.save_scene("off", 0).unwrap();
        e.handle(&Command::SetTail { enabled: false, timeout_ms: 10_000 });
        e.recall_scene_at("on", Instant::now(), true).unwrap();
        e.recall_scene_at("off", Instant::now(), true).unwrap();
        e.tick();
        a.process_block(0.0); // the drain is cut: its end is on its way back
        e.recall_scene_at("on", Instant::now(), true).unwrap();
        e.tick(); // the stale end arrives after the recall back
        assert_eq!(e.rack_state(b), Some(RackState::Active), "the stale end is ignored");
    }

    #[test]
    fn a_morphing_recall_drains_when_the_morph_ends() {
        let (mut e, _a) = small();
        let drone = Constant { level: 0.5, calls: Arc::new(AtomicU64::new(0)), stopped: Arc::new(AtomicU64::new(0)) };
        let b = e.add_bus_with(&bus_at("Drone", 1, 8), Some(Box::new(drone))).unwrap();
        route(&mut e, 0, 8);
        route(&mut e, 8, 3);
        e.save_scene("on", 0).unwrap();
        e.handle(&Command::SetPoint { input: 0, output: 8, gain_db: 0.0, mute: true, invert: false });
        e.save_scene("off", 100).unwrap();
        let now = Instant::now();
        e.recall_scene_at("on", now, true).unwrap();
        e.recall_scene_at("off", now, false).unwrap();
        assert_eq!(e.rack_state(b), Some(RackState::Active), "a morph keeps feeding it");
        e.advance_morph(now + std::time::Duration::from_millis(100));
        e.tick();
        assert_eq!(e.rack_state(b), Some(RackState::Draining), "drained at the morph's end");
    }

    #[test]
    fn an_instrument_rack_with_only_an_output_route_enters_and_leaves_the_scene() {
        let (mut e, _a) = small();
        let notes = Arc::new(Mutex::new(Vec::new()));
        let b = e.add_bus_with(&bus_at("Inst", 1, 8), Some(Box::new(NoteSink { notes }))).unwrap();
        route(&mut e, 8, 3); // only its return is routed: an instrument
        e.save_scene("on", 0).unwrap();
        e.handle(&Command::SetPoint { input: 8, output: 3, gain_db: 0.0, mute: true, invert: false });
        e.save_scene("off", 0).unwrap();
        e.recall_scene_at("on", Instant::now(), true).unwrap();
        e.tick();
        assert_eq!(e.rack_state(b), Some(RackState::Active), "its output route puts it in the scene");
        e.recall_scene_at("off", Instant::now(), true).unwrap();
        assert_eq!(e.rack_state(b), Some(RackState::Draining), "its output route left the scene");
    }

    #[test]
    fn a_scene_point_whose_route_is_gone_does_not_mark_a_bus_fed() {
        let (mut e, _a) = small();
        let notes = Arc::new(Mutex::new(Vec::new()));
        let b = e.add_bus_with(&bus_at("A", 1, 8), Some(Box::new(NoteSink { notes }))).unwrap();
        route(&mut e, 0, 8);
        e.save_scene("x", 0).unwrap();
        e.handle(&Command::RemovePoint { input: 0, output: 8 });
        // The scene still holds the point; recalling it must not revive the rack.
        e.recall_scene_at("x", Instant::now(), true).unwrap();
        assert_eq!(e.rack_state(b), Some(RackState::Draining));
    }

    #[test]
    fn closing_a_midi_input_releases_its_held_notes() {
        let (mut e, mut a) = small();
        let notes = Arc::new(Mutex::new(Vec::new()));
        e.add_bus_with(&bus_at("A", 1, 8), Some(Box::new(NoteSink { notes: notes.clone() }))).unwrap();
        route(&mut e, 0, 8);
        e.set_midi_inputs(vec!["Keys".into()]);
        let note = |bytes: [u8; 3]| crate::midi::MidiEvent { device: "Keys".into(), bytes: bytes.to_vec() };
        e.midi_event(&note([0x90, 60, 100]));
        e.set_midi_inputs(Vec::new());
        e.tick();
        a.process_block(0.0);
        assert_eq!(*notes.lock().unwrap(), vec![[0x90, 60, 100], [0x80, 60, 0]]);
    }

    #[test]
    fn all_notes_off_releases_held_notes_even_while_learning() {
        let (mut e, mut a) = small();
        let notes = Arc::new(Mutex::new(Vec::new()));
        e.add_bus_with(&bus_at("A", 1, 8), Some(Box::new(NoteSink { notes: notes.clone() }))).unwrap();
        route(&mut e, 0, 8);
        e.learn_midi(0, 8).unwrap();
        let msg = |bytes: [u8; 3]| crate::midi::MidiEvent { device: "Keys".into(), bytes: bytes.to_vec() };
        e.midi_event(&msg([0x90, 60, 100]));
        e.midi_event(&msg([0xB0, 123, 0]));
        e.tick();
        a.process_block(0.0);
        assert_eq!(*notes.lock().unwrap(), vec![[0x90, 60, 100], [0x80, 60, 0]]);
    }

    #[test]
    fn removing_a_bus_forgets_its_held_notes() {
        let (mut e, _a) = small();
        let notes = Arc::new(Mutex::new(Vec::new()));
        let b = e.add_bus_with(&bus_at("A", 1, 8), Some(Box::new(NoteSink { notes }))).unwrap();
        route(&mut e, 0, 8);
        e.midi_event(&crate::midi::MidiEvent { device: "Keys".into(), bytes: vec![0x90, 60, 100] });
        assert_eq!(e.held_notes.len(), 1);
        e.remove_slot(b).unwrap();
        assert!(e.held_notes.is_empty(), "nothing can release a note on a rack that is gone");
    }

    #[test]
    fn held_notes_are_capped() {
        let (mut e, _a) = small();
        let notes = Arc::new(Mutex::new(Vec::new()));
        e.add_bus_with(&bus_at("A", 1, 8), Some(Box::new(NoteSink { notes }))).unwrap();
        route(&mut e, 0, 8);
        for i in 0..4200u32 {
            let device = format!("Keys{}", i / 128);
            let bytes = vec![0x90, (i % 128) as u8, 100];
            e.midi_event(&crate::midi::MidiEvent { device, bytes });
        }
        assert!(e.held_notes.len() <= 4096, "capped: {}", e.held_notes.len());
    }
}
