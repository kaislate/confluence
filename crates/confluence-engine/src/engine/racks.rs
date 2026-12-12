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

    /// The buses the routes feed now (a rack at the end of a running morph
    /// counts where the morph is taking it).
    pub(super) fn fed_now(&self) -> BTreeSet<u32> {
        self.fed_by(self.settled_points().into_iter().map(|p| (p.output, p.gain_db, p.mute)))
    }

    /// The buses the routes feed once `scene` is recalled.
    pub(super) fn fed_after(&self, scene: &Scene) -> BTreeSet<u32> {
        let mut points: BTreeMap<(u32, u32), (f32, bool)> =
            self.settled_points().into_iter().map(|p| ((p.input, p.output), (p.gain_db, p.mute))).collect();
        for p in &scene.points {
            points.insert((p.input, p.output), (p.gain_db, p.mute));
        }
        self.fed_by(points.into_iter().map(|((_, output), (gain_db, mute))| (output, gain_db, mute)))
    }

    fn fed_by(&self, points: impl Iterator<Item = (u32, f32, bool)>) -> BTreeSet<u32> {
        let spans: Vec<(u32, u32, u32)> = self
            .slots
            .iter()
            .filter(|s| matches!(s.stats, SlotStats::Bus(_)))
            .map(|s| (s.state.id, s.state.first_output, s.state.outputs))
            .collect();
        let mut fed = BTreeSet::new();
        for (output, gain_db, mute) in points {
            if mute || gain_db <= SILENT_DB {
                continue;
            }
            for &(id, first, count) in &spans {
                if output >= first && output < first + count {
                    fed.insert(id);
                }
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

    /// A rack that joins the scene: process again.
    pub(super) fn activate_rack(&mut self, bus: u32) {
        if self.to_audio.try_send(AudioMsg::ActivateBus(bus)).is_ok() {
            self.racks.insert(bus, RackState::Active);
        }
    }

    /// A rack that leaves the scene: mute its inputs and let it ring out.
    pub(super) fn drain_rack(&mut self, bus: u32) {
        if self.to_audio.try_send(AudioMsg::DrainBus(bus)).is_ok() {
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
        let held = self.held_notes.entry((device.to_string(), channel, note)).or_default();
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
