//! Racks: insert buses and their processors, moved in and out of scenes.
//!
//! A rack is an insert bus with a processor (a plugin). The rack a scene uses
//! is the set of buses its routes feed: recalling a scene activates the
//! incoming racks and drains the outgoing ones. A draining rack has its inputs
//! muted and keeps running until its output has been silent long enough (or
//! its timeout cuts it), then stays instantiated but suspended.
//!
//! Held MIDI notes persist (patch persist): a note-off goes to the rack that
//! received its note-on, even when a recall happened in between.

use std::collections::{BTreeMap, BTreeSet};

use confluence_api::taper::SILENT_DB;
use confluence_api::{Command, Response, Scene, TailState, MAX_TAIL_MS};

use super::{Engine, EngineError, RackState, SlotStats};
use crate::audio::AudioMsg;

/// Most held notes remembered for patch persist. Past it the oldest is let go
/// (a lost note-off is worse than a note that never comes back).
const MAX_HELD_NOTES: usize = 4096;

impl Engine {
    /// How scene and rack changes treat an outgoing path's tail.
    pub fn tail(&self) -> TailState {
        self.tail
    }

    /// Sets tail handling; a timeout of 0 cuts tails at once.
    pub fn set_tail(&mut self, enabled: bool, timeout_ms: u32) -> Result<(), EngineError> {
        if timeout_ms > MAX_TAIL_MS {
            return Err(EngineError::TailTime);
        }
        let tail = TailState { enabled, timeout_ms };
        if tail == self.tail {
            return Ok(());
        }
        let frames = (self.cfg.sample_rate * f64::from(timeout_ms) / 1000.0) as u64;
        self.to_audio.try_send(AudioMsg::SetTail { enabled, timeout_frames: frames }).map_err(|_| EngineError::Busy)?;
        self.tail = tail;
        Ok(())
    }

    /// Where the rack on `bus` is, if it is a rack.
    pub fn rack_state(&self, bus: u32) -> Option<RackState> {
        self.racks.get(&bus).copied()
    }

    /// Every rack's state, by bus id.
    pub fn rack_states(&self) -> &BTreeMap<u32, RackState> {
        &self.racks
    }

    /// The buses the routes use now (the live points, so a rack keeps
    /// counting as fed while a morph is still feeding it).
    pub(super) fn fed_now(&self) -> BTreeSet<u32> {
        self.fed_by(self.matrix.points().into_iter().map(|(input, output, p)| (input, output, p.gain_db, p.mute)))
    }

    /// The buses the routes use once `scene` is recalled.
    pub(super) fn fed_after(&self, scene: &Scene) -> BTreeSet<u32> {
        let mut points: BTreeMap<(u32, u32), (f32, bool)> =
            self.matrix.points().into_iter().map(|(i, o, p)| ((i, o), (p.gain_db, p.mute))).collect();
        let full = self.scenes.restores_routes(&scene.name);
        if full {
            // The routes it does not hold go, except the user's safe ones.
            points.retain(|(i, o), _| self.scenes.safe().covers(*i, *o));
        }
        for p in &scene.points {
            // A point whose route is gone is skipped on recall (unless the
            // scene makes its routes); it must not mark a bus fed here either.
            if (full && self.has_channels(p.input, p.output)) || self.matrix.point(p.input, p.output).is_some() {
                points.insert((p.input, p.output), (p.gain_db, p.mute));
            }
        }
        self.fed_by(points.into_iter().map(|((input, output), (gain_db, mute))| (input, output, gain_db, mute)))
    }

    /// The buses the given points use, audibly. A bus is used when a route
    /// feeds its sends, or - for an instrument, a bus nothing is routed into -
    /// when a route takes its returns.
    fn fed_by(&self, points: impl Iterator<Item = (u32, u32, f32, bool)>) -> BTreeSet<u32> {
        let points: Vec<(u32, u32, f32, bool)> = points.collect();
        let spans: Vec<(u32, u32, u32, u32, u32)> = self
            .slots
            .iter()
            .filter(|s| matches!(s.stats, SlotStats::Bus(_)))
            .map(|s| (s.state.id, s.state.first_output, s.state.outputs, s.state.first_input, s.state.inputs))
            .collect();
        let mut fed = BTreeSet::new();
        for &(id, send_first, send_count, ret_first, ret_count) in &spans {
            // An effect's return route is always there, so it must not keep
            // the rack alive on its own; an instrument has no send route.
            let instrument =
                !points.iter().any(|&(_, output, _, _)| output >= send_first && output < send_first + send_count);
            let used = points.iter().any(|&(input, output, gain_db, mute)| {
                if mute || gain_db <= SILENT_DB {
                    return false;
                }
                let feeds = output >= send_first && output < send_first + send_count;
                let takes = instrument && input >= ret_first && input < ret_first + ret_count;
                feeds || takes
            });
            if used {
                fed.insert(id);
            }
        }
        fed
    }

    /// Moves racks between scenes: incoming ones active, outgoing ones drained.
    pub(super) fn switch_racks(&mut self, before: &BTreeSet<u32>, after: &BTreeSet<u32>) {
        let ids: Vec<u32> = self.racks.keys().copied().collect();
        for bus in ids {
            let state = self.racks[&bus];
            if after.contains(&bus) {
                if state != RackState::Active {
                    self.activate_rack(bus);
                }
            } else if before.contains(&bus) && state == RackState::Active {
                self.drain_rack(bus);
            }
        }
    }

    /// Brings the racks in line with the live routes: one fed again comes
    /// back (even from suspended), one no longer fed drains. Runs every tick
    /// (and after a route change), so a suspended rack revives without a
    /// scene recall, and a drain that could not be sent is retried.
    pub(super) fn reconcile_racks(&mut self) {
        let fed = self.fed_now();
        let ids: Vec<u32> = self.racks.keys().copied().collect();
        for bus in ids {
            match self.racks[&bus] {
                RackState::Active if !fed.contains(&bus) => self.drain_rack(bus),
                RackState::Draining | RackState::Suspended if fed.contains(&bus) => self.activate_rack(bus),
                _ => {}
            }
        }
    }

    /// A rack that joins the scene: process again.
    pub(super) fn activate_rack(&mut self, bus: u32) {
        // A full mailbox leaves the state alone: the next tick reconciles again.
        if self.to_audio.try_send(AudioMsg::ActivateBus(bus)).is_ok() {
            self.racks.insert(bus, RackState::Active);
        }
    }

    /// A rack that leaves the scene: mute its inputs and let it ring out.
    pub(super) fn drain_rack(&mut self, bus: u32) {
        // As `activate_rack`: a failed send is retried on the next tick.
        if self.to_audio.try_send(AudioMsg::DrainBus(bus)).is_ok() {
            *self.rack_drains.entry(bus).or_insert(0) += 1;
            self.racks.insert(bus, RackState::Draining);
        }
    }

    /// The racks a new note reaches.
    fn active_racks(&self) -> Vec<u32> {
        self.racks.iter().filter(|(_, s)| **s == RackState::Active).map(|(b, _)| *b).collect()
    }

    /// A note-on: to every active rack, and remembered for its note-off.
    pub(super) fn note_on(&mut self, device: &str, channel: u8, note: u8, velocity: u8) {
        let targets = self.active_racks();
        if targets.is_empty() {
            return;
        }
        let bytes = [0x90 | (channel.clamp(1, 16) - 1), note & 0x7F, velocity & 0x7F];
        for &bus in &targets {
            let _ = self.to_audio.try_send(AudioMsg::Midi { bus, bytes });
        }
        let key = (device.to_string(), channel, note);
        if !self.held_notes.contains_key(&key) && self.held_notes.len() >= MAX_HELD_NOTES {
            // Full: let the oldest go, so its rack gets its offs.
            if let Some(old) = self.held_notes.keys().next().cloned() {
                self.note_off(&old.0, old.1, old.2);
            }
        }
        let held = self.held_notes.entry(key).or_default();
        for bus in targets {
            if !held.contains(&bus) {
                held.push(bus);
            }
        }
    }

    /// A note-off: to the racks that got its note-on (patch persist), even
    /// ones draining or suspended now.
    pub(super) fn note_off(&mut self, device: &str, channel: u8, note: u8) {
        let Some(targets) = self.held_notes.remove(&(device.to_string(), channel, note)) else { return };
        let bytes = [0x80 | (channel.clamp(1, 16) - 1), note & 0x7F, 0];
        for bus in targets {
            let _ = self.to_audio.try_send(AudioMsg::Midi { bus, bytes });
        }
    }

    /// Forgets everything about the rack on `bus`: its state, its drain
    /// generation and the held notes that would go to it. Nothing can release
    /// a note on a rack that is gone.
    pub(super) fn forget_rack(&mut self, bus: u32) {
        self.rack_drains.remove(&bus);
        self.clear_rack(bus);
    }

    /// Forgets the rack's state and held notes but keeps its drain
    /// generation: the bus (and the audio side's counter) is still there, and
    /// a processor may come back on it.
    pub(super) fn clear_rack(&mut self, bus: u32) {
        self.racks.remove(&bus);
        for held in self.held_notes.values_mut() {
            held.retain(|b| *b != bus);
        }
        self.held_notes.retain(|_, held| !held.is_empty());
    }

    /// Lets go of held notes (all notes off): all, or those of a device and/or
    /// channel.
    pub(super) fn release_held(&mut self, device: Option<&str>, channel: Option<u8>) {
        let keys: Vec<(String, u8, u8)> = self
            .held_notes
            .keys()
            .filter(|(d, c, _)| device.is_none_or(|x| x == d) && channel.is_none_or(|x| x == *c))
            .cloned()
            .collect();
        for (d, c, n) in keys {
            self.note_off(&d, c, n);
        }
    }

    pub(super) fn rack_command(&mut self, cmd: &Command) -> Response {
        match cmd {
            Command::SetTail { enabled, timeout_ms } => match self.set_tail(*enabled, *timeout_ms) {
                Ok(()) => Response::Ok,
                Err(e) => Response::Error(e.to_string()),
            },
            _ => Response::Error("not a rack command".into()),
        }
    }
}
