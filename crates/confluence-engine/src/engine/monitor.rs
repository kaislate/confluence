//! A bounded log of received MIDI for the app's monitor: a fixed-capacity
//! ring of fixed-size entries, so recording a message never allocates and the
//! log never grows past [`MIDI_MONITOR_CAPACITY`].

use std::collections::VecDeque;
use std::time::Instant;

use confluence_api::{MidiKind, MidiMonitorEntry, MIDI_MONITOR_CAPACITY, MIDI_MONITOR_DEVICE_MAX};

use crate::midi::MidiEvent;

use super::Engine;

/// Longest device name kept per entry, in bytes (names are short; a longer one
/// is cut at a character boundary). See [`MIDI_MONITOR_DEVICE_MAX`].
const DEVICE_MAX: usize = MIDI_MONITOR_DEVICE_MAX;

/// One received message, stored without a heap allocation.
#[derive(Clone, Copy)]
struct Entry {
    at_ms: u64,
    device: [u8; DEVICE_MAX],
    device_len: u8,
    channel: u8,
    kind: MidiKind,
    number: u8,
    value: u8,
}

impl Default for Entry {
    fn default() -> Self {
        Entry {
            at_ms: 0,
            device: [0; DEVICE_MAX],
            device_len: 0,
            channel: 0,
            kind: MidiKind::System,
            number: 0,
            value: 0,
        }
    }
}

/// The MIDI monitor's ring. `record` runs on the receive path: it only copies
/// bytes into an entry already in the ring. Device names are cut to
/// [`MIDI_MONITOR_DEVICE_MAX`] bytes at a character boundary.
pub(super) struct Monitor {
    origin: Instant,
    entries: VecDeque<Entry>,
    /// `entries` as the API sees them, rebuilt only after the ring changed.
    cached: Vec<MidiMonitorEntry>,
    dirty: bool,
}

impl Monitor {
    pub(super) fn new() -> Monitor {
        Monitor {
            origin: Instant::now(),
            entries: VecDeque::with_capacity(MIDI_MONITOR_CAPACITY),
            cached: Vec::new(),
            dirty: false,
        }
    }

    /// Records `ev` at `now`; the oldest entry falls off when full.
    pub(super) fn record(&mut self, ev: &MidiEvent, now: Instant) {
        let status = ev.bytes.first().copied().unwrap_or(0);
        let kind = match status & 0xF0 {
            0x80 => MidiKind::NoteOff,
            0x90 => MidiKind::NoteOn,
            0xA0 => MidiKind::PolyPressure,
            0xB0 => MidiKind::ControlChange,
            0xC0 => MidiKind::ProgramChange,
            0xD0 => MidiKind::ChannelPressure,
            0xE0 => MidiKind::PitchBend,
            _ => MidiKind::System,
        };
        let channel = if (0x80..=0xEF).contains(&status) { (status & 0x0F) + 1 } else { 0 };
        let number = ev.bytes.get(1).copied().unwrap_or(0);
        let value = ev.bytes.get(2).copied().unwrap_or(0);

        let mut entry = Entry {
            at_ms: now.saturating_duration_since(self.origin).as_millis() as u64,
            channel,
            kind,
            number,
            value,
            ..Entry::default()
        };
        let src = ev.device.as_bytes();
        let mut len = src.len().min(DEVICE_MAX);
        while len > 0 && !ev.device.is_char_boundary(len) {
            len -= 1;
        }
        entry.device[..len].copy_from_slice(&src[..len]);
        entry.device_len = len as u8;

        if self.entries.len() == MIDI_MONITOR_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
        self.dirty = true;
    }

    /// The entries, oldest first, for publishing: converted once per change,
    /// not once per publish.
    pub(super) fn entries(&mut self) -> &[MidiMonitorEntry] {
        if self.dirty {
            self.cached = self
                .entries
                .iter()
                .map(|e| MidiMonitorEntry {
                    at_ms: e.at_ms,
                    device: String::from_utf8_lossy(&e.device[..e.device_len as usize]).into_owned(),
                    channel: e.channel,
                    kind: e.kind,
                    number: e.number,
                    value: e.value,
                })
                .collect();
            self.dirty = false;
        }
        &self.cached
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.dirty = true;
    }
}

impl Engine {
    /// The MIDI monitor's latest entries, oldest first.
    pub fn midi_monitor(&mut self) -> Vec<MidiMonitorEntry> {
        self.monitor.entries().to_vec()
    }

    /// Empties the MIDI monitor.
    pub fn clear_midi_monitor(&mut self) {
        self.monitor.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use assert_no_alloc::{assert_no_alloc, AllocDisabler};

    use super::*;

    #[global_allocator]
    static ALLOC: AllocDisabler = AllocDisabler;

    fn event(device: &str, bytes: &[u8]) -> MidiEvent {
        MidiEvent { device: device.into(), bytes: bytes.to_vec() }
    }

    /// The MIDI receive path's part: recording into a full ring only copies
    /// into entries that are already there.
    #[test]
    fn recording_does_not_allocate() {
        let mut m = Monitor::new();
        let t = Instant::now();
        for i in 0..MIDI_MONITOR_CAPACITY {
            m.record(&event("Pad", &[0x90, 1, i as u8]), t);
        }
        let ev = event("A long device name", &[0xB0, 7, 64]);
        assert_no_alloc(|| {
            m.record(&ev, t);
        });
        assert_eq!(m.entries().len(), MIDI_MONITOR_CAPACITY);
    }

    #[test]
    fn messages_are_kept_in_order_with_their_kind_channel_and_values() {
        let mut m = Monitor::new();
        let t = Instant::now();
        m.record(&event("Pad", &[0x91, 36, 100]), t);
        m.record(&event("Keys", &[0xB2, 7, 64]), t + Duration::from_millis(5));
        m.record(&event("Pad", &[0x80, 36, 0]), t + Duration::from_millis(9));
        let got = m.entries();
        assert_eq!(got.len(), 3);
        assert_eq!((got[0].kind, got[0].channel, got[0].number, got[0].value), (MidiKind::NoteOn, 2, 36, 100));
        assert_eq!((got[1].kind, got[1].channel, got[1].number, got[1].value), (MidiKind::ControlChange, 3, 7, 64));
        assert_eq!((got[2].kind, got[2].channel), (MidiKind::NoteOff, 1));
        assert_eq!(got[0].at_ms, 0);
        assert_eq!(got[1].at_ms, 5);
        assert_eq!(got[2].at_ms, 9);
        assert_eq!((got[0].device.as_str(), got[1].device.as_str()), ("Pad", "Keys"));
    }

    #[test]
    fn short_and_system_messages_are_read_too() {
        let mut m = Monitor::new();
        let t = Instant::now();
        m.record(&event("Clock", &[0xF8]), t);
        m.record(&event("Keys", &[0xC3, 12]), t);
        let got = m.entries();
        assert_eq!((got[0].kind, got[0].channel, got[0].number, got[0].value), (MidiKind::System, 0, 0, 0));
        assert_eq!((got[1].kind, got[1].channel, got[1].number), (MidiKind::ProgramChange, 4, 12));
    }

    #[test]
    fn the_log_is_bounded_and_the_oldest_fall_off() {
        let mut m = Monitor::new();
        let t = Instant::now();
        for i in 0..(MIDI_MONITOR_CAPACITY + 10) {
            m.record(&event("Pad", &[0xB0, 7, i as u8]), t + Duration::from_millis(i as u64));
        }
        let got = m.entries();
        assert_eq!(got.len(), MIDI_MONITOR_CAPACITY);
        assert_eq!(got[0].at_ms, 10, "the first ten fell off");
        assert_eq!(got[0].value, 10);
        assert_eq!(got[MIDI_MONITOR_CAPACITY - 1].value, (MIDI_MONITOR_CAPACITY + 9) as u8);
        assert_eq!(m.entries.capacity(), MIDI_MONITOR_CAPACITY, "the ring never grew: no allocation once full");
    }

    #[test]
    fn a_long_device_name_is_cut_at_a_character_boundary() {
        let mut m = Monitor::new();
        let name = "é".repeat(40); // 2 bytes each: cut at 48 bytes must keep 24
        m.record(&event(&name, &[0x90, 1, 2]), Instant::now());
        let got = m.entries();
        assert_eq!(got[0].device, "é".repeat(24));
    }

    #[test]
    fn clearing_empties_the_log() {
        let mut m = Monitor::new();
        m.record(&event("Pad", &[0x90, 1, 2]), Instant::now());
        m.clear();
        assert!(m.entries().is_empty());
    }
}
