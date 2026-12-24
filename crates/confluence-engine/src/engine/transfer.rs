//! Taking an effect from one bus to another: `ExtractEffect` and
//! `MoveEffectTo`. It is the same effect before and after. Where the buses are
//! equally wide it goes on running, its processor handed over on the audio
//! side; else it is made again with all its settings. Whatever named it by its
//! old place names it by the new one: macros, modulators, MIDI bindings,
//! scenes and action lists.

use confluence_api::{BusRef, Command, NoteInput};

use super::chains::EffectPlugin;
use super::{Ends, Engine, EngineError, PluginParts};
use crate::audio::AudioMsg;
use crate::chain::{ChainOp, Effect};

/// An effect's place: its bus's id and its key there.
pub(super) type Place = (u32, u32);

impl Engine {
    /// Whether the effect `r` names can go to a bus of `channels` as it is.
    /// Otherwise it has to be loaded again for that width.
    pub fn moves_as_is(&self, r: &BusRef, channels: u32) -> Result<bool, String> {
        let (bus, _) = self.effect_ref(r)?;
        Ok(self.bus_place(bus).is_some_and(|(_, n)| n == channels))
    }

    /// Whether the effect `r` names is still on its way from another bus: it
    /// cannot leave again before it has arrived.
    pub fn is_arriving(&mut self, r: &BusRef) -> bool {
        self.drain_returns();
        self.effect_ref(r).is_ok_and(|place| self.arriving.contains(&place))
    }

    /// How wide the bus is that [`extract`](Self::extract) makes.
    pub fn extract_width(&self, r: &BusRef, ends: Ends) -> Result<u32, String> {
        let (bus, _) = self.effect_ref(r)?;
        let (_, own) = self.bus_place(bus).ok_or("the bus is gone")?;
        Ok(self.plan_between(ends, own)?.channels)
    }

    /// Takes the effect `r` names out of its chain and puts it on a new bus
    /// between `ends`; the bus's id. `fresh` is the same effect loaded for the
    /// new bus, if it [cannot move as it is](Self::moves_as_is).
    pub fn extract(&mut self, r: &BusRef, ends: Ends, name: &str, fresh: Option<PluginParts>) -> Result<u32, String> {
        let from = self.effect_ref(r)?;
        let (_, own) = self.bus_place(from.0).ok_or("the bus is gone")?;
        let plan = self.plan_between(ends, own)?;
        // Played by the same keys as before.
        let input = self.note_input(from.0).cloned().filter(|_| self.is_instrument(from));
        let mut fresh = fresh;
        let made = self.put_between(plan, ends, name, |engine, id| {
            engine.transfer(from, id, 0, &mut fresh)?;
            engine.set_note_input(&BusRef::Id(id), input.as_ref())
        });
        self.unused(fresh);
        made
    }

    /// Moves the effect `r` names to `position` in the chain of the bus `to`;
    /// its key there. `fresh` as for [`extract`](Self::extract).
    pub fn move_effect_to(
        &mut self,
        r: &BusRef,
        to: &BusRef,
        position: u32,
        fresh: Option<PluginParts>,
    ) -> Result<u32, String> {
        let from = self.effect_ref(r)?;
        let to = self.resolve_bus(to).map_err(|e| e.to_string())?;
        if to == from.0 {
            self.move_effect(r, position)?;
            return Ok(from.1);
        }
        let mut fresh = fresh;
        let key = self.transfer(from, to, position, &mut fresh);
        self.unused(fresh);
        key
    }

    /// An effect that was loaded for nothing goes back to its owner.
    pub(super) fn unused(&mut self, parts: Option<PluginParts>) {
        self.returned_processors.extend(parts.map(|(_, processor)| processor));
    }

    fn is_instrument(&self, (bus, key): Place) -> bool {
        self.chains.get(&bus).is_some_and(|c| c.effects.iter().any(|e| e.key == key && e.plugin.is_instrument()))
    }

    fn transfer(
        &mut self,
        from: Place,
        to: u32,
        position: u32,
        fresh: &mut Option<PluginParts>,
    ) -> Result<u32, String> {
        let (bus, key) = from;
        self.drain_returns();
        let len = self.chain_room(to).map_err(|e| e.to_string())?;
        self.macros.has_room(from, to)?;
        // Its note-offs go where its keys went.
        self.release_bus(bus);
        if self.arriving.contains(&from) || !self.send_owed() || self.to_audio.free() < 2 {
            return Err(EngineError::Busy.to_string());
        }
        let (Some((_, was)), Some((_, now))) = (self.bus_place(bus), self.bus_place(to)) else {
            return Err("the bus is gone".into());
        };
        let new = (to, self.free_key(to));
        let plain = self.plain_effect(bus) == Some(key);
        let setup = if fresh.is_some() { self.setup_of(bus, key) } else { None };
        match fresh.take().zip(setup) {
            Some((parts, setup)) => {
                self.insert_effect(&BusRef::Id(to), position, Some(new.1), parts).map_err(|e| e.to_string())?;
                if let Err(e) = self.apply_setup(&BusRef::IdFx(to, new.1), &setup) {
                    let _ = self.remove_effect(to, new.1, false);
                    return Err(e);
                }
                self.renamed(from, new, plain);
                self.remove_effect(bus, key, false).map_err(|e| e.to_string())?;
            }
            None if was != now => return Err("the buses have different numbers of channels".into()),
            None => {
                let Some(i) = self.effect_index(bus, key) else {
                    return Err(EngineError::NoEffect(bus, key).to_string());
                };
                let Some(c) = self.chains.get_mut(&bus) else { return Err("the bus is gone".into()) };
                let mut slot = c.effects.remove(i);
                let left = !c.effects.is_empty();
                if !left {
                    self.chains.remove(&bus);
                }
                slot.key = new.1;
                let at = (position as usize).min(len);
                let watch = slot.watch.clone();
                let (place, leave) = match &slot.plugin {
                    EffectPlugin::Loaded(control) => {
                        let latency = (control.latency() as usize).min(self.longest_dry());
                        let place =
                            Effect::awaited(new.1, watch, latency, now as usize, self.cfg.sample_rate, slot.bypassed);
                        (place, ChainOp::Leave { key, to: new })
                    }
                    EffectPlugin::Failed { .. } => (
                        Effect::empty(new.1, watch, now as usize, self.cfg.sample_rate, slot.bypassed),
                        ChainOp::Remove { key },
                    ),
                };
                if matches!(leave, ChainOp::Leave { .. }) {
                    self.arriving.insert(new);
                }
                // There is room for both (see above). The place first: the
                // effect must find it.
                let place = ChainOp::Insert { effect: Box::new(place), position: at };
                let _ = self.to_audio.try_send(AudioMsg::Chain { bus: to, op: place, at_once: false });
                let _ = self.to_audio.try_send(AudioMsg::Chain { bus, op: leave, at_once: false });
                let c = self.chains.entry(to).or_default();
                c.effects.insert(at, slot);
                c.next_key = c.next_key.max(new.1.saturating_add(1));
                self.renamed(from, new, plain);
                self.rack_changed(to, true);
                self.rack_changed(bus, left);
            }
        }
        self.plan_dirty = true;
        self.scenes.mix_changed();
        self.reconcile_racks();
        Ok(new.1)
    }

    /// The effect that was `from` is `to` now, in everything that names it.
    /// `plain`: it was the one meant by what names only a bus.
    fn renamed(&mut self, from: Place, to: Place, plain: bool) {
        let (Some((at, _)), Some((new_at, _))) = (self.bus_place(from.0), self.bus_place(to.0)) else { return };
        self.scenes.effect_renamed((from, at), (to, new_at));
        let macros = self.macros.effect_renamed(from, to);
        self.midi.effect_renamed(from, to, &macros);
        if plain && self.plain_effect(to.0) == Some(to.1) {
            self.rename_action_bus(at, new_at);
        }
        if let Some(n) = self.plugin_notices.remove(&from) {
            self.plugin_notices.insert(to, n);
        }
        let own = |(a, k, _): &(u32, u32, u32)| (*a, *k) == (at, from.1);
        let held: Vec<_> = self.edits_held.keys().filter(|k| own(k)).copied().collect();
        for k in held {
            if let Some(v) = self.edits_held.remove(&k) {
                self.edits_held.insert((new_at, to.1, k.2), v);
            }
        }
    }

    /// The commands that take an effect elsewhere, for one that moves as it is
    /// or is made here.
    pub(super) fn transfer_command(&mut self, cmd: &Command) -> Result<u32, String> {
        let effect = match cmd {
            Command::ExtractEffect { effect, .. } | Command::MoveEffectTo { effect, .. } => effect,
            _ => return Err("not a command that moves an effect".into()),
        };
        let channels = match cmd {
            Command::ExtractEffect { routes, from, to, .. } => self.extract_width(effect, Ends { routes, from, to })?,
            Command::MoveEffectTo { to, .. } => {
                let to = self.resolve_bus(to).map_err(|e| e.to_string())?;
                self.bus_place(to).map_or(0, |(_, n)| n)
            }
            _ => 0,
        };
        let fresh = if self.moves_as_is(effect, channels)? {
            None
        } else {
            let setup = self.effect_setup(effect)?;
            let name = setup.builtin.ok_or("plugins are loaded by the engine process")?;
            Some(super::load_builtin(&name, self.cfg.sample_rate, self.cfg.block, channels as usize)?)
        };
        match cmd {
            Command::ExtractEffect { routes, from, to, name, .. } => {
                self.extract(effect, Ends { routes, from, to }, name, fresh)
            }
            Command::MoveEffectTo { to, position, .. } => self.move_effect_to(effect, to, *position, fresh),
            _ => Err("not a command that moves an effect".into()),
        }
    }

    /// Gives a new bus the note input of another.
    pub(super) fn copy_note_input(&mut self, from: u32, to: u32) {
        let input: Option<NoteInput> = self.note_input(from).cloned();
        // One that was accepted once is again.
        let _ = self.set_note_input(&BusRef::Id(to), input.as_ref());
    }
}
