//! MIDI Learn and the bindings of hardware controls to route gains, effect
//! parameters, macros and bypass, with feedback so motorized faders and LED
//! rings follow what they are bound to.

use std::collections::HashMap;

use confluence_api::taper::{db_to_cc, fader_db, fader_pos, SILENT_DB};
use confluence_api::{BusRef, Command, ControlBinding, ControlTarget, MidiBinding, MidiControl, Response};
use confluence_core::gain::PointParams;

use super::macros::check_index;
use super::{Engine, EngineError};
use crate::midi::MidiEvent;

/// A control: (device, channel 1-16, cc).
type Control = (String, u8, u8);

#[derive(Default)]
pub(super) struct Midi {
    bindings: Vec<MidiBinding>,
    learning: Option<(u32, u32)>,
    /// Controls bound to something other than a route. Targets name their bus
    /// by id and their effect by key, always.
    controls: Vec<ControlBinding>,
    /// What else waits for a control (never while a route or a pad does).
    learning_control: Option<ControlTarget>,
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
        // A control moves one thing: what the rig binds is the rig's.
        self.controls.retain(|c| !bindings.iter().any(|b| b.control() == c.control));
        self.bindings = bindings;
        self.last.clear();
        self.stop_learning();
    }

    pub(super) fn stop_learning(&mut self) {
        (self.learning, self.learning_control) = (None, None);
    }

    /// The effect left (another may have its key now): so do its bindings.
    pub(super) fn effect_gone(&mut self, bus: u32, key: u32) {
        self.places_gone(|t| t.place() == BusRef::IdFx(bus, key));
    }

    pub(super) fn forget_bus(&mut self, bus: u32) {
        self.places_gone(|t| t.place().bus() == BusRef::Id(bus));
    }

    /// An effect is on another bus now, by bus id and key; `macros` are those
    /// of its old bus that went along, with their new indices.
    pub(super) fn effect_renamed(&mut self, from: (u32, u32), to: (u32, u32), macros: &[(u8, u8)]) {
        let effect = BusRef::IdFx(to.0, to.1);
        let here = |r: &BusRef| *r == BusRef::IdFx(from.0, from.1);
        let rename = |t: ControlTarget| match t {
            ControlTarget::Param { effect: e, param } if here(&e) => ControlTarget::Param { effect, param },
            ControlTarget::Bypass { effect: e } if here(&e) => ControlTarget::Bypass { effect },
            ControlTarget::Macro { bus, index } if bus == BusRef::Id(from.0) => {
                match macros.iter().find(|(old, _)| *old == index) {
                    Some((_, new)) => ControlTarget::Macro { bus: BusRef::Id(to.0), index: *new },
                    None => t,
                }
            }
            _ => t,
        };
        for b in &mut self.controls {
            b.target = rename(b.target);
        }
        self.learning_control = self.learning_control.map(rename);
    }

    fn places_gone(&mut self, gone: impl Fn(&ControlTarget) -> bool) {
        self.controls.retain(|b| !gone(&b.target));
        self.learning_control = self.learning_control.filter(|t| !gone(t));
    }
}

impl Engine {
    /// Arms MIDI Learn: the next CC that arrives binds to this route's gain.
    pub fn learn_midi(&mut self, input: u32, output: u32) -> Result<(), EngineError> {
        if self.matrix.point(input, output).is_none() {
            return Err(EngineError::NoRoute(input, output));
        }
        self.midi.stop_learning();
        self.soundboard.cancel_learn();
        self.cancel_trigger_learn();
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
        self.midi.controls.retain(|x| x.control != b.control());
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

    /// `target` with its bus by id and its effect by key; an error if it is
    /// not there.
    fn find_target(&mut self, target: &ControlTarget) -> Result<ControlTarget, String> {
        Ok(match *target {
            ControlTarget::Param { ref effect, param } => {
                let (bus, key) = self.effect_ref(effect)?;
                if !self.has_param(bus, key, param) {
                    return Err(format!("effect {key} on insert bus {bus} has no parameter {param} to set"));
                }
                ControlTarget::Param { effect: BusRef::IdFx(bus, key), param }
            }
            ControlTarget::Macro { ref bus, index } => {
                let bus = self.resolve_bus(bus).map_err(|e| e.to_string())?;
                check_index(index)?;
                ControlTarget::Macro { bus: BusRef::Id(bus), index }
            }
            ControlTarget::Bypass { ref effect } => {
                let (bus, key) = self.effect_ref(effect)?;
                ControlTarget::Bypass { effect: BusRef::IdFx(bus, key) }
            }
        })
    }

    /// `target` as the journal names it: its bus by send column.
    pub fn saved_target(&self, target: &ControlTarget) -> Option<ControlTarget> {
        let at = BusRef::At(self.bus_column(&target.place())?);
        let fx = |r: &BusRef| Some(at.effect(r.key().or_else(|| self.saved_ref(r)?.key()).unwrap_or(0)));
        Some(match target {
            ControlTarget::Param { effect, param } => ControlTarget::Param { effect: fx(effect)?, param: *param },
            ControlTarget::Macro { index, .. } => ControlTarget::Macro { bus: at, index: *index },
            ControlTarget::Bypass { effect } => ControlTarget::Bypass { effect: fx(effect)? },
        })
    }

    /// Waits for a control to bind to `target` (`None`: no longer).
    pub fn learn_control(&mut self, target: Option<&ControlTarget>) -> Result<(), String> {
        let target = target.map(|t| self.find_target(t)).transpose()?;
        if target.is_some() {
            self.midi.stop_learning();
            self.soundboard.cancel_learn();
            self.cancel_trigger_learn();
        }
        self.midi.learning_control = target;
        Ok(())
    }

    pub fn control_learning(&self) -> Option<ControlTarget> {
        self.midi.learning_control
    }

    /// Binds a control to `binding`'s target, and to nothing else.
    pub fn set_control_binding(&mut self, binding: &ControlBinding) -> Result<(), String> {
        let c = &binding.control;
        if c.device.trim().is_empty() || !(1..=16).contains(&c.channel) || c.cc > 127 {
            return Err("a control is a CC (0 to 127) on a channel (1 to 16) of a named MIDI input".into());
        }
        let target = self.find_target(&binding.target)?;
        let routes = self.midi.bindings.len();
        self.midi.bindings.retain(|b| b.control() != *c);
        if self.midi.bindings.len() != routes {
            self.rigs.changed();
        }
        self.midi.controls.retain(|b| b.control != *c);
        // Its target's value is sent on the next feedback.
        self.midi.last.remove(&(c.device.clone(), c.channel, c.cc));
        self.midi.controls.push(ControlBinding { control: c.clone(), target });
        Ok(())
    }

    pub fn remove_control_binding(&mut self, control: &MidiControl) -> Result<(), String> {
        let before = self.midi.controls.len();
        self.midi.controls.retain(|b| b.control != *control);
        if self.midi.controls.len() == before {
            return Err(format!(
                "CC {} on channel {} of {} is not bound to an effect or a macro",
                control.cc, control.channel, control.device
            ));
        }
        Ok(())
    }

    /// The controls bound to something other than a route.
    pub fn control_bindings(&self) -> &[ControlBinding] {
        &self.midi.controls
    }

    /// Those bindings as journal records. They come after the effects.
    pub fn control_commands(&self) -> Vec<Command> {
        let saved = |b: &ControlBinding| {
            let binding = ControlBinding { control: b.control.clone(), target: self.saved_target(&b.target)? };
            Some(Command::SetControlBinding { binding })
        };
        self.midi.controls.iter().filter_map(saved).collect()
    }

    fn control_target(&self, control: &MidiControl) -> Option<ControlTarget> {
        self.midi.controls.iter().find(|b| b.control == *control).map(|b| b.target)
    }

    /// Where a target is, as a position 0..=1.
    fn target_position(&mut self, target: &ControlTarget) -> Option<f32> {
        match *target {
            ControlTarget::Param { effect: BusRef::IdFx(bus, key), param } => {
                self.settable(bus, key, param).map(|q| q.position(q.value))
            }
            // One never touched is at 0.
            ControlTarget::Macro { bus: BusRef::Id(bus), index } => {
                Some(self.macros.get(bus, index).map_or(0.0, |m| m.value))
            }
            ControlTarget::Bypass { effect: BusRef::IdFx(bus, key) } => {
                self.is_bypassed(bus, key).map(|on| if on { 1.0 } else { 0.0 })
            }
            _ => None, // kept by id and key
        }
    }

    /// Moves what `control` is bound to, if not a route, to position `at`.
    fn move_target(&mut self, control: &MidiControl, at: f32, out: &mut Vec<Command>) {
        let Some(target) = self.control_target(control) else { return };
        match target {
            ControlTarget::Param { effect, param } => {
                let BusRef::IdFx(bus, key) = effect else { return };
                let Some(value) = self.turn(bus, key, param, at) else { return };
                if let Some(bus) = self.saved_ref(&effect) {
                    out.push(Command::SetParam { bus, param, value });
                }
            }
            ControlTarget::Macro { bus, index } => {
                if let (Ok(()), Some(at_column)) = (self.set_macro(&bus, index, at), self.bus_column(&bus)) {
                    out.push(Command::SetMacro { bus: BusRef::At(at_column), index, value: at });
                }
            }
            ControlTarget::Bypass { effect } => {
                let BusRef::IdFx(bus, key) = effect else { return };
                // A switch goes by the control's own travel, whatever its curve.
                let bypass = self.raw_travel(control, at) >= 64;
                if self.is_bypassed(bus, key) == Some(bypass) || self.set_effect_bypass(&effect, bypass).is_err() {
                    return;
                }
                if let Some(bus) = self.saved_ref(&effect) {
                    out.push(Command::SetEffectBypass { bus, bypass });
                }
            }
        }
    }

    /// The CC a control has at position `at` of what it moves: through the
    /// inverse of its curve.
    fn raw_travel(&self, control: &MidiControl, at: f32) -> u8 {
        (self.widgets.curve(control).invert(at) * 127.0).round().clamp(0.0, 127.0) as u8
    }

    /// The MIDI inputs open now (set by whoever owns the devices). A device
    /// that has (re)appeared is brought in line by the next feedback.
    pub fn set_midi_inputs(&mut self, inputs: Vec<String>) {
        let back: Vec<String> = inputs.iter().filter(|n| !self.midi.inputs.contains(n)).cloned().collect();
        // A closed input sends no more note-offs: let its held notes go now.
        let closed: Vec<String> = self.midi.inputs.iter().filter(|n| !inputs.contains(n)).cloned().collect();
        for device in &closed {
            self.keyboard_gone(device);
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
    /// further), start action lists, drive the bindings of its control (mute
    /// and phase kept; a route that is gone is left alone), be played by the
    /// instruments and run the scripts. Learning after the chain means a
    /// learned control is one the chain lets through.
    pub fn midi_event(&mut self, ev: &MidiEvent) -> Vec<Command> {
        self.monitor.record(ev, std::time::Instant::now());
        let mut out = Vec::new();
        for ev in self.scriptlets_on_midi(ev) {
            if self.midi_message(&ev, &mut out) {
                return out;
            }
            out.extend(self.scripts_on_midi(&ev));
        }
        out
    }

    /// One message that came through the scriptlets; true if a learn took it.
    fn midi_message(&mut self, ev: &MidiEvent, out: &mut Vec<Command>) -> bool {
        let (status, number, value) = match ev.bytes[..] {
            [s, n, v] if (0x80..0xF0).contains(&s) => (s, n & 0x7F, v & 0x7F),
            [s, n] if (0xC0..0xE0).contains(&s) => (s, n & 0x7F, 0),
            _ => return false,
        };
        let (kind, channel) = (status & 0xF0, (status & 0x0F) + 1);
        // All notes off / all sound off: nothing may stay held, even while a
        // control is being learned.
        if kind == 0xB0 && (number == 123 || number == 120) {
            self.release_held(Some(&ev.device), Some(channel));
        }
        let learning = self.trigger_learning().is_some();
        let taken = self.trigger_midi(&ev.device, channel, [kind, number, value], out);
        if learning && taken && self.trigger_learning().is_none() {
            return true;
        }
        match kind {
            // Notes reach the racks; a held note stays with its rack across a
            // scene recall (patch persist).
            0x90 if value > 0 => {
                if !taken {
                    self.note_on(&ev.device, channel, number, value);
                }
            }
            0x80 | 0x90 => self.note_off(&ev.device, channel, number),
            0xA0 => self.key_pressure(&ev.device, channel, number, value),
            0xB0 => {
                let control: Control = (ev.device.clone(), channel, number);
                if let Some(learned) = self.midi_learned(&control) {
                    out.push(learned);
                    return true;
                }
                // The soundboard's learn and triggers come before routes are
                // moved: a pad's control is not a fader, so a control it takes
                // does not move routes too.
                let mc = MidiControl { device: control.0.clone(), channel: control.1, cc: control.2 };
                let bound = match self.soundboard.midi(&mc, value, &mut self.to_audio) {
                    Some(cmds) => {
                        out.extend(cmds);
                        true
                    }
                    None => {
                        let bound = self.is_bound(&mc);
                        out.extend(self.midi_control(control, value));
                        bound
                    }
                };
                // What it moves here it does not move in an instrument too,
                // but the sustain pedal is always the sustain pedal.
                if !taken && (!bound || number == 64) {
                    self.play_control(&ev.device, [status, number, value]);
                }
            }
            _ => {
                if !taken {
                    self.play_control(&ev.device, [status, number, value]);
                }
            }
        }
        false
    }

    /// Whether a control moves anything here.
    fn is_bound(&self, control: &MidiControl) -> bool {
        self.control_target(control).is_some()
            || !self.control_routes(control).is_empty()
            || self.widgets.leads(control)
    }

    /// While learning: binds `control` and returns the binding to journal.
    fn midi_learned(&mut self, control: &Control) -> Option<Command> {
        if let Some(target) = self.midi.learning_control.take() {
            let control = MidiControl { device: control.0.clone(), channel: control.1, cc: control.2 };
            self.set_control_binding(&ControlBinding { control: control.clone(), target }).ok()?;
            let binding = ControlBinding { control, target: self.saved_target(&target)? };
            return Some(Command::SetControlBinding { binding });
        }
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
    /// fader taper, keeping mute and phase, or whatever else it is bound to;
    /// returns the journal records.
    pub(super) fn set_control(&mut self, target: &MidiControl, at: f32, out: &mut Vec<Command>) {
        self.move_target(target, at, out);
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
        self.raw_travel(control, f32::from(db_to_cc(gain_db, mute)) / 127.0)
    }

    /// The value a control shows now, 0..=1: its route's fader position (0
    /// when it is unbound, gone, muted or silent), or where its parameter,
    /// macro or bypass is.
    pub(super) fn control_value(&mut self, control: &MidiControl) -> f32 {
        if let Some(target) = self.control_target(control) {
            return self.target_position(&target).unwrap_or(0.0);
        }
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
        let at = self.control_target(&moved).and_then(|t| self.target_position(&t));
        if let Some(at) = at {
            let shown = self.raw_travel(&moved, at);
            self.midi.last.insert((moved.device, moved.channel, moved.cc), shown);
        }
        out
    }

    /// The control changes to send so each bound control shows where its route's
    /// gain, parameter, macro or bypass is: only values that differ from what the control last had, through
    /// the inverse of the control's curve (feedback is in raw travel).
    pub fn midi_feedback(&mut self) -> Vec<(String, [u8; 3])> {
        let mut show = Vec::with_capacity(self.midi.bindings.len() + self.midi.controls.len());
        for b in &self.midi.bindings {
            let Some(cur) = self.matrix.point(b.input, b.output) else { continue };
            let control = b.control();
            let v = self.control_cc(&control, cur.gain_db, cur.mute);
            show.push((control, v));
        }
        for i in 0..self.midi.controls.len() {
            let target = self.midi.controls[i].target;
            let Some(at) = self.target_position(&target) else { continue };
            let control = self.midi.controls[i].control.clone();
            let v = self.raw_travel(&control, at);
            show.push((control, v));
        }
        let mut out = Vec::new();
        for (c, v) in show {
            if self.midi.inputs_known && !self.midi.inputs.contains(&c.device) {
                continue; // unplugged: brought in line when it returns
            }
            let k = (c.device.clone(), c.channel, c.cc);
            if self.midi.last.get(&k) != Some(&v) {
                self.midi.last.insert(k, v);
                out.push((c.device, [0xB0 | (c.channel.clamp(1, 16) - 1), c.cc & 0x7F, v]));
            }
        }
        out
    }

    /// Every binding, as journal records.
    pub fn midi_commands(&self) -> Vec<Command> {
        self.midi.bindings.iter().map(|b| Command::SetMidiBinding { binding: b.clone() }).collect()
    }

    pub(super) fn midi_command(&mut self, cmd: &Command) -> Response {
        let bound = match cmd {
            Command::LearnControl { target } => Some(self.learn_control(target.as_ref())),
            Command::SetControlBinding { binding } => Some(self.set_control_binding(binding)),
            Command::RemoveControlBinding { control } => Some(self.remove_control_binding(control)),
            _ => None,
        };
        if let Some(r) = bound {
            return r.map_or_else(Response::Error, |()| Response::Ok);
        }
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
