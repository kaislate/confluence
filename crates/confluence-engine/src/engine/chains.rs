//! Effect chains on insert buses, control side: what is loaded, in which
//! order, and how a command, a scene or the journal names one effect.
//!
//! Every effect has a key that never changes while it is in the chain. The
//! first one on an empty bus gets 0, which is also what everything saved
//! before chains existed means by "the bus's plugin".

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use confluence_api::{
    meter_byte, BusChain, BusRef, ChainEffect, Command, EffectLevel, EffectLoad, EffectSource, LoadedPlugin,
    PluginInfo, PluginStatus, Response, MAX_CHAIN,
};
use confluence_core::processor::Processor;

use super::{builtin, Engine, EngineError, PluginControl, PluginParts, RackState, SlotStats, EDIT_SAVE_INTERVAL};
use crate::audio::AudioMsg;
use crate::chain::{ChainOp, Effect, Watch};

/// Largest plugin state chunk that is journaled. Below the protocol's frame
/// limit: older engines read journal records of at most 1 MiB.
const MAX_SAVED_STATE: usize = (1 << 20) - 4096;

/// Longest latency a bypassed effect's dry signal is delayed by, in seconds
/// (as long as plugin delay compensation goes).
const MAX_DRY_DELAY_S: f64 = 2.0;

/// What an effect is.
pub(super) enum EffectPlugin {
    Loaded(Box<dyn PluginControl>),
    /// Could not be loaded: it passes silence; the reference, the last state
    /// and the last value set per parameter are kept, so the plugin comes back
    /// as it was when it can be loaded again.
    Failed {
        info: PluginInfo,
        why: String,
        state: Option<Vec<u8>>,
        values: BTreeMap<u32, f64>,
    },
}

pub(super) struct EffectSlot {
    pub key: u32,
    pub(super) bypassed: bool,
    /// Its faults since it was loaded, and its level.
    pub(super) watch: Arc<Watch>,
    pub plugin: EffectPlugin,
}

/// The effects of one bus, in order. Never empty.
#[derive(Default)]
pub(super) struct BusEffects {
    pub effects: Vec<EffectSlot>,
    /// No effect of this chain has had this key, nor any after it.
    pub(super) next_key: u32,
}

/// An effect as it can be saved and made again: a copy, a preset, a journal
/// record.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectSetup {
    pub info: PluginInfo,
    /// The registry name, when it is a built-in.
    pub builtin: Option<String>,
    pub bypassed: bool,
    pub state: Option<Vec<u8>>,
    /// Settable parameters. They win over the state: a state read from a
    /// plugin may not have taken in the latest values yet.
    pub values: Vec<(u32, f64)>,
}

impl EffectSetup {
    /// What to load to make it.
    pub fn source(&self) -> EffectSource {
        match &self.builtin {
            Some(name) => EffectSource::Builtin { name: name.clone() },
            None => EffectSource::Plugin { path: self.info.path.clone(), plugin_id: self.info.id.clone() },
        }
    }

    /// The type a preset is for: a built-in's name, or a plugin's id.
    pub fn effect_type(&self) -> &str {
        self.builtin.as_deref().unwrap_or(&self.info.id)
    }
}

/// Makes a built-in effect for a bus of `channels` channels.
pub fn load_builtin(name: &str, rate: f64, block: usize, channels: usize) -> Result<PluginParts, String> {
    let (control, processor) =
        builtin::load(name, rate, block, channels).ok_or_else(|| format!("no built-in effect named {name}"))?;
    Ok((Box::new(control), processor))
}

impl Engine {
    /// Runs `processor` on a bus without a control half, as its first effect
    /// (`None`: takes it off again). It comes back through
    /// [`take_returned_processors`](Self::take_returned_processors). Clears a fault.
    pub fn set_bus_processor(&mut self, bus: u32, processor: Option<Box<dyn Processor>>) -> Result<(), EngineError> {
        self.check_bus(bus)?;
        let op = match processor {
            Some(p) => ChainOp::Replace(self.audio_effect(bus, 0, Some(p), 0).0),
            None => ChainOp::Remove { key: 0 },
        };
        let has = matches!(op, ChainOp::Replace(_));
        self.send_chain(bus, op, true)?;
        self.rack_changed(bus, has);
        Ok(())
    }

    /// Processors the audio side has given back since the last call (replaced,
    /// or from removed buses). Call after `tick`.
    pub fn take_returned_processors(&mut self) -> Vec<Box<dyn Processor>> {
        std::mem::take(&mut self.returned_processors)
    }

    /// The audio half of an effect, and what it reports.
    pub(super) fn audio_effect(
        &self,
        bus: u32,
        key: u32,
        processor: Option<Box<dyn Processor>>,
        latency: u32,
    ) -> (Box<Effect>, Arc<Watch>) {
        let watch = Arc::new(Watch::default());
        let latency = (latency as usize).min(self.longest_dry());
        let channels = self.bus_place(bus).map_or(0, |(_, n)| n as usize);
        let rate = self.cfg.sample_rate;
        (Box::new(Effect::new(key, processor, watch.clone(), latency, channels, rate)), watch)
    }

    /// The longest the dry signal of an effect is delayed, in frames.
    pub(super) fn longest_dry(&self) -> usize {
        (self.cfg.sample_rate * MAX_DRY_DELAY_S) as usize
    }

    fn send_chain(&mut self, bus: u32, op: ChainOp, at_once: bool) -> Result<(), EngineError> {
        self.to_audio.try_send(AudioMsg::Chain { bus, op, at_once }).map_err(|_| EngineError::Busy)
    }

    /// A bus with effects is a rack; one without is a plain sum.
    pub(super) fn rack_changed(&mut self, bus: u32, has_effects: bool) {
        if has_effects {
            self.racks.insert(bus, RackState::Active);
        } else {
            // The bus stays: keep its drain generation for a processor later.
            self.clear_rack(bus);
        }
    }

    /// Installs a plugin as a bus's first effect, replacing the one there, or
    /// takes the first effect off (`None`).
    pub fn set_plugin(&mut self, bus: u32, plugin: Option<PluginParts>) -> Result<(), EngineError> {
        self.check_bus(bus)?;
        match plugin {
            Some(p) => self.load_effect(&BusRef::Id(bus), p).map(|_| ()),
            None => match self.first_key(bus) {
                Some(key) => self.remove_effect(bus, key, true),
                None => Ok(()),
            },
        }
    }

    /// Records a plugin that could not be loaded as a bus's first effect: the
    /// bus goes silent, and the plugin's reference (and any state loaded for
    /// it) is kept.
    pub fn set_failed_plugin(&mut self, bus: u32, info: PluginInfo, why: String) -> Result<(), EngineError> {
        self.set_failed_effect(&BusRef::Id(bus), info, why)
    }

    /// Loads a plugin in the place of the effect `r` names, which keeps its
    /// key (a bus without effects gets its first). It starts out not bypassed.
    /// Returns the key.
    pub fn load_effect(&mut self, r: &BusRef, plugin: PluginParts) -> Result<u32, EngineError> {
        let (control, processor) = plugin;
        let latency = control.latency();
        self.replace_effect(r, EffectPlugin::Loaded(control), Some(processor), latency)
    }

    /// As [`load_effect`](Self::load_effect), for a plugin that could not be
    /// loaded. It passes silence, never the untreated signal; bypass it to let
    /// the rest of the chain play.
    pub fn set_failed_effect(&mut self, r: &BusRef, info: PluginInfo, why: String) -> Result<(), EngineError> {
        let plugin = EffectPlugin::Failed { info, why, state: None, values: BTreeMap::new() };
        self.replace_effect(r, plugin, None, 0).map(|_| ())
    }

    fn replace_effect(
        &mut self,
        r: &BusRef,
        plugin: EffectPlugin,
        processor: Option<Box<dyn Processor>>,
        latency: u32,
    ) -> Result<u32, EngineError> {
        let bus = self.resolve_bus(r)?;
        let key = match (r.key(), self.first_key(bus)) {
            (None, None) => return self.insert(bus, 0, None, plugin, processor, latency, true),
            (None, Some(first)) => first,
            (Some(key), _) => key,
        };
        let i = self.effect_index(bus, key).ok_or(EngineError::NoEffect(bus, key))?;
        let (effect, watch) = self.audio_effect(bus, key, processor, latency);
        self.send_chain(bus, ChainOp::Replace(effect), true)?;
        if let Some(c) = self.chains.get_mut(&bus) {
            c.effects[i] = EffectSlot { key, bypassed: false, watch, plugin };
        }
        self.effect_gone(bus, key);
        self.rack_changed(bus, true);
        Ok(key)
    }

    /// Puts a plugin into a bus's chain at `position` (past the end: last).
    /// `key` is what the journal recorded; `None` picks the next one. Returns
    /// the key.
    pub fn insert_effect(
        &mut self,
        r: &BusRef,
        position: u32,
        key: Option<u32>,
        plugin: PluginParts,
    ) -> Result<u32, EngineError> {
        let bus = self.resolve_bus(r)?;
        let (control, processor) = plugin;
        let latency = control.latency();
        self.insert(bus, position, key, EffectPlugin::Loaded(control), Some(processor), latency, false)
    }

    /// As [`insert_effect`](Self::insert_effect), for a plugin that could not
    /// be loaded.
    pub fn insert_failed_effect(
        &mut self,
        r: &BusRef,
        position: u32,
        key: Option<u32>,
        info: PluginInfo,
        why: String,
    ) -> Result<u32, EngineError> {
        let bus = self.resolve_bus(r)?;
        let plugin = EffectPlugin::Failed { info, why, state: None, values: BTreeMap::new() };
        self.insert(bus, position, key, plugin, None, 0, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &mut self,
        bus: u32,
        position: u32,
        key: Option<u32>,
        plugin: EffectPlugin,
        processor: Option<Box<dyn Processor>>,
        latency: u32,
        at_once: bool,
    ) -> Result<u32, EngineError> {
        let len = self.chain_room(bus)?;
        let key = key.unwrap_or_else(|| self.free_key(bus));
        if self.effect_index(bus, key).is_some() {
            return Err(EngineError::EffectKey(bus, key));
        }
        let at = (position as usize).min(len);
        let (effect, watch) = self.audio_effect(bus, key, processor, latency);
        self.send_chain(bus, ChainOp::Insert { effect, position: at }, at_once)?;
        let chain = self.chains.entry(bus).or_default();
        chain.effects.insert(at, EffectSlot { key, bypassed: false, watch, plugin });
        chain.next_key = chain.next_key.max(key.saturating_add(1));
        self.rack_changed(bus, true);
        // Its latency changes every path through the bus.
        self.plan_dirty = true;
        Ok(key)
    }

    /// Whether another effect fits on a bus: worth asking before loading one.
    pub fn check_room(&self, r: &BusRef) -> Result<(), EngineError> {
        self.chain_room(self.resolve_bus(r)?).map(|_| ())
    }

    /// How many effects a bus has, if one more fits.
    pub(super) fn chain_room(&self, bus: u32) -> Result<usize, EngineError> {
        match self.chains.get(&bus).map_or(0, |c| c.effects.len()) {
            len if len < MAX_CHAIN => Ok(len),
            _ => Err(EngineError::ChainFull),
        }
    }

    /// A key for a new effect: 0 on an empty bus, else one no effect of this
    /// chain had and no scene has values for (they would be applied to it).
    pub(super) fn free_key(&self, bus: u32) -> u32 {
        let Some(c) = self.chains.get(&bus) else { return 0 };
        let saved = self.bus_place(bus).and_then(|(at, _)| self.scenes.last_key(at)).map_or(0, |k| k.saturating_add(1));
        c.next_key.max(saved)
    }

    pub(super) fn remove_effect(&mut self, bus: u32, key: u32, at_once: bool) -> Result<(), EngineError> {
        let i = self.effect_index(bus, key).ok_or(EngineError::NoEffect(bus, key))?;
        self.send_chain(bus, ChainOp::Remove { key }, at_once)?;
        let mut left = false;
        if let Some(c) = self.chains.get_mut(&bus) {
            c.effects.remove(i);
            left = !c.effects.is_empty();
        }
        if !left {
            self.chains.remove(&bus);
        }
        self.effect_gone(bus, key);
        self.rack_changed(bus, left);
        Ok(())
    }

    /// The effect that had this key was replaced or removed: nothing keeps
    /// moving, saving or reporting its parameters.
    fn effect_gone(&mut self, bus: u32, key: u32) {
        self.scenes.effect_changed(bus, key);
        self.macros.effect_gone(bus, key);
        self.midi.effect_gone(bus, key);
        self.plugin_notices.remove(&(bus, key));
        if let Some((at, _)) = self.bus_place(bus) {
            self.edits_held.retain(|(a, k, _), _| (*a, *k) != (at, key));
        }
        self.plan_dirty = true;
    }

    /// Moves an effect to `position` in its chain (past the end: last).
    pub fn move_effect(&mut self, r: &BusRef, position: u32) -> Result<(), String> {
        let (bus, key) = self.effect_ref(r)?;
        let Some(c) = self.chains.get(&bus) else { return Ok(()) };
        let to = (position as usize).min(c.effects.len() - 1);
        if c.effects[to].key == key {
            return Ok(());
        }
        self.send_chain(bus, ChainOp::Move { key, position: to }, false).map_err(|e| e.to_string())?;
        if let Some(c) = self.chains.get_mut(&bus) {
            if let Some(i) = c.effects.iter().position(|e| e.key == key) {
                let e = c.effects.remove(i);
                c.effects.insert(to, e);
            }
        }
        self.scenes.mix_changed();
        Ok(())
    }

    /// Bypasses an effect or brings it back, with a short crossfade. Its
    /// latency stays, so delay compensation does not change.
    pub fn set_effect_bypass(&mut self, r: &BusRef, bypass: bool) -> Result<(), String> {
        let (bus, key) = self.effect_ref(r)?;
        self.send_chain(bus, ChainOp::Bypass { key, bypass }, false).map_err(|e| e.to_string())?;
        if let Some(e) = self.effect_mut(bus, key) {
            e.bypassed = bypass;
        }
        self.scenes.mix_changed();
        Ok(())
    }

    /// Takes every effect off a bus.
    pub fn clear_chain(&mut self, r: &BusRef) -> Result<(), EngineError> {
        let bus = self.resolve_bus(r)?;
        for key in self.effect_keys(bus) {
            self.remove_effect(bus, key, false)?;
        }
        self.scenes.mix_changed();
        Ok(())
    }

    /// The bus a [`BusRef`] names (whatever effect it names on it).
    pub fn resolve_bus(&self, r: &BusRef) -> Result<u32, EngineError> {
        match r.bus() {
            BusRef::At(first) | BusRef::AtFx(first, _) => self
                .slots
                .iter()
                .find(|s| matches!(s.stats, SlotStats::Bus(_)) && s.state.first_output == first)
                .map(|s| s.state.id)
                .ok_or(EngineError::NoBusAt(first)),
            BusRef::Id(id) | BusRef::IdFx(id, _) => self.check_bus(id).map(|()| id),
        }
    }

    /// The bus and key of the effect a [`BusRef`] names (without a key: the
    /// first).
    pub(super) fn effect_ref(&self, r: &BusRef) -> Result<(u32, u32), String> {
        let bus = self.resolve_bus(r).map_err(|e| e.to_string())?;
        let first = self.first_key(bus).ok_or_else(|| format!("insert bus {bus} has no plugin"))?;
        let key = r.key().unwrap_or(first);
        match self.effect_index(bus, key) {
            Some(_) => Ok((bus, key)),
            None => Err(EngineError::NoEffect(bus, key).to_string()),
        }
    }

    /// How the journal names the effect (or, on a bus without any, the bus)
    /// that `r` names now: by send column, and by key unless it is what a
    /// journal from before chains means by the bus's plugin. `None` if there
    /// is no such effect.
    pub fn saved_ref(&self, r: &BusRef) -> Option<BusRef> {
        let bus = self.resolve_bus(r).ok()?;
        let at = BusRef::At(self.bus_place(bus)?.0);
        let Some(first) = self.first_key(bus) else { return r.key().is_none().then_some(at) };
        let key = r.key().unwrap_or(first);
        self.effect_index(bus, key)?;
        Some(if key == 0 && first == 0 { at } else { at.effect(key) })
    }

    /// A bus's first send column and channel count.
    pub(super) fn bus_place(&self, bus: u32) -> Option<(u32, u32)> {
        self.slots.iter().find(|s| s.state.id == bus).map(|s| (s.state.first_output, s.state.outputs))
    }

    fn first_key(&self, bus: u32) -> Option<u32> {
        self.chains.get(&bus)?.effects.first().map(|e| e.key)
    }

    pub(super) fn effect_index(&self, bus: u32, key: u32) -> Option<usize> {
        self.chains.get(&bus)?.effects.iter().position(|e| e.key == key)
    }

    fn effect_mut(&mut self, bus: u32, key: u32) -> Option<&mut EffectSlot> {
        self.chains.get_mut(&bus)?.effects.iter_mut().find(|e| e.key == key)
    }

    pub(super) fn effect_plugin(&mut self, bus: u32, key: u32) -> Option<&mut EffectPlugin> {
        self.effect_mut(bus, key).map(|e| &mut e.plugin)
    }

    /// The keys of a bus's effects, in order.
    pub(super) fn effect_keys(&self, bus: u32) -> Vec<u32> {
        self.chains.get(&bus).map_or(Vec::new(), |c| c.effects.iter().map(|e| e.key).collect())
    }

    /// Whether an effect is bypassed, if it is there.
    pub(super) fn is_bypassed(&self, bus: u32, key: u32) -> Option<bool> {
        self.chains.get(&bus)?.effects.iter().find(|e| e.key == key).map(|e| e.bypassed)
    }

    /// The control of an effect that is loaded.
    pub(super) fn control_mut(&mut self, bus: u32, key: u32) -> Option<&mut Box<dyn PluginControl>> {
        match &mut self.effect_mut(bus, key)?.plugin {
            EffectPlugin::Loaded(control) => Some(control),
            EffectPlugin::Failed { .. } => None,
        }
    }

    /// Notes a value for an effect that could not be loaded, to have when it
    /// can be again. Nothing for one that is loaded.
    pub(super) fn keep_failed_value(&mut self, bus: u32, key: u32, param: u32, value: f64) {
        if let Some(EffectPlugin::Failed { values, .. }) = self.effect_mut(bus, key).map(|e| &mut e.plugin) {
            values.insert(param, value);
        }
    }

    /// The effect that everything saved with only a send column means: the one
    /// with key 0 wherever it is now, else the first.
    pub(super) fn plain_effect(&self, bus: u32) -> Option<u32> {
        self.effect_index(bus, 0).map(|_| 0).or_else(|| self.first_key(bus))
    }

    /// The latency of a bus's whole chain, in frames. A bypassed effect counts:
    /// its dry signal is delayed by as much.
    pub(super) fn bus_latency(&self, bus: u32) -> u32 {
        let Some(c) = self.chains.get(&bus) else { return 0 };
        c.effects.iter().fold(0, |sum, e| match &e.plugin {
            EffectPlugin::Loaded(control) => sum.saturating_add(control.latency()),
            EffectPlugin::Failed { .. } => sum,
        })
    }

    /// How loud each effect was since the last call, for the buses that run
    /// more than one.
    pub fn effect_levels(&self) -> Vec<EffectLevel> {
        let level = |bus: u32, e: &EffectSlot| {
            let peak = meter_byte(20.0 * e.watch.take_peak().max(1e-9).log10());
            EffectLevel { bus, key: e.key, peak }
        };
        let chains = self.chains.iter().filter(|(_, c)| c.effects.len() > 1);
        chains.flat_map(|(bus, c)| c.effects.iter().map(|e| level(*bus, e))).collect()
    }

    /// What every effect costs the audio thread.
    pub fn effect_loads(&self) -> Vec<EffectLoad> {
        let load = |bus: u32, e: &EffectSlot| {
            let (share, resting) = e.watch.load();
            EffectLoad { bus, key: e.key, permille: (share * 1000.0).round() as u16, resting }
        };
        self.chains.iter().flat_map(|(bus, c)| c.effects.iter().map(|e| load(*bus, e))).collect()
    }

    /// The first effect of each bus that has one, sorted by bus id.
    pub fn bus_plugins(&mut self) -> Vec<LoadedPlugin> {
        self.bus_chains().into_iter().filter_map(|c| c.effects.into_iter().next()).map(|e| e.plugin).collect()
    }

    /// The chain of each bus that has effects, sorted by bus id, with the
    /// values the plugins reported since the last call taken in.
    pub fn bus_chains(&mut self) -> Vec<BusChain> {
        let mut out = Vec::with_capacity(self.chains.len());
        for (&bus, c) in &mut self.chains {
            let effects = c.effects.iter_mut().map(|e| ChainEffect {
                key: e.key,
                bypassed: e.bypassed,
                plugin: match &mut e.plugin {
                    EffectPlugin::Loaded(control) => {
                        control.poll();
                        let faulted = e.watch.faults.load(Ordering::Relaxed) > 0;
                        LoadedPlugin {
                            bus,
                            info: control.info(),
                            status: if faulted { PluginStatus::Faulted } else { PluginStatus::Running },
                            latency: control.latency(),
                            has_editor: control.has_editor(),
                            editor_open: control.editor_open(),
                            params: control.params(),
                        }
                    }
                    EffectPlugin::Failed { info, why, .. } => LoadedPlugin {
                        bus,
                        info: info.clone(),
                        status: PluginStatus::Failed(why.clone()),
                        latency: 0,
                        has_editor: false,
                        editor_open: false,
                        params: Vec::new(),
                    },
                },
            });
            out.push(BusChain { bus, latency: 0, effects: effects.collect() });
        }
        for c in &mut out {
            c.latency = self.bus_latency(c.bus);
        }
        out
    }

    /// Everything needed to make the effect again as it is now. A parameter a
    /// morph is moving counts as where it is going.
    pub fn effect_setup(&mut self, r: &BusRef) -> Result<EffectSetup, String> {
        let (bus, key) = self.effect_ref(r)?;
        self.setup_of(bus, key).ok_or_else(|| EngineError::NoEffect(bus, key).to_string())
    }

    /// [`effect_setup`](Self::effect_setup) of every effect of a bus, in order.
    pub fn chain_setup(&mut self, r: &BusRef) -> Result<Vec<EffectSetup>, String> {
        let bus = self.resolve_bus(r).map_err(|e| e.to_string())?;
        Ok(self.effect_keys(bus).into_iter().filter_map(|key| self.setup_of(bus, key)).collect())
    }

    pub(super) fn setup_of(&mut self, bus: u32, key: u32) -> Option<EffectSetup> {
        let e = self.chains.get_mut(&bus)?.effects.iter_mut().find(|e| e.key == key)?;
        let scenes = &self.scenes;
        Some(match &mut e.plugin {
            EffectPlugin::Loaded(control) => EffectSetup {
                info: control.info(),
                builtin: control.builtin().map(String::from),
                bypassed: e.bypassed,
                state: control.save_state().ok(),
                values: control
                    .params()
                    .iter()
                    .filter(|q| !q.read_only)
                    .map(|q| (q.id, scenes.param_target(bus, key, q.id).unwrap_or(q.value)))
                    .collect(),
            },
            EffectPlugin::Failed { info, state, values, .. } => EffectSetup {
                info: info.clone(),
                builtin: None,
                bypassed: e.bypassed,
                state: state.clone(),
                values: values.iter().map(|(k, v)| (*k, *v)).collect(),
            },
        })
    }

    /// Gives an effect the state, values and bypass of `setup`; returns the
    /// journal records of what it changed. Values the effect does not have are
    /// left out (a preset may come from another version of it).
    pub fn apply_setup(&mut self, r: &BusRef, setup: &EffectSetup) -> Result<Vec<Command>, String> {
        let mut out = self.apply_settings(r, setup)?;
        if setup.bypassed {
            self.set_effect_bypass(r, true)?;
            if let Some(bus) = self.saved_ref(r) {
                out.push(Command::SetEffectBypass { bus, bypass: true });
            }
        }
        Ok(out)
    }

    /// As [`apply_setup`](Self::apply_setup), leaving the bypass as it is.
    pub fn apply_settings(&mut self, r: &BusRef, setup: &EffectSetup) -> Result<Vec<Command>, String> {
        let (bus, key) = self.effect_ref(r)?;
        let name = self.saved_ref(r).ok_or("no such effect")?;
        let held = self.bus_place(bus).map(|(at, _)| at);
        let mut out = Vec::new();
        // Without the state in the journal every value has to be.
        let mut all = true;
        if let Some(state) = &setup.state {
            match &mut self.effect_mut(bus, key).ok_or("no such effect")?.plugin {
                EffectPlugin::Loaded(control) => control.load_state(state)?,
                EffectPlugin::Failed { state: kept, .. } => *kept = Some(state.clone()),
            }
            if state.len() <= MAX_SAVED_STATE {
                all = false;
                out.push(Command::SetPluginState { bus: name, state: state.clone() });
            }
        }
        if let Some(e) = self.effect_mut(bus, key) {
            match &mut e.plugin {
                EffectPlugin::Loaded(control) => {
                    let now = control.params();
                    for &(param, value) in &setup.values {
                        let Some(q) = now.iter().find(|q| q.id == param && !q.read_only) else { continue };
                        if q.value == value {
                            if !all {
                                continue; // the state brought it
                            }
                        } else if control.set_param(param, value).is_err() {
                            continue; // refused: the journal keeps what is, too
                        }
                        out.push(Command::SetParam { bus: name, param, value });
                    }
                }
                EffectPlugin::Failed { values, .. } => {
                    for &(param, value) in &setup.values {
                        values.insert(param, value);
                        out.push(Command::SetParam { bus: name, param, value });
                    }
                }
            }
        }
        self.scenes.effect_changed(bus, key);
        self.scenes.mix_changed();
        self.edits_held.retain(|(a, k, _), _| (Some(*a), *k) != (held, key));
        Ok(out)
    }

    /// The commands that recreate every bus's chain as it is now, for the
    /// journal: per effect the command that loads it, its state chunk when it
    /// has one that fits a journal record, every settable parameter's value,
    /// and its bypass. The values come after the state: a state read from the
    /// plugin may not have taken in the latest values yet, and a plugin may
    /// have no state at all. A state too large to save raises a notice.
    pub fn plugin_commands(&mut self) -> Vec<Command> {
        self.plugin_commands_of(None)
    }

    /// As [`Engine::plugin_commands`], for the bus at one send column only.
    pub fn plugin_commands_of(&mut self, only: Option<u32>) -> Vec<Command> {
        let mut places: Vec<(u32, u32)> =
            self.chains.keys().filter_map(|bus| self.bus_place(*bus).map(|(at, _)| (at, *bus))).collect();
        places.retain(|(at, _)| only.is_none_or(|o| o == *at));
        places.sort_unstable();
        let mut out = Vec::new();
        for (at, bus) in places {
            let at = BusRef::At(at);
            let keys: Vec<u32> = self.chains[&bus].effects.iter().map(|e| e.key).collect();
            for (i, key) in keys.into_iter().enumerate() {
                let Some(setup) = self.setup_of(bus, key) else { continue };
                // The first effect with key 0 is written as it was before
                // chains, so an older engine still reads a one-effect bus.
                let plain = i == 0 && key == 0;
                let name = if plain { at } else { at.effect(key) };
                out.push(match setup.source() {
                    source if !plain => Command::InsertEffect { bus: at, position: i as u32, source, key: Some(key) },
                    EffectSource::Builtin { name } => Command::LoadBuiltin { bus: at, name },
                    EffectSource::Plugin { path, plugin_id } => Command::LoadPlugin { bus: at, path, plugin_id },
                });
                self.plugin_notices.remove(&(bus, key));
                match setup.state {
                    Some(state) if state.len() <= MAX_SAVED_STATE => {
                        out.push(Command::SetPluginState { bus: name, state });
                    }
                    Some(state) => {
                        self.plugin_notices.insert(
                            (bus, key),
                            format!(
                                "{}: its settings are too large to save ({} KB); only its parameter values are saved",
                                setup.info.name,
                                state.len() / 1024
                            ),
                        );
                    }
                    None => {}
                }
                out.extend(setup.values.iter().map(|&(param, value)| Command::SetParam { bus: name, param, value }));
                if setup.bypassed {
                    out.push(Command::SetEffectBypass { bus: name, bypass: true });
                }
            }
        }
        out
    }

    /// Every settable parameter's value (where a morph is taking it), the order
    /// of every chain and each effect's bypass, without asking plugins for
    /// their state. An effect is always named by its key.
    pub fn quick_effect_commands(&self) -> Vec<Command> {
        let mut out = Vec::new();
        for (bus, chain) in &self.chains {
            let Some((at, _)) = self.bus_place(*bus) else { continue };
            for (i, e) in chain.effects.iter().enumerate() {
                let bus_ref = BusRef::AtFx(at, e.key);
                out.push(Command::MoveEffect { bus: bus_ref, position: i as u32 });
                out.push(Command::SetEffectBypass { bus: bus_ref, bypass: e.bypassed });
                let EffectPlugin::Loaded(control) = &e.plugin else { continue };
                out.extend(control.params().into_iter().filter(|q| !q.read_only).map(|q| Command::SetParam {
                    bus: bus_ref,
                    param: q.id,
                    value: self.scenes.param_target(*bus, e.key, q.id).unwrap_or(q.value),
                }));
            }
        }
        out
    }

    /// The first send column of an insert bus: its name across restarts.
    pub fn bus_column(&self, bus: &BusRef) -> Option<u32> {
        let id = self.resolve_bus(bus).ok()?;
        self.bus_place(id).map(|(at, _)| at)
    }

    /// Takes in values plugins changed themselves (in their editors): held
    /// for saving, and a change to a parameter a morph is moving stops that
    /// glide (the user's value is sent to the plugin again, in case a glide
    /// step overtook it).
    pub(super) fn collect_plugin_edits(&mut self) {
        for (&bus, c) in &mut self.chains {
            let Some(at) = self.slots.iter().find(|s| s.state.id == bus).map(|s| s.state.first_output) else {
                continue;
            };
            for e in &mut c.effects {
                let EffectPlugin::Loaded(control) = &mut e.plugin else { continue };
                control.poll();
                for (param, value) in control.take_edited() {
                    self.edits_held.insert((at, e.key, param), value);
                    if self.scenes.is_gliding(bus, e.key, param) {
                        let _ = control.set_param(param, value);
                    }
                    self.scenes.param_changed(bus, e.key, param);
                }
            }
        }
    }

    /// Values plugins changed themselves (in their editors), as journal
    /// records. A parameter is saved at most once per [`EDIT_SAVE_INTERVAL`]:
    /// a plugin moving its own parameter all the time must not flood the
    /// journal; the latest value is held and saved when due.
    pub fn take_edited_values(&mut self, now: std::time::Instant) -> Vec<Command> {
        let mut out = Vec::new();
        self.collect_plugin_edits();
        let due: Vec<(u32, u32, u32)> = self
            .edits_held
            .keys()
            .filter(|k| {
                self.edits_saved.get(*k).is_none_or(|t| now.saturating_duration_since(*t) >= EDIT_SAVE_INTERVAL)
            })
            .copied()
            .collect();
        for (at, key, param) in due {
            let Some(value) = self.edits_held.remove(&(at, key, param)) else { continue };
            self.edits_saved.insert((at, key, param), now);
            if let Some(bus) = self.saved_ref(&BusRef::AtFx(at, key)) {
                out.push(Command::SetParam { bus, param, value });
            }
        }
        out
    }

    /// Plugin trouble the user should know about.
    pub fn plugin_notices(&self) -> Vec<String> {
        self.plugin_notices.values().cloned().collect()
    }

    /// A bus's first effect and its current state chunk.
    pub fn plugin_snapshot(&mut self, bus: u32) -> Option<(PluginInfo, Option<Vec<u8>>)> {
        let s = self.setup_of(bus, self.first_key(bus)?)?;
        Some((s.info, s.state))
    }

    /// A bus's chain is gone with its slot.
    pub(super) fn forget_chain(&mut self, bus: u32) {
        self.chains.remove(&bus);
        self.macros.forget_bus(bus);
        self.midi.forget_bus(bus);
        self.plugin_notices.retain(|(b, _), _| *b != bus);
    }

    pub(super) fn plugin_command(&mut self, cmd: &Command) -> Result<(), String> {
        match cmd {
            Command::LoadBuiltin { bus, name } => {
                let parts = self.make_builtin(bus, name)?;
                self.load_effect(bus, parts).map(|_| ()).map_err(|e| e.to_string())
            }
            Command::UnloadPlugin { bus } => {
                let id = self.resolve_bus(bus).map_err(|e| e.to_string())?;
                match bus.key().or_else(|| self.first_key(id)) {
                    Some(key) => self.remove_effect(id, key, true).map_err(|e| e.to_string()),
                    None => Ok(()), // nothing there: already so
                }
            }
            Command::SetParam { bus, param, value } => {
                let (bus, key) = self.effect_ref(bus)?;
                let at = self.bus_place(bus).map(|(at, _)| at);
                match self.effect_mut(bus, key).map(|e| &mut e.plugin) {
                    Some(EffectPlugin::Loaded(control)) => {
                        control.set_param(*param, *value)?;
                        self.scenes.param_changed(bus, key, *param);
                        if let Some(at) = at {
                            self.edits_held.remove(&(at, key, *param));
                        }
                    }
                    Some(EffectPlugin::Failed { values, .. }) => {
                        values.insert(*param, *value);
                    }
                    None => {}
                }
                Ok(())
            }
            Command::SetPluginState { bus, state } => {
                let (bus, key) = self.effect_ref(bus)?;
                self.scenes.effect_changed(bus, key);
                self.scenes.mix_changed();
                match self.effect_mut(bus, key).map(|e| &mut e.plugin) {
                    Some(EffectPlugin::Loaded(control)) => control.load_state(state),
                    Some(EffectPlugin::Failed { state: kept, .. }) => {
                        *kept = Some(state.clone());
                        Ok(())
                    }
                    None => Ok(()),
                }
            }
            Command::ShowEditor { bus } | Command::HideEditor { bus } => {
                let (bus, key) = self.effect_ref(bus)?;
                let bus_name = self.slots.iter().find(|s| s.state.id == bus).map(|s| s.state.name.clone());
                match self.effect_mut(bus, key).map(|e| &mut e.plugin) {
                    Some(EffectPlugin::Loaded(control)) => {
                        if matches!(cmd, Command::HideEditor { .. }) {
                            control.hide_editor();
                            return Ok(());
                        }
                        if !control.has_editor() {
                            return Err(format!("{} has no editor", control.info().name));
                        }
                        let title = format!("{} — {}", control.info().name, bus_name.unwrap_or_default());
                        control.show_editor(&title)
                    }
                    Some(EffectPlugin::Failed { info, .. }) => Err(format!("{} is not loaded", info.name)),
                    None => Ok(()),
                }
            }
            _ => Err("plugins are loaded by the engine process".into()),
        }
    }

    pub(super) fn make_builtin(&self, bus: &BusRef, name: &str) -> Result<PluginParts, String> {
        let bus = self.resolve_bus(bus).map_err(|e| e.to_string())?;
        let channels = self.bus_place(bus).map_or(0, |(_, n)| n as usize);
        load_builtin(name, self.cfg.sample_rate, self.cfg.block, channels)
    }

    /// The chain commands. Built-in effects are made here; plugins from files
    /// and presets belong to the engine process.
    pub(super) fn chain_command(&mut self, cmd: &Command) -> Response {
        // The engine process fills in the version once it has published.
        let added = |r: Result<u32, String>| match r {
            Ok(key) => Response::EffectAdded { key, version: 0 },
            Err(e) => Response::Error(e),
        };
        let done = match cmd {
            Command::InsertEffect { bus, position, source: EffectSource::Builtin { name }, key } => {
                return added(
                    self.make_builtin(bus, name)
                        .and_then(|parts| self.insert_effect(bus, *position, *key, parts).map_err(|e| e.to_string())),
                );
            }
            Command::CopyEffect { from, to, position } => {
                return added(self.effect_setup(from).and_then(|setup| match setup.source() {
                    EffectSource::Builtin { name } => {
                        let parts = self.make_builtin(to, &name)?;
                        let key = self.insert_effect(to, *position, None, parts).map_err(|e| e.to_string())?;
                        self.apply_setup(&to.effect(key), &setup)?;
                        Ok(key)
                    }
                    EffectSource::Plugin { .. } => Err("plugins are loaded by the engine process".into()),
                }));
            }
            Command::MoveEffect { bus, position } => self.move_effect(bus, *position),
            Command::SetEffectBypass { bus, bypass } => self.set_effect_bypass(bus, *bypass),
            Command::ClearChain { bus } => self.clear_chain(bus).map_err(|e| e.to_string()),
            Command::InsertEffect { .. } => Err("plugins are loaded by the engine process".into()),
            _ => Err("presets are kept by the engine process".into()),
        };
        match done {
            Ok(()) => Response::Ok,
            Err(e) => Response::Error(e),
        }
    }
}
