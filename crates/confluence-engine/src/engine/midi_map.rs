//! MIDI Learn and the bindings of hardware controls to route gains, with
//! feedback so motorized faders and LED rings follow the gain.

use std::collections::HashMap;

use confluence_api::taper::{db_to_cc, fader_db, fader_pos, SILENT_DB};
use confluence_api::{Command, MidiBinding, MidiControl, Response};
use confluence_core::gain::PointParams;

use super::{Engine, EngineError};
use crate::midi::MidiEvent;

/// A control: (device, channel 1-16, cc).
type Control = (String, u8, u8);

#[derive(Default)]
pub(super) struct Midi {
    bindings: Vec<MidiBinding>,
    learning: Option<(u32, u32)>,
    /// The value each control last had, sent or received: feedback only
    /// sends what differs, and never echoes a control's own move.
    last: HashMap<Control, u8>,
    inputs: Vec<String>,
    /// Whoever owns the devices has said which are open: feedback then goes
    /// only to those (and waits for the others to come back).
    inputs_known: bool,
}

fn key(b: &MidiBinding) -> Control {
    (b.device.clone(), b.channel, b.cc)
}

impl Midi {
    /// A slot moved to other channels: bindings on them follow it.
    pub(super) fn remap(&mut self, mv: &super::ChannelMove) {
        for b in &mut self.bindings {
            (b.input, b.output) = (mv.input(b.input), mv.output(b.output));
        }
    }

    /// Replaces every binding (a rig recall): what the controls last showed is
    /// forgotten, so feedback brings them in line, and a pending learn stops.
    pub(super) fn replace_bindings(&mut self, bindings: Vec<MidiBinding>) {
        self.bindings = bindings;
        self.last.clear();
        self.learning = None;
    }
}

impl Engine {
    /// Arms MIDI Learn: the next CC that arrives binds to this route's gain.
    pub fn learn_midi(&mut self, input: u32, output: u32) -> Result<(), EngineError> {
        if self.matrix.point(input, output).is_none() {
            return Err(EngineError::NoRoute(input, output));
        }
        self.midi.learning = Some((input, output));
        Ok(())
    }

    pub fn cancel_midi_learn(&mut self) {
        self.midi.learning = None;
    }

    pub fn midi_learning(&self) -> Option<(u32, u32)> {
        self.midi.learning
    }

    /// Binds a control, replacing a binding of the same control.
    pub fn set_midi_binding(&mut self, b: MidiBinding) {
        let k = key(&b);
        self.midi.bindings.retain(|x| key(x) != k);
        self.midi.last.remove(&k); // its route's value is sent on the next feedback
        self.midi.bindings.push(b);
        self.rigs.changed();
    }

    pub fn remove_midi_binding(&mut self, device: &str, channel: u8, cc: u8) -> Result<(), EngineError> {
        let before = self.midi.bindings.len();
        self.midi.bindings.retain(|b| !(b.device == device && b.channel == channel && b.cc == cc));
        if self.midi.bindings.len() == before {
            return Err(EngineError::NoMidiBinding(device.to_string(), channel, cc));
        }
        self.rigs.changed();
        Ok(())
    }

    pub fn midi_bindings(&self) -> &[MidiBinding] {
        &self.midi.bindings
    }

    /// The MIDI inputs open now (set by whoever owns the devices). A device
    /// that has (re)appeared is brought in line by the next feedback.
    pub fn set_midi_inputs(&mut self, inputs: Vec<String>) {
        let back: Vec<String> = inputs.iter().filter(|n| !self.midi.inputs.contains(n)).cloned().collect();
        // A closed input sends no more note-offs: let its held notes go now.
        let closed: Vec<String> = self.midi.inputs.iter().filter(|n| !inputs.contains(n)).cloned().collect();
        for device in &closed {
            self.release_held(Some(device), None);
        }
        self.midi.inputs = inputs;
        self.midi.inputs_known = true;
        self.midi_reopened(&back);
    }

    /// Devices whose inputs were (re)opened: their controls get feedback again.
    pub fn midi_reopened(&mut self, devices: &[String]) {
        self.midi.last.retain(|(d, _, _), _| !devices.contains(d));
    }

    /// A feedback message that could not be sent: it is sent again next time.
    pub fn midi_unsent(&mut self, device: &str, bytes: [u8; 3]) {
        self.midi.last.remove(&(device.to_string(), (bytes[0] & 0x0F) + 1, bytes[1]));
    }

    pub fn midi_inputs(&self) -> &[String] {
        &self.midi.inputs
    }

    /// Handles a message from a MIDI input; returns what to journal. The
    /// scriptlet chain processes it first; then each event it returns can
    /// bind (while learning: the first control change binds and goes no
    /// further), drive the bindings of its control (mute and phase kept; a
    /// route that is gone is left alone) and run the scripts. Learning after
    /// the chain means a learned control is one the chain lets through.
    pub fn midi_event(&mut self, ev: &MidiEvent) -> Vec<Command> {
        self.monitor.record(ev, std::time::Instant::now());
        let mut out = Vec::new();
        for ev in self.scriptlets_on_midi(ev) {
            if let [status, number, value] = ev.bytes[..] {
                let channel = (status & 0x0F) + 1;
                match status & 0xF0 {
                    // Notes reach the racks; a held note stays with its rack across
                    // a scene recall (patch persist).
                    0x90 if value > 0 => self.note_on(&ev.device, channel, number, value),
                    0x80 | 0x90 => self.note_off(&ev.device, channel, number),
                    0xB0 => {
                        // All notes off / all sound off: nothing may stay held,
                        // even while a control is being learned.
                        if number == 123 || number == 120 {
                            self.release_held(Some(&ev.device), Some(channel));
                        }
                        let control: Control = (ev.device.clone(), channel, number);
                        if let Some(learned) = self.midi_learned(&control) {
                            return vec![learned];
                        }
                        // The soundboard's learn and triggers come before routes
                        // are moved: a pad's control is not a fader, so a
                        // control it takes does not move routes too.
                        let mc = MidiControl { device: control.0.clone(), channel: control.1, cc: control.2 };
                        match self.soundboard.midi(&mc, value & 0x7F, &mut self.to_audio) {
                            Some(cmds) => out.extend(cmds),
                            None => out.extend(self.midi_control(control, value & 0x7F)),
                        }
                    }
                    _ => {}
                }
            }
            out.extend(self.scripts_on_midi(&ev));
        }
        out
    }

    /// While learning: binds `control` and returns the binding to journal.
    fn midi_learned(&mut self, control: &Control) -> Option<Command> {
        let (input, output) = self.midi.learning.take()?;
        let (device, channel, cc) = control.clone();
        let binding = MidiBinding { device, channel, cc, input, output };
        self.set_midi_binding(binding.clone());
        Some(Command::SetMidiBinding { binding })
    }

    /// The routes a control is bound to.
    fn control_routes(&self, control: &MidiControl) -> Vec<(u32, u32)> {
        self.midi
            .bindings
            .iter()
            .filter(|b| b.device == control.device && b.channel == control.channel && b.cc == control.cc)
            .map(|b| (b.input, b.output))
            .collect()
    }

    /// Sets every route bound to `target` to position `at` (0..=1) through the
    /// fader taper, keeping mute and phase; returns the journal records.
    pub(super) fn set_control(&mut self, target: &MidiControl, at: f32, out: &mut Vec<Command>) {
        let mut changed = false;
        for (input, output) in self.control_routes(target) {
            let Some(cur) = self.matrix.point(input, output) else { continue };
            // The bottom of the travel is silence; elsewhere the fader taper.
            let gain_db = if at <= 0.0 { SILENT_DB } else { (fader_db(at) * 10.0).round() / 10.0 };
            let p = PointParams { gain_db, mute: cur.mute, invert: cur.invert };
            if self.matrix.set_point(input, output, p).is_ok() {
                self.scenes.route_changed(input, output);
                out.push(Command::SetPoint { input, output, gain_db: p.gain_db, mute: p.mute, invert: p.invert });
                changed = true;
            }
        }
        if changed {
            // A fader moved a rack into or out of the path.
            self.reconcile_racks();
        }
    }

    /// The raw travel a control shows for a route value: the fader's CC
    /// through the inverse of the control's curve.
    fn control_cc(&self, control: &MidiControl, gain_db: f32, mute: bool) -> u8 {
        let shown = f32::from(db_to_cc(gain_db, mute)) / 127.0;
        (self.widgets.curve(control).invert(shown) * 127.0).round().clamp(0.0, 127.0) as u8
    }

    /// The value a control shows now, 0..=1: its route's fader position (0
    /// when it is unbound, gone, muted or silent).
    pub(super) fn control_value(&self, control: &MidiControl) -> f32 {
        let Some(b) = self
            .midi
            .bindings
            .iter()
            .find(|b| b.device == control.device && b.channel == control.channel && b.cc == control.cc)
        else {
            return 0.0;
        };
        match self.matrix.point(b.input, b.output) {
            Some(p) if !p.mute => fader_pos(p.gain_db),
            _ => 0.0,
        }
    }

    /// A bound control moved: its routes' gains (and its widget group's
    /// fellows'), shaped by the control's curve, as journal records.
    fn midi_control(&mut self, control: Control, value: u8) -> Vec<Command> {
        let moved = MidiControl { device: control.0, channel: control.1, cc: control.2 };
        let at = self.widgets.curve(&moved).apply(f32::from(value.min(127)) / 127.0);
        let mut out = Vec::new();
        for (target, at) in self.widgets.follow(&moved, at) {
            self.set_control(&target, at, &mut out);
        }
        // Only the moved control is suppressed: its raw travel now shows what
        // its route does, so feedback does not echo the move back at it. Its
        // fellows did not move, and get their LED or motor update.
        if let Some(&(input, output)) = self.control_routes(&moved).first() {
            if let Some(p) = self.matrix.point(input, output) {
                let shown = self.control_cc(&moved, p.gain_db, p.mute);
                self.midi.last.insert((moved.device.clone(), moved.channel, moved.cc), shown);
            }
        }
        out
    }

    /// The control changes to send so each bound control shows its route's
    /// gain: only values that differ from what the control last had, through
    /// the inverse of the control's curve (feedback is in raw travel).
    pub fn midi_feedback(&mut self) -> Vec<(String, [u8; 3])> {
        let mut out = Vec::new();
        for b in &self.midi.bindings {
            if self.midi.inputs_known && !self.midi.inputs.contains(&b.device) {
                continue; // unplugged: brought in line when it returns
            }
            let Some(cur) = self.matrix.point(b.input, b.output) else { continue };
            let shown = f32::from(db_to_cc(cur.gain_db, cur.mute)) / 127.0;
            let v = (self.widgets.curve(&b.control()).invert(shown) * 127.0).round().clamp(0.0, 127.0) as u8;
            let k = key(b);
            if self.midi.last.get(&k) != Some(&v) {
                self.midi.last.insert(k, v);
                out.push((b.device.clone(), [0xB0 | (b.channel.clamp(1, 16) - 1), b.cc & 0x7F, v]));
            }
        }
        out
    }

    /// Every binding, as journal records.
    pub fn midi_commands(&self) -> Vec<Command> {
        self.midi.bindings.iter().map(|b| Command::SetMidiBinding { binding: b.clone() }).collect()
    }

    pub(super) fn midi_command(&mut self, cmd: &Command) -> Response {
        let r = match cmd {
            Command::LearnMidi { input, output } => self.learn_midi(*input, *output),
            Command::CancelMidiLearn => {
                self.cancel_midi_learn();
                Ok(())
            }
            Command::SetMidiBinding { binding } => {
                self.set_midi_binding(binding.clone());
                Ok(())
            }
            Command::RemoveMidiBinding { device, channel, cc } => self.remove_midi_binding(device, *channel, *cc),
            Command::InjectMidi { device, bytes } => {
                if bytes.is_empty() || bytes.len() > 3 {
                    Err(EngineError::MidiLength)
                } else {
                    self.midi_event(&MidiEvent { device: device.clone(), bytes: bytes.clone() });
                    Ok(())
                }
            }
            _ => return Response::Error("not a MIDI command".into()),
        };
        match r {
            Ok(()) => Response::Ok,
            Err(e) => Response::Error(e.to_string()),
        }
    }
}
