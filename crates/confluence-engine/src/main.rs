//! `confluence-engine`: the background engine process. Runs the internal clock
//! as master, serves the Control API on a named pipe and journals changes.

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use clap::Parser;
    let args = app::Args::parse();
    if args.scan.is_some() {
        return app::scan(&args);
    }
    match app::run(args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("confluence-engine: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("confluence-engine runs on Windows only");
}

#[cfg(windows)]
mod app {
    mod effects;

    use std::error::Error;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Receiver;
    use std::sync::{Arc, Mutex, MutexGuard, Weak};
    use std::time::{Duration, Instant};

    use confluence_api::{
        BusRef, Command, DeviceInfo, EffectSource, EngineStatus, Event, PairedInfo, PairingInfo, PairingState,
        ParamState, PluginInfo, Response, SlotHealth,
    };
    use confluence_engine::clock::InternalClock;
    use confluence_engine::devices::{start_asio_master, DeviceManager, NetCtx};
    use confluence_engine::ipc::{default_pipe_name, pipe_path, PipeServer, Service};
    use confluence_engine::journal::Journal;
    use confluence_engine::midi::{MidiEvent, MidiHub, WinmmProvider};
    use confluence_engine::plugins::{self, Scanner};
    use confluence_engine::presets::{self, Presets};
    use confluence_engine::publish::{published_state, Publisher};
    use confluence_engine::rt::disable_power_throttling;
    use confluence_engine::undo::{self, History, Put};
    use confluence_engine::{Engine, EngineConfig, ParamRange, PluginControl, PluginParts};
    use confluence_net::discovery::{self, Announcement, Discovery, FakeDiscovery, LanDiscovery};
    use confluence_net::host::NetHost;
    use confluence_net::identity::{fingerprint_bytes, Identity};
    use confluence_plugin_host::{PluginLink, PluginThread, Source};
    use confluence_provider_asio::AsioDevice;

    #[derive(clap::Parser)]
    // A later flag wins (tests add their own --net-port after the defaults).
    #[command(version, about = "Confluence audio engine", args_override_self = true)]
    pub struct Args {
        /// Pipe name (default: confluence-<USERNAME>).
        #[arg(long)]
        pipe: Option<String>,
        /// Journal file (default: %LOCALAPPDATA%\Confluence\journal.bin).
        #[arg(long)]
        journal: Option<PathBuf>,
        /// Device bindings file (default: %LOCALAPPDATA%\Confluence\devices.json).
        #[arg(long)]
        devices: Option<PathBuf>,
        /// Master clock: `internal`, or `asio:<driver name>` (e.g. `asio:MOTU Gen 5`).
        /// Default: the master saved with the devices, else the internal clock.
        #[arg(long)]
        master: Option<String>,
        /// Engine sample rate in Hz (internal clock; an ASIO master uses its own).
        /// Default: the saved setting, else 48000.
        #[arg(long)]
        rate: Option<f64>,
        /// Engine block size in frames (internal clock; an ASIO master uses its preferred size).
        /// Default: the saved setting, else 256.
        #[arg(long)]
        block: Option<usize>,
        /// Folders searched for CLAP and VST3 plugins, `;`-separated (default:
        /// the standard folders and `CLAP_PATH`/`VST3_PATH`).
        #[arg(long)]
        clap_path: Option<String>,
        /// Scan mode: print the plugins in this CLAP file or VST3 bundle as JSON and exit.
        #[arg(long)]
        pub scan: Option<PathBuf>,
        /// With `--scan`: instead, load, start and run this plugin once (the load check).
        #[arg(long, requires = "scan")]
        plugin: Option<String>,
        /// With `--plugin`: instead, open its editor out of sight and write a photo of it to this file.
        #[arg(long, requires = "plugin")]
        photo: Option<PathBuf>,
        /// Do not open MIDI devices (tests; MIDI can still be injected over the pipe).
        #[arg(long)]
        no_midi: bool,
        /// Address network audio listens on: 127.0.0.1 for this machine only,
        /// 0.0.0.0 to reach other machines. Default: the saved setting, else this
        /// machine only. Audio to a paired engine is encrypted; a stream added by
        /// address to an engine that is not paired is not.
        #[arg(long)]
        net_bind: Option<std::net::IpAddr>,
        /// UDP port for network audio (0: any free port).
        #[arg(long, default_value_t = confluence_net::DEFAULT_PORT)]
        net_port: u16,
        /// This engine's name on the network (default: the computer's name).
        #[arg(long)]
        net_name: Option<String>,
        /// Do not announce this engine or listen for others (streams by address still work).
        #[arg(long)]
        no_net_discovery: bool,
        /// Identity key file for pairing (default: %LOCALAPPDATA%\Confluence\identity.key).
        #[arg(long)]
        identity: Option<PathBuf>,
    }

    /// This engine's network identity: a random number kept in `path`.
    fn engine_id(path: &std::path::Path) -> u64 {
        if let Some(id) = std::fs::read_to_string(path).ok().and_then(|s| u64::from_str_radix(s.trim(), 16).ok()) {
            return id;
        }
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        h.write_u32(std::process::id());
        let id = h.finish();
        if let Err(e) = std::fs::write(path, format!("{id:x}")) {
            eprintln!("confluence-engine: warning: {} could not be written: {e}", path.display());
        }
        id
    }

    /// Starts network audio; on failure (e.g. the port is taken) the engine runs without it.
    fn start_net(args: &Args, bind: std::net::IpAddr, devices_file: &std::path::Path) -> Option<NetCtx> {
        let id = engine_id(&devices_file.with_file_name("engine-id"));
        let host = match NetHost::start(std::net::SocketAddr::new(bind, args.net_port), id) {
            Ok(h) => h,
            Err(e) => {
                eprintln!(
                    "confluence-engine: warning: network audio is off: UDP port {} could not be opened: {e}",
                    args.net_port
                );
                return None;
            }
        };
        let name =
            args.net_name.clone().or_else(|| std::env::var("COMPUTERNAME").ok()).unwrap_or_else(|| "Confluence".into());
        let identity_path = args.identity.clone().unwrap_or_else(|| data_dir().join("identity.key"));
        let fingerprint = match Identity::load_or_create(&identity_path) {
            Ok(i) => {
                let f = fingerprint_bytes(&i.public());
                host.set_identity(i);
                Some(f)
            }
            Err(e) => {
                eprintln!("confluence-engine: warning: pairing is off: {e}");
                None
            }
        };
        // An engine that stays on this computer neither announces itself nor
        // listens: others could not reach it.
        let discovery: Box<dyn Discovery> = if args.no_net_discovery || bind.is_loopback() {
            Box::new(FakeDiscovery::default())
        } else {
            // On every network, or only the one of the address listened on.
            let on = move || {
                let mut all = discovery::interfaces();
                all.retain(|i| bind.is_unspecified() || bind == i.address);
                all
            };
            let started = fingerprint.ok_or("pairing is off".to_string()).and_then(|fingerprint| {
                let me = Announcement { name: name.clone(), port: host.port(), fingerprint };
                LanDiscovery::start(me, discovery::PORT, Box::new(on)).map_err(|e| e.to_string())
            });
            match started {
                Ok(d) => Box::new(d),
                Err(e) => {
                    eprintln!("confluence-engine: warning: other engines will not be found: {e}");
                    Box::new(FakeDiscovery::default())
                }
            }
        };
        if bind.is_loopback() {
            eprintln!("confluence-engine: network audio on UDP port {} as {name} (this machine only)", host.port());
        } else {
            eprintln!(
                "confluence-engine: warning: UDP port {} is open to the network; audio is encrypted \
                 only to and from paired engines",
                host.port()
            );
            eprintln!("confluence-engine: network audio on UDP port {} as {name}", host.port());
        }
        Some(NetCtx::new(host, discovery))
    }

    /// `--scan`: runs in a throwaway process, so a plugin that crashes takes
    /// only this process down. A clean failure exits with `SCAN_FAILED` and
    /// its reason on stderr.
    pub fn scan(args: &Args) -> std::process::ExitCode {
        use confluence_engine::plugins::{CHECK_PASSED, SCAN_FAILED};
        let Some(file) = args.scan.as_deref() else { return std::process::ExitCode::FAILURE };
        let result = match &args.plugin {
            Some(id) if args.photo.is_some() => photograph(file, id, args.photo.as_deref().unwrap_or(file)),
            Some(id) => {
                confluence_plugin_host::check(file, id, args.rate.unwrap_or(48_000.0), args.block.unwrap_or(256) as u32)
                    .map(|()| format!("{CHECK_PASSED} {id}"))
            }
            None => confluence_plugin_host::describe(file)
                .and_then(|list| serde_json::to_string(&list).map_err(|e| e.to_string())),
        };
        match result {
            Ok(out) => {
                println!("{out}");
                std::process::ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::ExitCode::from(SCAN_FAILED as u8)
            }
        }
    }

    /// How long an editor may keep changing before it is photographed as it is.
    const PHOTO_SETTLES: Duration = Duration::from_secs(4);
    /// How long a photographed plugin may take to close.
    const PHOTO_CLOSES: Duration = Duration::from_secs(2);

    fn photograph(file: &std::path::Path, id: &str, to: &std::path::Path) -> Result<String, String> {
        confluence_plugin_host::photograph(file, id, PHOTO_SETTLES, |photo| {
            confluence_engine::library::photos::save(photo.picture, to)?;
            // The photo is safe: a plugin that does not close is not waited for.
            let _ = std::thread::Builder::new().spawn(|| {
                std::thread::sleep(PHOTO_CLOSES);
                confluence_engine::plugins::end_now();
            });
            Ok(())
        })
        .map(|()| "photographed".into())
    }

    struct State {
        engine: Engine,
        journal: Journal,
        devices: DeviceManager,
        publisher: Publisher,
        /// The library's revision whose plugins were published last.
        listed: Option<u64>,
        /// What can be undone and redone (this run only).
        history: History,
        /// The command being remembered, until its change is published.
        remembering: Vec<Remembering>,
        /// Where the start-up settings are kept.
        settings_file: PathBuf,
        /// Effect and chain presets.
        presets: Presets,
        /// What this run started with.
        running: confluence_api::EngineSettings,
        /// The device list, refreshed without the lock (enumeration is slow).
        device_list: Arc<Mutex<Vec<DeviceInfo>>>,
        /// The master clock's binding, for status.
        master: String,
        /// Where network audio listens (`ip:port`), for pairing.
        net_addr: Option<String>,
        /// Owns every plugin instance (CLAP and VST3 main-thread calls happen there).
        plugin_thread: PluginThread,
        /// Finds CLAP and VST3 plugins in the background.
        scanner: Scanner,
        /// This program, run as the load-check process.
        exe: PathBuf,
        /// MIDI inputs and feedback outputs (`None` with `--no-midi`).
        midi: Option<MidiHub>,
    }

    /// The desk before a command, kept by the thread that runs it: others may
    /// publish meanwhile (a plugin loads without the lock).
    struct Remembering {
        thread: std::thread::ThreadId,
        label: String,
        reach: undo::Reach,
        before: undo::Desk,
        /// The position it empties, and what was there.
        device: Option<(confluence_api::PosId, Command)>,
    }

    /// Adds this thread's command, if it runs one, to the history.
    fn remember(s: &mut State) {
        let me = std::thread::current().id();
        let Some(i) = s.remembering.iter().position(|r| r.thread == me) else { return };
        let mut r = s.remembering.swap_remove(i);
        if let Some((pos, held)) = r.device.filter(|(pos, _)| s.devices.held_by(*pos).is_none()) {
            r.before.insert(undo::Item::Device(pos), vec![held]);
        }
        let after = undo::capture(&mut s.engine, r.reach);
        s.history.record(r.label, r.before, after, r.reach, Instant::now());
    }

    /// A plugin as the engine controls it.
    struct Link(PluginLink);

    impl PluginControl for Link {
        fn info(&self) -> PluginInfo {
            self.0.info().clone()
        }
        fn latency(&self) -> u32 {
            self.0.latency()
        }
        fn params(&self) -> Vec<ParamState> {
            self.0.params().to_vec()
        }
        fn set_param(&mut self, id: u32, value: f64) -> Result<(), String> {
            self.0.set_param(id, value)
        }
        fn param(&self, id: u32) -> Option<ParamRange> {
            let q = self.0.params().iter().find(|q| q.id == id)?;
            Some(ParamRange { value: q.value, min: q.min, max: q.max, stepped: q.stepped, read_only: q.read_only })
        }
        fn modulate(&mut self, id: u32, value: Option<f64>) -> Result<(), String> {
            self.0.modulate(id, value)
        }
        fn poll(&mut self) -> bool {
            self.0.poll()
        }
        fn save_state(&mut self) -> Result<Vec<u8>, String> {
            self.0.save_state()
        }
        fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
            self.0.load_state(state)
        }
        fn has_editor(&self) -> bool {
            self.0.has_editor()
        }
        fn editor_open(&self) -> bool {
            self.0.editor_open()
        }
        fn show_editor(&mut self, title: &str) -> Result<(), String> {
            self.0.show_editor(title)
        }
        fn hide_editor(&mut self) {
            self.0.hide_editor()
        }
        fn take_edited(&mut self) -> Vec<(u32, f64)> {
            self.0.take_edited()
        }
        fn is_instrument(&self) -> bool {
            self.0.is_instrument()
        }
    }

    /// Checks plugin `id` of `path` in a separate process, then loads it here.
    fn open_plugin(
        exe: &std::path::Path,
        thread: &PluginThread,
        path: &str,
        id: &str,
        rate: f64,
        block: u32,
        channels: u32,
    ) -> Result<PluginParts, String> {
        plugins::check(exe, std::path::Path::new(path), id, rate, block)?;
        let (link, processor) = thread.load(Source::File(PathBuf::from(path)), id, rate, block, channels)?;
        Ok((Box::new(Link(link)), processor))
    }

    /// A bus's first send column and channel count.
    fn bus_place(engine: &Engine, bus: u32) -> Option<(u32, u32)> {
        engine.slots().into_iter().find(|s| s.id == bus).map(|s| (s.first_output, s.outputs))
    }

    /// `cmd` as the journal stores it, once done (effects are already named by
    /// send column and key: see [`effects::by_key`]).
    fn journal_form(engine: &Engine, cmd: &Command) -> Command {
        match cmd {
            // Slot ids change between runs: a colour is kept under its device.
            Command::SetSlotLabel { id, channel, name } => match engine.label_key(*id, *channel) {
                Some(key) => Command::SetLabel { key, name: confluence_api::clean_label(name.as_deref()) },
                None => cmd.clone(),
            },
            Command::SetSlotColor { id, color } => match engine.color_key(*id) {
                Some(key) => Command::SetColor { key, color: *color },
                None => cmd.clone(),
            },
            // The journal keeps what was captured, not the request to capture.
            Command::SaveScene { name, morph_ms } => match engine.scene(name.trim()) {
                Some(scene) => engine.scene_record(scene),
                None => Command::SaveScene { name: name.clone(), morph_ms: *morph_ms },
            },
            Command::SaveRig { name } => match engine.rig(name.trim()) {
                Some(rig) => Command::PutRig { rig: rig.clone() },
                None => cmd.clone(),
            },
            // A loaded clip is saved as the pad it became (its id and
            // waveform included), so a replay recreates it exactly.
            Command::LoadSoundClip { pad } => match engine.soundboard_saved(pad) {
                Some(saved) => Command::PutSoundPad { pad: Box::new(saved.clone()) },
                None => cmd.clone(),
            },
            Command::EditSoundPad { pad } => match engine.soundboard_pad(pad.id) {
                Some(saved) => Command::PutSoundPad { pad: Box::new(saved.clone()) },
                None => cmd.clone(),
            },
            other => other.clone(),
        }
    }

    /// MIDI each control tick: devices that came or went, messages received,
    /// and feedback for gains that changed.
    fn midi_tick(s: &mut State) {
        s.engine.reload_scriptlets_if_stale(Instant::now());
        let Some(mut hub) = s.midi.take() else {
            // Injected messages still produce feedback state; there is nowhere to send it.
            let _ = s.engine.midi_feedback();
            s.engine.take_action_midi();
            for f in s.engine.take_action_failures() {
                eprintln!("confluence-engine: warning: action {:?} failed: {}", f.action, f.reason);
            }
            return;
        };
        let opened = hub.tick(Instant::now());
        if hub.input_names() != s.engine.midi_inputs() {
            s.engine.set_midi_inputs(hub.input_names());
        }
        // A device reopened under its old name (replugged) is brought in line too.
        s.engine.midi_reopened(&opened);
        for ev in hub.events() {
            if let Err(e) = midi_in(s, &ev) {
                eprintln!("confluence-engine: warning: a MIDI change was not saved: {e}");
            }
        }
        for (device, bytes) in s.engine.midi_feedback() {
            if !hub.send(&device, &bytes) {
                s.engine.midi_unsent(&device, bytes);
            }
        }
        // What action lists sent to MIDI outputs.
        for (device, bytes) in s.engine.take_action_midi() {
            hub.send(&device, &bytes);
        }
        for f in s.engine.take_action_failures() {
            eprintln!("confluence-engine: warning: action {:?} failed: {}", f.action, f.reason);
        }
        s.midi = Some(hub);
    }

    /// A MIDI message, from a device or injected: applied, and what it changed journaled.
    fn midi_in(s: &mut State, ev: &MidiEvent) -> std::io::Result<()> {
        for c in s.engine.midi_event(ev) {
            s.journal.append(&c)?;
        }
        Ok(())
    }

    /// Adds what `published_state` does not know about: plugins.
    /// The plugin lists stay empty if the library is still at revision `listed`.
    fn with_plugins(
        mut st: confluence_api::State,
        engine: &mut Engine,
        scanner: &Scanner,
        listed: Option<u64>,
    ) -> confluence_api::State {
        if listed != Some(scanner.revision()) {
            (st.plugins, st.bad_plugins) = scanner.list();
        }
        st.library = scanner.status();
        st.bus_chains = engine.bus_chains();
        // Clients from before chains see each bus's first effect.
        st.bus_plugins = st.bus_chains.iter().filter_map(|c| c.effects.first()).map(|e| e.plugin.clone()).collect();
        st.notices.extend(engine.plugin_notices());
        st.midi_inputs = engine.midi_inputs().to_vec();
        st.midi_bindings = engine.midi_bindings().to_vec();
        st.midi_learning = engine.midi_learning();
        st.bus_controls = engine.bus_controls();
        st.control_bindings = engine.control_bindings().to_vec();
        st.control_learning = engine.control_learning();
        st.midi_curves = engine.midi_curves();
        st.widget_groups = engine.widget_groups().to_vec();
        st.rigs = engine.rig_infos();
        st.current_rig = engine.current_rig().map(String::from);
        st.action_lists = engine.action_lists().to_vec();
        st.setlist = engine.setlist_state();
        st.midi_monitor = engine.midi_monitor();
        st.notices.extend(engine.action_notices());
        st.notices.extend(engine.soundboard_notices());
        st.scripts = engine.script_infos();
        st.scriptlets = engine.scriptlet_infos();
        st.scriptlet_chain = engine.scriptlet_chain().to_vec();
        st.scenes = engine.scene_infos();
        st.current_scene = engine.current_scene().map(String::from);
        st.morphing = engine.morphing();
        st.scene_routes = engine.scene_routes();
        st.recall_safe = engine.recall_safe().clone();
        st.soundboard = engine.soundboard_state();
        st.playing = engine.playing();
        st
    }

    /// How often state is diffed and telemetry sent, in control-loop ticks of 10 ms.
    const PUBLISH_TICKS: u64 = 10;
    /// App captures are checked every 2 s.
    const FOLLOW_APPS_TICKS: u64 = 200;
    /// How often Windows is asked whether a missing device is there again.
    const LOOK_FOR_RETURNED: Duration = Duration::from_secs(3);
    /// One that came back but could not be opened is tried again after this.
    const RETRY_RETURNED: Duration = Duration::from_secs(30);
    /// What the effects cost is told every half second.
    const LOADS_TICKS: u64 = 50;
    /// The control loop's tick.
    const TICK: Duration = Duration::from_millis(10);
    /// Between meter frames: about 60 a second.
    const METER_PERIOD: Duration = Duration::from_millis(16);
    /// The journal is rewritten as the current state once it grows past this.
    const JOURNAL_COMPACT_BYTES: u64 = 4 << 20;
    /// How often the device list is refreshed.
    const DEVICE_SCAN: Duration = Duration::from_secs(2);

    /// Commands about pairing, answered from the network host (`None`: not one
    /// of them).
    fn pair_command(devices: &DeviceManager, cmd: &Command, net_addr: &Option<String>) -> Option<Response> {
        let host = || devices.net_host().ok_or_else(|| "network audio is off".to_string());
        let addr = |a: &str| a.parse::<std::net::SocketAddr>().map_err(|e| format!("{a}: {e}"));
        let out = match cmd {
            Command::StartPairing { address } => {
                addr(address).and_then(|a| host()?.pair_with(a)).map(|()| Response::Ok)
            }
            Command::ApprovePairing { address, peer } => {
                addr(address).and_then(|a| host()?.pair_approve(a, *peer).map(|_| ())).map(|()| Response::Ok)
            }
            Command::DenyPairing { address } => addr(address)
                .and_then(|a| if host()?.pair_deny(a) { Ok(()) } else { Err(format!("no pairing with {a}")) })
                .map(|()| Response::Ok),
            Command::ListPairings => host().map(|h| {
                Response::Pairings(
                    h.pair_requests()
                        .into_iter()
                        .map(|r| PairingInfo {
                            address: r.addr.to_string(),
                            peer: r.peer,
                            fingerprint: r.fingerprint,
                            state: match r.state {
                                confluence_net::host::PairState::Handshaking => PairingState::Handshaking,
                                confluence_net::host::PairState::Asking => PairingState::Asking,
                                confluence_net::host::PairState::Seeding => PairingState::Seeding,
                            },
                        })
                        .collect(),
                )
            }),
            Command::ListPaired => host().map(|h| {
                Response::Paired(
                    h.paired_peers()
                        .into_iter()
                        .map(|p| PairedInfo { peer: p.key, fingerprint: p.fingerprint(), address: p.addr.to_string() })
                        .collect(),
                )
            }),
            Command::ListFoundPeers => Ok(Response::FoundPeers(devices.found_peers())),
            Command::Unpair { peer } => host().and_then(|h| {
                if h.unpair(*peer) {
                    Ok(Response::Ok)
                } else {
                    Err("no paired peer with that key".into())
                }
            }),
            Command::OpenPairingWindow { seconds } => {
                host().and_then(|h| h.open_pairing_window(*seconds)).map(|()| Response::Ok)
            }
            Command::Identity => host().and_then(|h| match h.identity() {
                Some((public, fingerprint)) => {
                    Ok(Response::Identity(confluence_api::IdentityInfo { public, fingerprint, net: net_addr.clone() }))
                }
                None => Err("this engine has no identity".into()),
            }),
            _ => return None,
        };
        Some(match out {
            Ok(resp) => resp,
            Err(e) => Response::Error(e),
        })
    }

    /// Slot health, with each device's own health added.
    fn health(s: &mut State) -> Vec<SlotHealth> {
        let mut resp = s.engine.handle(&Command::Health);
        s.devices.annotate(&mut resp);
        match resp {
            Response::Health { slots, .. } => slots,
            _ => Vec::new(),
        }
    }

    fn status(s: &State, health: &[SlotHealth]) -> EngineStatus {
        let cfg = s.engine.config();
        EngineStatus {
            master: s.master.clone(),
            sample_rate: cfg.sample_rate,
            block: cfg.block as u32,
            blocks: s.engine.blocks(),
            dsp_load: s.engine.dsp_load(),
            xruns: health.iter().map(|h| h.underruns + h.overruns).sum(),
        }
    }

    /// Diffs the current state against the last published one; returns the version.
    fn publish(s: &mut State) -> u64 {
        // First, so the version a reply names already says what undo would do.
        remember(s);
        let health = health(s);
        let status = status(s, &health);
        let mut list = s.device_list.lock().map(|l| l.clone()).unwrap_or_default();
        list.extend(s.devices.net_devices());
        let now = published_state(&mut s.engine, &s.devices, &list, status);
        // Read before the lists: a change in between is published next time.
        let revision = s.scanner.revision();
        let mut now = with_plugins(now, &mut s.engine, &s.scanner, s.listed);
        (now.undo, now.redo) = (s.history.undo_label(), s.history.redo_label());
        if s.listed.replace(revision) == Some(revision) && now.plugins.is_empty() && now.bad_plugins.is_empty() {
            s.publisher.publish_same_plugins(now)
        } else {
            s.publisher.publish(now)
        }
    }

    /// Changes the plugin library, then publishes it.
    fn library(state: &Mutex<State>, change: impl FnOnce(&Scanner) -> Result<(), String>) -> Response {
        let mut s = lock(state);
        match change(&s.scanner) {
            Ok(()) => Response::Applied { version: publish(&mut s) },
            Err(e) => Response::Error(e),
        }
    }

    /// Where the mix and the presets use each plugin file.
    fn plugins_in_use(
        chains: &[confluence_api::BusChain],
        slots: &[confluence_api::SlotState],
        presets: &confluence_engine::presets::Presets,
    ) -> std::collections::HashMap<String, Vec<String>> {
        let mut out: std::collections::HashMap<String, Vec<String>> = Default::default();
        let mut put = |path: String, place: String| {
            let at = out.entry(path).or_default();
            if !at.contains(&place) {
                at.push(place);
            }
        };
        for c in chains {
            let slot = slots.iter().find(|s| s.id == c.bus);
            let name = slot.map_or_else(|| format!("bus {}", c.bus), |s| s.name.clone());
            for e in &c.effects {
                put(e.plugin.info.path.clone(), name.clone());
            }
        }
        for (path, name) in presets.plugin_files() {
            put(path, format!("Preset {name}"));
        }
        out
    }

    /// The Control API: commands, and subscriptions to the published state.
    /// Connections can stay open indefinitely (a GUI keeps one), so it holds the
    /// state weakly: only a command in progress keeps it alive at shutdown.
    struct Control {
        state: Weak<Mutex<State>>,
        shutdown: Arc<AtomicBool>,
        /// Set with `shutdown` by `RestartEngine`: the process exits with
        /// `confluence_api::RESTART_EXIT_CODE` so a supervisor starts it again.
        restart: Arc<AtomicBool>,
    }

    impl Control {
        /// Takes the last step back (or makes it again), published as one change.
        fn step(&self, undo: bool) -> Response {
            let Some(state) = self.state.upgrade() else {
                return Response::Error("the engine is shutting down".into());
            };
            let Some((label, puts)) = lock(&state).history.take(undo) else {
                return Response::Error(format!("there is nothing to {}", if undo { "undo" } else { "redo" }));
            };
            let mut failed: Vec<String> = Vec::new();
            let mut note = |r: Response| {
                if let Response::Error(e) = r {
                    failed.push(e);
                }
            };
            let mut rewrite = false;
            for put in &puts {
                let cmd = match put {
                    // Loading a plugin or a clip is slow: done without the lock.
                    Put::Run(
                        c @ (Command::LoadPlugin { .. }
                        | Command::InsertEffect { source: EffectSource::Plugin { .. }, .. }
                        | Command::PutSoundPad { .. }),
                    ) => {
                        note(self.apply(c));
                        continue;
                    }
                    // Devices open and close without the lock, too.
                    Put::Run(Command::FillPosition { pos, kind, name }) => {
                        let back = {
                            let State { engine, devices, .. } = &mut *lock(&state);
                            devices.put_back(engine, *pos, *kind, name)
                        };
                        rewrite = true;
                        note(match back {
                            Ok(true) => self.apply(&Command::SetEnabled { pos: *pos, on: true }),
                            Ok(false) => Response::Ok,
                            Err(e) => Response::Error(e),
                        });
                        continue;
                    }
                    Put::Run(c @ (Command::SetVirtual { .. } | Command::ClearPosition { .. })) => {
                        note(self.apply(c));
                        continue;
                    }
                    Put::Run(c) => c.clone(),
                    Put::RemoveBus(at) => {
                        let s = lock(&state);
                        match s.engine.resolve_bus(&BusRef::At(*at)) {
                            Ok(id) => Command::RemoveSlot { id },
                            // Gone already: which is what was asked.
                            Err(_) => continue,
                        }
                    }
                };
                let mut s = lock(&state);
                let State { engine, journal, .. } = &mut *s;
                let cmd = effects::by_key(engine, &cmd);
                let r = engine.handle(&cmd);
                if matches!(r, Response::Ok | Response::SlotsAdded(_) | Response::EffectAdded { .. }) {
                    rewrite |= matches!(cmd, Command::AddBus { .. } | Command::RemoveSlot { .. });
                    if let Err(e) = journal.append(&journal_form(engine, &cmd)) {
                        note(Response::Error(format!("applied but not saved: {e}")));
                    }
                }
                note(r);
            }
            let mut s = lock(&state);
            let State { engine, journal, .. } = &mut *s;
            // As when a slot is removed by hand: its routes must not come back.
            if rewrite {
                if let Err(e) = journal.compact(&state_commands(engine)) {
                    note(Response::Error(format!("applied but not saved: {e}")));
                }
            }
            let version = publish(&mut s);
            match failed.first() {
                None => Response::Applied { version },
                Some(e) => Response::Error(format!("not all of the {label} could be put back: {e}")),
            }
        }

        /// Runs a batch's edits together: one lock, one published change.
        fn batch(&self, commands: &[Command]) -> Response {
            if commands.len() > confluence_api::MAX_BATCH {
                return Response::Error(format!("a batch holds at most {} edits", confluence_api::MAX_BATCH));
            }
            if !commands.iter().all(Command::fits_batch) {
                return Response::Error("a batch holds only routes, parameters, colours and names".into());
            }
            let Some(state) = self.state.upgrade() else {
                return Response::Error("the engine is shutting down".into());
            };
            let mut s = lock(&state);
            let State { engine, journal, .. } = &mut *s;
            let mut failed = None;
            for cmd in commands {
                let cmd = &effects::by_key(engine, cmd);
                let problem = match engine.handle(cmd) {
                    Response::Error(e) => Some(e),
                    _ => match journal.append(&journal_form(engine, cmd)) {
                        Err(e) => Some(format!("applied but not saved: {e}")),
                        Ok(()) => None,
                    },
                };
                failed = failed.or(problem);
            }
            let version = publish(&mut s);
            failed.map_or(Response::Applied { version }, Response::Error)
        }

        /// Runs a command and remembers how to take it back.
        fn remembered(&self, cmd: &Command) -> Response {
            if let Some(state) = self.state.upgrade() {
                let mut s = lock(&state);
                let reach = undo::reach(&s.engine, cmd);
                let before = undo::capture(&mut s.engine, reach);
                let thread = std::thread::current().id();
                let device = s.devices.emptied_by(cmd);
                let label = match device {
                    Some(_) => "device removal".into(),
                    None => undo::label(cmd),
                };
                s.remembering.push(Remembering { thread, label, reach, before, device });
            }
            let resp = self.apply(cmd);
            if let Some(state) = self.state.upgrade() {
                // Not published (it failed): nothing to remember.
                let me = std::thread::current().id();
                lock(&state).remembering.retain(|r| r.thread != me);
            }
            resp
        }
    }

    impl Service for Control {
        fn handle(&self, cmd: &Command) -> Response {
            match cmd {
                Command::Undo => return self.step(true),
                Command::Redo => return self.step(false),
                _ => {}
            }
            let forgets = self.state.upgrade().is_some_and(|state| {
                let s = lock(&state);
                undo::forgets(&s.engine, cmd) && s.devices.emptied_by(cmd).is_none()
            });
            if !forgets {
                return if undo::undoable(cmd) { self.remembered(cmd) } else { self.apply(cmd) };
            }
            let resp = self.apply(cmd);
            if let (Response::Applied { .. } | Response::Added { .. }, Some(state)) = (&resp, self.state.upgrade()) {
                let mut s = lock(&state);
                s.history.clear();
                publish(&mut s);
            }
            resp
        }

        fn subscribe(&self, meters: bool) -> Option<(confluence_api::State, Receiver<Event>)> {
            self.state.upgrade().map(|state| lock(&state).publisher.subscribe(meters))
        }
    }

    impl Control {
        /// Carries out a command.
        fn apply(&self, cmd: &Command) -> Response {
            if let Command::Batch { commands, .. } = cmd {
                return self.batch(commands);
            }
            if *cmd == Command::Shutdown {
                self.shutdown.store(true, Ordering::SeqCst);
                return Response::Ok;
            }
            if *cmd == Command::RestartEngine {
                // Answered before it stops: the state is saved on the way out
                // (the same clean shutdown), then the distinct code says why.
                eprintln!("confluence-engine: restart asked for; saving and stopping");
                self.restart.store(true, Ordering::SeqCst);
                self.shutdown.store(true, Ordering::SeqCst);
                return Response::Ok;
            }
            if let Command::Hello { min_version, max_version } = cmd {
                return confluence_engine::handshake::welcome(*min_version, *max_version);
            }
            let Some(state) = self.state.upgrade() else {
                return Response::Error("the engine is shutting down".into());
            };
            let state = &state;
            // Device enumeration and driver initialisation can be slow (a bad
            // driver can take seconds): do them without the lock, so the
            // engine keeps ticking and other clients keep being answered.
            match cmd {
                Command::ListPlugins => return Response::Plugins(lock(state).scanner.list().0),
                Command::GetLibrary => {
                    let s = &mut *lock(state);
                    let in_use = plugins_in_use(&s.engine.bus_chains(), &s.publisher.state().slots, &s.presets);
                    return Response::Library(Box::new(s.scanner.library(&in_use)));
                }
                Command::ChoosePlugins { choices } => return library(state, |l| l.choose_plugins(choices)),
                Command::StarPlugins { paths, on } => return library(state, |l| l.star(paths, *on)),
                Command::SetNewPlugins { policy } => return library(state, |l| l.set_new_plugins(*policy)),
                Command::PutShelf { name, paths } => return library(state, |l| l.put_shelf(name, paths)),
                Command::DeleteShelf { name } => return library(state, |l| l.delete_shelf(name)),
                Command::RescanPlugins { paths } => {
                    return library(state, |l| {
                        l.rescan(paths);
                        Ok(())
                    })
                }
                Command::LearnFromProjects { folders } => return library(state, |l| l.learn(folders)),
                Command::StopLearning => {
                    return library(state, |l| {
                        l.stop_learning();
                        Ok(())
                    })
                }
                Command::TakePhotos { paths } => return library(state, |l| l.take_photos(paths)),
                Command::StopPhotos => {
                    return library(state, |l| {
                        l.stop_photos();
                        Ok(())
                    })
                }
                Command::GetEngineSettings => {
                    let s = lock(state);
                    let (saved, _) = confluence_engine::settings::load(&s.settings_file);
                    return Response::EngineSettings { saved, running: s.running };
                }
                Command::SetEngineSettings { settings } => {
                    let s = lock(state);
                    return match confluence_engine::settings::save(&s.settings_file, settings) {
                        Ok(()) => Response::EngineSettings { saved: *settings, running: s.running },
                        Err(e) => Response::Error(e),
                    };
                }
                Command::InjectMidi { device, bytes } if (1..=3).contains(&bytes.len()) => {
                    let mut s = lock(state);
                    let ev = MidiEvent { device: device.clone(), bytes: bytes.clone() };
                    return match midi_in(&mut s, &ev) {
                        Ok(()) => Response::Applied { version: publish(&mut s) },
                        Err(e) => Response::Error(format!("applied but not saved: {e}")),
                    };
                }
                Command::LoadPlugin { bus, path, plugin_id } => {
                    return effects::load_plugin(state, bus, path, plugin_id)
                }
                Command::ListDevices => {
                    return match DeviceManager::list_devices() {
                        Ok(mut d) => {
                            let s = lock(state);
                            if let Ok(mut l) = s.device_list.lock() {
                                l.clone_from(&d);
                            }
                            d.extend(s.devices.net_devices());
                            Response::Devices(d)
                        }
                        Err(e) => Response::Error(e),
                    };
                }
                Command::Status => {
                    let mut s = lock(state);
                    let h = health(&mut s);
                    return Response::Status(status(&s, &h));
                }
                Command::AddDevice {
                    kind: kind @ (confluence_api::DeviceKind::Vasio | confluence_api::DeviceKind::Vaio),
                    name,
                } => {
                    let mut s = lock(state);
                    let State { engine, devices, journal, .. } = &mut *s;
                    return match devices.add(engine, *kind, name) {
                        Ok(ids) => {
                            // A swap or reshape moves and drops routes: save them as they are now.
                            if let Err(e) = journal.compact(&state_commands(engine)) {
                                publish(&mut s);
                                return Response::Error(format!("applied but not saved: {e}"));
                            }
                            let version = publish(&mut s);
                            Response::Added { ids, version }
                        }
                        Err(e) => Response::Error(e),
                    };
                }
                Command::AddDevice { .. } | Command::FillPosition { .. } | Command::SetEnabled { on: true, .. }
                    if !matches!(cmd, Command::SetEnabled { pos, .. } if pos.group.is_virtual()) =>
                {
                    let begun = {
                        let mut s = lock(state);
                        match cmd {
                            // Back on: its driver is loaded outside the lock too.
                            Command::SetEnabled { pos, .. } => match s.devices.begin_enable(*pos) {
                                Ok(Some(p)) => Ok(p),
                                Ok(None) => return Response::Ok,
                                Err(e) => Err(e),
                            },
                            Command::FillPosition { pos, kind, name } if !pos.group.is_virtual() => {
                                s.devices.begin_fill(Some(*pos), *kind, name)
                            }
                            Command::FillPosition { pos, .. } => {
                                Err(format!("{} is a virtual position: turn it on instead", pos.label()))
                            }
                            Command::AddDevice { kind, name } => s.devices.begin_add(*kind, name),
                            _ => unreachable!("matched above"),
                        }
                    };
                    let pending = match begun {
                        Ok(p) => p,
                        Err(e) => return Response::Error(e),
                    };
                    let loaded = pending.load();
                    let attached = {
                        let mut s = lock(state);
                        let State { engine, devices, .. } = &mut *s;
                        match devices.attach_add(engine, loaded) {
                            Ok(a) => a,
                            Err(e) => return Response::Error(e),
                        }
                    };
                    // Starting an ASIO driver can be slow too: not under the lock.
                    let started = attached.start();
                    let mut s = lock(state);
                    let State { engine, devices, journal, .. } = &mut *s;
                    let added = devices.commit_add(engine, started);
                    return match added {
                        Ok(ids) => {
                            // A swap or reshape moves and drops routes: save them as they are now.
                            if let Err(e) = journal.compact(&state_commands(engine)) {
                                publish(&mut s);
                                return Response::Error(format!("applied but not saved: {e}"));
                            }
                            let version = publish(&mut s);
                            if matches!(cmd, Command::SetEnabled { .. }) {
                                Response::Applied { version }
                            } else {
                                Response::Added { ids, version }
                            }
                        }
                        Err(e) => {
                            // Still offline (no longer off): show it.
                            publish(&mut s);
                            Response::Error(e)
                        }
                    };
                }
                _ => {
                    if let Some(resp) = effects::patch(state, cmd).or_else(|| effects::command(state, cmd)) {
                        return resp;
                    }
                }
            }
            // Decoding a clip can take seconds: do it without the lock, so MIDI
            // and every other client keep being served.
            let decoded = match cmd {
                Command::LoadSoundClip { .. } | Command::PutSoundPad { .. } | Command::EditSoundPad { .. } => {
                    let (rate, path) = {
                        let s = lock(state);
                        (s.engine.config().sample_rate, s.engine.sound_decode_path(cmd))
                    };
                    path.map(|path| confluence_engine::soundboard::decode_clip(&path, rate))
                }
                _ => None,
            };
            let mut s = lock(state);
            let State { engine, devices, journal, net_addr, .. } = &mut *s;
            let cmd = &effects::by_key(engine, cmd);
            let mut resp = match pair_command(devices, cmd, net_addr) {
                Some(resp) => resp,
                None => match devices.handle(engine, cmd) {
                    Some(resp) => resp,
                    None => engine.handle_decoded(cmd, decoded),
                },
            };
            devices.annotate(&mut resp);
            if let (Command::AddBus { .. }, Response::SlotsAdded(ids)) = (cmd, &resp) {
                let ids = ids.clone();
                // The engine placed the bus: save its placement, not the request,
                // so it comes back on the same channels after a restart.
                if let Err(e) = journal.compact(&state_commands(engine)) {
                    publish(&mut s);
                    return Response::Error(format!("applied but not saved: {e}"));
                }
                return Response::Added { ids, version: publish(&mut s) };
            }
            if resp == Response::Ok {
                // Removing a slot also removes its routes: rewrite the journal
                // so they do not come back, on other devices, after a restart.
                let saved = match cmd {
                    Command::RemoveSlot { .. }
                    | Command::ClearPosition { .. }
                    | Command::SetVirtual { .. }
                    | Command::SetEnabled { .. }
                    | Command::SetMaster { .. } => journal.compact(&state_commands(engine)),
                    _ if cmd.is_mutation() => {
                        let mut saved = journal.append(&journal_form(engine, cmd));
                        if let (Ok(()), Command::SaveScene { name, .. }) = (&saved, cmd) {
                            if let Some(c) = engine.scene_effects_command(name.trim()) {
                                saved = journal.append(&c);
                            }
                        }
                        saved
                    }
                    _ => Ok(()),
                };
                if let Err(e) = saved {
                    publish(&mut s);
                    return Response::Error(format!("applied but not saved: {e}"));
                }
                // What the trigger's action lists did, after the trigger itself.
                for c in engine.take_action_commands() {
                    if let Err(e) = journal.append(&journal_form(engine, &c)) {
                        publish(&mut s);
                        return Response::Error(format!("applied but not saved: {e}"));
                    }
                }
                if cmd.is_mutation()
                    || matches!(
                        cmd,
                        Command::RemoveSlot { .. }
                            | Command::ClearPosition { .. }
                            | Command::SetVirtual { .. }
                            | Command::SetEnabled { .. }
                            | Command::SetMaster { .. }
                    )
                {
                    // Published before the reply, so its version includes this change.
                    return Response::Applied { version: publish(&mut s) };
                }
                // Not saved, but shown: published at once so the window follows.
                if matches!(
                    cmd,
                    Command::LearnMidi { .. }
                        | Command::LearnControl { .. }
                        | Command::LearnTrigger { .. }
                        | Command::Panic
                        | Command::CancelMidiLearn
                        | Command::ShowEditor { .. }
                        | Command::HideEditor { .. }
                        | Command::FireMarker { .. }
                        | Command::ClearMidiMonitor
                        | Command::ReloadScriptlets
                        | Command::PlaySoundClip { .. }
                        | Command::StopSoundClip { .. }
                        | Command::StopAllClips
                        | Command::LearnSoundMidi { .. }
                        | Command::CancelSoundMidiLearn
                ) {
                    publish(&mut s);
                }
            }
            resp
        }
    }

    /// Whatever drives the engine; dropping it stops the audio.
    enum Master {
        Internal(InternalClock),
        Asio(Box<AsioDevice>),
    }

    fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
        state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn data_dir() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        base.join("Confluence")
    }

    /// The minimal commands that recreate the engine's insert buses (on their
    /// channels) and then its matrix.
    fn state_commands(engine: &mut Engine) -> Vec<Command> {
        let mut buses: Vec<_> = engine.slots().into_iter().filter(|s| s.is_bus()).collect();
        buses.sort_by_key(|s| s.first_output);
        let mut out: Vec<Command> = buses
            .into_iter()
            .map(|s| Command::AddBus {
                name: s.name,
                channels: s.inputs,
                first_input: Some(s.first_input),
                first_output: Some(s.first_output),
            })
            .collect();
        out.extend(engine.plugin_commands());
        out.extend(engine.scene_commands());
        // After the scenes: recalling the current one turns macros too.
        out.extend(engine.macro_commands());
        out.extend(engine.note_commands());
        out.extend(engine.rig_commands());
        out.extend(engine.midi_commands());
        out.extend(engine.control_commands());
        out.extend(engine.widget_commands());
        out.extend(engine.action_commands());
        out.extend(engine.script_commands());
        out.extend(engine.scriptlet_commands());
        out.extend(engine.color_commands());
        out.extend(engine.label_commands());
        out.push(Command::SetTail { enabled: engine.tail().enabled, timeout_ms: engine.tail().timeout_ms });
        out.extend(engine.soundboard_commands());
        // Mid-morph, the routes are saved where the morph is taking them.
        out.extend(engine.settled_points().into_iter().map(|p| Command::SetPoint {
            input: p.input,
            output: p.output,
            gain_db: p.gain_db,
            mute: p.mute,
            invert: p.invert,
        }));
        // Last, after everything the rig holds: replaying it names the rig in
        // force again (the bindings and groups above cleared it).
        if let Some(name) = engine.current_rig() {
            out.push(Command::RecallRig { name: name.to_string() });
        }
        out
    }

    pub fn run(args: Args) -> Result<std::process::ExitCode, Box<dyn Error>> {
        if let Err(e) = disable_power_throttling() {
            eprintln!("confluence-engine: warning: could not disable power throttling: {e}");
        }
        confluence_client::running::mark();
        let pipe = args.pipe.clone().unwrap_or_else(default_pipe_name);
        // Claim the pipe name before touching any state: a second engine must
        // fail here, not after it has replayed and compacted the journal.
        let listener = PipeServer::bind(&pipe)?;
        let journal_path = args.journal.clone().unwrap_or_else(|| data_dir().join("journal.bin"));
        let (mut journal, replay) = Journal::open(&journal_path)?;

        // The saved devices name the master, if no --master does.
        let devices_file = args.devices.clone().unwrap_or_else(|| data_dir().join("devices.json"));
        let (mut devices, mut warnings) = DeviceManager::open_file(devices_file.clone());
        // Start-up settings live next to the devices; a flag wins over them.
        let settings_file = devices_file.with_file_name(confluence_engine::settings::FILE);
        let (saved, problem) = confluence_engine::settings::load(&settings_file);
        warnings.extend(problem);
        let bind = args.net_bind.unwrap_or(if saved.lan {
            std::net::Ipv4Addr::UNSPECIFIED.into()
        } else {
            std::net::Ipv4Addr::LOCALHOST.into()
        });
        let mut master_arg = args
            .master
            .clone()
            .or_else(|| devices.saved_master_name().map(|n| format!("asio:{n}")))
            .unwrap_or_else(|| "internal".into());
        // An ASIO master fixes the engine's rate and block: open it first.
        // A master that is away (unplugged, its driver not running) must not
        // keep the engine from starting: its position stays saved and offline,
        // and the internal clock runs until it is back.
        let wanted = master_arg.clone();
        let asio_master = match wanted.strip_prefix("asio:") {
            Some(name) => match AsioDevice::open_installed(name) {
                Ok(dev) => Some((name.to_string(), dev)),
                Err(e) => {
                    eprintln!(
                        "confluence-engine: warning: master '{name}' is not available ({e}); \
                         running on the internal clock"
                    );
                    master_arg = "internal".into();
                    None
                }
            },
            None if master_arg == "internal" => None,
            None => return Err(format!("unknown master '{master_arg}': use internal or asio:<name>").into()),
        };
        let (rate, block) = match &asio_master {
            Some((_, dev)) => (dev.info().sample_rate, dev.info().preferred_block.max(1) as usize),
            None => (args.rate.unwrap_or(saved.rate as f64), args.block.unwrap_or(saved.block as usize)),
        };
        let (mut engine, mut audio) = Engine::new(EngineConfig::new(rate, block));
        // Scriptlets live next to the journal; the chain itself is in it.
        let scriptlet_dir = journal_path.parent().unwrap_or(std::path::Path::new(".")).join("scriptlets");
        if let Err(e) = engine.open_scriptlets(&scriptlet_dir) {
            eprintln!("confluence-engine: warning: the scriptlet library could not be opened: {e}");
        }
        let presets = Presets::new(journal_path.with_file_name(presets::DIR));
        let (photos_tx, photos_rx) = std::sync::mpsc::channel();
        let plugin_thread = PluginThread::start_with_photos(photos_tx)?;
        let exe = std::env::current_exe()?;
        let replay = confluence_engine::journal::collapse_params(replay);
        // Edits of one pad replay as its last state: hundreds would each decode
        // the file again and queue another clip.
        let replay = confluence_engine::journal::collapse_soundboard(replay);
        for cmd in &replay {
            match cmd {
                Command::LoadPlugin { bus, path, plugin_id } => {
                    effects::replay_load(&mut engine, &exe, &plugin_thread, bus, path, plugin_id, None)
                }
                Command::InsertEffect { bus, position, source: EffectSource::Plugin { path, plugin_id }, key } => {
                    let place = Some((*position, *key));
                    effects::replay_load(&mut engine, &exe, &plugin_thread, bus, path, plugin_id, place)
                }
                // At start-up a recall lands at once: no morph before audio runs.
                Command::RecallScene { name } => {
                    let _ = engine.recall_scene_at(name, Instant::now(), true);
                }
                // The part is restored without running its action lists: the
                // actions' own changes are in the journal after it.
                Command::SetSongPart { song, part } => {
                    let _ = engine.restore_song_part(song, part);
                }
                _ => {
                    engine.handle(cmd);
                }
            }
            // The audio side does not run during replay: apply what each
            // command queued for it, before the mailbox fills and drops (a
            // dropped effect or clip would be missing, or silent), and take
            // back what it replaced.
            audio.drain_messages();
            engine.drain_returns();
        }
        // Groups replay before the points they govern: a radio set may have
        // been left with several members on, so settle it once at the end.
        engine.settle_radios();
        // What a replayed recall settled is already part of the state being
        // compacted below, not a change to journal again.
        engine.take_action_commands();
        let plugin_dirs = match &args.clap_path {
            Some(dirs) => std::env::split_paths(dirs).collect(),
            None => plugins::default_dirs(),
        };
        let store = devices_file.parent().map(std::path::Path::to_path_buf);
        let (scanner, warning) = Scanner::open(exe.clone(), plugin_dirs, store);
        warnings.extend(warning);
        scanner.develop(photos_rx);
        journal.compact(&state_commands(&mut engine))?;
        // A version-1 device setup was migrated: colours move to positions.
        let rekeys = devices.take_color_rekeys();
        if !rekeys.is_empty() {
            confluence_engine::migrate::backup(&journal_path)?;
            engine.rekey_colors(&rekeys);
            journal.compact(&state_commands(&mut engine))?;
        }

        let mut net_addr = None;
        if let Some(net) = start_net(&args, bind, &devices_file) {
            net_addr = Some(std::net::SocketAddr::new(bind, net.host.port()).to_string());
            devices = devices.with_net(net);
            warnings.extend(devices.restore_paired());
        }
        let master = match asio_master {
            Some((name, mut dev)) => {
                devices.claim_master(&name);
                // A master with a saved placement goes first so it gets its old
                // channels; a new master takes whatever the restored devices leave.
                let placement = devices.saved_master(&name);
                if placement.is_none() {
                    warnings.extend(devices.restore(&mut engine));
                }
                let (master_id, _, ch) = start_asio_master(&mut dev, &mut engine, audio, &name, placement)?;
                devices.watch_master(master_id, dev.health());
                if placement.is_some() {
                    warnings.extend(devices.restore(&mut engine));
                }
                devices.set_master(&name, ch)?;
                eprintln!("confluence-engine: master asio:{name} at {rate} Hz, {block} frames");
                Master::Asio(Box::new(dev))
            }
            None => {
                warnings.extend(devices.restore(&mut engine));
                Master::Internal(InternalClock::start(audio, rate)?)
            }
        };
        for w in warnings {
            eprintln!("confluence-engine: warning: {w}");
        }
        // The device list starts empty and is filled by the scan thread below,
        // so a slow enumeration never delays the engine's start.
        let device_list = Arc::new(Mutex::new(Vec::new()));
        let first = EngineStatus {
            master: master_arg.clone(),
            sample_rate: rate,
            block: block as u32,
            blocks: 0,
            dsp_load: 0.0,
            xruns: 0,
        };
        let first = with_plugins(published_state(&mut engine, &devices, &[], first), &mut engine, &scanner, None);
        let publisher = Publisher::new(first);
        let state = Arc::new(Mutex::new(State {
            engine,
            journal,
            devices,
            publisher,
            listed: None,
            history: History::default(),
            remembering: Vec::new(),
            settings_file,
            presets,
            running: confluence_api::EngineSettings {
                rate: rate as u32,
                block: block as u32,
                lan: !bind.is_loopback(),
            },
            device_list: device_list.clone(),
            master: master_arg.clone(),
            net_addr,
            plugin_thread,
            scanner,
            exe,
            midi: (!args.no_midi).then(|| MidiHub::new(Box::new(WinmmProvider))),
        }));
        let shutdown = Arc::new(AtomicBool::new(false));
        let restart = Arc::new(AtomicBool::new(false));
        {
            let stop = shutdown.clone();
            std::thread::Builder::new().name("confluence-device-scan".into()).spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    if let Ok(d) = DeviceManager::list_devices() {
                        if let Ok(mut l) = device_list.lock() {
                            *l = d;
                        }
                    }
                    let next = Instant::now() + DEVICE_SCAN;
                    while !stop.load(Ordering::SeqCst) && Instant::now() < next {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            })?;
        }
        let handler =
            Arc::new(Control { state: Arc::downgrade(&state), shutdown: shutdown.clone(), restart: restart.clone() });
        let server = listener.serve(handler.clone())?;
        eprintln!("confluence-engine: listening on {}", pipe_path(&pipe));

        // Driver reset requests are applied off the control loop: closing and
        // opening a device can take seconds, and the loop must keep ticking.
        let (recover_tx, recover_rx) = std::sync::mpsc::channel::<confluence_api::PosId>();
        {
            // Weak: a clone would keep the state alive and hold up the shutdown.
            let (handler, state) = (handler.clone(), Arc::downgrade(&state));
            std::thread::Builder::new().name("confluence-recover".into()).spawn(move || {
                use std::sync::mpsc::RecvTimeoutError;
                // When a device that came back was last tried.
                let mut tried: std::collections::HashMap<confluence_api::PosId, Instant> = Default::default();
                loop {
                    let pos = match recover_rx.recv_timeout(LOOK_FOR_RETURNED) {
                        Ok(pos) => pos,
                        Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {
                            // A Windows device that was unplugged and is there again.
                            tried.retain(|_, at| at.elapsed() < RETRY_RETURNED);
                            let Some(shared) = state.upgrade() else { break };
                            let missing = lock(&shared).devices.missing_endpoints();
                            drop(shared);
                            let Some(m) = missing.iter().find(|m| !tried.contains_key(&m.pos) && m.is_back()) else {
                                continue;
                            };
                            tried.insert(m.pos, Instant::now());
                            m.pos
                        }
                    };
                    if let Response::Error(e) = handler.handle(&Command::SetEnabled { pos, on: false }) {
                        eprintln!("confluence-engine: warning: {} could not be closed for a reset: {e}", pos.label());
                        continue;
                    }
                    if let Response::Error(e) = handler.handle(&Command::SetEnabled { pos, on: true }) {
                        eprintln!("confluence-engine: warning: {} could not be reopened: {e}", pos.label());
                    }
                }
            })?;
        }

        let mut ticks = 0u64;
        let (mut next_tick, mut next_meter) = (Instant::now() + TICK, Instant::now() + METER_PERIOD);
        // The next deadline after `due`, `period` on (or from `now` if it fell behind).
        let advance = |due: Instant, now: Instant, period: Duration| {
            if now > due + period {
                now + period
            } else {
                due + period
            }
        };
        while !shutdown.load(Ordering::SeqCst) {
            let wake = next_tick.min(next_meter);
            let now = Instant::now();
            if wake > now {
                std::thread::sleep(wake - now);
            }
            let now = Instant::now();
            if now >= next_meter {
                next_meter = advance(next_meter, now, METER_PERIOD);
                // Meters about 60 times a second, measured out only for those who asked.
                let mut s = lock(&state);
                if s.publisher.has_meter_subscribers() {
                    let frame = s.engine.meter_frame();
                    let effects = s.engine.effect_levels();
                    let modulated = s.engine.modulated_params();
                    let notes = s.engine.held_notes();
                    s.publisher.meters(frame, effects, modulated, &notes);
                }
            }
            if now < next_tick {
                continue;
            }
            next_tick = advance(next_tick, now, TICK);
            let mut s = lock(&state);
            s.engine.tick();
            // What action lists did on this tick (waits resumed, scenes recalled).
            for c in s.engine.take_action_commands() {
                if let Err(e) = s.journal.append(&c) {
                    eprintln!("confluence-engine: warning: an action was not saved: {e}");
                }
            }
            for p in s.engine.take_returned_processors() {
                s.plugin_thread.reclaim(p);
            }
            midi_tick(&mut s);
            ticks += 1;
            if ticks.is_multiple_of(PUBLISH_TICKS) {
                // Network streams whose engine was not found come back once it is.
                let State { devices, engine, .. } = &mut *s;
                devices.retry_offline_net(engine);
                // A pairing completed on the network thread is written down here.
                if let Some(e) = devices.sync_paired() {
                    eprintln!("confluence-engine: warning: {e}");
                }
                // Peers restored from disk get their stream keys back by
                // reconnecting (the lower key initiates, so the two ends never glare).
                if let Some(h) = devices.net_host() {
                    h.retry_reconnects();
                }
                // App captures follow their app: offline when it exits, back when it runs.
                if ticks.is_multiple_of(FOLLOW_APPS_TICKS) {
                    devices.follow_apps(engine, &confluence_provider_wasapi::process_alive, &|name| {
                        confluence_provider_wasapi::find_process(name).ok()
                    });
                }
                // A driver that asked to reset: close and reopen its device,
                // keeping its slots and routes (the master is left to a restart).
                for pos in devices.take_recovery_requests(Instant::now()) {
                    let _ = recover_tx.send(pos);
                }
                if ticks.is_multiple_of(LOADS_TICKS) && s.publisher.has_meter_subscribers() {
                    let loads = s.engine.effect_loads();
                    s.publisher.loads(loads);
                }
                // Catches changes no command made: devices lost or back, a DAW attaching.
                publish(&mut s);
                // Values changed in plugin editors are saved like any other change.
                let edited = s.engine.take_edited_values(Instant::now());
                for c in &edited {
                    if let Err(e) = s.journal.append(c) {
                        eprintln!("confluence-engine: warning: a plugin edit was not saved: {e}");
                    }
                }
                // A long session of edits: rewrite the journal as the current state.
                if s.journal.size() > JOURNAL_COMPACT_BYTES {
                    let State { engine, journal, .. } = &mut *s;
                    if let Err(e) = journal.compact(&state_commands(engine)) {
                        eprintln!("confluence-engine: warning: the journal could not be compacted: {e}");
                    }
                }
                let h = health(&mut s);
                let st = status(&s, &h);
                s.publisher.telemetry(st, h);
            }
        }
        server.stop();
        {
            // Plugins keep settings that no command changed (e.g. a loaded file): save them.
            let mut s = lock(&state);
            let State { engine, journal, .. } = &mut *s;
            if let Err(e) = journal.compact(&state_commands(engine)) {
                eprintln!("confluence-engine: warning: the final save failed: {e}");
            }
        }
        // Ends every subscription, so their connection threads let go of the state.
        lock(&state).publisher.close();
        // Soft devices first (their bridges feed the engine), then the master.
        // A command may still be loading or starting a device without the
        // lock: give it a moment to finish. The master is stopped either way.
        let give_up = Instant::now() + Duration::from_secs(5);
        let mut state = state;
        let state = loop {
            match Arc::try_unwrap(state) {
                Ok(m) => break Some(m.into_inner().unwrap_or_else(|p| p.into_inner())),
                Err(shared) if Instant::now() < give_up => {
                    state = shared;
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    eprintln!("confluence-engine: a device was still being added; stopping anyway");
                    break None;
                }
            }
        };
        if let Some(state) = state {
            drop(state.devices);
        }
        match master {
            Master::Internal(clock) => {
                clock.stop();
            }
            Master::Asio(mut dev) => dev.stop(),
        }
        // Everything is saved and released: say why the process ended so a
        // supervisor (the GUI's launcher) can start it again.
        Ok(if restart.load(Ordering::SeqCst) {
            std::process::ExitCode::from(confluence_api::RESTART_EXIT_CODE)
        } else {
            std::process::ExitCode::SUCCESS
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn small() -> Engine {
            let mut cfg = EngineConfig::new(48_000.0, 64);
            cfg.max_inputs = 16;
            cfg.max_outputs = 16;
            Engine::new(cfg).0
        }

        fn binding() -> confluence_api::MidiBinding {
            confluence_api::MidiBinding { device: "Pad".into(), channel: 1, cc: 7, input: 0, output: 1 }
        }

        #[test]
        fn a_recalled_rig_survives_two_restarts() {
            let mut e = small();
            e.handle(&Command::SetPoint { input: 0, output: 1, gain_db: 0.0, mute: false, invert: false });
            e.set_midi_binding(binding());
            assert_eq!(e.handle(&Command::SaveRig { name: "Main".into() }), Response::Ok);
            assert_eq!(e.handle(&Command::RecallRig { name: "Main".into() }), Response::Ok);
            for round in 1..=2 {
                let mut back = small();
                for cmd in state_commands(&mut e) {
                    back.handle(&cmd);
                }
                assert_eq!(back.current_rig(), Some("Main"), "still shown after restart {round}");
                assert_eq!(back.midi_bindings(), e.midi_bindings());
                e = back;
            }
        }

        /// A minimal 16-bit PCM WAV file.
        fn wav(path: &std::path::Path) {
            let samples: Vec<i16> = (0..64).map(|i| i as i16 * 100).collect();
            let data = (samples.len() * 2) as u32;
            let mut b: Vec<u8> = Vec::new();
            b.extend_from_slice(b"RIFF");
            b.extend_from_slice(&(36 + data).to_le_bytes());
            b.extend_from_slice(b"WAVEfmt ");
            b.extend_from_slice(&16u32.to_le_bytes());
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&48_000u32.to_le_bytes());
            b.extend_from_slice(&96_000u32.to_le_bytes());
            b.extend_from_slice(&2u16.to_le_bytes());
            b.extend_from_slice(&16u16.to_le_bytes());
            b.extend_from_slice(b"data");
            b.extend_from_slice(&data.to_le_bytes());
            for s in &samples {
                b.extend_from_slice(&s.to_le_bytes());
            }
            std::fs::write(path, b).unwrap();
        }

        #[test]
        fn a_loaded_clip_is_journaled_as_its_pad_and_replays() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("horn.wav");
            wav(&path);
            let mut e = small();
            let load =
                Command::LoadSoundClip { pad: Box::new(confluence_api::SoundPad::new("Horn", path.to_str().unwrap())) };
            assert_eq!(e.handle(&load), Response::Ok);
            let Command::PutSoundPad { pad } = journal_form(&e, &load) else {
                panic!("a loaded clip is kept as the pad it became")
            };
            assert_ne!(pad.id, 0, "the pad's id is fixed when it is saved");
            assert_eq!(pad.frames, 64);
            // Replaying the journaled form recreates the pad (the PCM is
            // decoded again from its path).
            let mut back = small();
            assert_eq!(back.handle(&Command::PutSoundPad { pad: pad.clone() }), Response::Ok);
            assert_eq!(back.soundboard_pads(), [*pad]);
            // And a compacted journal holds it too.
            let saved = state_commands(&mut e);
            assert!(saved.iter().any(|c| matches!(c, Command::PutSoundPad { .. })));
        }

        #[test]
        fn a_saved_rig_is_journaled_as_what_it_captured() {
            let mut e = small();
            e.set_midi_binding(binding());
            let save = Command::SaveRig { name: " Main ".into() };
            assert_eq!(e.handle(&save), Response::Ok);
            let Command::PutRig { rig } = journal_form(&e, &save) else {
                panic!("a save is kept as the rig it captured")
            };
            assert_eq!(rig.name, "Main");
            assert_eq!(rig.bindings, [binding()]);
            // Replaying the journaled form restores the same rig.
            let mut back = small();
            back.handle(&Command::PutRig { rig });
            assert_eq!(back.rig_infos(), e.rig_infos());
        }
    }
}
