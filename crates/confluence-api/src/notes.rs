//! Playing instruments: which keyboard plays which bus, and what is held.

use serde::{Deserialize, Serialize};

/// The furthest a bus's notes are moved up or down, in semitones.
pub const MAX_TRANSPOSE: i8 = 48;

/// Which notes reach the effects of an insert bus. Buses that take the same
/// keys are layered; buses that take different ones split the keyboard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteInput {
    /// The MIDI input's name (`None`: any).
    pub device: Option<String>,
    /// 1 to 16 (`None`: any).
    pub channel: Option<u8>,
    /// The lowest and the highest key it takes, as they are played.
    pub low: u8,
    pub high: u8,
    /// Semitones added to each key, −[`MAX_TRANSPOSE`]..=[`MAX_TRANSPOSE`]. One
    /// that leaves 0..=127 is not played.
    pub transpose: i8,
    /// Nothing is played here.
    pub off: bool,
}

/// Every keyboard, all keys, as they are.
impl Default for NoteInput {
    fn default() -> Self {
        NoteInput { device: None, channel: None, low: 0, high: 127, transpose: 0, off: false }
    }
}

impl NoteInput {
    /// Why it cannot be used, if it cannot.
    pub fn check(&self) -> Result<(), String> {
        check_source(self.device.as_deref(), self.channel)?;
        if self.low > 127 || self.high > 127 {
            return Err("a key is 0 to 127".into());
        }
        if self.low > self.high {
            return Err("the lowest key is above the highest".into());
        }
        if self.transpose.unsigned_abs() > MAX_TRANSPOSE as u8 {
            return Err(format!("notes move at most {MAX_TRANSPOSE} semitones"));
        }
        Ok(())
    }

    /// Whether anything of `device` (its name) on `channel` (1 to 16) is
    /// played here.
    pub fn hears(&self, device: &str, channel: u8) -> bool {
        !self.off && self.device.as_deref().is_none_or(|d| d == device) && self.channel.is_none_or(|c| c == channel)
    }

    /// The key the bus plays when `key` is pressed, if it plays one.
    pub fn plays(&self, device: &str, channel: u8, key: u8) -> Option<u8> {
        if !self.hears(device, channel) || !(self.low..=self.high).contains(&key) {
            return None;
        }
        let at = i16::from(key) + i16::from(self.transpose);
        u8::try_from(at).ok().filter(|k| *k < 128)
    }
}

/// A named MIDI input, if any, and one of its channels, if any.
fn check_source(device: Option<&str>, channel: Option<u8>) -> Result<(), String> {
    if device.is_some_and(|d| d.trim().is_empty()) {
        return Err("a MIDI input has a name".into());
    }
    if channel.is_some_and(|c| !(1..=16).contains(&c)) {
        return Err("a MIDI channel is 1 to 16".into());
    }
    Ok(())
}

/// The note input of one insert bus.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusNotes {
    /// The bus's slot id.
    pub bus: u32,
    pub input: NoteInput,
}

/// Instruments and what plays them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playing {
    /// The effects that are instruments, as (bus slot id, effect key), sorted:
    /// they have no main audio input, and what comes into them goes on past
    /// them with their own sound on top.
    pub instruments: Vec<(u32, u32)>,
    /// The buses with a note input of their own, sorted by bus id. The others
    /// play as [`NoteInput::default`] says.
    pub inputs: Vec<BusNotes>,
    /// The action list that [`Command::LearnTrigger`](crate::Command::LearnTrigger)
    /// waits to give a trigger.
    pub learning: Option<String>,
}

impl Playing {
    pub fn is_instrument(&self, bus: u32, key: u32) -> bool {
        self.instruments.binary_search(&(bus, key)).is_ok()
    }

    /// Whether anything on the bus is an instrument.
    pub fn plays(&self, bus: u32) -> bool {
        self.instruments.iter().any(|(b, _)| *b == bus)
    }

    /// The bus's own note input, if it has one.
    pub fn input(&self, bus: u32) -> Option<&NoteInput> {
        self.inputs.iter().find(|i| i.bus == bus).map(|i| &i.input)
    }
}

/// The notes of one insert bus, for a light on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldNotes {
    /// The bus's slot id.
    pub bus: u32,
    /// Keys held on it now.
    pub held: u16,
    /// The last key it played, after its transpose.
    pub last: u8,
    /// How many it was given since the engine started, wrapping: it moves even
    /// for a note too short to be seen held.
    pub played: u32,
}

/// The MIDI message that starts an action list. A message that does is not
/// also played on instruments.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MidiTrigger {
    /// The MIDI input's name (`None`: any).
    pub device: Option<String>,
    /// 1 to 16 (`None`: any).
    pub channel: Option<u8>,
    pub on: MidiTriggerOn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MidiTriggerOn {
    /// This key is pressed.
    Note(u8),
    /// This controller rises to 64 or above.
    Control(u8),
    /// This program is chosen.
    Program(u8),
}

impl MidiTriggerOn {
    /// The key, controller or program.
    pub fn number(self) -> u8 {
        match self {
            MidiTriggerOn::Note(n) | MidiTriggerOn::Control(n) | MidiTriggerOn::Program(n) => n,
        }
    }
}

impl MidiTrigger {
    /// Why it cannot be used, if it cannot.
    pub fn check(&self) -> Result<(), String> {
        check_source(self.device.as_deref(), self.channel)?;
        if self.on.number() > 127 {
            return Err("keys, controllers and programs are 0 to 127".into());
        }
        Ok(())
    }

    /// Whether it listens to `device` on `channel` (1 to 16).
    pub fn hears(&self, device: &str, channel: u8) -> bool {
        self.device.as_deref().is_none_or(|d| d == device) && self.channel.is_none_or(|c| c == channel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bus_takes_every_key_until_told_otherwise() {
        let any = NoteInput::default();
        assert_eq!(any.check(), Ok(()));
        assert_eq!((any.plays("Keys", 1, 0), any.plays("Pads", 16, 127)), (Some(0), Some(127)));
    }

    #[test]
    fn a_split_takes_its_keys_and_moves_them() {
        let bass =
            NoteInput { device: Some("Keys".into()), channel: Some(2), low: 0, high: 59, transpose: -12, off: false };
        assert_eq!(bass.plays("Keys", 2, 59), Some(47));
        assert_eq!(bass.plays("Keys", 2, 60), None);
        assert_eq!(bass.plays("Keys", 1, 59), None);
        assert_eq!(bass.plays("Pads", 2, 59), None);
        assert_eq!(bass.plays("Keys", 2, 11), None, "below the lowest key there is");
        let up = NoteInput { transpose: 48, ..NoteInput::default() };
        assert_eq!((up.plays("Keys", 1, 79), up.plays("Keys", 1, 80)), (Some(127), None));
        assert_eq!(NoteInput { off: true, ..NoteInput::default() }.plays("Keys", 1, 60), None);
    }

    #[test]
    fn a_note_input_that_makes_no_sense_is_refused() {
        let any = NoteInput::default;
        for bad in [
            NoteInput { channel: Some(0), ..any() },
            NoteInput { channel: Some(17), ..any() },
            NoteInput { device: Some(" ".into()), ..any() },
            NoteInput { high: 128, ..any() },
            NoteInput { low: 61, high: 60, ..any() },
            NoteInput { transpose: 49, ..any() },
            NoteInput { transpose: i8::MIN, ..any() },
        ] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
    }
}
