//! The audio-thread half of a hosted plugin.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use clack_host::events::event_types::{MidiEvent, NoteChokeEvent, NoteOffEvent, NoteOnEvent, ParamValueEvent};
use clack_host::events::spaces::CoreEventSpace;
use clack_host::events::Match;
use clack_host::prelude::*;
use clack_host::process::PluginAudioProcessor;
use confluence_core::mailbox::{Receiver, Sender};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::host::Host;
use crate::through::Through;

/// Parameter changes taken from the ring per block (the rest wait a block).
pub(crate) const EVENTS_PER_BLOCK: usize = 256;
/// Of those, how many controllers and pressures may take, and note-ons with
/// them: a flood never leaves a note-off without a place.
const EVENTS_FOR_CONTROLS: u32 = EVENTS_PER_BLOCK as u32 / 2;
const EVENTS_FOR_NOTES: u32 = EVENTS_PER_BLOCK as u32 / 4 * 3;

/// How a plugin is played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Plays {
    /// An effect: it is told of notes, and nothing else.
    Effect,
    /// An instrument, by what its note port takes.
    Instrument { notes: bool, midi: bool },
}

/// A plugin running on an insert bus. Every buffer is allocated when it is
/// created (on the plugin thread); `process` only copies and calls the plugin.
pub(crate) struct ClapProcessor {
    /// The plugin's id on the plugin thread, to deactivate it there.
    pub plugin: u64,
    pub audio: Option<PluginAudioProcessor<Host>>,
    /// Per input port, per channel, `max_frames` samples.
    inputs: Vec<Vec<Vec<f32>>>,
    outputs: Vec<Vec<Vec<f32>>>,
    in_ports: AudioPorts,
    out_ports: AudioPorts,
    plays: Plays,
    /// An instrument lets through what comes in.
    through: Through,
    events_in: EventBuffer,
    events_out: EventBuffer,
    params: Receiver<(u32, f64)>,
    reported: Sender<(u32, f64)>,
    max_frames: usize,
    steady: u64,
    /// Its editor is open: the user may do anything there at any time.
    editor_open: Arc<AtomicBool>,
}

impl ClapProcessor {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        plugin: u64,
        audio: PluginAudioProcessor<Host>,
        in_channels: &[u32],
        out_channels: &[u32],
        plays: Plays,
        through: Through,
        max_frames: usize,
        params: Receiver<(u32, f64)>,
        reported: Sender<(u32, f64)>,
        editor_open: Arc<AtomicBool>,
    ) -> Self {
        let bufs = |counts: &[u32]| -> Vec<Vec<Vec<f32>>> {
            counts.iter().map(|&n| (0..n).map(|_| vec![0.0; max_frames]).collect()).collect()
        };
        let total = |counts: &[u32]| counts.iter().map(|&n| n as usize).sum::<usize>();
        ClapProcessor {
            plugin,
            audio: Some(audio),
            inputs: bufs(in_channels),
            outputs: bufs(out_channels),
            in_ports: AudioPorts::with_capacity(total(in_channels), in_channels.len()),
            out_ports: AudioPorts::with_capacity(total(out_channels), out_channels.len()),
            plays,
            through,
            events_in: EventBuffer::with_capacity(EVENTS_PER_BLOCK),
            events_out: EventBuffer::with_capacity(EVENTS_PER_BLOCK),
            params,
            reported,
            max_frames,
            steady: 0,
            editor_open,
        }
    }
}

impl Processor for ClapProcessor {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.max_frames);
        let Self {
            audio,
            inputs,
            outputs,
            in_ports,
            out_ports,
            plays,
            through,
            events_in,
            events_out,
            params,
            reported,
            ..
        } = self;
        let Some(audio) = audio.as_mut() else { return Err(ProcessError) };

        // Bus sends → the plugin's first input port; anything else is silent,
        // and so is a side input of an instrument.
        for (p, port) in inputs.iter_mut().enumerate() {
            for (c, ch) in port.iter_mut().enumerate() {
                let dst = &mut ch[..frames];
                if p == 0 && c < io.channels() && *plays == Plays::Effect {
                    dst.copy_from_slice(&io.send(c)[..frames]);
                } else {
                    dst.fill(0.0);
                }
            }
        }

        // The buffer starts empty: block events were cleared at the end of the
        // last block, and only queued MIDI (below the parameter changes) is
        // in it.
        let room = EVENTS_PER_BLOCK.saturating_sub(events_in.len() as usize);
        for _ in 0..room {
            let Some((id, value)) = params.try_recv() else { break };
            events_in.push(&ParamValueEvent::new(0, ClapId::new(id), Pckn::match_all(), value));
        }
        events_out.clear();

        let started = audio.ensure_processing_started().map_err(|_| ProcessError)?;
        let ins = in_ports.with_input_buffers(inputs.iter_mut().map(|port| AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_input_only(
                port.iter_mut().map(|ch| InputChannel::variable(&mut ch[..frames])),
            ),
        }));
        let mut outs = out_ports.with_output_buffers(outputs.iter_mut().map(|port| AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only(port.iter_mut().map(|ch| &mut ch[..frames])),
        }));
        let result = started.process(
            &ins,
            &mut outs,
            &InputEvents::from_buffer(events_in),
            &mut OutputEvents::from_buffer(events_out),
            Some(self.steady),
            None,
        );
        self.steady += frames as u64;
        // Cleared after the plugin has seen them, so MIDI queued between
        // blocks survives to the next one.
        events_in.clear();
        result.map_err(|_| ProcessError)?;

        // The plugin's first output port → the bus returns; returns past it are silent.
        let first = outputs.first();
        if *plays == Plays::Effect {
            for c in 0..io.channels() {
                let ret = io.ret(c);
                match first.and_then(|port| port.get(c)) {
                    Some(ch) => ret[..frames].copy_from_slice(&ch[..frames]),
                    None => ret.fill(0.0),
                }
            }
        } else {
            through.mix(&mut io, first, frames);
        }

        for e in events_out.iter() {
            if let Some(CoreEventSpace::ParamValue(v)) = e.as_core_event() {
                if let Some(id) = v.param_id() {
                    // A full ring drops the report; the next one carries the newer value.
                    let _ = reported.try_send((id.get(), v.value()));
                }
            }
        }
        Ok(())
    }

    fn midi(&mut self, msg: &[u8]) {
        // Queued into this block's input events; the buffer is cleared after
        // each block, and `push` is inside its preallocated capacity.
        let Some(&status) = msg.first() else { return };
        let Some(&key) = msg.get(1) else { return };
        let third = msg.get(2).copied().unwrap_or(0);
        let velocity = f64::from(third) / 127.0;
        let on = status & 0xF0 == 0x90 && third > 0;
        let off = matches!(status & 0xF0, 0x80 | 0x90) && !on;
        // Sound off and notes off are the way out of a stuck note.
        let stop = status & 0xF0 == 0xB0 && matches!(key, 64 | 120 | 123);
        let room = match () {
            _ if off || stop => EVENTS_PER_BLOCK as u32,
            _ if on => EVENTS_FOR_NOTES,
            _ => EVENTS_FOR_CONTROLS,
        };
        if self.events_in.len() >= room {
            return;
        }
        let (notes, midi) = match self.plays {
            Plays::Effect => (true, false),
            Plays::Instrument { notes, midi } => (notes, midi),
        };
        // The key stands in for the note id: its on and off carry the same one.
        let pckn = Pckn::new(0u16, u16::from(status & 0x0F), u16::from(key), u32::from(key));
        if on && notes {
            self.events_in.push(&NoteOnEvent::new(0, pckn, velocity));
        } else if off && notes {
            self.events_in.push(&NoteOffEvent::new(0, pckn, velocity));
        } else if midi {
            self.events_in.push(&MidiEvent::new(0, 0, [status, key, third]));
        } else if self.plays != Plays::Effect && status & 0xF0 == 0xB0 {
            // It only knows notes: say it in those.
            let all = Pckn::new(0u16, u16::from(status & 0x0F), Match::All, Match::All);
            match key {
                120 => self.events_in.push(&NoteChokeEvent::new(0, all)),
                123 => self.events_in.push(&NoteOffEvent::new(0, all, 0.0)),
                _ => {}
            }
        }
    }

    fn may_rest(&self) -> bool {
        // An instrument may play by itself: it has a sequencer.
        matches!(self.plays, Plays::Effect)
            && !self.inputs.is_empty()
            && self.params.is_empty()
            && self.events_in.is_empty()
            && !self.editor_open.load(Ordering::Relaxed)
    }

    fn stop(&mut self) {
        if let Some(audio) = self.audio.as_mut() {
            audio.ensure_processing_stopped();
        }
    }
}
