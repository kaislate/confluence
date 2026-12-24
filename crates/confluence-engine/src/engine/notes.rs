//! What is played: notes and controllers from MIDI inputs to the effects of
//! insert buses, each with its own idea of which keys are its own.
//!
//! Everything given to a bus is remembered until it is taken back. A key's
//! note-off, and a pedal's or a wheel's way back to rest, go to the buses that
//! got the key or the pedal, whatever happened in between: a scene recall, an
//! unplugged keyboard, another note input. What the audio side has no room for
//! waits here; a lost note-off is a note that never ends.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use confluence_api::{BusNotes, BusRef, Command, HeldNotes, NoteInput, Playing, Response};

use super::chains::EffectPlugin;
use super::{Engine, RackState};
use crate::audio::AudioMsg;

/// Most held keys remembered. Past it the oldest is let go (a lost note-off is
/// worse than a note that never comes back).
const MAX_HELD_NOTES: usize = 4096;

/// Messages kept free for changes to the desk and for what must arrive: a
/// flood of wheel moves goes missing before those do.
const MAILBOX_RESERVE: usize = 256;

const SUSTAIN: u8 = 64;

/// A key: (device, channel 1-16, key as pressed).
type Key = (String, u8, u8);

/// Something that springs back when let go: it must not stay where it was on a
/// bus that nobody plays any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Lean {
    Control(u8),
    Pressure,
    Bend,
}

impl Lean {
    /// What `status` (without its channel) and `number` move, if it springs
    /// back: wheels, breath, pedals, pressure and pitch bend. A fader or a
    /// program stays where it is put.
    fn of(status: u8, number: u8) -> Option<Lean> {
        match status {
            0xB0 if matches!(number, 1 | 2 | SUSTAIN..=69) => Some(Lean::Control(number)),
            0xD0 => Some(Lean::Pressure),
            0xE0 => Some(Lean::Bend),
            _ => None,
        }
    }

    /// The message that lets go of it on `channel` (1 to 16).
    fn rest(self, channel: u8) -> [u8; 3] {
        let ch = channel.clamp(1, 16) - 1;
        match self {
            Lean::Control(cc) => [0xB0 | ch, cc, 0],
            Lean::Pressure => [0xD0 | ch, 0, 0],
            Lean::Bend => [0xE0 | ch, 0, 64],
        }
    }
}

#[derive(Default)]
pub(super) struct Notes {
    /// The note inputs set, by bus id. The other buses take every key.
    inputs: BTreeMap<u32, NoteInput>,
    /// Held keys, and the buses that play them with the key each one plays.
    pub(super) held: BTreeMap<Key, Vec<(u32, u8)>>,
    /// What is away from rest, by device and channel, and the buses told so.
    leaning: BTreeMap<(String, u8, Lean), BTreeSet<u32>>,
    /// The sustain pedals that are down, by device and channel.
    pedals: BTreeMap<(String, u8), u8>,
    /// Which channels (as bits) each bus has been played on.
    channels: BTreeMap<u32, u16>,
    /// The last key of each bus that was played, and how many there were.
    last: BTreeMap<u32, (u8, u32)>,
    /// What must arrive and found no room, in order.
    owed: VecDeque<(u32, [u8; 3])>,
}

impl Notes {
    /// The bus is gone, or has no effects left: nothing can be let go there.
    pub(super) fn clear_bus(&mut self, bus: u32) {
        for held in self.held.values_mut() {
            held.retain(|(b, _)| *b != bus);
        }
        self.held.retain(|_, held| !held.is_empty());
        for buses in self.leaning.values_mut() {
            buses.remove(&bus);
        }
        self.leaning.retain(|_, buses| !buses.is_empty());
        self.channels.remove(&bus);
        self.last.remove(&bus);
        self.owed.retain(|(b, _)| *b != bus);
    }

    pub(super) fn forget_bus(&mut self, bus: u32) {
        self.clear_bus(bus);
        self.inputs.remove(&bus);
    }

    fn input(&self, bus: u32) -> NoteInput {
        self.inputs.get(&bus).cloned().unwrap_or_default()
    }

    fn played_on(&mut self, bus: u32, channel: u8) {
        *self.channels.entry(bus).or_default() |= 1 << (channel.clamp(1, 16) - 1);
    }
}

impl Engine {
    /// Whether an effect of the bus is an instrument.
    pub(super) fn has_instrument(&self, bus: u32) -> bool {
        self.chains.get(&bus).is_some_and(|c| c.effects.iter().any(|e| e.plugin.is_instrument()))
    }

    /// The buses new notes reach.
    fn active_racks(&self) -> Vec<u32> {
        self.racks.iter().filter(|(_, s)| **s == RackState::Active).map(|(b, _)| *b).collect()
    }

    /// Sends what found no room before; false if some of it still waits.
    pub(super) fn send_owed(&mut self) -> bool {
        while let Some(&(bus, bytes)) = self.notes.owed.front() {
            if self.to_audio.try_send(AudioMsg::Midi { bus, bytes }).is_err() {
                return false;
            }
            self.notes.owed.pop_front();
        }
        true
    }

    /// Something that must arrive, now or later.
    fn send_surely(&mut self, bus: u32, bytes: [u8; 3]) {
        if !self.send_owed() || self.to_audio.try_send(AudioMsg::Midi { bus, bytes }).is_err() {
            self.notes.owed.push_back((bus, bytes));
        }
    }

    /// Something that is not missed: dropped when the audio side
    /// is behind. Nothing overtakes a note-off that waits.
    fn send_maybe(&mut self, bus: u32, bytes: [u8; 3]) {
        if self.send_owed() && self.to_audio.free() > MAILBOX_RESERVE {
            let _ = self.to_audio.try_send(AudioMsg::Midi { bus, bytes });
        }
    }

    /// A note-on: to every active rack that takes the key, and remembered for
    /// its note-off.
    pub(super) fn note_on(&mut self, device: &str, channel: u8, note: u8, velocity: u8) {
        let targets: Vec<(u32, u8)> = self
            .active_racks()
            .into_iter()
            .filter_map(|bus| match self.notes.inputs.get(&bus) {
                Some(i) => Some((bus, i.plays(device, channel, note)?)),
                None => Some((bus, note & 0x7F)),
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        let ch = channel.clamp(1, 16) - 1;
        for &(bus, key) in &targets {
            self.press_pedal(bus, device, channel);
            self.send_maybe(bus, [0x90 | ch, key, velocity & 0x7F]);
            self.notes.played_on(bus, channel);
            let last = self.notes.last.entry(bus).or_default();
            *last = (key, last.1.wrapping_add(1));
        }
        let id = (device.to_string(), channel, note);
        if !self.notes.held.contains_key(&id) && self.notes.held.len() >= MAX_HELD_NOTES {
            // Full: let one go, so its rack gets its off.
            if let Some(old) = self.notes.held.keys().next().cloned() {
                self.note_off(&old.0, old.1, old.2);
            }
        }
        let held = self.notes.held.entry(id).or_default();
        for t in targets {
            if !held.contains(&t) {
                held.push(t);
            }
        }
    }

    /// A pedal that went down before the bus came into the scene holds what is
    /// played there now, too.
    fn press_pedal(&mut self, bus: u32, device: &str, channel: u8) {
        let Some(&down) = self.notes.pedals.get(&(device.to_string(), channel)) else { return };
        if !self.has_instrument(bus) {
            return;
        }
        let pedal = (device.to_string(), channel, Lean::Control(SUSTAIN));
        if self.notes.leaning.entry(pedal).or_default().insert(bus) {
            self.send_surely(bus, [0xB0 | (channel.clamp(1, 16) - 1), SUSTAIN, down]);
        }
    }

    /// A note-off: to the racks that got its note-on (patch persist), even
    /// ones draining or suspended now.
    pub(super) fn note_off(&mut self, device: &str, channel: u8, note: u8) {
        let Some(targets) = self.notes.held.remove(&(device.to_string(), channel, note)) else { return };
        for (bus, key) in targets {
            self.send_surely(bus, [0x80 | (channel.clamp(1, 16) - 1), key, 0]);
        }
    }

    /// Pressure on one held key: to the instruments that play it.
    pub(super) fn key_pressure(&mut self, device: &str, channel: u8, note: u8, pressure: u8) {
        let Some(targets) = self.notes.held.get(&(device.to_string(), channel, note)).cloned() else { return };
        for (bus, key) in targets {
            if self.has_instrument(bus) {
                self.send_maybe(bus, [0xA0 | (channel.clamp(1, 16) - 1), key, pressure]);
            }
        }
    }

    /// A controller, a program, channel pressure or pitch bend: to the active
    /// instruments that listen to it, and to the ones it was left leaning on.
    pub(super) fn play_control(&mut self, device: &str, bytes: [u8; 3]) {
        let [status, number, value] = bytes;
        let (kind, channel) = (status & 0xF0, (status & 0x0F) + 1);
        if (kind, number) == (0xB0, SUSTAIN) {
            let pedal = (device.to_string(), channel);
            if value > 0 {
                self.notes.pedals.insert(pedal, value);
            } else {
                self.notes.pedals.remove(&pedal);
            }
        }
        let mut targets: BTreeSet<u32> = self
            .active_racks()
            .into_iter()
            .filter(|bus| {
                self.notes.inputs.get(bus).is_none_or(|i| i.hears(device, channel)) && self.has_instrument(*bus)
            })
            .collect();
        let lean = Lean::of(kind, number);
        let rests = lean.is_some_and(|l| l.rest(channel) == bytes);
        if let Some(lean) = lean {
            let id = (device.to_string(), channel, lean);
            targets.extend(self.notes.leaning.get(&id).into_iter().flatten());
            if rests {
                self.notes.leaning.remove(&id);
            } else if !targets.is_empty() {
                self.notes.leaning.insert(id, targets.clone());
            }
        }
        // The way out of a stuck note is not lost either.
        let surely = rests || (kind, number) == (0xB0, SUSTAIN) || (kind == 0xB0 && matches!(number, 120 | 123));
        for bus in targets {
            self.notes.played_on(bus, channel);
            if surely {
                self.send_surely(bus, bytes);
            } else {
                self.send_maybe(bus, bytes);
            }
        }
    }

    /// Lets go of everything held on a bus: its keys, pedals and wheels.
    pub(super) fn release_bus(&mut self, bus: u32) {
        let mut off = Vec::new();
        for ((_, channel, _), held) in &mut self.notes.held {
            let ch = (*channel).clamp(1, 16) - 1;
            for (_, key) in held.extract_if(.., |(b, _)| *b == bus) {
                off.push([0x80 | ch, key, 0]);
            }
        }
        self.notes.held.retain(|_, held| !held.is_empty());
        for ((_, channel, lean), buses) in &mut self.notes.leaning {
            if buses.remove(&bus) {
                off.push(lean.rest(*channel));
            }
        }
        self.notes.leaning.retain(|_, buses| !buses.is_empty());
        for bytes in off {
            self.send_surely(bus, bytes);
        }
    }

    /// Lets go of everything held (all notes off): all, or what a device
    /// and/or channel holds.
    pub(super) fn release_held(&mut self, device: Option<&str>, channel: Option<u8>) {
        let mine = |d: &str, c: u8| device.is_none_or(|x| x == d) && channel.is_none_or(|x| x == c);
        let keys: Vec<Key> = self.notes.held.keys().filter(|(d, c, _)| mine(d, *c)).cloned().collect();
        for (d, c, n) in keys {
            self.note_off(&d, c, n);
        }
        let leaning: Vec<((String, u8, Lean), BTreeSet<u32>)> = self
            .notes
            .leaning
            .iter()
            .filter(|((d, c, _), _)| mine(d, *c))
            .map(|(k, b)| (k.clone(), b.clone()))
            .collect();
        for (id, buses) in leaning {
            for bus in buses {
                self.send_surely(bus, id.2.rest(id.1));
            }
            self.notes.leaning.remove(&id);
        }
    }

    /// A MIDI input closed: it sends no more note-offs, and no pedal of it is
    /// down.
    pub(super) fn keyboard_gone(&mut self, device: &str) {
        self.release_held(Some(device), None);
        self.notes.pedals.retain(|(d, _), _| d != device);
    }

    /// Silences everything that hangs: every key, pedal and wheel on every bus
    /// is let go, and the instruments are told so once more in the words MIDI
    /// has for it, in case one lost count. Stops the soundboard.
    pub fn panic(&mut self) {
        self.release_held(None, None);
        self.notes.pedals.clear();
        let buses: Vec<u32> = self.chains.keys().copied().filter(|b| self.has_instrument(*b)).collect();
        for bus in buses {
            // Only where something was played: the queue has an end.
            let used = self.notes.channels.get(&bus).copied().unwrap_or(1);
            for ch in (0..16u8).filter(|c| used & (1 << c) != 0) {
                for cc in [SUSTAIN, 123, 120] {
                    self.send_surely(bus, [0xB0 | ch, cc, 0]);
                }
            }
        }
        self.soundboard.stop_all(&mut self.to_audio);
    }

    /// Says which notes a bus plays (`None`: every one). What it holds is let
    /// go: the key that comes up may not be its own any more.
    pub fn set_note_input(&mut self, r: &BusRef, input: Option<&NoteInput>) -> Result<(), String> {
        let bus = self.resolve_bus(r).map_err(|e| e.to_string())?;
        if let Some(i) = input {
            i.check()?;
        }
        let to = input.cloned().unwrap_or_default();
        if self.notes.input(bus) == to {
            return Ok(());
        }
        self.release_bus(bus);
        if to == NoteInput::default() {
            self.notes.inputs.remove(&bus);
        } else {
            self.notes.inputs.insert(bus, to);
        }
        Ok(())
    }

    /// The note input of a bus, if it has one of its own.
    pub fn note_input(&self, bus: u32) -> Option<&NoteInput> {
        self.notes.inputs.get(&bus)
    }

    /// Instruments and what plays them, for the published state.
    pub fn playing(&self) -> Playing {
        let instruments = |(bus, c): (&u32, &super::chains::BusEffects)| {
            let mut keys: Vec<(u32, u32)> =
                c.effects.iter().filter(|e| e.plugin.is_instrument()).map(|e| (*bus, e.key)).collect();
            keys.sort_unstable();
            keys
        };
        Playing {
            instruments: self.chains.iter().flat_map(instruments).collect(),
            inputs: self.notes.inputs.iter().map(|(bus, i)| BusNotes { bus: *bus, input: i.clone() }).collect(),
            learning: self.trigger_learning().map(String::from),
        }
    }

    /// The notes of every bus that was given any, sorted by bus id.
    pub fn held_notes(&self) -> Vec<HeldNotes> {
        let mut held: BTreeMap<u32, u16> = BTreeMap::new();
        for (bus, _) in self.notes.held.values().flatten() {
            let n = held.entry(*bus).or_default();
            *n = n.saturating_add(1);
        }
        let light = |(bus, (last, played)): (&u32, &(u8, u32))| HeldNotes {
            bus: *bus,
            held: held.get(bus).copied().unwrap_or(0),
            last: *last,
            played: *played,
        };
        self.notes.last.iter().map(light).collect()
    }

    /// Every note input set, as journal records.
    pub fn note_commands(&self) -> Vec<Command> {
        let saved = |(bus, i): (&u32, &NoteInput)| {
            let (at, _) = self.bus_place(*bus)?;
            Some(Command::SetNoteInput { bus: BusRef::At(at), input: Some(i.clone()) })
        };
        self.notes.inputs.iter().filter_map(saved).collect()
    }

    pub(super) fn note_command(&mut self, cmd: &Command) -> Response {
        match cmd {
            Command::SetNoteInput { bus, input } => {
                self.set_note_input(bus, input.as_ref()).map_or_else(Response::Error, |()| Response::Ok)
            }
            Command::Panic => {
                self.panic();
                Response::Ok
            }
            _ => Response::Error("not a command about notes".into()),
        }
    }
}

impl EffectPlugin {
    /// Not known of one that could not be loaded.
    pub(super) fn is_instrument(&self) -> bool {
        matches!(self, EffectPlugin::Loaded(control) if control.is_instrument())
    }
}
