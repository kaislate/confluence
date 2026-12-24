//! `confluence-cli`: command-line client for the Confluence Control API.

use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use confluence_api::{
    BusChain, BusRef, Change, Command, DeviceKind, EffectSource, EngineStatus, Event, Keep, NoteInput, Playing, PosId,
    PositionStatus, Response, TapCapacity, TapInfo, TapSource,
};

#[derive(Parser)]
#[command(version, about = "Control a running Confluence engine")]
struct Cli {
    /// Pipe name (default: confluence-<USERNAME>).
    #[arg(long, global = true)]
    pipe: Option<String>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Route matrix input IN to output OUT.
    Set {
        input: u32,
        output: u32,
        /// Gain in dB (−100 … +24).
        #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
        gain: f32,
        #[arg(long)]
        mute: bool,
        #[arg(long)]
        invert: bool,
    },
    /// Fade out and remove a route.
    Remove { input: u32, output: u32 },
    /// List routes.
    Points,
    /// List slots and their channel ranges.
    Slots,
    /// Show engine and per-slot clock health.
    Health,
    /// Stop the engine.
    Shutdown,
    /// List audio devices the engine can open.
    Devices,
    /// Open a device as slot(s): `add-device asio "MOTU Gen 5"`, `add-device wasapi-loop "Speakers"`, `add-device vasio 1:8x2`, `add-device vaio 1`.
    AddDevice { kind: Kind, name: String },
    /// Close a slot and remove the routes on its channels.
    RemoveSlot { id: u32 },
    /// Create an insert bus (send columns + return rows) of CHANNELS channels.
    AddBus { name: String, channels: u32 },
    /// List the CLAP and VST3 plugins found on this PC.
    Plugins,
    /// List every plugin file with what you chose for it: kept, resting (never opened) or new.
    Library,
    /// Keep plugin files: they are scanned and offered. PATH as `library` lists it.
    KeepPlugin {
        #[arg(required = true)]
        path: Vec<String>,
    },
    /// Rest plugin files: never opened, never offered. What the mix uses stays.
    RestPlugin {
        #[arg(required = true)]
        path: Vec<String>,
    },
    /// Look for new plugin files, or scan the kept files PATH again.
    RescanPlugins { path: Vec<String> },
    /// Take photos of plugins' windows: each is opened briefly, out of sight.
    /// Without paths, of every kept plugin that has none.
    TakePhotos { path: Vec<String> },
    /// Stop taking photos.
    StopPhotos,
    /// Count which plugins the music projects in these folders use (the files are only read).
    LearnProjects {
        #[arg(required = true)]
        folder: Vec<String>,
    },
    /// Load plugin ID from the CLAP file or VST3 bundle PATH onto insert bus BUS (a slot id), in place of an effect that is there.
    LoadPlugin {
        bus: u32,
        path: String,
        id: String,
        /// Another effect of the bus's chain, by its key (see `chain`); default: the first.
        #[arg(long, value_name = "KEY")]
        fx: Option<u32>,
    },
    /// Load the built-in effect NAME onto insert bus BUS (a slot id), in place of an effect that is there.
    LoadBuiltin {
        bus: u32,
        name: String,
        /// Another effect of the bus's chain, by its key (see `chain`); default: the first.
        #[arg(long, value_name = "KEY")]
        fx: Option<u32>,
    },
    /// Take an effect off insert bus BUS.
    UnloadPlugin {
        bus: u32,
        /// Another effect of the bus's chain, by its key (see `chain`); default: the first.
        #[arg(long, value_name = "KEY")]
        fx: Option<u32>,
    },
    /// Open the editor of a plugin on insert bus BUS.
    ShowEditor {
        bus: u32,
        /// Another effect of the bus's chain, by its key (see `chain`); default: the first.
        #[arg(long, value_name = "KEY")]
        fx: Option<u32>,
    },
    /// Close the editor of a plugin on insert bus BUS.
    HideEditor {
        bus: u32,
        /// Another effect of the bus's chain, by its key (see `chain`); default: the first.
        #[arg(long, value_name = "KEY")]
        fx: Option<u32>,
    },
    /// Show the effects on insert bus BUS, in order, with their keys.
    Chain { bus: u32 },
    /// Add the built-in effect NAME to insert bus BUS's chain.
    InsertEffect {
        bus: u32,
        name: String,
        /// Its place in the chain, 1 being the first (default: last).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        at: Option<u32>,
    },
    /// Add plugin ID from the CLAP file or VST3 bundle PATH to insert bus BUS's chain.
    InsertPlugin {
        bus: u32,
        path: String,
        id: String,
        /// Its place in the chain, 1 being the first (default: last).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        at: Option<u32>,
    },
    /// Move the effect with key KEY to place AT in its chain, 1 being the first.
    MoveEffect {
        bus: u32,
        key: u32,
        #[arg(value_parser = clap::value_parser!(u32).range(1..))]
        at: u32,
    },
    /// Bypass the effect with key KEY, or bring it back (`--off`).
    Bypass {
        bus: u32,
        key: u32,
        /// Not bypassed.
        #[arg(long)]
        off: bool,
    },
    /// Copy the effect with key KEY, with its settings, into the chain of bus TO.
    CopyEffect {
        bus: u32,
        key: u32,
        to: u32,
        /// Its place in the chain, 1 being the first (default: last).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        at: Option<u32>,
    },
    /// Move the effect with key KEY, running as it is, into the chain of bus TO.
    MoveEffectTo {
        bus: u32,
        key: u32,
        to: u32,
        /// Its place in the chain, 1 being the first (default: last).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        at: Option<u32>,
    },
    /// Take the effect with key KEY out of its chain onto a new bus of its own
    /// called NAME, running as it is. With --route it is put into that route.
    ExtractEffect {
        bus: u32,
        key: u32,
        name: String,
        /// A route it is put into, as IN:OUT (more than once for more).
        #[arg(long = "route", value_name = "IN:OUT", value_parser = parse_route)]
        routes: Vec<(u32, u32)>,
        /// Input channels that go into it.
        #[arg(long, value_delimiter = ',')]
        from: Vec<u32>,
        /// Output channels it goes to.
        #[arg(long, value_delimiter = ',')]
        to: Vec<u32>,
    },
    /// Choose which notes play the effects of insert bus BUS; with no option:
    /// every keyboard, all keys. `chain` shows it.
    NoteInput {
        bus: u32,
        /// Only this MIDI input, by its name (see `midi`).
        #[arg(long)]
        device: Option<String>,
        /// Only this MIDI channel.
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=16))]
        channel: Option<u8>,
        /// The lowest key (0 to 127; 60 is middle C).
        #[arg(long, value_parser = clap::value_parser!(u8).range(..=127))]
        low: Option<u8>,
        /// The highest key (0 to 127).
        #[arg(long, value_parser = clap::value_parser!(u8).range(..=127))]
        high: Option<u8>,
        /// Semitones added to each key (-48 to 48).
        #[arg(long, allow_negative_numbers = true, default_value_t = 0)]
        transpose: i8,
        /// No notes at all.
        #[arg(long)]
        off: bool,
    },
    /// Let go of every note and pedal on every bus and stop the soundboard.
    Panic,
    /// Take every effect off insert bus BUS.
    ClearChain { bus: u32 },
    /// List effect presets, or only those for EFFECT (a built-in's name or a plugin's id).
    Presets { effect: Option<String> },
    /// Save an effect's settings as preset NAME.
    SavePreset {
        bus: u32,
        name: String,
        /// Another effect of the bus's chain, by its key (see `chain`); default: the first.
        #[arg(long, value_name = "KEY")]
        fx: Option<u32>,
    },
    /// Give an effect the settings of preset NAME for its type.
    LoadPreset {
        bus: u32,
        name: String,
        /// Another effect of the bus's chain, by its key (see `chain`); default: the first.
        #[arg(long, value_name = "KEY")]
        fx: Option<u32>,
    },
    /// Delete your preset NAME for EFFECT.
    DeletePreset { effect: String, name: String },
    /// List the presets for whole chains.
    ChainPresets,
    /// Save insert bus BUS's whole chain as preset NAME.
    SaveChain { bus: u32, name: String },
    /// Replace insert bus BUS's whole chain with preset NAME.
    LoadChain { bus: u32, name: String },
    /// Delete your chain preset NAME.
    DeleteChain { name: String },
    /// List the scenes.
    Scenes,
    /// Save the current routes and plugin settings as scene NAME.
    SaveScene {
        name: String,
        /// Seconds recalling it takes to glide there (0 to 10).
        #[arg(long, default_value_t = 0.0)]
        morph: f64,
    },
    /// Glide to scene NAME.
    RecallScene { name: String },
    /// Delete scene NAME.
    DeleteScene { name: String },
    /// Show MIDI inputs and bindings.
    Midi,
    /// List the saved MIDI rigs.
    Rigs,
    /// List the Luau scripts and their status.
    Scripts,
    /// List the other Confluence engines found on the network.
    Peers,
    /// Store the Luau script in FILE as NAME (and start it, unless --disabled).
    SetScript {
        name: String,
        file: std::path::PathBuf,
        #[arg(long)]
        disabled: bool,
    },
    /// Delete script NAME.
    DeleteScript { name: String },
    /// Colour slot SLOT's device: #rrggbb, or `default`.
    SetColor {
        slot: u32,
        #[arg(value_parser = parse_color)]
        color: ColorArg,
    },
    /// The next CC that arrives binds to the gain of route IN → OUT.
    LearnMidi { input: u32, output: u32 },
    /// The next key, controller or program change starts action list LIST
    /// (none: stop waiting for one).
    LearnTrigger { list: Option<String> },
    /// Handle a MIDI message as if DEVICE sent it (bytes in decimal or 0x hex).
    InjectMidi {
        device: String,
        #[arg(value_parser = parse_byte, num_args = 1..=3)]
        bytes: Vec<u8>,
    },
    /// Set parameter PARAM of the plugin on insert bus BUS.
    SetParam {
        bus: u32,
        param: u32,
        #[arg(allow_negative_numbers = true)]
        value: f64,
        /// Another effect of the bus's chain, by its key (see `chain`); default: the first.
        #[arg(long, value_name = "KEY")]
        fx: Option<u32>,
    },
    /// Show the engine's master clock, rate, block, DSP load and xruns.
    Status,
    /// Take back the last change to the desk.
    Undo,
    /// Make the change last taken back again.
    Redo,
    /// Choose whether recalling a scene makes and removes routes, or only sets the ones there are.
    SceneRoutes {
        name: String,
        #[arg(value_enum)]
        restore: OnOff,
    },
    /// Set the channels no scene recall touches (none: clears them).
    RecallSafe {
        #[arg(long, value_delimiter = ',')]
        inputs: Vec<u32>,
        #[arg(long, value_delimiter = ',')]
        outputs: Vec<u32>,
    },
    /// Show the settings the engine starts with, and those it runs with now.
    EngineSettings,
    /// Set the internal clock's rate and block for the next start; with --lan,
    /// network audio and pairing reach other computers.
    SetEngineSettings {
        rate: u32,
        block: u32,
        #[arg(long)]
        lan: bool,
    },
    /// Show the plugin delay compensation now applied, in frames.
    Latency,
    /// Follow every change to routes, slots and devices live, with a status line each second.
    Watch,
    /// List the fixed positions (VASIO A-H, ASIO 1-8, ...) and what each holds.
    Positions,
    /// Put device NAME of KIND in position POS (`fill asio:2 asio "MOTU Gen 5"`); a filled one is swapped.
    Fill {
        #[arg(value_parser = parse_pos)]
        pos: PosId,
        kind: Kind,
        name: String,
    },
    /// Empty position POS: its device is closed and its routes removed.
    Clear {
        #[arg(value_parser = parse_pos)]
        pos: PosId,
    },
    /// Switch position POS off: its device is closed, its channels and routes kept.
    Off {
        #[arg(value_parser = parse_pos)]
        pos: PosId,
    },
    /// Switch position POS back on.
    On {
        #[arg(value_parser = parse_pos)]
        pos: PosId,
    },
    /// Turn VASIO LETTER on (with the DAW's inputs x outputs, e.g. 16x4) or off.
    Vasio {
        #[arg(value_parser = parse_vasio_letter)]
        letter: PosId,
        state: OnOff,
        #[arg(value_parser = parse_shape)]
        shape: Option<(u32, u32)>,
    },
    /// The master clock from the next start: an ASIO position (`asio:1`) or `internal`.
    Master {
        #[arg(value_parser = parse_master)]
        pos: MasterArg,
    },
    /// Show every slot channel's level once.
    Meters,
    /// Reset the latched clip indicators.
    ClearClip,
    /// Give slot SLOT's device a custom name (or with --in N / --out N one of
    /// its channels); --clear removes it.
    Name {
        slot: u32,
        #[arg(long = "in", value_parser = parse_channel, conflicts_with = "output")]
        input: Option<u32>,
        #[arg(long = "out", value_parser = parse_channel)]
        output: Option<u32>,
        #[arg(long, conflicts_with = "text")]
        clear: bool,
        #[arg(required_unless_present = "clear")]
        text: Option<String>,
    },
    /// List the custom names given to devices and channels.
    Names,
    /// Create a tap on CHANNELS engine channels from FIRST (`in`: input rows,
    /// device inputs and bus returns; `out`: output columns, the mix to devices).
    Tap {
        #[arg(value_parser = parse_tap_source)]
        source: TapSource,
        first: u32,
        channels: u32,
        /// Ring size in frames (default: 4 engine blocks; at most a few seconds).
        #[arg(long, conflicts_with = "ms")]
        frames: Option<u32>,
        /// Ring size in milliseconds (default: 4 engine blocks; at most a few seconds).
        #[arg(long)]
        ms: Option<u32>,
    },
    /// Remove tap ID.
    Untap { id: u32 },
    /// List taps.
    Taps,
    /// Show each tap's ring size and how many blocks it dropped.
    TapStats,
    /// Start pairing with the engine at ADDRESS (ip:port); both ends then approve.
    Pair { address: String },
    /// Approve the pairing with ADDRESS for the peer whose key is KEY (64 hex
    /// digits, as `pairings` shows it) after comparing its fingerprint.
    Approve {
        address: String,
        #[arg(value_parser = parse_key)]
        key: [u8; 32],
    },
    /// Refuse the pairing with ADDRESS.
    Deny { address: String },
    /// List pairings waiting for a person.
    Pairings,
    /// List peers both ends approved.
    Paired,
    /// Forget a paired peer by its key (64 hex digits).
    Unpair {
        #[arg(value_parser = parse_key)]
        peer: [u8; 32],
    },
    /// Show this engine's own fingerprint and where pairing reaches it.
    Identity,
    /// Answer first-contact pairing requests for SECONDS (default 120; 0 closes).
    PairWindow { seconds: Option<u32> },
    /// Write the whole setup (devices, routes, scenes, scripts) to FILE as one
    /// versioned JSON bundle.
    Backup {
        file: std::path::PathBuf,
        /// The engine's data directory (default: %LOCALAPPDATA%\Confluence).
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Restore a setup from a backup FILE (stop the engine first); --dry-run
    /// prints the diff and writes nothing.
    Restore {
        file: std::path::PathBuf,
        /// Show what would change and write nothing.
        #[arg(long)]
        dry_run: bool,
        /// The engine's data directory (default: %LOCALAPPDATA%\Confluence).
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
}

fn parse_key(s: &str) -> Result<[u8; 32], String> {
    let s = s.trim();
    if s.len() != 64 {
        return Err(format!("{s}: expected 64 hex digits"));
    }
    let mut key = [0u8; 32];
    for (i, b) in key.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|e| format!("{s}: {e}"))?;
    }
    Ok(key)
}

fn parse_tap_source(s: &str) -> Result<TapSource, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "in" | "input" | "inputs" => Ok(TapSource::Inputs),
        "out" | "output" | "outputs" => Ok(TapSource::Outputs),
        _ => Err(format!("{s}: expected in or out")),
    }
}

/// A route as `IN:OUT`, by the engine's channels.
fn parse_route(s: &str) -> Result<(u32, u32), String> {
    let (i, o) = s.split_once(':').ok_or_else(|| format!("{s}: expected IN:OUT, e.g. 0:8"))?;
    let n = |t: &str| t.trim().parse::<u32>().map_err(|e| format!("{s}: {e}"));
    Ok((n(i)?, n(o)?))
}

/// A channel number as typed (1-based), as an index.
fn parse_channel(s: &str) -> Result<u32, String> {
    match s.trim().parse::<u32>() {
        Ok(n) if n >= 1 => Ok(n - 1),
        _ => Err(format!("{s}: channels are numbered from 1")),
    }
}

/// Every custom name, device by device.
fn render_names(slots: &[confluence_api::SlotState]) -> String {
    let mut lines = Vec::new();
    for s in slots {
        let mut mine = Vec::new();
        if let Some(l) = &s.label {
            mine.push(format!("#{} {}: {l}", s.id, s.name));
        }
        for (dir, labels, names) in
            [("in", &s.input_labels, &s.input_names), ("out", &s.output_labels, &s.output_names)]
        {
            for (i, l) in labels.iter().enumerate() {
                if let Some(l) = l {
                    let device = names.get(i).map(String::as_str).unwrap_or("");
                    mine.push(format!("  #{} {dir} {} ({device}): {l}", s.id, i + 1));
                }
            }
        }
        lines.extend(mine);
    }
    if lines.is_empty() {
        "no custom names".into()
    } else {
        lines.join("\n")
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum OnOff {
    On,
    Off,
}

/// `master` argument: an ASIO position, or `None` for the internal clock.
#[derive(Clone, Copy, Debug)]
struct MasterArg(Option<PosId>);

fn parse_pos(s: &str) -> Result<PosId, String> {
    s.parse::<PosId>().map_err(|e| format!("{s}: {e}"))
}

fn parse_vasio_letter(s: &str) -> Result<PosId, String> {
    parse_pos(&format!("vasio:{}", s.trim().to_ascii_uppercase()))
}

/// `IxO` as the DAW sees it (16x4: 16 inputs, 4 outputs), as the engine's
/// (inputs, outputs): the DAW's outputs are the engine's inputs.
fn parse_shape(s: &str) -> Result<(u32, u32), String> {
    let (i, o) = s.split_once(['x', 'X']).ok_or_else(|| format!("{s}: expected INxOUT, e.g. 8x8"))?;
    let n = |t: &str| t.trim().parse::<u32>().map_err(|e| format!("{s}: {e}"));
    Ok((n(o)?, n(i)?))
}

fn parse_master(s: &str) -> Result<MasterArg, String> {
    if s.eq_ignore_ascii_case("internal") {
        return Ok(MasterArg(None));
    }
    parse_pos(s).map(|p| MasterArg(Some(p)))
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Asio,
    WasapiOut,
    WasapiIn,
    WasapiLoop,
    App,
    Vasio,
    Vaio,
    NetOut,
    NetIn,
    /// A VBAN stream to an address (not encrypted).
    VbanOut,
    /// A VBAN stream from an address (not encrypted).
    VbanIn,
}

impl From<Kind> for DeviceKind {
    fn from(k: Kind) -> Self {
        match k {
            Kind::Asio => DeviceKind::Asio,
            Kind::WasapiOut => DeviceKind::WasapiRender,
            Kind::WasapiIn => DeviceKind::WasapiCapture,
            Kind::WasapiLoop => DeviceKind::WasapiLoopback,
            Kind::App => DeviceKind::AppCapture,
            Kind::Vasio => DeviceKind::Vasio,
            Kind::Vaio => DeviceKind::Vaio,
            Kind::NetOut => DeviceKind::NetSend,
            Kind::NetIn => DeviceKind::NetReceive,
            Kind::VbanOut => DeviceKind::VbanSend,
            Kind::VbanIn => DeviceKind::VbanReceive,
        }
    }
}

impl Cmd {
    fn to_command(&self) -> Command {
        match *self {
            Cmd::Set { input, output, gain, mute, invert } => {
                Command::SetPoint { input, output, gain_db: gain, mute, invert }
            }
            Cmd::Remove { input, output } => Command::RemovePoint { input, output },
            Cmd::Points => Command::ListPoints,
            Cmd::Slots => Command::ListSlots,
            Cmd::Health => Command::Health,
            Cmd::Shutdown => Command::Shutdown,
            Cmd::Devices => Command::ListDevices,
            Cmd::AddDevice { kind, ref name } => Command::AddDevice { kind: kind.into(), name: name.clone() },
            Cmd::RemoveSlot { id } => Command::RemoveSlot { id },
            Cmd::AddBus { ref name, channels } => {
                Command::AddBus { name: name.clone(), channels, first_input: None, first_output: None }
            }
            Cmd::Plugins => Command::ListPlugins,
            Cmd::Library => Command::GetLibrary,
            Cmd::KeepPlugin { ref path } => choose(path, Keep::Kept),
            Cmd::RestPlugin { ref path } => choose(path, Keep::Resting),
            Cmd::RescanPlugins { ref path } => Command::RescanPlugins { paths: path.clone() },
            Cmd::TakePhotos { ref path } => Command::TakePhotos { paths: path.clone() },
            Cmd::StopPhotos => Command::StopPhotos,
            Cmd::LearnProjects { ref folder } => Command::LearnFromProjects { folders: folder.clone() },
            Cmd::LoadPlugin { bus, ref path, ref id, fx } => {
                Command::LoadPlugin { bus: effect(bus, fx), path: path.clone(), plugin_id: id.clone() }
            }
            Cmd::LoadBuiltin { bus, ref name, fx } => Command::LoadBuiltin { bus: effect(bus, fx), name: name.clone() },
            Cmd::UnloadPlugin { bus, fx } => Command::UnloadPlugin { bus: effect(bus, fx) },
            Cmd::ShowEditor { bus, fx } => Command::ShowEditor { bus: effect(bus, fx) },
            Cmd::Chain { .. } => Command::Subscribe,
            Cmd::InsertEffect { bus, ref name, at } => Command::InsertEffect {
                bus: BusRef::Id(bus),
                position: place(at),
                source: EffectSource::Builtin { name: name.clone() },
                key: None,
            },
            Cmd::InsertPlugin { bus, ref path, ref id, at } => Command::InsertEffect {
                bus: BusRef::Id(bus),
                position: place(at),
                source: EffectSource::Plugin { path: path.clone(), plugin_id: id.clone() },
                key: None,
            },
            Cmd::MoveEffect { bus, key, at } => {
                Command::MoveEffect { bus: BusRef::IdFx(bus, key), position: place(Some(at)) }
            }
            Cmd::Bypass { bus, key, off } => Command::SetEffectBypass { bus: BusRef::IdFx(bus, key), bypass: !off },
            Cmd::CopyEffect { bus, key, to, at } => {
                Command::CopyEffect { from: BusRef::IdFx(bus, key), to: BusRef::Id(to), position: place(at) }
            }
            Cmd::MoveEffectTo { bus, key, to, at } => {
                Command::MoveEffectTo { effect: BusRef::IdFx(bus, key), to: BusRef::Id(to), position: place(at) }
            }
            Cmd::ExtractEffect { bus, key, ref name, ref routes, ref from, ref to } => Command::ExtractEffect {
                effect: BusRef::IdFx(bus, key),
                routes: routes.clone(),
                from: from.clone(),
                to: to.clone(),
                name: name.clone(),
            },
            Cmd::NoteInput { bus, ref device, channel, low, high, transpose, off } => {
                let input = NoteInput {
                    device: device.clone(),
                    channel,
                    low: low.unwrap_or(0),
                    high: high.unwrap_or(127),
                    transpose,
                    off,
                };
                let input = Some(input).filter(|i| *i != NoteInput::default());
                Command::SetNoteInput { bus: BusRef::Id(bus), input }
            }
            Cmd::Panic => Command::Panic,
            Cmd::ClearChain { bus } => Command::ClearChain { bus: BusRef::Id(bus) },
            Cmd::Presets { ref effect } => Command::ListEffectPresets { effect: effect.clone() },
            Cmd::SavePreset { bus, ref name, fx } => {
                Command::SaveEffectPreset { bus: effect(bus, fx), name: name.clone() }
            }
            Cmd::LoadPreset { bus, ref name, fx } => {
                Command::LoadEffectPreset { bus: effect(bus, fx), name: name.clone() }
            }
            Cmd::DeletePreset { ref effect, ref name } => {
                Command::DeleteEffectPreset { effect: effect.clone(), name: name.clone() }
            }
            Cmd::ChainPresets => Command::ListChainPresets,
            Cmd::SaveChain { bus, ref name } => Command::SaveChainPreset { bus: BusRef::Id(bus), name: name.clone() },
            Cmd::LoadChain { bus, ref name } => Command::LoadChainPreset { bus: BusRef::Id(bus), name: name.clone() },
            Cmd::DeleteChain { ref name } => Command::DeleteChainPreset { name: name.clone() },
            Cmd::Scenes => Command::ListScenes,
            Cmd::SaveScene { ref name, morph } => {
                Command::SaveScene { name: name.clone(), morph_ms: (morph.clamp(0.0, 10.0) * 1000.0).round() as u32 }
            }
            Cmd::RecallScene { ref name } => Command::RecallScene { name: name.clone() },
            Cmd::DeleteScene { ref name } => Command::DeleteScene { name: name.clone() },
            Cmd::Midi | Cmd::Scripts | Cmd::Peers => Command::Subscribe,
            Cmd::Rigs => Command::ListRigs,
            // Reads a file: see `script_command`.
            Cmd::SetScript { ref name, .. } => {
                Command::SetScript { name: name.clone(), source: String::new(), enabled: false }
            }
            Cmd::DeleteScript { ref name } => Command::DeleteScript { name: name.clone() },
            Cmd::SetColor { slot, color } => Command::SetSlotColor { id: slot, color: color.0 },
            Cmd::LearnMidi { input, output } => Command::LearnMidi { input, output },
            Cmd::LearnTrigger { ref list } => Command::LearnTrigger { list: list.clone() },
            Cmd::InjectMidi { ref device, ref bytes } => {
                Command::InjectMidi { device: device.clone(), bytes: bytes.clone() }
            }
            Cmd::HideEditor { bus, fx } => Command::HideEditor { bus: effect(bus, fx) },
            Cmd::SetParam { bus, param, value, fx } => Command::SetParam { bus: effect(bus, fx), param, value },
            Cmd::Status => Command::Status,
            Cmd::Undo => Command::Undo,
            Cmd::Redo => Command::Redo,
            Cmd::SceneRoutes { ref name, restore } => {
                Command::SetSceneRoutes { name: name.clone(), restore: matches!(restore, OnOff::On) }
            }
            Cmd::RecallSafe { ref inputs, ref outputs } => Command::SetRecallSafe {
                safe: confluence_api::RecallSafe { inputs: inputs.clone(), outputs: outputs.clone() },
            },
            Cmd::EngineSettings => Command::GetEngineSettings,
            Cmd::SetEngineSettings { rate, block, lan } => {
                Command::SetEngineSettings { settings: confluence_api::EngineSettings { rate, block, lan } }
            }
            Cmd::Latency => Command::Latency,
            Cmd::Watch | Cmd::Positions => Command::Subscribe,
            Cmd::Fill { pos, kind, ref name } => Command::FillPosition { pos, kind: kind.into(), name: name.clone() },
            Cmd::Clear { pos } => Command::ClearPosition { pos },
            Cmd::Off { pos } => Command::SetEnabled { pos, on: false },
            Cmd::On { pos } => Command::SetEnabled { pos, on: true },
            Cmd::Vasio { letter, state, shape } => {
                let on = matches!(state, OnOff::On);
                Command::SetVirtual { pos: letter, on, shape: shape.filter(|_| on) }
            }
            Cmd::Master { pos } => Command::SetMaster { pos: pos.0 },
            Cmd::Meters => Command::SubscribeMeters,
            Cmd::ClearClip => Command::ClearClip,
            Cmd::Name { slot, input, output, clear, ref text } => Command::SetSlotLabel {
                id: slot,
                channel: input
                    .map(|index| confluence_api::ChannelRef { input: true, index })
                    .or(output.map(|index| confluence_api::ChannelRef { input: false, index })),
                name: if clear { None } else { text.clone() },
            },
            Cmd::Names => Command::Subscribe,
            Cmd::Tap { source, first, channels, frames, ms } => {
                match frames.map(TapCapacity::Frames).or(ms.map(TapCapacity::Millis)) {
                    Some(capacity) => Command::CreateTapSized { source, first, channels, capacity },
                    None => Command::CreateTap { source, first, channels },
                }
            }
            Cmd::Untap { id } => Command::RemoveTap { id },
            Cmd::Taps => Command::ListTaps,
            Cmd::TapStats => Command::ListTapStats,
            Cmd::Pair { ref address } => Command::StartPairing { address: address.clone() },
            Cmd::Approve { ref address, key } => Command::ApprovePairing { address: address.clone(), peer: key },
            Cmd::Deny { ref address } => Command::DenyPairing { address: address.clone() },
            Cmd::Pairings => Command::ListPairings,
            Cmd::Paired => Command::ListPaired,
            Cmd::Unpair { peer } => Command::Unpair { peer },
            Cmd::Identity => Command::Identity,
            Cmd::PairWindow { seconds } => Command::OpenPairingWindow { seconds: seconds.unwrap_or(120) },
            // Handled locally in `main`: they touch the engine's files, not a running engine.
            Cmd::Backup { .. } | Cmd::Restore { .. } => Command::Status,
        }
    }
}

/// `set-script`: the command with the file's contents.
fn script_command(cmd: &Cmd) -> Result<Command, String> {
    match cmd {
        Cmd::SetScript { name, file, disabled } => {
            let source = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
            Ok(Command::SetScript { name: name.clone(), source, enabled: !disabled })
        }
        other => Ok(other.to_command()),
    }
}

/// One line per position, from a state snapshot.
fn render_positions(positions: &[confluence_api::PositionState]) -> String {
    if positions.is_empty() {
        return "no positions (an engine older than API 10?)".into();
    }
    positions
        .iter()
        .map(|p| {
            let status = match p.status {
                PositionStatus::Empty => "Empty".to_string(),
                PositionStatus::Filled { online: true } => "Filled".into(),
                PositionStatus::Filled { online: false } => "Filled (offline)".into(),
                PositionStatus::Off | PositionStatus::Disabled => "Off".into(),
                PositionStatus::On { online } => match (&p.daw, online) {
                    (Some(daw), _) => format!("On (DAW: {daw})"),
                    (None, true) => "On (connected)".into(),
                    (None, false) => "On".into(),
                },
            };
            let mut line = format!("{:<10} {status}", p.pos.to_string());
            if let Some(d) = p.device.as_ref().filter(|_| !p.pos.group.is_virtual()) {
                line.push_str(&format!("  {}", d.name));
            }
            if let Some((i, o)) = p.shape {
                line.push_str(&format!("  {o}x{i}")); // as the DAW sees it
            }
            if !p.slots.is_empty() {
                line.push_str(&format!("  slots {:?}", p.slots));
            }
            if p.master {
                line.push_str("  MASTER");
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every slot channel's level as a text bar (-60 to 0 dB), from one meter frame.
fn render_meters(s: &confluence_api::State, f: &confluence_api::MeterFrame) -> String {
    let bar = |b: u8| {
        let db = confluence_api::byte_db(b);
        let filled = if db.is_finite() { (((db + 60.0) / 6.0).round().clamp(0.0, 10.0)) as usize } else { 0 };
        let text = if db.is_finite() { format!("{db:6.1}") } else { "  -inf".into() };
        format!("{}{} {text}", "\u{2588}".repeat(filled), "\u{2591}".repeat(10 - filled))
    };
    let mut lines = Vec::new();
    for slot in &s.slots {
        for k in 0..slot.inputs {
            let i = (slot.first_input + k).checked_sub(f.first_input).map(|i| i as usize);
            let peak = i.and_then(|i| f.inputs.get(i)).map_or(0, |m| m[0]);
            lines.push(format!("#{} in {} {}", slot.id, k + 1, bar(peak)));
        }
        for k in 0..slot.outputs {
            let o = (slot.first_output + k).checked_sub(f.first_output).map(|o| o as usize);
            let peak = o.and_then(|o| f.outputs.get(o)).map_or(0, |m| m[0]);
            lines.push(format!("#{} out {} {}", slot.id, k + 1, bar(peak)));
        }
    }
    if lines.is_empty() {
        return "no slots".into();
    }
    lines.join("\n")
}

/// Subscribes with meters and prints the first frame.
#[cfg(windows)]
fn meters(pipe: &str) -> ExitCode {
    use std::time::Duration;

    use confluence_client::Subscription;

    let (state, mut sub) = match Subscription::connect_with_meters(pipe, Duration::from_secs(2)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot subscribe to engine on pipe '{pipe}': {e}");
            return ExitCode::FAILURE;
        }
    };
    loop {
        match sub.recv() {
            Ok(Event::Meters(f)) => {
                println!("{}", render_meters(&state, &f));
                return ExitCode::SUCCESS;
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("engine stream ended: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
}

/// The engines found on the network.
fn render_peers(peers: &[confluence_api::Peer]) -> String {
    if peers.is_empty() {
        return "no other engines found".into();
    }
    peers.iter().map(|p| format!("{}  {}:{}", p.name, p.address, p.port)).collect::<Vec<_>>().join("\n")
}

/// Scripts and their status, from a state snapshot.
fn render_scripts(s: &confluence_api::State) -> String {
    if s.scripts.is_empty() {
        return "no scripts".into();
    }
    s.scripts
        .iter()
        .map(|sc| {
            let status = match &sc.status {
                confluence_api::ScriptStatus::Running => "running".to_string(),
                confluence_api::ScriptStatus::Disabled => "disabled".to_string(),
                confluence_api::ScriptStatus::Stopped(why) => format!("stopped: {why}"),
            };
            format!("{}  {status}", sc.name)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// MIDI inputs, bindings and learn, from a state snapshot.
fn render_midi(s: &confluence_api::State) -> String {
    let mut lines = vec![if s.midi_inputs.is_empty() {
        "MIDI inputs: none".to_string()
    } else {
        format!("MIDI inputs: {}", s.midi_inputs.join(", "))
    }];
    if s.midi_bindings.is_empty() {
        lines.push("no bindings".into());
    }
    for b in &s.midi_bindings {
        lines.push(format!("CC {} ch {} {} -> in {} out {}", b.cc, b.channel, b.device, b.input, b.output));
    }
    if let Some((i, o)) = s.midi_learning {
        lines.push(format!("learning: in {i} -> out {o}"));
    }
    lines.join("\n")
}

/// A colour argument: `None` for the default.
#[derive(Clone, Copy, Debug)]
struct ColorArg(Option<confluence_api::Rgb>);

/// `#rrggbb` (the `#` is optional), or `default`.
fn parse_color(s: &str) -> Result<ColorArg, String> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("default") {
        return Ok(ColorArg(None));
    }
    let hex = t.strip_prefix('#').unwrap_or(t);
    let bad = || format!("{s}: give a colour as #rrggbb, or default");
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| bad());
    Ok(ColorArg(Some([byte(0)?, byte(2)?, byte(4)?])))
}

/// A byte given as decimal or `0x` hex.
fn parse_byte(s: &str) -> Result<u8, String> {
    let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u8::from_str_radix(hex, 16),
        None => s.parse(),
    };
    r.map_err(|e| format!("{s}: {e}"))
}

/// The effect with this key on a bus, or its first.
fn effect(bus: u32, key: Option<u32>) -> BusRef {
    key.map_or(BusRef::Id(bus), |key| BusRef::IdFx(bus, key))
}

/// A place in a chain as people count (from 1) as the API does; none: last.
fn place(at: Option<u32>) -> u32 {
    at.map_or(u32::MAX, |n| n.saturating_sub(1))
}

/// The effects of a bus in order, one per line.
fn render_chain(chains: &[BusChain], playing: &Playing, bus: u32) -> String {
    let Some(c) = chains.iter().find(|c| c.bus == bus) else { return format!("no effects on bus #{bus}") };
    let effects = c.effects.iter().enumerate().map(|(i, e)| {
        let bypassed = if e.bypassed { "  bypassed" } else { "" };
        let p = &e.plugin;
        let instrument = if playing.is_instrument(bus, e.key) { "  instrument" } else { "" };
        format!("{}. {}  key {}  {:?}  {} frames{instrument}{bypassed}", i + 1, p.info.name, e.key, p.status, p.latency)
    });
    let notes = playing.input(bus).map(|i| format!("played by {}", notes_line(i)));
    effects.chain([format!("latency {} frames", c.latency)]).chain(notes).collect::<Vec<_>>().join("\n")
}

/// Which notes a bus takes, in a few words.
fn notes_line(i: &NoteInput) -> String {
    if i.off {
        return "nothing".into();
    }
    let mut line = i.device.clone().unwrap_or_else(|| "every keyboard".into());
    if let Some(c) = i.channel {
        line.push_str(&format!(", channel {c}"));
    }
    line.push_str(&format!(", keys {} to {}", i.low, i.high));
    if i.transpose != 0 {
        line.push_str(&format!(", {:+} semitones", i.transpose));
    }
    line
}

fn origin(factory: bool) -> &'static str {
    if factory {
        "  (factory)"
    } else {
        ""
    }
}

fn render(resp: &Response) -> String {
    match resp {
        Response::EffectAdded { key, .. } => format!("ok, key {key}"),
        Response::EffectPresets(p) if p.is_empty() => "no presets".into(),
        Response::EffectPresets(p) => {
            let lines = p.iter().map(|p| format!("{}: {}{}", p.effect, p.name, origin(p.factory)));
            lines.collect::<Vec<_>>().join("\n")
        }
        Response::ChainPresets(p) if p.is_empty() => "no chain presets".into(),
        Response::ChainPresets(p) => {
            let lines = p.iter().map(|p| format!("{}{}: {}", p.name, origin(p.factory), p.effects.join(" > ")));
            lines.collect::<Vec<_>>().join("\n")
        }
        Response::Ok => "ok".into(),
        Response::Scenes(s) if s.is_empty() => "no scenes".into(),
        Response::Scenes(s) => s
            .iter()
            .map(|s| {
                format!(
                    "{}  morph {:.1} s  {} routes  {} parameters",
                    s.name,
                    s.morph_ms as f64 / 1000.0,
                    s.routes,
                    s.params
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Response::Library(l) if l.plugins.is_empty() => "no CLAP or VST3 files in the plugin folders".into(),
        Response::Library(l) => l.plugins.iter().map(library_line).collect::<Vec<_>>().join("\n"),
        Response::Plugins(p) if p.is_empty() => "no CLAP or VST3 plugins found".into(),
        Response::Plugins(p) => p
            .iter()
            .map(|p| format!("{} ({}) {}  {}  {}", p.name, p.vendor, p.version, p.id, p.path))
            .collect::<Vec<_>>()
            .join("\n"),
        Response::Error(e) => format!("error: {e}"),
        Response::Points(points) if points.is_empty() => "no routes".into(),
        Response::Points(points) => points
            .iter()
            .map(|p| {
                let flags =
                    format!("{}{}", if p.mute { " muted" } else { "" }, if p.invert { " inverted" } else { "" });
                format!("in {:>4} -> out {:>4}  {:+6.1} dB{flags}", p.input, p.output, p.gain_db)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Response::Slots(slots) if slots.is_empty() => "no slots".into(),
        Response::Slots(slots) => slots
            .iter()
            .map(|s| {
                let status = if s.online { "" } else { "  OFFLINE" };
                format!(
                    "#{:<3} {:<24} {:?}  in {}+{}  out {}+{}{status}",
                    s.id, s.name, s.role, s.first_input, s.inputs, s.first_output, s.outputs
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Response::Health { blocks, slots, notices } => {
            let mut lines = vec![format!("engine blocks: {blocks}")];
            lines.extend(notices.iter().map(|n| format!("note: {n}")));
            lines.extend(slots.iter().map(|h| {
                let mut line = format!(
                    "#{:<3} xruns {}/{}  fill {:.0}/{:.0}  drift {:+.1} ppm  correction {:+.1} ppm",
                    h.id, h.underruns, h.overruns, h.fill_frames, h.target_frames, h.device_ppm, h.correction_ppm
                );
                if h.device_lost {
                    line.push_str("  DEVICE LOST");
                }
                if h.device_faults > 0 {
                    line.push_str(&format!("  {} faults", h.device_faults));
                }
                if h.attached == Some(false) {
                    line.push_str(&format!("  {}", h.idle_note.as_deref().unwrap_or("nothing attached")));
                }
                if h.driver_requests > 0 {
                    line.push_str(&format!("  {} driver requests", h.driver_requests));
                }
                if let Some(n) = h.net {
                    line.push_str(&format!(
                        "  net {} packets, {} lost, {} late, {} reordered",
                        n.packets, n.lost, n.late, n.reordered
                    ));
                }
                line
            }));
            lines.join("\n")
        }
        Response::Devices(devices) if devices.is_empty() => "no devices".into(),
        Response::Devices(devices) => devices
            .iter()
            .map(|d| format!("{:<10} {:<40} in {:>3}  out {:>3}", d.kind.prefix(), d.name, d.inputs, d.outputs))
            .collect::<Vec<_>>()
            .join("\n"),
        Response::SlotsAdded(ids) => {
            format!("added slot(s) {}", ids.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(", "))
        }
        Response::Added { ids, version } => format!(
            "added slot(s) {} (version {version})",
            ids.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(", ")
        ),
        Response::Applied { version } => format!("ok (version {version})"),
        Response::Snapshot(s) => {
            format!("state version {} ({} slots, {} points)", s.version, s.slots.len(), s.points.len())
        }
        Response::Event(e) => format!("{e:?}"),
        Response::Status(s) => render_status(s),
        Response::EngineSettings { saved, running } => {
            let line = |s: &confluence_api::EngineSettings| {
                let reach = if s.lan { "other computers" } else { "this computer only" };
                format!("{} Hz  {} frames  {reach}", s.rate, s.block)
            };
            if saved == running {
                line(saved)
            } else {
                format!("running     {}\nnext start  {}", line(running), line(saved))
            }
        }
        Response::Welcome(w) => format!(
            "engine API {} (speaks {}..{})  capabilities: {}",
            w.version,
            w.min_version,
            w.max_version,
            if w.capabilities.is_empty() {
                "none".into()
            } else {
                w.capabilities.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join(", ")
            }
        ),
        Response::Tap(t) => render_tap(t),
        Response::Taps(t) if t.is_empty() => "no taps".into(),
        Response::Taps(t) => t.iter().map(render_tap).collect::<Vec<_>>().join("\n"),
        Response::TapStats(s) if s.is_empty() => "no taps".into(),
        Response::TapStats(s) => s
            .iter()
            .map(|t| format!("#{} {} frames, {} blocks dropped", t.id, t.capacity_frames, t.dropped))
            .collect::<Vec<_>>()
            .join("\n"),
        Response::Pairings(p) if p.is_empty() => "no pairings".into(),
        Response::Pairings(p) => p
            .iter()
            .map(|r| format!("{}  {:?}  {}  peer {}", r.address, r.state, r.fingerprint, hex(&r.peer)))
            .collect::<Vec<_>>()
            .join("\n"),
        Response::FoundPeers(found) => render_peers(&found.iter().map(|f| f.peer.clone()).collect::<Vec<_>>()),
        Response::Paired(p) if p.is_empty() => "no paired peers".into(),
        Response::Paired(p) => {
            p.iter().map(|r| format!("{}  {}", hex(&r.peer), r.address)).collect::<Vec<_>>().join("\n")
        }
        Response::Identity(i) => format!(
            "fingerprint {}\nkey         {}\nnet         {}",
            i.fingerprint,
            hex(&i.public),
            i.net.as_deref().unwrap_or("off")
        ),
        Response::Latency { frames } => format!("{frames} frames"),
        Response::Rigs(r) if r.is_empty() => "no rigs".into(),
        Response::Rigs(r) => r
            .iter()
            .map(|x| format!("{}  {} bindings, {} curves, {} groups", x.name, x.bindings, x.curves, x.groups))
            .collect::<Vec<_>>()
            .join("\n"),
        Response::SoundPads(p) if p.is_empty() => "no sound pads".into(),
        Response::SoundPads(p) => p
            .iter()
            .map(|x| {
                format!(
                    "#{:<3} {:<20} {:<10} {:>+6.1} dB  pair {}{}",
                    x.id,
                    x.name,
                    x.mode.label(),
                    x.gain_db,
                    x.channel + 1,
                    if x.category.is_empty() { String::new() } else { format!("  [{}]", x.category) }
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// Bytes as lowercase hex (keys and fingerprints).
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn render_tap(t: &TapInfo) -> String {
    format!(
        "#{} {:?} {}..{} {} ({} ch){}",
        t.id,
        t.source,
        t.first,
        t.first + t.channels,
        t.name,
        t.channels,
        if t.attached { " attached" } else { "" }
    )
}

/// Windows gives a program's first thread 1 MB of stack, and reading this many
/// commands takes more than that in a build without optimisation.
#[cfg(windows)]
fn main() -> ExitCode {
    let run = std::thread::Builder::new().stack_size(8 << 20).spawn(run);
    run.ok().and_then(|t| t.join().ok()).unwrap_or(ExitCode::FAILURE)
}

#[cfg(windows)]
fn run() -> ExitCode {
    use std::time::Duration;

    use confluence_client::{default_pipe_name, Client};

    let cli = Cli::parse();
    // Backup and restore work on the engine's files, not through a running one.
    match &cli.command {
        Cmd::Backup { file, data_dir } => return backup(file, data_dir.clone()),
        Cmd::Restore { file, dry_run, data_dir } => return restore(file, *dry_run, data_dir.clone()),
        _ => {}
    }
    let pipe = cli.pipe.clone().unwrap_or_else(default_pipe_name);
    if matches!(cli.command, Cmd::Watch) {
        return watch(&pipe);
    }
    if matches!(cli.command, Cmd::Meters) {
        return meters(&pipe);
    }
    let mut client = match Client::connect(&pipe, Duration::from_secs(2)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cannot reach engine on pipe '{pipe}': {e}");
            return ExitCode::FAILURE;
        }
    };
    let command = match script_command(&cli.command) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    match client.call(command) {
        Ok(Response::Snapshot(s)) if matches!(cli.command, Cmd::Midi) => {
            println!("{}", render_midi(&s));
            ExitCode::SUCCESS
        }
        Ok(Response::Snapshot(s)) if matches!(cli.command, Cmd::Chain { .. }) => {
            let Cmd::Chain { bus } = cli.command else { return ExitCode::FAILURE };
            println!("{}", render_chain(&s.bus_chains, &s.playing, bus));
            ExitCode::SUCCESS
        }
        Ok(Response::Snapshot(s)) if matches!(cli.command, Cmd::Scripts) => {
            println!("{}", render_scripts(&s));
            ExitCode::SUCCESS
        }
        Ok(Response::Snapshot(s)) if matches!(cli.command, Cmd::Names) => {
            println!("{}", render_names(&s.slots));
            ExitCode::SUCCESS
        }
        Ok(Response::Snapshot(s)) if matches!(cli.command, Cmd::Positions) => {
            println!("{}", render_positions(&s.positions));
            ExitCode::SUCCESS
        }
        Ok(Response::Snapshot(s)) if matches!(cli.command, Cmd::Peers) => {
            println!("{}", render_peers(&s.peers));
            ExitCode::SUCCESS
        }
        Ok(resp) => {
            println!("{}", render(&resp));
            if matches!(resp, Response::Error(_)) {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("request failed: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The engine's data directory: `--data-dir`, else `%LOCALAPPDATA%\Confluence`
/// (the same default `confluence-engine` uses).
#[cfg(windows)]
fn data_dir(arg: Option<std::path::PathBuf>) -> std::path::PathBuf {
    arg.unwrap_or_else(|| {
        let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        base.join("Confluence")
    })
}

#[cfg(windows)]
fn backup(file: &std::path::Path, dir: Option<std::path::PathBuf>) -> ExitCode {
    match confluence_backup::backup(&data_dir(dir), file) {
        Ok(s) => {
            println!(
                "backed up to {} ({} devices, {} journal bytes, {} presets)",
                file.display(),
                s.devices,
                s.journal_bytes,
                s.presets
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("backup failed: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn restore(file: &std::path::Path, dry_run: bool, dir: Option<std::path::PathBuf>) -> ExitCode {
    match confluence_backup::restore(&data_dir(dir), file, dry_run) {
        Ok(confluence_backup::RestoreOutcome::Preview(d)) => {
            println!("{}", d.render());
            println!("dry run: nothing was written");
            ExitCode::SUCCESS
        }
        Ok(confluence_backup::RestoreOutcome::Restored(d)) => {
            println!("{}", d.render());
            println!("restored; the old files are kept as .previous");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("restore failed: {e}");
            ExitCode::FAILURE
        }
    }
}

fn render_status(s: &EngineStatus) -> String {
    format!(
        "master {}  {:.0} Hz  block {}  dsp {:.1}%  xruns {}  blocks {}",
        s.master,
        s.sample_rate,
        s.block,
        s.dsp_load * 100.0,
        s.xruns,
        s.blocks
    )
}

fn render_change(c: &Change) -> String {
    match c {
        Change::PositionsChanged(p) => format!("positions changed ({} positions)", p.len()),
        Change::PointSet(p) => format!(
            "route {} -> {} {:+.1} dB{}{}",
            p.input,
            p.output,
            p.gain_db,
            if p.mute { " muted" } else { "" },
            if p.invert { " inverted" } else { "" }
        ),
        Change::PointRemoved { input, output } => format!("route {input} -> {output} removed"),
        Change::SlotAdded(s) => format!("slot #{} {} added", s.id, s.name),
        Change::SlotChanged(s) => format!("slot #{} {} {}", s.id, s.name, if s.online { "online" } else { "offline" }),
        Change::SlotRemoved { id } => format!("slot #{id} removed"),
        Change::DevicesChanged(d) => format!("{} devices available", d.len()),
        Change::NoticesChanged(n) if n.is_empty() => "notices: none".into(),
        Change::NoticesChanged(n) => format!("notices: {}", n.join("; ")),
        Change::PluginsChanged(found, bad) => {
            format!("{} plugins found, {} failed the load check", found.len(), bad.len())
        }
        Change::LibraryChanged(l) => {
            let work = l.scanning.as_ref().map(|w| format!(", scanning {} of {}: {}", w.done, w.total, w.name));
            let work = work.unwrap_or_default();
            format!("plugin library: {} kept, {} resting, {} new{work}", l.kept, l.resting, l.undecided)
        }
        Change::BusPluginSet(p) => format!("bus #{}: {} {:?}", p.bus, p.info.name, p.status),
        Change::BusChainSet(c) => {
            let effects = c.effects.iter().map(|e| {
                let bypassed = if e.bypassed { " (bypassed)" } else { "" };
                format!("{}{bypassed}", e.plugin.info.name)
            });
            format!("bus #{}: chain {}", c.bus, effects.collect::<Vec<_>>().join(" > "))
        }
        Change::BusChainRemoved { bus } => format!("bus #{bus}: chain empty"),
        Change::EffectParamChanged { bus, key, id, text, .. } => {
            format!("bus #{bus} effect {key}: parameter {id} = {text}")
        }
        Change::BusControlsSet(c) => format!(
            "bus #{}: {} macros linked, {} modulators",
            c.bus,
            c.macros.iter().filter(|m| !m.links.is_empty()).count(),
            c.modulators.iter().flatten().count()
        ),
        Change::BusControlsRemoved { bus } => format!("bus #{bus}: no macros or modulators"),
        Change::MacroMoved { bus, index, value } => format!("bus #{bus}: macro {} at {value:.2}", index + 1),
        Change::ControlBindingsChanged(bindings, learning) => format!(
            "MIDI: {} controls on effects and macros{}",
            bindings.len(),
            if learning.is_some() { ", learning" } else { "" }
        ),
        Change::BusPluginRemoved { bus } => format!("bus #{bus}: plugin removed"),
        Change::MidiChanged(inputs, bindings, learning) => format!(
            "MIDI: {} inputs, {} bindings{}",
            inputs.len(),
            bindings.len(),
            learning.map(|(i, o)| format!(", learning {i} -> {o}")).unwrap_or_default()
        ),
        Change::ScriptsChanged(s) => format!("{} scripts", s.len()),
        Change::PeersChanged(p) => format!("{} engines on the network", p.len()),
        Change::ScenesChanged(s, current, morphing) => format!(
            "{} scenes, current: {}{}",
            s.len(),
            current.as_deref().unwrap_or("none"),
            if *morphing { " (morphing)" } else { "" }
        ),
        Change::ParamChanged { bus, id, text, .. } => format!("bus #{bus}: parameter {id} = {text}"),
        Change::WidgetsChanged(curves, groups) => {
            format!("widgets: {} curves, {} groups", curves.len(), groups.len())
        }
        Change::ActionsChanged(lists, setlist) => format!(
            "{} action lists, setlist: {} songs{}",
            lists.len(),
            setlist.songs.len(),
            match (&setlist.song, &setlist.part) {
                (Some(s), Some(p)) => format!(", at {s} / {p}"),
                _ => String::new(),
            }
        ),
        Change::MidiMonitorChanged(entries) => format!("MIDI monitor: {} messages", entries.len()),
        Change::MidiMonitorAppended(entries) => format!("MIDI monitor: {} new messages", entries.len()),
        Change::RigsChanged(rigs, current) => {
            format!("{} rigs, current: {}", rigs.len(), current.as_deref().unwrap_or("none"))
        }
        Change::ScriptletsChanged(scriptlets, chain) => {
            format!("{} scriptlets, chain of {}", scriptlets.len(), chain.len())
        }
        Change::TailChanged(t) => {
            format!("tail: {}, timeout {:.1} s", if t.enabled { "on" } else { "off" }, t.timeout_ms as f32 / 1000.0)
        }
        Change::SceneScopeChanged(routes, safe) => format!(
            "scenes restoring routes: {}; safe from recall: {} inputs, {} outputs",
            if routes.is_empty() { "none".into() } else { routes.join(", ") },
            safe.inputs.len(),
            safe.outputs.len()
        ),
        Change::HistoryChanged(undo, redo) => {
            format!("undo: {}; redo: {}", undo.as_deref().unwrap_or("nothing"), redo.as_deref().unwrap_or("nothing"))
        }
        Change::SoundPadsChanged(pads) => format!("soundboard: {} pads", pads.len()),
        Change::PlayingChanged(p) => format!(
            "{} instruments, {} buses with their own note input{}",
            p.instruments.len(),
            p.inputs.len(),
            p.learning.as_ref().map(|l| format!(", learning a trigger for {l}")).unwrap_or_default()
        ),
        Change::SoundPlayingChanged(playing) => format!("soundboard: {} playing", playing.len()),
        Change::DuckingChanged(d) => {
            format!("ducking: {}, {} dB on input {}", if d.enabled { "on" } else { "off" }, d.depth_db, d.first_input)
        }
    }
}

/// One line per change; telemetry is shown separately (once a second).
fn render_event(e: &Event) -> Option<String> {
    match e {
        Event::Meters(_) | Event::EffectMeters(_) | Event::Modulated(_) | Event::EffectLoads(_) | Event::Notes(_) => {
            None
        }
        Event::Changed { version, changes } => {
            Some(changes.iter().map(|c| format!("v{version}  {}", render_change(c))).collect::<Vec<_>>().join("\n"))
        }
        Event::Telemetry { .. } => None,
    }
}

/// Subscribes and prints changes as they come, plus a status line each second.
#[cfg(windows)]
fn watch(pipe: &str) -> ExitCode {
    use std::time::{Duration, Instant};

    use confluence_client::Subscription;

    let (state, mut sub) = match Subscription::connect(pipe, Duration::from_secs(2)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot subscribe to engine on pipe '{pipe}': {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("state version {}: {} slots, {} routes", state.version, state.slots.len(), state.points.len());
    println!("{}", render_status(&state.status));
    let mut last_status = Instant::now();
    loop {
        match sub.recv() {
            Ok(Event::Telemetry { status, .. }) => {
                if last_status.elapsed() >= Duration::from_secs(1) {
                    println!("{}", render_status(&status));
                    last_status = Instant::now();
                }
            }
            Ok(e) => {
                if let Some(text) = render_event(&e) {
                    println!("{text}");
                }
            }
            Err(e) => {
                eprintln!("engine stream ended: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("confluence-cli runs on Windows only");
    ExitCode::FAILURE
}

fn choose(paths: &[String], keep: Keep) -> Command {
    Command::ChoosePlugins { choices: paths.iter().map(|p| (p.clone(), keep)).collect() }
}

fn library_line(p: &confluence_api::LibraryPlugin) -> String {
    let keep = match p.keep {
        Keep::Kept => "kept",
        Keep::Resting => "resting",
        Keep::Undecided => "new",
    };
    let maker = if p.maker.is_empty() { String::new() } else { format!(" ({})", p.maker) };
    let mut more = String::new();
    if p.projects > 0 {
        more += &format!(", in {} projects", p.projects);
    }
    if !p.in_use.is_empty() {
        more += &format!(", in use: {}", p.in_use.join(", "));
    }
    if let confluence_api::FileScan::Failed(why) = &p.scan {
        more += &format!(", would not load: {why}");
    }
    format!("{keep:<8} {}{maker} {}{more}  {}", p.name, p.format.label(), p.path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{Change, EngineStatus, Event, PointState, SlotHealth, SlotState};

    #[test]
    fn positions_render_one_line_each() {
        use confluence_api::{PositionDevice, PositionState};
        let positions = vec![
            PositionState {
                pos: "vasio:A".parse().unwrap(),
                status: PositionStatus::On { online: true },
                device: Some(PositionDevice { kind: DeviceKind::Vasio, name: "1:8x8".into() }),
                shape: Some((2, 8)),
                daw: Some("Ableton Live 12 Suite".into()),
                master: false,
                color: None,
                slots: vec![3],
            },
            PositionState {
                pos: "asio:1".parse().unwrap(),
                status: PositionStatus::Filled { online: true },
                device: Some(PositionDevice { kind: DeviceKind::Asio, name: "GoXLR ASIO Driver".into() }),
                shape: None,
                daw: None,
                master: true,
                color: None,
                slots: vec![1, 2],
            },
        ];
        assert_eq!(
            render_positions(&positions),
            "vasio:A    On (DAW: Ableton Live 12 Suite)  8x2  slots [3]
asio:1     Filled  GoXLR ASIO Driver  slots [1, 2]  MASTER"
        );
    }

    #[test]
    fn name_commands_parse() {
        let parse = |a: &[&str]| {
            let mut v = vec!["confluence-cli"];
            v.extend_from_slice(a);
            Cli::try_parse_from(v).map(|c| c.command.to_command())
        };
        let ch = |input, index| Some(confluence_api::ChannelRef { input, index });
        assert_eq!(
            parse(&["name", "3", "Kick drum"]).unwrap(),
            Command::SetSlotLabel { id: 3, channel: None, name: Some("Kick drum".into()) }
        );
        assert_eq!(
            parse(&["name", "3", "--in", "2", "Snare"]).unwrap(),
            Command::SetSlotLabel { id: 3, channel: ch(true, 1), name: Some("Snare".into()) },
            "channels are typed 1-based"
        );
        assert_eq!(
            parse(&["name", "3", "--out", "1", "--clear"]).unwrap(),
            Command::SetSlotLabel { id: 3, channel: ch(false, 0), name: None }
        );
        assert!(parse(&["name", "3", "--in", "0", "x"]).is_err(), "channel 0 does not exist");
        assert!(parse(&["name", "3"]).is_err(), "a name or --clear is needed");
        assert_eq!(parse(&["names"]).unwrap(), Command::Subscribe);
    }

    #[test]
    fn names_render_devices_and_channels() {
        let mut s = SlotState {
            id: 5,
            name: "VASIO 1".into(),
            device: "vasio:1:2x2".into(),
            role: confluence_api::ClockRole::Strict,
            online: true,
            first_input: 0,
            inputs: 2,
            first_output: 0,
            outputs: 2,
            color: None,
            input_names: vec!["DAW out 1".into(), "DAW out 2".into()],
            output_names: vec!["DAW in 1".into(), "DAW in 2".into()],
            label: Some("Ableton".into()),
            input_labels: vec![Some("Kick".into()), None],
            output_labels: vec![None, None],
        };
        let text = render_names(&[s.clone()]);
        assert!(text.contains("#5 VASIO 1: Ableton"), "{text}");
        assert!(text.contains("in 1 (DAW out 1): Kick"), "{text}");
        s.label = None;
        s.input_labels = vec![None, None];
        assert_eq!(render_names(&[s]), "no custom names");
    }

    #[test]
    fn position_commands_parse() {
        let parse = |a: &[&str]| {
            let mut v = vec!["confluence-cli"];
            v.extend_from_slice(a);
            Cli::try_parse_from(v).map(|c| c.command.to_command())
        };
        assert_eq!(
            parse(&["fill", "asio:2", "asio", "MOTU Gen 5"]).unwrap(),
            Command::FillPosition { pos: "asio:2".parse().unwrap(), kind: DeviceKind::Asio, name: "MOTU Gen 5".into() }
        );
        assert_eq!(
            parse(&["clear", "win-out:1"]).unwrap(),
            Command::ClearPosition { pos: "win-out:1".parse().unwrap() }
        );
        assert_eq!(
            parse(&["vasio", "B", "on", "16x4"]).unwrap(),
            Command::SetVirtual { pos: "vasio:B".parse().unwrap(), on: true, shape: Some((4, 16)) }
        );
        assert_eq!(
            parse(&["vasio", "B", "off"]).unwrap(),
            Command::SetVirtual { pos: "vasio:B".parse().unwrap(), on: false, shape: None }
        );
        assert_eq!(parse(&["master", "asio:1"]).unwrap(), Command::SetMaster { pos: Some("asio:1".parse().unwrap()) });
        assert_eq!(parse(&["master", "internal"]).unwrap(), Command::SetMaster { pos: None });
        assert_eq!(parse(&["clear-clip"]).unwrap(), Command::ClearClip);
        assert!(parse(&["clear", "asio:9"]).is_err());
        assert_eq!(
            parse(&["off", "win-out:3"]).unwrap(),
            Command::SetEnabled { pos: "win-out:3".parse().unwrap(), on: false }
        );
        assert_eq!(parse(&["on", "asio:2"]).unwrap(), Command::SetEnabled { pos: "asio:2".parse().unwrap(), on: true });
    }

    #[test]
    fn status_and_events_render_readably() {
        let s = EngineStatus {
            master: "asio:GoXLR ASIO Driver".into(),
            sample_rate: 48_000.0,
            block: 512,
            blocks: 1234,
            dsp_load: 0.125,
            xruns: 2,
        };
        let line = render_status(&s);
        assert!(line.contains("asio:GoXLR ASIO Driver") && line.contains("48000") && line.contains("512"), "{line}");
        assert!(line.contains("12.5%") && line.contains("xruns 2"), "{line}");
        assert_eq!(render(&Response::Status(s.clone())), line);
        let e = Event::Changed {
            version: 7,
            changes: vec![Change::PointRemoved { input: 1, output: 2 }, Change::SlotRemoved { id: 3 }],
        };
        let text = render_event(&e).unwrap();
        assert_eq!(
            text,
            "v7  route 1 -> 2 removed
v7  slot #3 removed"
        );
        assert!(render_event(&Event::Telemetry { status: s, health: Vec::new() }).is_none());
        let cli = Cli::try_parse_from(["confluence-cli", "watch"]).unwrap();
        assert!(matches!(cli.command, Cmd::Watch));
        let cli = Cli::try_parse_from(["confluence-cli", "status"]).unwrap();
        assert_eq!(cli.command.to_command(), Command::Status);
        for (word, c) in [("undo", Command::Undo), ("redo", Command::Redo)] {
            assert_eq!(Cli::try_parse_from(["confluence-cli", word]).unwrap().command.to_command(), c);
        }
        let cli = Cli::try_parse_from(["confluence-cli", "scene-routes", "Verse", "off"]).unwrap();
        assert_eq!(cli.command.to_command(), Command::SetSceneRoutes { name: "Verse".into(), restore: false });
        let cli = Cli::try_parse_from(["confluence-cli", "recall-safe", "--outputs", "4,5"]).unwrap();
        let safe = confluence_api::RecallSafe { inputs: vec![], outputs: vec![4, 5] };
        assert_eq!(cli.command.to_command(), Command::SetRecallSafe { safe });
        let cli = Cli::try_parse_from(["confluence-cli", "engine-settings"]).unwrap();
        assert_eq!(cli.command.to_command(), Command::GetEngineSettings);
        let cli = Cli::try_parse_from(["confluence-cli", "set-engine-settings", "96000", "128", "--lan"]).unwrap();
        let saved = confluence_api::EngineSettings { rate: 96_000, block: 128, lan: true };
        assert_eq!(cli.command.to_command(), Command::SetEngineSettings { settings: saved });
        let running = confluence_api::EngineSettings::default();
        assert_eq!(
            render(&Response::EngineSettings { saved, running }),
            "running     48000 Hz  256 frames  this computer only\n\
             next start  96000 Hz  128 frames  other computers"
        );
        let cli = Cli::try_parse_from(["confluence-cli", "latency"]).unwrap();
        assert_eq!(cli.command.to_command(), Command::Latency);
        assert_eq!(render(&Response::Latency { frames: 512 }), "512 frames");
    }

    #[test]
    fn mutations_print_their_version() {
        assert_eq!(render(&Response::Applied { version: 12 }), "ok (version 12)");
    }

    #[test]
    fn negative_gain_parses() {
        let cli = Cli::try_parse_from(["confluence-cli", "set", "1", "2", "--gain", "-6.5", "--invert"]).unwrap();
        assert_eq!(
            cli.command.to_command(),
            Command::SetPoint { input: 1, output: 2, gain_db: -6.5, mute: false, invert: true }
        );
    }

    #[test]
    fn network_streams_parse_and_peers_are_shown() {
        let cli = Cli::try_parse_from(["confluence-cli", "add-device", "net-out", "Lilith/Main:2"]).unwrap();
        assert_eq!(
            cli.command.to_command(),
            Command::AddDevice { kind: DeviceKind::NetSend, name: "Lilith/Main:2".into() }
        );
        let cli = Cli::try_parse_from(["confluence-cli", "add-device", "net-in", "Lilith/Main"]).unwrap();
        assert_eq!(
            cli.command.to_command(),
            Command::AddDevice { kind: DeviceKind::NetReceive, name: "Lilith/Main".into() }
        );
        let cli = Cli::try_parse_from(["confluence-cli", "add-device", "vban-in", "10.0.0.2/Mix:2"]).unwrap();
        assert_eq!(
            cli.command.to_command(),
            Command::AddDevice { kind: DeviceKind::VbanReceive, name: "10.0.0.2/Mix:2".into() }
        );
        assert_eq!(render_peers(&[]), "no other engines found");
        let lilith = confluence_api::Peer { name: "Lilith".into(), address: "192.168.50.12".into(), port: 6990 };
        assert_eq!(render_peers(&[lilith]), "Lilith  192.168.50.12:6990");
    }

    #[test]
    fn add_device_vaio_parses() {
        let cli = Cli::try_parse_from(["confluence-cli", "add-device", "vaio", "1"]).unwrap();
        assert_eq!(cli.command.to_command(), Command::AddDevice { kind: DeviceKind::Vaio, name: "1".into() });
    }

    #[test]
    fn midi_state_is_shown() {
        let mut st = confluence_api::State {
            version: 3,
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
            midi_inputs: vec!["nanoKONTROL2".into()],
            midi_bindings: vec![confluence_api::MidiBinding {
                device: "nanoKONTROL2".into(),
                channel: 1,
                cc: 7,
                input: 3,
                output: 4,
            }],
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
        let text = render_midi(&st);
        assert!(text.contains("nanoKONTROL2"), "{text}");
        assert!(text.contains("CC 7 ch 1 nanoKONTROL2 -> in 3 out 4"), "{text}");
        st.midi_learning = Some((3, 4));
        assert!(render_midi(&st).contains("learning: in 3 -> out 4"));
    }

    #[test]
    fn set_script_reads_the_file() {
        let dir = std::env::temp_dir().join(format!("confluence-cli-script-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mute.luau");
        std::fs::write(&file, "function on_midi(m) end").unwrap();
        let cli = Cli::try_parse_from(["confluence-cli", "set-script", "mute", file.to_str().unwrap(), "--disabled"])
            .unwrap();
        assert_eq!(
            script_command(&cli.command).unwrap(),
            Command::SetScript { name: "mute".into(), source: "function on_midi(m) end".into(), enabled: false }
        );
    }

    #[test]
    fn set_color_takes_a_hex_colour_or_default() {
        let parse = |args: &[&str]| {
            let mut all = vec!["confluence-cli"];
            all.extend_from_slice(args);
            Cli::try_parse_from(all).map(|c| c.command.to_command())
        };
        assert_eq!(
            parse(&["set-color", "3", "#40a0FF"]).unwrap(),
            Command::SetSlotColor { id: 3, color: Some([0x40, 0xa0, 0xff]) }
        );
        assert_eq!(
            parse(&["set-color", "3", "40a0ff"]).unwrap(),
            Command::SetSlotColor { id: 3, color: Some([0x40, 0xa0, 0xff]) }
        );
        assert_eq!(parse(&["set-color", "3", "default"]).unwrap(), Command::SetSlotColor { id: 3, color: None });
        assert!(parse(&["set-color", "3", "#12345"]).is_err());
        assert!(parse(&["set-color", "3", "blue"]).is_err());
    }

    #[test]
    fn a_library_line_says_the_choice_and_what_is_wrong() {
        let mut p = confluence_api::LibraryPlugin {
            path: "C:\\x.vst3".into(),
            name: "Verb".into(),
            maker: "Birch".into(),
            format: confluence_api::PluginFormat::Vst3,
            projects: 3,
            in_use: vec!["FX".into()],
            ..Default::default()
        };
        assert_eq!(library_line(&p), "kept     Verb (Birch) VST3, in 3 projects, in use: FX  C:\\x.vst3");
        p.scan = confluence_api::FileScan::Failed("it crashed".into());
        assert!(library_line(&p).contains("would not load: it crashed"));
    }

    #[test]
    fn plugin_commands_parse() {
        let parse = |args: &[&str]| {
            let mut all = vec!["confluence-cli"];
            all.extend_from_slice(args);
            Cli::try_parse_from(all).unwrap().command.to_command()
        };
        assert_eq!(parse(&["plugins"]), Command::ListPlugins);
        assert_eq!(parse(&["library"]), Command::GetLibrary);
        assert_eq!(
            parse(&["rest-plugin", "C:\\x.clap", "C:\\y.vst3"]),
            Command::ChoosePlugins {
                choices: vec![("C:\\x.clap".into(), Keep::Resting), ("C:\\y.vst3".into(), Keep::Resting)]
            }
        );
        assert_eq!(
            parse(&["keep-plugin", "C:\\x.clap"]),
            Command::ChoosePlugins { choices: vec![("C:\\x.clap".into(), Keep::Kept)] }
        );
        assert_eq!(parse(&["rescan-plugins"]), Command::RescanPlugins { paths: Vec::new() });
        assert_eq!(parse(&["take-photos", "a.clap"]), Command::TakePhotos { paths: vec!["a.clap".into()] });
        assert_eq!(parse(&["stop-photos"]), Command::StopPhotos);
        assert_eq!(
            parse(&["learn-projects", "D:\\Songs"]),
            Command::LearnFromProjects { folders: vec!["D:\\Songs".into()] }
        );
        assert!(Cli::try_parse_from(["confluence-cli", "keep-plugin"]).is_err(), "keep what?");
        assert_eq!(
            parse(&["load-plugin", "4", "C:\\x.clap", "dev.x"]),
            Command::LoadPlugin { bus: BusRef::Id(4), path: "C:\\x.clap".into(), plugin_id: "dev.x".into() }
        );
        assert_eq!(parse(&["unload-plugin", "4"]), Command::UnloadPlugin { bus: BusRef::Id(4) });
        assert_eq!(
            parse(&["load-builtin", "4", "prism-shifter"]),
            Command::LoadBuiltin { bus: BusRef::Id(4), name: "prism-shifter".into() }
        );
        assert_eq!(parse(&["show-editor", "4"]), Command::ShowEditor { bus: BusRef::Id(4) });
        assert_eq!(parse(&["scenes"]), Command::ListScenes);
        assert_eq!(parse(&["save-scene", "Verse"]), Command::SaveScene { name: "Verse".into(), morph_ms: 0 });
        assert_eq!(
            parse(&["save-scene", "Chorus", "--morph", "1.5"]),
            Command::SaveScene { name: "Chorus".into(), morph_ms: 1500 }
        );
        assert_eq!(parse(&["recall-scene", "Verse"]), Command::RecallScene { name: "Verse".into() });
        assert_eq!(parse(&["delete-scene", "Verse"]), Command::DeleteScene { name: "Verse".into() });
        assert_eq!(parse(&["learn-midi", "1", "2"]), Command::LearnMidi { input: 1, output: 2 });
        assert_eq!(parse(&["rigs"]), Command::ListRigs);
        assert_eq!(parse(&["delete-script", "mute"]), Command::DeleteScript { name: "mute".into() });
        assert_eq!(
            parse(&["inject-midi", "nanoKONTROL2", "0xB0", "7", "100"]),
            Command::InjectMidi { device: "nanoKONTROL2".into(), bytes: vec![0xB0, 7, 100] }
        );
        assert_eq!(parse(&["hide-editor", "4"]), Command::HideEditor { bus: BusRef::Id(4) });
        assert_eq!(
            parse(&["set-param", "4", "1", "-6.5"]),
            Command::SetParam { bus: BusRef::Id(4), param: 1, value: -6.5 }
        );
    }

    #[test]
    fn add_bus_parses() {
        let cli = Cli::try_parse_from(["confluence-cli", "add-bus", "Reverb", "2"]).unwrap();
        assert_eq!(
            cli.command.to_command(),
            Command::AddBus { name: "Reverb".into(), channels: 2, first_input: None, first_output: None }
        );
    }

    #[test]
    fn device_commands_parse() {
        let cli = Cli::try_parse_from(["confluence-cli", "add-device", "asio", "MOTU Gen 5"]).unwrap();
        assert_eq!(cli.command.to_command(), Command::AddDevice { kind: DeviceKind::Asio, name: "MOTU Gen 5".into() });
        let cli = Cli::try_parse_from(["confluence-cli", "add-device", "app", "Discord.exe"]).unwrap();
        assert_eq!(
            cli.command.to_command(),
            Command::AddDevice { kind: DeviceKind::AppCapture, name: "Discord.exe".into() }
        );
        let cli = Cli::try_parse_from(["confluence-cli", "add-device", "vasio", "2:8x2"]).unwrap();
        assert_eq!(cli.command.to_command(), Command::AddDevice { kind: DeviceKind::Vasio, name: "2:8x2".into() });
        let cli = Cli::try_parse_from(["confluence-cli", "add-device", "wasapi-loop", "Speakers (USB Audio)"]).unwrap();
        assert_eq!(
            cli.command.to_command(),
            Command::AddDevice { kind: DeviceKind::WasapiLoopback, name: "Speakers (USB Audio)".into() }
        );
        let cli = Cli::try_parse_from(["confluence-cli", "remove-slot", "3"]).unwrap();
        assert_eq!(cli.command.to_command(), Command::RemoveSlot { id: 3 });
    }

    #[test]
    fn routes_render_one_per_line() {
        let r = Response::Points(vec![
            PointState { input: 0, output: 1, gain_db: -6.0, mute: false, invert: true },
            PointState { input: 3, output: 1, gain_db: 0.0, mute: true, invert: false },
        ]);
        assert_eq!(render(&r), "in    0 -> out    1    -6.0 dB inverted\nin    3 -> out    1    +0.0 dB muted");
    }

    #[test]
    fn health_flags_device_problems() {
        let h = |id, device_lost, device_faults, driver_requests| SlotHealth {
            id,
            underruns: 0,
            overruns: 0,
            fill_frames: 600.0,
            target_frames: 600.0,
            device_ppm: 1.0,
            correction_ppm: 0.0,
            device_lost,
            device_faults,
            driver_requests,
            attached: None,
            idle_note: None,
            net: None,
        };
        let text = render(&Response::Health {
            blocks: 9,
            slots: vec![h(1, false, 0, 0), h(2, true, 0, 0), h(3, false, 4, 2)],
            notices: Vec::new(),
        });
        let lines: Vec<&str> = text.lines().collect();
        assert!(!lines[1].contains("DEVICE"), "{text}");
        assert!(lines[2].contains("DEVICE LOST"), "{text}");
        assert!(lines[3].contains("4 faults") && lines[3].contains("2 driver requests"), "{text}");
        let mut waiting = h(4, false, 0, 0);
        waiting.attached = Some(false);
        waiting.idle_note = Some("no app playing".into());
        let text = render(&Response::Health { blocks: 9, slots: vec![waiting], notices: vec!["x is odd".into()] });
        assert!(text.contains("no app playing") && !text.contains("DAW"), "the slot's own note: {text}");
        assert!(text.contains("note: x is odd"), "{text}");
        let mut stream = h(6, false, 0, 0);
        stream.net = Some(confluence_api::NetStats {
            packets: 900,
            lost: 2,
            late: 1,
            reordered: 5,
            malformed: 0,
            silent_ms: 3,
            mismatched: 0,
        });
        let text = render(&Response::Health { blocks: 9, slots: vec![stream], notices: Vec::new() });
        assert!(text.contains("net 900 packets, 2 lost, 1 late, 5 reordered"), "{text}");
        let mut unexplained = h(5, false, 0, 0);
        unexplained.attached = Some(false);
        let text = render(&Response::Health { blocks: 9, slots: vec![unexplained], notices: Vec::new() });
        assert!(text.contains("nothing attached"), "{text}");
    }

    #[test]
    fn backup_and_restore_parse() {
        let cli = Cli::try_parse_from(["confluence-cli", "backup", "setup.json"]).unwrap();
        match cli.command {
            Cmd::Backup { file, data_dir } => {
                assert_eq!(file, std::path::PathBuf::from("setup.json"));
                assert!(data_dir.is_none());
            }
            _ => panic!("not a backup"),
        }
        let cli = Cli::try_parse_from(["confluence-cli", "restore", "setup.json", "--dry-run", "--data-dir", "D:\\c"])
            .unwrap();
        match cli.command {
            Cmd::Restore { file, dry_run, data_dir } => {
                assert_eq!(file, std::path::PathBuf::from("setup.json"));
                assert!(dry_run);
                assert_eq!(data_dir, Some(std::path::PathBuf::from("D:\\c")));
            }
            _ => panic!("not a restore"),
        }
        let cli = Cli::try_parse_from(["confluence-cli", "restore", "setup.json"]).unwrap();
        assert!(matches!(cli.command, Cmd::Restore { dry_run: false, .. }));
    }

    fn parse(args: &[&str]) -> Command {
        Cli::try_parse_from([&["confluence-cli"], args].concat()).unwrap().command.to_command()
    }

    #[test]
    fn chain_commands_parse() {
        let builtin = |name: &str| EffectSource::Builtin { name: name.into() };
        let bus = BusRef::Id(4);
        let fx = BusRef::IdFx(4, 2);
        let insert = |position, source| Command::InsertEffect { bus, position, source, key: None };
        let plugin = EffectSource::Plugin { path: "C:\\x.clap".into(), plugin_id: "dev.x".into() };
        for (args, want) in [
            (&["chain", "4"][..], Command::Subscribe),
            (&["insert-effect", "4", "equalizer"], insert(u32::MAX, builtin("equalizer"))),
            (&["insert-effect", "4", "limiter", "--at", "1"], insert(0, builtin("limiter"))),
            (&["insert-plugin", "4", "C:\\x.clap", "dev.x", "--at", "3"], insert(2, plugin)),
            (&["move-effect", "4", "2", "1"], Command::MoveEffect { bus: fx, position: 0 }),
            (&["bypass", "4", "2"], Command::SetEffectBypass { bus: fx, bypass: true }),
            (&["bypass", "4", "2", "--off"], Command::SetEffectBypass { bus: fx, bypass: false }),
            (&["copy-effect", "4", "2", "5"], Command::CopyEffect { from: fx, to: BusRef::Id(5), position: u32::MAX }),
            (&["clear-chain", "4"], Command::ClearChain { bus }),
            (&["set-param", "4", "1", "-6", "--fx", "2"], Command::SetParam { bus: fx, param: 1, value: -6.0 }),
            (&["unload-plugin", "4", "--fx", "2"], Command::UnloadPlugin { bus: fx }),
            (&["load-builtin", "4", "amp", "--fx", "2"], Command::LoadBuiltin { bus: fx, name: "amp".into() }),
        ] {
            assert_eq!(parse(args), want, "{args:?}");
        }
        assert!(Cli::try_parse_from(["confluence-cli", "move-effect", "4", "2", "0"]).is_err(), "places start at 1");
    }

    #[test]
    fn instrument_commands_parse() {
        let effect = BusRef::IdFx(4, 2);
        let split =
            NoteInput { device: Some("Keys".into()), channel: Some(3), high: 59, transpose: -12, ..Default::default() };
        let input = |input| Command::SetNoteInput { bus: BusRef::Id(4), input };
        for (args, want) in [
            (&["note-input", "4"][..], input(None)),
            (
                &["note-input", "4", "--device", "Keys", "--channel", "3", "--high", "59", "--transpose", "-12"],
                input(Some(split)),
            ),
            (&["note-input", "4", "--off"], input(Some(NoteInput { off: true, ..Default::default() }))),
            (
                &["extract-effect", "4", "2", "Verb", "--route", "0:8", "--route", "1:9", "--to", "2,3"],
                Command::ExtractEffect {
                    effect,
                    routes: vec![(0, 8), (1, 9)],
                    from: Vec::new(),
                    to: vec![2, 3],
                    name: "Verb".into(),
                },
            ),
            (
                &["move-effect-to", "4", "2", "5", "--at", "1"],
                Command::MoveEffectTo { effect, to: BusRef::Id(5), position: 0 },
            ),
            (&["learn-trigger", "Verse"], Command::LearnTrigger { list: Some("Verse".into()) }),
            (&["learn-trigger"], Command::LearnTrigger { list: None }),
            (&["panic"], Command::Panic),
        ] {
            assert_eq!(parse(args), want, "{args:?}");
        }
        for wrong in [&["--channel", "17"], &["--low", "128"]] {
            let args = [&["confluence-cli", "note-input", "4"][..], wrong].concat();
            assert!(Cli::try_parse_from(args).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn a_note_input_is_described_in_a_few_words() {
        assert_eq!(notes_line(&NoteInput::default()), "every keyboard, keys 0 to 127");
        let split =
            NoteInput { device: Some("Keys".into()), channel: Some(3), high: 59, transpose: -12, ..Default::default() };
        assert_eq!(notes_line(&split), "Keys, channel 3, keys 0 to 59, -12 semitones");
        assert_eq!(notes_line(&NoteInput { off: true, ..split }), "nothing");
    }

    #[test]
    fn preset_commands_parse() {
        let (bus, name) = (BusRef::Id(4), "Warm".to_string());
        let fx = BusRef::IdFx(4, 2);
        for (args, want) in [
            (&["presets"][..], Command::ListEffectPresets { effect: None }),
            (&["presets", "drive"], Command::ListEffectPresets { effect: Some("drive".into()) }),
            (&["save-preset", "4", "Warm"], Command::SaveEffectPreset { bus, name: name.clone() }),
            (&["load-preset", "4", "Warm", "--fx", "2"], Command::LoadEffectPreset { bus: fx, name: name.clone() }),
            (
                &["delete-preset", "drive", "Warm"],
                Command::DeleteEffectPreset { effect: "drive".into(), name: name.clone() },
            ),
            (&["chain-presets"], Command::ListChainPresets),
            (&["save-chain", "4", "Warm"], Command::SaveChainPreset { bus, name: name.clone() }),
            (&["load-chain", "4", "Warm"], Command::LoadChainPreset { bus, name: name.clone() }),
            (&["delete-chain", "Warm"], Command::DeleteChainPreset { name: name.clone() }),
        ] {
            assert_eq!(parse(args), want, "{args:?}");
        }
    }

    #[test]
    fn chains_and_presets_render() {
        use confluence_api::{ChainEffect, ChainPresetInfo, EffectPresetInfo, LoadedPlugin, PluginInfo, PluginStatus};
        let effect = |key, name: &str, bypassed| ChainEffect {
            key,
            bypassed,
            plugin: LoadedPlugin {
                bus: 4,
                info: PluginInfo {
                    path: String::new(),
                    id: String::new(),
                    name: name.into(),
                    vendor: String::new(),
                    version: String::new(),
                },
                status: PluginStatus::Running,
                latency: 48,
                has_editor: false,
                editor_open: false,
                params: Vec::new(),
            },
        };
        let c = BusChain { bus: 4, latency: 96, effects: vec![effect(1, "Drive", false), effect(0, "Amp", true)] };
        assert_eq!(
            render_chain(std::slice::from_ref(&c), &Playing::default(), 4),
            "1. Drive  key 1  Running  48 frames\n2. Amp  key 0  Running  48 frames  bypassed\nlatency 96 frames"
        );
        assert_eq!(render_chain(&[], &Playing::default(), 4), "no effects on bus #4");
        assert_eq!(render_change(&Change::BusChainSet(c)), "bus #4: chain Drive > Amp (bypassed)");
        assert_eq!(render_change(&Change::BusChainRemoved { bus: 4 }), "bus #4: chain empty");
        let value = Change::EffectParamChanged { bus: 4, key: 1, id: 2, value: 0.0, text: "50 %".into() };
        assert_eq!(render_change(&value), "bus #4 effect 1: parameter 2 = 50 %");
        assert_eq!(render(&Response::EffectAdded { key: 3, version: 1 }), "ok, key 3");
        let preset = |name: &str, factory| EffectPresetInfo { effect: "drive".into(), name: name.into(), factory };
        assert_eq!(
            render(&Response::EffectPresets(vec![preset("Warm Tube", true), preset("Mine", false)])),
            "drive: Warm Tube  (factory)\ndrive: Mine"
        );
        let chain = ChainPresetInfo { name: "Voice".into(), factory: true, effects: vec!["A".into(), "B".into()] };
        assert_eq!(render(&Response::ChainPresets(vec![chain])), "Voice  (factory): A > B");
        assert_eq!(render(&Response::EffectPresets(Vec::new())), "no presets");
    }
}
