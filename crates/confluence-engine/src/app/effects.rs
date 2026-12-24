//! Effects and presets over the pipe: whatever loads a plugin or reads a file
//! does so without the engine's lock, and is journaled as what it came to
//! (the effects, their states and values), not as the request.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use confluence_api::{BusRef, Command, EffectSource, PluginInfo, Response};
use confluence_engine::{load_builtin, EffectSetup, Ends, Engine, PluginParts};
use confluence_plugin_host::PluginThread;

use super::{bus_place, lock, open_plugin, publish, State};

/// What loading an effect takes, copied out so the lock is not held meanwhile.
struct Loader {
    exe: PathBuf,
    thread: PluginThread,
    rate: f64,
    block: usize,
    /// The bus, by its send column: slot ids and effects may change meanwhile.
    at: u32,
    channels: u32,
}

impl Loader {
    fn new(s: &State, bus: &BusRef) -> Result<Loader, String> {
        let b = s.engine.resolve_bus(bus).map_err(|e| e.to_string())?;
        let (at, channels) = bus_place(&s.engine, b).ok_or_else(|| format!("no slot with id {b}"))?;
        Ok(Loader { at, ..Loader::sized(s, channels) })
    }

    /// For a bus of `channels` that is not there yet.
    fn sized(s: &State, channels: u32) -> Loader {
        let cfg = s.engine.config();
        let (exe, thread) = (s.exe.clone(), s.plugin_thread.clone());
        Loader { exe, thread, rate: cfg.sample_rate, block: cfg.block, at: u32::MAX, channels }
    }

    fn open(&self, source: &EffectSource) -> Result<PluginParts, String> {
        match source {
            EffectSource::Builtin { name } => load_builtin(name, self.rate, self.block, self.channels as usize),
            EffectSource::Plugin { path, plugin_id } => {
                open_plugin(&self.exe, &self.thread, path, plugin_id, self.rate, self.block as u32, self.channels)
            }
        }
    }

    /// `parts` if there is still a place for them; else they go back to the
    /// plugin thread, the only one that may let go of a plugin.
    fn keep<T>(&self, parts: PluginParts, place: Result<T, String>) -> Result<(T, PluginParts), String> {
        match place {
            Ok(place) => Ok((place, parts)),
            Err(e) => {
                self.thread.reclaim(parts.1);
                Err(e)
            }
        }
    }

    /// The bus, if it has room for another effect.
    fn room(&self, engine: &Engine) -> Result<BusRef, String> {
        let bus = self.bus(engine)?;
        engine.check_room(&bus).map_err(|e| e.to_string())?;
        Ok(bus)
    }

    /// The bus, if it is still there as it was.
    fn bus(&self, engine: &Engine) -> Result<BusRef, String> {
        let bus = BusRef::At(self.at);
        let b = engine.resolve_bus(&bus).map_err(|e| e.to_string())?;
        match bus_place(engine, b) {
            Some((_, channels)) if channels == self.channels => Ok(bus),
            _ => Err("the bus changed while the effect was loading".into()),
        }
    }
}

/// `LoadPlugin` over the pipe: the check and the load take seconds, so they
/// run without the lock.
pub fn load_plugin(state: &Mutex<State>, bus: &BusRef, path: &str, id: &str) -> Response {
    let source = EffectSource::Plugin { path: path.to_string(), plugin_id: id.to_string() };
    answer(state, |state| {
        let (loader, target) = {
            let s = lock(state);
            let loader = Loader::new(&s, bus)?;
            // An effect that is not there fails before the plugin is loaded.
            let target = s.engine.saved_ref(bus).ok_or("the bus has no such effect")?;
            (loader, target)
        };
        let parts = loader.open(&source)?;
        let mut s = lock(state);
        let there = loader.bus(&s.engine).and_then(|_| s.engine.saved_ref(&target).ok_or("the effect is gone".into()));
        let (_, parts) = loader.keep(parts, there)?;
        s.engine.load_effect(&target, parts).map_err(|e| e.to_string())?;
        let bus = s.engine.saved_ref(&target).unwrap_or(target);
        let records = vec![Command::LoadPlugin { bus, path: path.to_string(), plugin_id: id.to_string() }];
        Ok(Done { state: s, records, key: None, failed: None })
    })
}

/// The commands about effects and presets that are not just the engine's;
/// `None` for any other.
pub fn command(state: &Mutex<State>, cmd: &Command) -> Option<Response> {
    let presets = || lock(state).presets.clone();
    let done = |r: Result<(), String>| match r {
        Ok(()) => Response::Ok,
        Err(e) => Response::Error(e),
    };
    Some(match cmd {
        // `key` is set when an undo puts an effect back.
        Command::InsertEffect { bus, position, source, key } => answer(state, |state| {
            let loader = {
                let s = lock(state);
                let loader = Loader::new(&s, bus)?;
                loader.room(&s.engine)?;
                loader
            };
            let parts = loader.open(source)?;
            let mut s = lock(state);
            let (bus, parts) = loader.keep(parts, loader.room(&s.engine))?;
            let key = s.engine.insert_effect(&bus, *position, *key, parts).map_err(|e| e.to_string())?;
            let record = Command::InsertEffect { bus, position: *position, source: source.clone(), key: Some(key) };
            Ok(Done { state: s, records: vec![record], key: Some(key), failed: None })
        }),
        Command::CopyEffect { from, to, position } => answer(state, |state| {
            let (setup, loader) = {
                let mut s = lock(state);
                let loader = Loader::new(&s, to)?;
                loader.room(&s.engine)?;
                (s.engine.effect_setup(from)?, loader)
            };
            let parts = loader.open(&setup.source())?;
            let mut s = lock(state);
            let (bus, parts) = loader.keep(parts, loader.room(&s.engine))?;
            let (key, records) = insert(&mut s.engine, bus, *position, parts, &setup)?;
            Ok(Done { state: s, records, key: Some(key), failed: None })
        }),
        Command::ListEffectPresets { effect } => Response::EffectPresets(presets().effects(effect.as_deref())),
        Command::SaveEffectPreset { bus, name } => {
            let setup = lock(state).engine.effect_setup(bus);
            done(setup.and_then(|s| presets().save_effect(name, &s)))
        }
        Command::LoadEffectPreset { bus, name } => answer(state, |state| {
            // The effect as the journal names it: it may move meanwhile.
            let (target, kind) = {
                let mut s = lock(state);
                let kind = s.engine.effect_setup(bus)?.effect_type().to_string();
                (s.engine.saved_ref(bus).ok_or("the bus has no such effect")?, kind)
            };
            let setup = presets().effect(&kind, name)?;
            let mut s = lock(state);
            if s.engine.effect_setup(&target)?.effect_type() != kind {
                return Err("the effect was replaced while the preset was loading".into());
            }
            let records = s.engine.apply_settings(&target, &setup)?;
            Ok(Done { state: s, records, key: None, failed: None })
        }),
        Command::DeleteEffectPreset { effect, name } => done(presets().delete_effect(effect, name)),
        Command::ListChainPresets => Response::ChainPresets(presets().chains()),
        Command::SaveChainPreset { bus, name } => {
            let chain = {
                let mut s = lock(state);
                s.engine.chain_setup(bus).and_then(|c| Ok((c, s.engine.chain_controls(bus)?)))
            };
            done(chain.and_then(|(setups, controls)| presets().save_chain(name, &setups, &controls)))
        }
        Command::LoadChainPreset { bus, name } => answer(state, |state| load_chain(state, bus, name)),
        Command::DeleteChainPreset { name } => done(presets().delete_chain(name)),
        _ => return None,
    })
}

/// The commands that put a bus in between, take one out or copy one; `None`
/// for any other. Effects are loaded before anything is changed, so the desk
/// is never seen half way.
pub fn patch(state: &Mutex<State>, cmd: &Command) -> Option<Response> {
    let done = match cmd {
        Command::HealBus { bus } => heal(state, bus),
        Command::SpliceEffect { routes, from, to, source, name } => {
            splice(state, Ends { routes, from, to }, source, name)
        }
        Command::CloneBus { bus, name } => clone_bus(state, bus, name),
        _ => return None,
    };
    let (mut s, made) = match done {
        Ok(done) => done,
        Err(e) => return Some(Response::Error(e)),
    };
    // The routes that went must not come back: the journal is written anew.
    let State { engine, journal, .. } = &mut *s;
    let saved = journal.compact(&super::state_commands(engine));
    let version = publish(&mut s);
    Some(match (saved, made) {
        (Err(e), _) => Response::Error(format!("applied but not saved: {e}")),
        (Ok(()), Some(id)) => Response::Added { ids: vec![id], version },
        (Ok(()), None) => Response::Applied { version },
    })
}

/// The lock a change was made under, and the bus it made.
type Patched<'a> = Result<(MutexGuard<'a, State>, Option<u32>), String>;

fn heal<'a>(state: &'a Mutex<State>, bus: &BusRef) -> Patched<'a> {
    let mut s = lock(state);
    s.engine.heal_bus(bus)?;
    Ok((s, None))
}

fn splice<'a>(state: &'a Mutex<State>, ends: Ends, source: &EffectSource, name: &str) -> Patched<'a> {
    let loader = {
        let s = lock(state);
        Loader::sized(&s, s.engine.splice_plan(ends)?.channels)
    };
    let parts = loader.open(source)?;
    let mut s = lock(state);
    let fits = s.engine.splice_plan(ends).and_then(|p| match p.channels == loader.channels {
        true => Ok(()),
        false => Err("the routes changed while the effect was loading".into()),
    });
    let ((), parts) = loader.keep(parts, fits)?;
    let id = s.engine.splice(ends, name, parts)?;
    Ok((s, Some(id)))
}

fn clone_bus<'a>(state: &'a Mutex<State>, bus: &BusRef, name: &str) -> Patched<'a> {
    let (loader, setups, controls) = {
        let mut s = lock(state);
        (Loader::new(&s, bus)?, s.engine.chain_setup(bus)?, s.engine.chain_controls(bus)?)
    };
    let mut effects = Vec::new();
    let give_back = |effects: Vec<(EffectSetup, PluginParts)>| {
        effects.into_iter().for_each(|(_, (_, p))| loader.thread.reclaim(p));
    };
    for setup in setups {
        match loader.open(&setup.source()) {
            Ok(parts) => effects.push((setup, parts)),
            Err(e) => {
                give_back(effects);
                return Err(format!("{}: {e}", setup.info.name));
            }
        }
    }
    let mut s = lock(state);
    let made = loader.bus(&s.engine).and_then(|bus| s.engine.clone_bus_shell(&bus, name));
    let id = match made {
        Ok(id) => id,
        Err(e) => {
            give_back(effects);
            return Err(e);
        }
    };
    let to = BusRef::Id(id);
    for (setup, parts) in effects {
        insert(&mut s.engine, to, u32::MAX, parts, &setup)?;
    }
    s.engine.apply_chain_controls(&to, &controls)?;
    Ok((s, Some(id)))
}

/// What a change did, with the lock it was made under: nothing else may be
/// journaled between a change and its records.
struct Done<'a> {
    state: MutexGuard<'a, State>,
    records: Vec<Command>,
    /// The key of an effect it added.
    key: Option<u32>,
    /// It stopped part-way; what it did until then is in `records`.
    failed: Option<String>,
}

/// Runs a change, then saves and publishes it.
fn answer<'a>(state: &'a Mutex<State>, change: impl FnOnce(&'a Mutex<State>) -> Result<Done<'a>, String>) -> Response {
    let Done { state: mut s, records, key, failed } = match change(state) {
        Ok(d) => d,
        Err(e) => return Response::Error(e),
    };
    let saved = records.iter().try_for_each(|r| s.journal.append(r));
    let version = publish(&mut s);
    match (saved, failed, key) {
        (Err(e), ..) => Response::Error(format!("applied but not saved: {e}")),
        (_, Some(e), _) => Response::Error(e),
        (_, _, Some(key)) => Response::EffectAdded { key, version },
        _ => Response::Applied { version },
    }
}

/// Puts an opened effect into a chain with its settings; its key and records.
fn insert(
    engine: &mut Engine,
    bus: BusRef,
    position: u32,
    parts: PluginParts,
    setup: &EffectSetup,
) -> Result<(u32, Vec<Command>), String> {
    let key = engine.insert_effect(&bus, position, None, parts).map_err(|e| e.to_string())?;
    let mut records = vec![Command::InsertEffect { bus, position, source: setup.source(), key: Some(key) }];
    // An effect that refuses its settings is still there: it is saved as it is.
    match engine.apply_setup(&bus.effect(key), setup) {
        Ok(settings) => records.extend(settings),
        Err(e) => eprintln!("confluence-engine: warning: {} did not take its settings: {e}", setup.info.name),
    }
    Ok((key, records))
}

/// Replaces a bus's chain. Every effect is loaded first: if one cannot be, the
/// chain stays as it was.
fn load_chain<'a>(state: &'a Mutex<State>, bus: &BusRef, name: &str) -> Result<Done<'a>, String> {
    let (loader, presets, found) = {
        let s = lock(state);
        (Loader::new(&s, bus)?, s.presets.clone(), s.scanner.list().0)
    };
    let mut effects = Vec::new();
    let (setups, controls) = presets.chain(name)?;
    for mut setup in setups {
        if setup.builtin.is_none() {
            // The plugin may have moved since, or the preset come from another PC.
            if let Some(p) = found.iter().find(|p| p.id == setup.info.id) {
                setup.info.path.clone_from(&p.path);
            }
        }
        match loader.open(&setup.source()) {
            Ok(parts) => effects.push((setup, parts)),
            Err(e) => {
                effects.into_iter().for_each(|(_, (_, p))| loader.thread.reclaim(p));
                return Err(format!("{}: {e}", setup.info.name));
            }
        }
    }
    let mut s = lock(state);
    let bus = match loader.bus(&s.engine) {
        Ok(bus) => bus,
        Err(e) => {
            effects.into_iter().for_each(|(_, (_, p))| loader.thread.reclaim(p));
            return Err(e);
        }
    };
    let mut records = vec![Command::ClearChain { bus }];
    let mut failed = s.engine.clear_chain(&bus).err().map(|e| e.to_string());
    for (i, (setup, parts)) in effects.into_iter().enumerate() {
        if failed.is_some() {
            loader.thread.reclaim(parts.1);
            continue;
        }
        match insert(&mut s.engine, bus, i as u32, parts, &setup) {
            Ok((_, more)) => records.extend(more),
            Err(e) => failed = Some(e),
        }
    }
    // One from before macros says nothing about them.
    if let (None, Some(controls)) = (&failed, controls) {
        match s.engine.apply_chain_controls(&bus, &controls) {
            Ok(more) => records.extend(more),
            Err(e) => failed = Some(e),
        }
    }
    Ok(Done { state: s, records, key: None, failed })
}

/// Replays a journaled `LoadPlugin` (`insert`: none) or `InsertEffect` of a
/// file plugin at start-up. A plugin that cannot be loaded keeps its place,
/// passes silence, and stays in the journal.
pub fn replay_load(
    engine: &mut Engine,
    exe: &std::path::Path,
    thread: &PluginThread,
    bus: &BusRef,
    path: &str,
    id: &str,
    insert: Option<(u32, Option<u32>)>,
) {
    let Ok(b) = engine.resolve_bus(bus) else { return };
    let Some((_, channels)) = bus_place(engine, b) else { return };
    let (rate, block) = (engine.config().sample_rate, engine.config().block as u32);
    match (open_plugin(exe, thread, path, id, rate, block, channels), insert) {
        (Ok(plugin), None) => {
            let _ = engine.load_effect(bus, plugin);
        }
        (Ok(plugin), Some((position, key))) => {
            let _ = engine.insert_effect(bus, position, key, plugin);
        }
        (Err(why), insert) => {
            eprintln!("confluence-engine: warning: plugin {id} could not be loaded: {why}");
            let (path, id) = (path.to_string(), id.to_string());
            let info = PluginInfo { path, name: id.clone(), id, vendor: String::new(), version: String::new() };
            let _ = match insert {
                None => engine.set_failed_effect(bus, info, why),
                Some((position, key)) => engine.insert_failed_effect(bus, position, key, info, why).map(|_| ()),
            };
        }
    }
}

/// `cmd` with the effect it is about named as the journal names it, while that
/// effect is still where it is. A command about nothing that is there stays as
/// it is, for the engine to refuse.
pub fn by_key(engine: &Engine, cmd: &Command) -> Command {
    let mut cmd = cmd.clone();
    match &mut cmd {
        Command::UnloadPlugin { bus }
        | Command::SetParam { bus, .. }
        | Command::SetPluginState { bus, .. }
        | Command::LoadBuiltin { bus, .. }
        | Command::MoveEffect { bus, .. }
        | Command::SetEffectBypass { bus, .. } => {
            if let Some(saved) = engine.saved_ref(bus) {
                *bus = saved;
            }
        }
        Command::ClearChain { bus }
        | Command::SetMacro { bus, .. }
        | Command::EditMacro { bus, .. }
        | Command::PutMacro { bus, .. }
        | Command::PutModulator { bus, .. } => {
            if let Some((at, _)) = engine.resolve_bus(bus).ok().and_then(|b| bus_place(engine, b)) {
                *bus = BusRef::At(at);
            }
        }
        Command::SetControlBinding { binding } => {
            if let Some(saved) = engine.saved_target(&binding.target) {
                binding.target = saved;
            }
        }
        _ => {}
    }
    cmd
}
