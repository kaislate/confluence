//! Macros and modulators: what moves the parameters of a bus's effects besides
//! their own knobs. A macro sets the parameters linked to it, as a hand on each
//! knob would. A modulator moves them around the values they are set to, on
//! the control tick, and leaves those values alone: everything that shows or
//! saves a parameter goes on seeing what the user set.
//!
//! Both belong to a bus by its slot id, so they follow it wherever its channels
//! move; the journal names the bus by its send column.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Instant;

use confluence_api::{
    check_macro_links, clean_label, BusControls, BusRef, Command, LfoShape, Macro, MacroLink, ModSource,
    ModulatedParam, Modulator, Response, SceneEffectParam, MACROS, MAX_MODULATORS,
};
use confluence_core::buffer::PlanarBuffer;

use super::chains::EffectPlugin;
use super::{Engine, ParamRange};

/// An envelope follower keeps the last level this long when no block has run
/// since (a block can be longer than a tick), in seconds.
const LEVEL_HOLD: f64 = 0.1;

/// The loudest sample a bus has received since the last look. Measured on the
/// audio thread, read on the control tick.
#[derive(Default)]
pub(crate) struct SendLevel {
    /// As bits.
    peak: AtomicU32,
    /// Blocks measured.
    blocks: AtomicU32,
}

impl SendLevel {
    pub(crate) fn measure(&self, sends: &PlanarBuffer, first: usize, channels: usize) {
        // A NaN compares false: ignored.
        let louder = |m: f32, x: &f32| if x.abs() > m { x.abs() } else { m };
        let peak = (first..first + channels).fold(0.0, |m, c| sends.channel(c).iter().fold(m, louder));
        // Non-negative floats order like their bits.
        self.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
        self.blocks.fetch_add(1, Ordering::Release);
    }
}

/// What a bus has received lately, as its envelope followers see it.
#[derive(Default)]
struct Heard {
    level: f32,
    /// The last block looked at; `None` before the first look.
    block: Option<u32>,
    /// Seconds since a block ran.
    quiet: f64,
}

impl Heard {
    fn look(&mut self, from: &SendLevel, dt: f64) {
        let block = from.blocks.load(Ordering::Acquire);
        if self.block == Some(block) {
            self.quiet += dt;
            if self.quiet > LEVEL_HOLD {
                self.level = 0.0;
            }
            return;
        }
        let peak = f32::from_bits(from.peak.swap(0, Ordering::Relaxed));
        // The first look finds the loudest ever: not the level now.
        self.level = if self.block.is_some() { peak } else { 0.0 };
        (self.block, self.quiet) = (Some(block), 0.0);
    }
}

/// Where a modulator is in its cycle.
#[derive(Clone, Copy, Default)]
struct Run {
    /// Cycles (an LFO) or steps (a sequencer) gone through.
    phase: f64,
    /// What an envelope follower gives.
    level: f32,
}

impl Run {
    /// Moves on by `dt` seconds and returns what `source` gives then: -1..=1
    /// from an LFO, 0..=1 from the others. `salt` tells random ones apart.
    fn step(&mut self, source: &ModSource, dt: f64, heard: f32, salt: u64) -> f32 {
        match source {
            ModSource::Lfo { shape, rate_hz, phase } => {
                self.phase += f64::from(*rate_hz) * dt;
                lfo(*shape, self.phase + f64::from(*phase), salt)
            }
            ModSource::Envelope { attack_ms, release_ms, sensitivity_db } => {
                let to = (heard * 10f32.powf(sensitivity_db / 20.0)).min(1.0);
                let ms = if to > self.level { *attack_ms } else { *release_ms };
                let left = (-dt * 1_000.0 / f64::from(ms)).exp() as f32;
                self.level = to + (self.level - to) * left;
                self.level
            }
            ModSource::Steps { steps, rate_hz, smoothing } => {
                self.phase += f64::from(*rate_hz) * dt;
                let n = steps.len().max(1);
                let i = (self.phase.floor() as u64 % n as u64) as usize;
                let at = |i: usize| steps.get(i).copied().unwrap_or(0.0);
                let into = self.phase.fract() as f32;
                let (from, to) = (at((i + n - 1) % n), at(i));
                if into < *smoothing {
                    from + (to - from) * into / smoothing
                } else {
                    to
                }
            }
        }
    }
}

fn lfo(shape: LfoShape, at: f64, salt: u64) -> f32 {
    let p = at.fract() as f32;
    match shape {
        LfoShape::Sine => (p * std::f32::consts::TAU).sin(),
        LfoShape::Triangle if p < 0.25 => 4.0 * p,
        LfoShape::Triangle if p < 0.75 => 2.0 - 4.0 * p,
        LfoShape::Triangle => 4.0 * p - 4.0,
        LfoShape::Saw => 2.0 * p - 1.0,
        LfoShape::Square if p < 0.5 => 1.0,
        LfoShape::Square => -1.0,
        LfoShape::RandomHold => random(at.floor() as u64, salt),
    }
}

/// A level in -1..=1 that is always the same for a cycle, and like nothing the
/// cycles beside it have (the splitmix64 finalizer).
fn random(cycle: u64, salt: u64) -> f32 {
    let mut x = cycle.wrapping_add(salt.wrapping_mul(0x9e37_79b9_7f4a_7c15)).wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    ((x >> 40) as f32 / (1u32 << 23) as f32) - 1.0
}

/// One bus's macros and modulators.
struct Held {
    controls: BusControls,
    runs: [Run; MAX_MODULATORS],
    heard: Heard,
}

/// A parameter: bus, effect key, id.
type Place = (u32, u32, u32);

#[derive(Default)]
pub(super) struct Macros {
    /// By bus id. A bus with nothing set may be missing.
    buses: BTreeMap<u32, Held>,
    /// What every bus receives, by bus id.
    levels: BTreeMap<u32, Arc<SendLevel>>,
    /// The parameters that are away from their own values, and where they are.
    moved: BTreeMap<Place, f64>,
    /// Seconds the modulators have run, and when they last did.
    clock: f64,
    last: Option<Instant>,
}

impl Macros {
    /// A new bus: what its audio side measures its sends into.
    pub(super) fn add_bus(&mut self, bus: u32) -> Arc<SendLevel> {
        self.levels.entry(bus).or_default().clone()
    }

    pub(super) fn forget_bus(&mut self, bus: u32) {
        self.buses.remove(&bus);
        self.levels.remove(&bus);
        self.moved.retain(|(b, ..), _| *b != bus);
    }

    /// The effect left (another may have its key now): its links go.
    pub(super) fn effect_gone(&mut self, bus: u32, key: u32) {
        self.moved.retain(|(b, k, _), _| (*b, *k) != (bus, key));
        let Some(held) = self.buses.get_mut(&bus) else { return };
        for m in &mut held.controls.macros {
            m.links.retain(|l| l.key != key);
        }
        for m in held.controls.modulators.iter_mut().flatten() {
            m.links.retain(|l| l.key != key);
        }
    }

    /// Whether the macros and modulators that move an effect find a place on
    /// the bus `to`.
    pub(super) fn has_room(&self, (bus, key): (u32, u32), to: u32) -> Result<(), String> {
        let Some(from) = self.buses.get(&bus).map(|h| &h.controls) else { return Ok(()) };
        let there = self.buses.get(&to).map(|h| &h.controls);
        let macros = from.macros.iter().filter(|m| m.links.iter().any(|l| l.key == key)).count();
        let modulators = from.modulators.iter().flatten().filter(|m| m.links.iter().any(|l| l.key == key)).count();
        let used = |c: &BusControls| c.macros.iter().filter(|m| **m != Macro::default()).count();
        if macros + there.map_or(0, used) > MACROS {
            return Err("the bus has no macro free for those that move this effect".into());
        }
        if modulators + there.map_or(0, |c| c.modulators.iter().flatten().count()) > MAX_MODULATORS {
            return Err("the bus has no modulator free for those that move this effect".into());
        }
        Ok(())
    }

    /// An effect is on another bus now, by bus id and key: what moves it goes
    /// along, at the same index if that is free. What also moves something
    /// that stays is there twice, each with its own links. Returns the macros
    /// that went whole, as (index, new index).
    pub(super) fn effect_renamed(&mut self, from: (u32, u32), to: (u32, u32)) -> Vec<(u8, u8)> {
        for place in self.moved.keys().filter(|(b, k, _)| (*b, *k) == from).copied().collect::<Vec<_>>() {
            if let Some(v) = self.moved.remove(&place) {
                self.moved.insert((to.0, to.1, place.2), v);
            }
        }
        let Some(old) = self.buses.get_mut(&from.0) else { return Vec::new() };
        let mut macros: Vec<(usize, Macro, bool)> = Vec::new();
        for (i, m) in old.controls.macros.iter_mut().enumerate() {
            let mut links: Vec<MacroLink> = m.links.extract_if(.., |l| l.key == from.1).collect();
            if links.is_empty() {
                continue;
            }
            links.iter_mut().for_each(|l| l.key = to.1);
            let whole = m.links.is_empty();
            macros.push((i, Macro { links, ..m.clone() }, whole));
            if whole {
                *m = Macro::default();
            }
        }
        let mut modulators: Vec<(usize, Modulator, Run)> = Vec::new();
        for (i, place) in old.controls.modulators.iter_mut().enumerate() {
            let Some(m) = place else { continue };
            let mut links: Vec<_> = m.links.extract_if(.., |l| l.key == from.1).collect();
            if links.is_empty() {
                continue;
            }
            links.iter_mut().for_each(|l| l.key = to.1);
            modulators.push((i, Modulator { links, ..m.clone() }, old.runs[i]));
            if m.links.is_empty() {
                *place = None;
            }
        }
        if macros.is_empty() && modulators.is_empty() {
            return Vec::new();
        }
        let new = self.held(to.0);
        let mut went = Vec::new();
        for (i, m, whole) in macros {
            let all = &mut new.controls.macros;
            let free = |all: &[Macro], i: usize| all.get(i).is_some_and(|m| *m == Macro::default());
            let Some(at) = std::iter::once(i).chain(0..MACROS).find(|at| free(all, *at)) else { continue };
            all[at] = m;
            if whole {
                went.push((i as u8, at as u8));
            }
        }
        for (i, m, run) in modulators {
            let all = &mut new.controls.modulators;
            let free = |i: &usize| all.get(*i).is_some_and(Option::is_none);
            let Some(at) = std::iter::once(i).chain(0..MAX_MODULATORS).find(free) else { continue };
            all[at] = Some(m);
            new.runs[at] = run;
        }
        went
    }

    fn held(&mut self, bus: u32) -> &mut Held {
        self.buses.entry(bus).or_insert_with(|| Held {
            controls: BusControls::new(bus),
            runs: Default::default(),
            heard: Heard::default(),
        })
    }

    pub(super) fn get(&self, bus: u32, index: u8) -> Option<&Macro> {
        self.buses.get(&bus)?.controls.macros.get(index as usize)
    }
}

pub(super) fn check_index(index: u8) -> Result<usize, String> {
    let i = index as usize;
    (i < MACROS).then_some(i).ok_or_else(|| format!("a bus has macros 0 to {}, not {index}", MACROS - 1))
}

/// A macro's name as kept: a label, on one line.
fn clean_name(name: Option<&str>) -> Option<String> {
    let line: String = name?.chars().filter(|c| !c.is_control()).collect();
    clean_label(Some(&line))
}

impl Engine {
    /// The macros and modulators of every bus that has any set, by bus id.
    pub fn bus_controls(&self) -> Vec<BusControls> {
        self.macros.buses.values().map(|h| &h.controls).filter(|c| !c.is_blank()).cloned().collect()
    }

    /// Where the modulators have every parameter they move.
    pub fn modulated_params(&self) -> Vec<ModulatedParam> {
        let moved = self.macros.moved.iter();
        moved.map(|(&(bus, key, param), &value)| ModulatedParam { bus, key, param, value }).collect()
    }

    /// The value and range of a parameter that can be set.
    pub(super) fn settable(&mut self, bus: u32, key: u32, param: u32) -> Option<ParamRange> {
        self.control_mut(bus, key)?.param(param).filter(|q| !q.read_only)
    }

    /// Whether a link or a binding can name this parameter. Of an effect that
    /// could not be loaded any may be there.
    pub(super) fn has_param(&mut self, bus: u32, key: u32, param: u32) -> bool {
        match self.effect_plugin(bus, key) {
            Some(EffectPlugin::Loaded(control)) => control.param(param).is_some_and(|q| !q.read_only),
            Some(EffectPlugin::Failed { .. }) => true,
            None => false,
        }
    }

    /// Sets a parameter as the user does, by its position (0..=1), and returns
    /// its value. `None` if it is there already, or cannot be set.
    pub(super) fn turn(&mut self, bus: u32, key: u32, param: u32, position: f32) -> Option<f64> {
        let q = self.settable(bus, key, param)?;
        let value = q.at(position);
        // A morph may be at that value on its way to another.
        if (q.value - value).abs() > 1e-6 * (q.max - q.min) || self.scenes.is_gliding(bus, key, param) {
            self.control_mut(bus, key)?.set_param(param, value).ok()?;
            self.scenes.param_changed(bus, key, param);
            if let Some((at, _)) = self.bus_place(bus) {
                self.edits_held.remove(&(at, key, param));
            }
            return Some(value);
        }
        None
    }

    /// Turns a macro, and what is linked to it along.
    pub fn set_macro(&mut self, r: &BusRef, index: u8, value: f32) -> Result<(), String> {
        let bus = self.resolve_bus(r).map_err(|e| e.to_string())?;
        let i = check_index(index)?;
        if !value.is_finite() {
            return Err(format!("a macro goes from 0 to 1, not {value}"));
        }
        let value = value.clamp(0.0, 1.0);
        let m = &mut self.macros.held(bus).controls.macros[i];
        m.value = value;
        for l in m.links.clone() {
            // One that takes no more changes now follows at the next move.
            self.turn(bus, l.key, l.param, l.position(value));
        }
        Ok(())
    }

    /// Names a macro and links it, moving nothing.
    pub fn edit_macro(&mut self, r: &BusRef, index: u8, name: Option<&str>, links: &[MacroLink]) -> Result<(), String> {
        let bus = self.resolve_bus(r).map_err(|e| e.to_string())?;
        let i = check_index(index)?;
        check_macro_links(links)?;
        let links: Vec<MacroLink> = links.iter().filter(|l| self.has_param(bus, l.key, l.param)).copied().collect();
        let macros = &mut self.macros.held(bus).controls.macros;
        for m in macros.iter_mut() {
            m.links.retain(|old| !links.iter().any(|l| (l.key, l.param) == (old.key, old.param)));
        }
        macros[i].name = clean_name(name);
        macros[i].links = links;
        Ok(())
    }

    /// Stores a macro whole, moving nothing.
    pub fn put_macro(&mut self, r: &BusRef, index: u8, to: &Macro) -> Result<(), String> {
        let bus = self.resolve_bus(r).map_err(|e| e.to_string())?;
        to.check()?;
        self.edit_macro(r, index, to.name.as_deref(), &to.links)?;
        self.macros.held(bus).controls.macros[check_index(index)?].value = to.value;
        Ok(())
    }

    /// Puts a modulator in a place, changes the one there, or takes it away.
    pub fn put_modulator(&mut self, r: &BusRef, index: u8, to: Option<&Modulator>) -> Result<(), String> {
        let bus = self.resolve_bus(r).map_err(|e| e.to_string())?;
        let i = index as usize;
        if i >= MAX_MODULATORS {
            return Err(format!("a bus has modulators 0 to {}, not {index}", MAX_MODULATORS - 1));
        }
        let mut to = to.cloned();
        if let Some(m) = &mut to {
            m.check()?;
            m.links.retain(|l| self.has_param(bus, l.key, l.param));
        }
        let clock = self.macros.clock;
        let held = self.macros.held(bus);
        if held.controls.modulators[i].is_none() {
            // As if it had always run: two made at the same rate go together.
            let rate = match to.as_ref().map(|m| &m.source) {
                Some(ModSource::Lfo { rate_hz, .. } | ModSource::Steps { rate_hz, .. }) => f64::from(*rate_hz),
                _ => 0.0,
            };
            held.runs[i] = Run { phase: clock * rate, level: 0.0 };
        }
        held.controls.modulators[i] = to;
        Ok(())
    }

    /// Moves every modulator on to `now`, and the parameters linked to it.
    /// One nothing moves any more goes back to its own value.
    pub fn advance_modulators(&mut self, now: Instant) {
        let dt = self.macros.last.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64());
        self.macros.last = Some(now);
        self.macros.clock += dt;
        let mut by: BTreeMap<Place, f64> = BTreeMap::new();
        for (&bus, held) in &mut self.macros.buses {
            if let Some(level) = self.macros.levels.get(&bus) {
                held.heard.look(level, dt);
            }
            for (i, m) in held.controls.modulators.iter().enumerate() {
                let Some(m) = m else { continue };
                // One that is off keeps its time.
                let salt = (u64::from(bus) << 3) | i as u64;
                let out = held.runs[i].step(&m.source, dt, held.heard.level, salt);
                for l in m.links.iter().filter(|_| m.on) {
                    *by.entry((bus, l.key, l.param)).or_default() += f64::from(l.depth) * f64::from(out);
                }
            }
        }
        for (&(bus, key, param), by) in &by {
            let Some(q) = self.settable(bus, key, param) else { continue };
            let value = q.at((f64::from(q.position(q.value)) + by) as f32);
            // Finer than anything can be heard or drawn.
            let near = |at: &f64| (q.position(*at) - q.position(value)).abs() <= 1e-5;
            if self.macros.moved.get(&(bus, key, param)).is_some_and(near) || !value.is_finite() {
                continue;
            }
            let sent = self.control_mut(bus, key).is_some_and(|c| c.modulate(param, Some(value)).is_ok());
            if sent {
                self.macros.moved.insert((bus, key, param), value);
            }
        }
        let left: Vec<Place> = self.macros.moved.keys().filter(|p| !by.contains_key(p)).copied().collect();
        for (bus, key, param) in left {
            // One that takes no more changes now goes back at the next tick.
            if self.control_mut(bus, key).is_none_or(|c| c.modulate(param, None).is_ok()) {
                self.macros.moved.remove(&(bus, key, param));
            }
        }
    }

    /// A scene set these values: a macro shows the value that puts its links
    /// where the scene has them. When they disagree the first that says
    /// anything decides; a macro the scene says nothing about stays.
    pub(super) fn macros_follow(&mut self, values: &[SceneEffectParam]) {
        let places: Vec<(u32, u8, f32, Vec<MacroLink>)> = self
            .macros
            .buses
            .iter()
            .flat_map(|(bus, h)| h.controls.macros.iter().enumerate().map(move |(i, m)| (*bus, i, m)))
            .filter(|(_, _, m)| !m.links.is_empty())
            .map(|(bus, i, m)| (bus, i as u8, m.value, m.links.clone()))
            .collect();
        for (bus, index, now, links) in places {
            let Some((at, _)) = self.bus_place(bus) else { continue };
            let (mut agrees, mut shown) = (true, None);
            for l in links {
                let same = |v: &&SceneEffectParam| (v.bus_at, v.key, v.param) == (at, l.key, l.param);
                let Some(v) = values.iter().find(same) else { continue };
                let Some(q) = self.settable(bus, l.key, l.param) else { continue };
                let there = q.at(l.position(now));
                agrees &= (q.position(there) - q.position(v.value)).abs() <= 1e-4;
                shown = shown.or_else(|| l.value(q.position(v.value)));
            }
            if let (false, Some(value)) = (agrees, shown) {
                self.macros.held(bus).controls.macros[index as usize].value = value;
            }
        }
    }

    /// Every macro and modulator set, as journal records. They come after the
    /// effects they are linked to.
    pub fn macro_commands(&self) -> Vec<Command> {
        let mut out = Vec::new();
        for (bus, held) in &self.macros.buses {
            let Some((at, _)) = self.bus_place(*bus) else { continue };
            let bus = BusRef::At(at);
            for (i, m) in held.controls.macros.iter().enumerate().filter(|(_, m)| **m != Macro::default()) {
                out.push(Command::PutMacro { bus, index: i as u8, to: m.clone() });
            }
            for (i, m) in held.controls.modulators.iter().enumerate().filter(|(_, m)| m.is_some()) {
                out.push(Command::PutModulator { bus, index: i as u8, to: m.clone() });
            }
        }
        out
    }

    /// A bus's macros and modulators for a chain preset: linked to effects by
    /// their places in the chain, since keys are given anew with every load.
    pub fn chain_controls(&self, r: &BusRef) -> Result<BusControls, String> {
        let bus = self.resolve_bus(r).map_err(|e| e.to_string())?;
        let keys = self.effect_keys(bus);
        let mut c = self.macros.buses.get(&bus).map_or_else(|| BusControls::new(bus), |h| h.controls.clone());
        relink(&mut c, |key| keys.iter().position(|k| *k == key).map(|i| i as u32));
        Ok(c)
    }

    /// Replaces a bus's macros and modulators by those of a chain preset (see
    /// [`chain_controls`](Self::chain_controls)); returns the journal records.
    pub fn apply_chain_controls(&mut self, r: &BusRef, c: &BusControls) -> Result<Vec<Command>, String> {
        let bus = self.resolve_bus(r).map_err(|e| e.to_string())?;
        let at = BusRef::At(self.bus_place(bus).ok_or("the bus is gone")?.0);
        let keys = self.effect_keys(bus);
        let mut c = c.clone();
        relink(&mut c, |place| keys.get(place as usize).copied());
        let macros = c.macros.into_iter().take(MACROS).enumerate();
        let mut out: Vec<Command> = macros.map(|(i, to)| Command::PutMacro { bus: at, index: i as u8, to }).collect();
        let modulators = c.modulators.into_iter().take(MAX_MODULATORS).enumerate();
        out.extend(modulators.map(|(i, to)| Command::PutModulator { bus: at, index: i as u8, to }));
        out.iter().try_for_each(|c| self.run_macro_command(c))?;
        Ok(out)
    }

    fn run_macro_command(&mut self, cmd: &Command) -> Result<(), String> {
        match cmd {
            Command::SetMacro { bus, index, value } => self.set_macro(bus, *index, *value),
            Command::EditMacro { bus, index, name, links } => self.edit_macro(bus, *index, name.as_deref(), links),
            Command::PutMacro { bus, index, to } => self.put_macro(bus, *index, to),
            Command::PutModulator { bus, index, to } => self.put_modulator(bus, *index, to.as_ref()),
            _ => Err("not a macro command".into()),
        }
    }

    pub(super) fn macro_command(&mut self, cmd: &Command) -> Response {
        self.run_macro_command(cmd).map_or_else(Response::Error, |()| Response::Ok)
    }
}

/// Renames the effects every link is to; a link to one without a new name goes.
fn relink(c: &mut BusControls, name: impl Fn(u32) -> Option<u32>) {
    let rename = |key: &mut u32| name(*key).map(|k| *key = k).is_some();
    c.macros.iter_mut().for_each(|m| m.links.retain_mut(|l| rename(&mut l.key)));
    c.modulators.iter_mut().flatten().for_each(|m| m.links.retain_mut(|l| rename(&mut l.key)));
}
