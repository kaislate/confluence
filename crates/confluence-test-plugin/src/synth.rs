//! A small instrument: no sound in, a steady level out for every note held, so
//! a test can count the notes by ear. What it was played shows in read-only
//! parameters.

use std::ffi::CStr;
use std::fmt::Write as _;
use std::io::{Read, Write as _};
use std::sync::atomic::Ordering;

use clack_extensions::audio_ports::{
    AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, AudioPortType, PluginAudioPorts, PluginAudioPortsImpl,
};
use clack_extensions::latency::{PluginLatency, PluginLatencyImpl};
use clack_extensions::note_ports::{
    NoteDialect, NoteDialects, NotePortInfo, NotePortInfoWriter, PluginNotePorts, PluginNotePortsImpl,
};
use clack_extensions::params::{
    ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, PluginAudioProcessorParams, PluginMainThreadParams,
    PluginParams,
};
use clack_extensions::state::{PluginState, PluginStateImpl};
use clack_plugin::events::event_types::ParamValueEvent;
use clack_plugin::events::spaces::CoreEventSpace;
use clack_plugin::events::Match;
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};

use crate::AtomicF64;

/// How loud one note at full velocity is.
pub const PARAM_LEVEL: u32 = 1;
/// Read-only: notes sounding, held by a key or by the pedal.
pub const PARAM_VOICES: u32 = 2;
/// Read-only: the last key played.
pub const PARAM_KEY: u32 = 3;
/// Read-only: the pitch wheel, −1…1.
pub const PARAM_BEND: u32 = 4;
/// Read-only: the modulation wheel, 0…127.
pub const PARAM_WHEEL: u32 = 5;
/// Read-only: the last pressure, of a channel or a key.
pub const PARAM_PRESSURE: u32 = 6;
/// Read-only: 1 while the sustain pedal is down.
pub const PARAM_SUSTAIN: u32 = 7;
/// Read-only: the last program chosen.
pub const PARAM_PROGRAM: u32 = 8;
/// Samples the raw synth runs late.
pub const RAW_LATENCY: u32 = 16;
const NAMES: [&[u8]; 8] = [b"Level", b"Voices", b"Key", b"Bend", b"Wheel", b"Pressure", b"Sustain", b"Program"];

pub struct SynthShared {
    /// By parameter id, from 1.
    values: [AtomicF64; 8],
    /// Takes raw MIDI only, runs late, and has a side input.
    raw: bool,
}

impl PluginShared<'_> for SynthShared {}

impl SynthShared {
    pub fn new(raw: bool) -> Self {
        let s = SynthShared { values: [const { AtomicF64::zero() }; 8], raw };
        s.values[0].set(0.1);
        s
    }

    fn at(&self, id: u32) -> Option<&AtomicF64> {
        self.values.get((id as usize).checked_sub(1)?)
    }

    fn param(&self, event: &UnknownEvent) {
        if let Some(CoreEventSpace::ParamValue(e)) = event.as_core_event() {
            if e.param_id().is_some_and(|id| id.get() == PARAM_LEVEL) {
                self.values[0].set(e.value().clamp(0.0, 1.0));
            }
        }
    }
}

pub struct SynthMain<'a> {
    pub shared: &'a SynthShared,
}

impl<'a> PluginMainThread<'a, SynthShared> for SynthMain<'a> {}

#[derive(Clone, Copy, Default)]
struct Voice {
    velocity: f32,
    held: bool,
}

pub struct SynthProcessor<'a> {
    shared: &'a SynthShared,
    /// By channel and key; one with no velocity is silent.
    voices: Box<[[Voice; 128]; 16]>,
    pedal: [bool; 16],
    bend: f64,
    /// What was last reported of each parameter.
    told: [f64; 8],
}

pub struct TestSynth;

impl Plugin for TestSynth {
    type AudioProcessor<'a> = SynthProcessor<'a>;
    type Shared<'a> = SynthShared;
    type MainThread<'a> = SynthMain<'a>;

    fn declare_extensions(builder: &mut PluginExtensions<Self>, _shared: Option<&SynthShared>) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginNotePorts>()
            .register::<PluginParams>()
            .register::<PluginState>()
            .register::<PluginLatency>();
    }
}

impl SynthProcessor<'_> {
    fn on(&mut self, channel: usize, key: usize, velocity: f32) {
        self.voices[channel & 15][key & 127] = Voice { velocity, held: true };
        self.set(PARAM_KEY, key as f64);
    }

    fn off(&mut self, channel: usize, key: usize) {
        let pedal = self.pedal[channel & 15];
        let v = &mut self.voices[channel & 15][key & 127];
        v.held = false;
        if !pedal {
            v.velocity = 0.0;
        }
    }

    fn set(&self, id: u32, value: f64) {
        if let Some(v) = self.shared.at(id) {
            v.set(value);
        }
    }

    fn midi(&mut self, data: [u8; 3]) {
        let ch = usize::from(data[0] & 15);
        let (a, b) = (data[1] & 127, data[2] & 127);
        match (data[0] & 0xF0, a) {
            (0x90, key) if b > 0 => self.on(ch, key.into(), f32::from(b) / 127.0),
            (0x80 | 0x90, key) => self.off(ch, key.into()),
            (0xA0, _) => self.set(PARAM_PRESSURE, b.into()),
            (0xB0, 1) => self.set(PARAM_WHEEL, b.into()),
            (0xB0, 64) => {
                self.pedal[ch] = b >= 64;
                if b < 64 {
                    self.voices[ch].iter_mut().filter(|v| !v.held).for_each(|v| v.velocity = 0.0);
                }
            }
            (0xB0, 120) => self.voices[ch] = [Voice::default(); 128],
            (0xB0, 123) => (0..128).for_each(|key| self.off(ch, key)),
            (0xC0, program) => self.set(PARAM_PROGRAM, program.into()),
            (0xD0, pressure) => self.set(PARAM_PRESSURE, pressure.into()),
            (0xE0, _) => self.bend = (f64::from(u16::from(b) << 7 | u16::from(a)) - 8192.0) / 8192.0,
            _ => {}
        }
    }

    fn event(&mut self, e: &UnknownEvent) {
        let at = |m: Match<u16>| m.into_specific().map(usize::from);
        match e.as_core_event() {
            Some(CoreEventSpace::NoteOn(n)) if !self.shared.raw => {
                if let (Some(ch), Some(key)) = (at(n.channel()), at(n.key())) {
                    self.on(ch, key, n.velocity() as f32);
                }
            }
            Some(CoreEventSpace::NoteOff(n)) if !self.shared.raw => {
                for ch in (0..16).filter(|ch| at(n.channel()).is_none_or(|c| c == *ch)) {
                    for key in (0..128).filter(|key| at(n.key()).is_none_or(|k| k == *key)) {
                        self.off(ch, key);
                    }
                }
            }
            Some(CoreEventSpace::Midi(m)) => self.midi(m.data()),
            _ => self.shared.param(e),
        }
    }
}

impl<'a> PluginAudioProcessor<'a, SynthShared, SynthMain<'a>> for SynthProcessor<'a> {
    fn activate(
        _host: HostAudioProcessorHandle<'a>,
        _main_thread: &SynthMain<'a>,
        shared: &'a SynthShared,
        _config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        let told = std::array::from_fn(|i| shared.values[i].get());
        Ok(SynthProcessor {
            shared,
            voices: Box::new([[Voice::default(); 128]; 16]),
            pedal: [false; 16],
            bend: 0.0,
            told,
        })
    }

    fn process(&mut self, _process: Process, mut audio: Audio, events: Events) -> Result<ProcessStatus, PluginError> {
        for e in events.input {
            self.event(e);
        }
        let sounding = self.voices.iter().flatten().filter(|v| v.velocity > 0.0);
        let (count, sum) = sounding.fold((0, 0.0f32), |(n, s), v| (n + 1, s + v.velocity));
        self.set(PARAM_VOICES, f64::from(count));
        self.set(PARAM_BEND, self.bend);
        self.set(PARAM_SUSTAIN, f64::from(u8::from(self.pedal.iter().any(|p| *p))));
        // A bend doubles the level at the top, and halves it at the bottom.
        let y = sum * self.shared.values[0].get() as f32 * 2f32.powf(self.bend as f32);
        let mut port = audio.output_port(0).ok_or(PluginError::Message("no audio port"))?;
        let mut channels = port.channels()?.into_f32().ok_or(PluginError::Message("expected f32 audio"))?;
        for ch in channels.iter_mut() {
            ch.fill(y);
        }
        for id in PARAM_VOICES..=PARAM_PROGRAM {
            let i = id as usize - 1;
            let now = self.shared.values[i].get();
            if now != self.told[i] {
                self.told[i] = now;
                let _ = events.output.try_push(ParamValueEvent::new(0, ClapId::new(id), Pckn::match_all(), now));
            }
        }
        Ok(ProcessStatus::Continue)
    }

    fn deactivate(self, _main_thread: &SynthMain<'a>) {
        crate::DEACTIVATIONS.fetch_add(1, Ordering::Relaxed);
    }
}

impl PluginAudioPortsImpl for SynthMain<'_> {
    fn count(&self, is_input: bool) -> u32 {
        u32::from(!is_input || self.shared.raw)
    }

    fn get(&self, index: u32, is_input: bool, writer: &mut AudioPortInfoWriter) {
        if index == 0 {
            writer.set(&AudioPortInfo {
                id: ClapId::new(u32::from(is_input)),
                name: if is_input { b"side" } else { b"main" },
                channel_count: 2,
                flags: if is_input { AudioPortFlags::empty() } else { AudioPortFlags::IS_MAIN },
                port_type: Some(AudioPortType::STEREO),
                in_place_pair: None,
            });
        }
    }
}

impl PluginNotePortsImpl for SynthMain<'_> {
    fn count(&self, is_input: bool) -> u32 {
        u32::from(is_input)
    }

    fn get(&self, index: u32, is_input: bool, writer: &mut NotePortInfoWriter) {
        if index == 0 && is_input {
            let raw = self.shared.raw;
            writer.set(&NotePortInfo {
                id: ClapId::new(0),
                name: b"notes",
                supported_dialects: if raw { NoteDialects::MIDI } else { NoteDialects::CLAP | NoteDialects::MIDI },
                preferred_dialect: Some(if raw { NoteDialect::Midi } else { NoteDialect::Clap }),
            });
        }
    }
}

impl PluginLatencyImpl for SynthMain<'_> {
    fn get(&self) -> u32 {
        if self.shared.raw {
            RAW_LATENCY
        } else {
            0
        }
    }
}

impl PluginStateImpl for SynthMain<'_> {
    fn save(&self, output: &mut OutputStream) -> Result<(), PluginError> {
        output.write_all(&self.shared.values[0].get().to_le_bytes())?;
        Ok(())
    }

    fn load(&self, input: &mut InputStream) -> Result<(), PluginError> {
        let mut b = [0u8; 8];
        input.read_exact(&mut b)?;
        self.shared.values[0].set(f64::from_le_bytes(b).clamp(0.0, 1.0));
        Ok(())
    }
}

impl PluginMainThreadParams for SynthMain<'_> {
    fn count(&self) -> u32 {
        NAMES.len() as u32
    }

    fn get_info(&self, index: u32, info: &mut ParamInfoWriter) {
        let Some(name) = NAMES.get(index as usize) else { return };
        let id = index + 1;
        let (min, max) = match id {
            PARAM_LEVEL | PARAM_SUSTAIN => (0.0, 1.0),
            PARAM_BEND => (-1.0, 1.0),
            PARAM_VOICES => (0.0, 2048.0),
            _ => (0.0, 127.0),
        };
        info.set(&ParamInfo {
            id: ClapId::new(id),
            flags: if id == PARAM_LEVEL { ParamInfoFlags::IS_AUTOMATABLE } else { ParamInfoFlags::IS_READONLY },
            cookie: Default::default(),
            name,
            module: b"",
            min_value: min,
            max_value: max,
            default_value: if id == PARAM_LEVEL { 0.1 } else { 0.0 },
        });
    }

    fn get_value(&self, id: ClapId) -> Option<f64> {
        self.shared.at(id.get()).map(AtomicF64::get)
    }

    fn value_to_text(&self, _id: ClapId, value: f64, writer: &mut ParamDisplayWriter) -> std::fmt::Result {
        write!(writer, "{value:.2}")
    }

    fn text_to_value(&self, _id: ClapId, text: &CStr) -> Option<f64> {
        text.to_str().ok()?.trim().parse().ok()
    }

    fn flush(&self, input: &InputEvents, _output: &mut OutputEvents) {
        input.iter().for_each(|e| self.shared.param(e));
    }
}

impl PluginAudioProcessorParams for SynthProcessor<'_> {
    fn flush(&mut self, input: &InputEvents, _output: &mut OutputEvents) {
        for e in input {
            self.event(e);
        }
    }
}
