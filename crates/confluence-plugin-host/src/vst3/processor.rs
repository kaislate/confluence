//! The audio-thread half of a hosted VST3 plugin.
//!
//! Everything a block touches is allocated when the processor is made on the
//! plugin thread: the bus buffers, the channel pointer arrays, the parameter
//! queues and the event lists. `process` only copies samples, drains
//! preallocated queues and calls the plugin.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use confluence_core::mailbox::{Receiver, Sender};
use confluence_core::processor::{BusIo, ProcessError, Processor as BusProcessor};
use vst3::Steinberg::kResultOk;
use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0, IAudioProcessor, IAudioProcessorTrait, ProcessContext,
    ProcessContext_::StatesAndFlags_, ProcessData, ProcessModes_, SymbolicSampleSizes_,
};

use super::host::{ControllerMap, EditSlots, EventList, ParameterChanges};
use crate::through::Through;

/// Parameter points one block can carry, per direction.
const PARAM_POINTS: usize = 8;
/// Parameters one block can carry, per direction.
const PARAM_QUEUES: usize = 64;
/// Events one block can carry, per direction.
const EVENTS: usize = 128;
/// Of those, how many pressures may take, and note-ons with them: a flood
/// never leaves a note-off without a place.
const EVENTS_FOR_PRESSURE: usize = EVENTS / 2;
const EVENTS_FOR_NOTES: usize = EVENTS / 4 * 3;
/// Controller moves waiting for the next block.
pub(crate) const PENDING: usize = 256;

/// What an instrument has over an effect.
pub(crate) struct Instrument {
    pub controllers: Arc<ControllerMap>,
    /// It lets through what comes in.
    pub through: Through,
    /// Parameters its controllers moved since the last block, [`PENDING`] at most.
    pub pending: Vec<(u32, f64)>,
}

/// A VST3 plugin running on an insert bus.
pub(crate) struct Processor {
    plugin: u64,
    processor: vst3::ComPtr<IAudioProcessor>,
    /// Per bus, per channel, `max_frames` samples.
    inputs: Vec<Vec<Vec<f32>>>,
    outputs: Vec<Vec<Vec<f32>>>,
    /// The channel pointer arrays the bus structs point at (stable after new).
    _input_ptrs: Vec<Vec<*mut f32>>,
    _output_ptrs: Vec<Vec<*mut f32>>,
    input_buses: Vec<AudioBusBuffers>,
    output_buses: Vec<AudioBusBuffers>,
    main_in: Option<usize>,
    main_out: usize,
    active_in: Vec<bool>,
    input_changes: vst3::ComWrapper<ParameterChanges>,
    output_changes: vst3::ComWrapper<ParameterChanges>,
    input_events: vst3::ComWrapper<EventList>,
    output_events: vst3::ComWrapper<EventList>,
    /// Boxed so its address does not change when the processor moves to the
    /// audio thread.
    context: Box<ProcessContext>,
    params: Receiver<(u32, f64)>,
    reported: Sender<(u32, f64)>,
    edits: Arc<EditSlots>,
    /// Its editor is open: the user may do anything there at any time.
    editor_open: Arc<AtomicBool>,
    instrument: Option<Instrument>,
    /// A change that found no room in its block, for the next one.
    waiting: Option<(u32, f64)>,
    /// Reused by every block: no allocation on the audio thread.
    taken: Vec<(u32, f64)>,
    drained: Vec<(u32, i32, f64)>,
    max_frames: usize,
    steady: i64,
}

impl Processor {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        processor: vst3::ComPtr<IAudioProcessor>,
        input_channels: Vec<usize>,
        output_channels: Vec<usize>,
        active_in: Vec<bool>,
        active_out: Vec<bool>,
        main_in: Option<usize>,
        main_out: usize,
        rate: f64,
        max_frames: usize,
        params: Receiver<(u32, f64)>,
        reported: Sender<(u32, f64)>,
        edits: Arc<EditSlots>,
        editor_open: Arc<AtomicBool>,
        instrument: Option<Instrument>,
    ) -> Processor {
        let buffers = |channels: &[usize], active: &[bool]| -> Vec<Vec<Vec<f32>>> {
            channels
                .iter()
                .zip(active)
                .map(|(&n, &on)| (0..if on { n } else { 0 }).map(|_| vec![0.0; max_frames]).collect())
                .collect()
        };
        let mut inputs = buffers(&input_channels, &active_in);
        let mut outputs = buffers(&output_channels, &active_out);
        let ptrs = |buffers: &mut [Vec<Vec<f32>>]| -> Vec<Vec<*mut f32>> {
            buffers.iter_mut().map(|bus| bus.iter_mut().map(|ch| ch.as_mut_ptr()).collect()).collect()
        };
        let mut input_ptrs = ptrs(&mut inputs);
        let mut output_ptrs = ptrs(&mut outputs);
        let buses = |ptrs: &mut [Vec<*mut f32>]| -> Vec<AudioBusBuffers> {
            ptrs.iter_mut()
                .map(|bus| AudioBusBuffers {
                    numChannels: bus.len() as i32,
                    silenceFlags: 0,
                    __field0: AudioBusBuffers__type0 {
                        channelBuffers32: if bus.is_empty() { std::ptr::null_mut() } else { bus.as_mut_ptr() },
                    },
                })
                .collect()
        };
        let input_buses = buses(&mut input_ptrs);
        let output_buses = buses(&mut output_ptrs);
        let mut context: Box<ProcessContext> = Box::new(unsafe { std::mem::zeroed() });
        context.sampleRate = rate;
        context.state = StatesAndFlags_::kPlaying as u32;
        Processor {
            plugin: 0,
            processor,
            inputs,
            outputs,
            _input_ptrs: input_ptrs,
            _output_ptrs: output_ptrs,
            input_buses,
            output_buses,
            main_in,
            main_out,
            active_in,
            input_changes: ParameterChanges::new(PARAM_QUEUES, PARAM_POINTS),
            output_changes: ParameterChanges::new(PARAM_QUEUES, PARAM_POINTS),
            input_events: EventList::new(EVENTS),
            output_events: EventList::new(EVENTS),
            context,
            params,
            reported,
            taken: Vec::with_capacity(edits.len()),
            edits,
            editor_open,
            instrument,
            waiting: None,
            drained: Vec::with_capacity(PARAM_QUEUES * PARAM_POINTS),
            max_frames,
            steady: 0,
        }
    }

    pub(crate) fn set_plugin(&mut self, plugin: u64) {
        self.plugin = plugin;
    }

    pub(crate) fn plugin(&self) -> u64 {
        self.plugin
    }
}

// SAFETY: every raw channel pointer refers to a buffer owned by this same
// struct, so moving it to the audio thread moves the buffers with it; nothing
// else aliases them. The COM pointers are reference-counted atomically, and
// the mailbox ends are single-threaded.
unsafe impl Send for Processor {}

impl BusProcessor for Processor {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let Self {
            processor,
            inputs,
            outputs,
            input_buses,
            output_buses,
            main_in,
            main_out,
            active_in,
            input_changes,
            output_changes,
            input_events,
            output_events,
            context,
            params,
            reported,
            edits,
            instrument,
            waiting,
            taken,
            drained,
            max_frames,
            steady,
            ..
        } = self;
        let frames = io.frames().min(*max_frames).min(i32::MAX as usize);
        if frames == 0 {
            return Ok(());
        }

        // Bus sends -> the first main input bus; every other input is silent.
        for (bus, channels) in inputs.iter_mut().enumerate() {
            if !active_in[bus] {
                continue;
            }
            for (channel, samples) in channels.iter_mut().enumerate() {
                let dst = &mut samples[..frames];
                if Some(bus) == *main_in && channel < io.channels() {
                    dst.copy_from_slice(&io.send(channel)[..frames]);
                } else {
                    dst.fill(0.0);
                }
            }
        }

        // What was played, host parameter changes, then edits made in the
        // plugin's own editor.
        input_changes.clear();
        for (id, value) in instrument.iter_mut().flat_map(|i| i.pending.drain(..)) {
            input_changes.push_next(id, value, frames);
        }
        while let Some((id, value)) = waiting.take().or_else(|| params.try_recv()) {
            if !input_changes.push(id, 0, value) {
                *waiting = Some((id, value));
                break;
            }
        }
        edits.take(taken);
        for &(id, value) in taken.iter() {
            input_changes.push(id, 0, value);
            let _ = reported.try_send((id, value));
        }
        output_changes.clear();
        output_events.clear();

        context.projectTimeSamples = *steady;
        context.continousTimeSamples = *steady;

        let mut data = ProcessData {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: frames as i32,
            numInputs: input_buses.len() as i32,
            numOutputs: output_buses.len() as i32,
            inputs: if input_buses.is_empty() { std::ptr::null_mut() } else { input_buses.as_mut_ptr() },
            outputs: output_buses.as_mut_ptr(),
            inputParameterChanges: ParameterChanges::as_ptr(input_changes),
            outputParameterChanges: ParameterChanges::as_ptr(output_changes),
            inputEvents: EventList::as_ptr(input_events),
            outputEvents: EventList::as_ptr(output_events),
            processContext: std::ptr::from_mut(context.as_mut()),
        };
        // SAFETY: the processor is active (the slot deactivates it only after
        // this processor is back), and every pointer in `data` refers to
        // storage owned by this struct, sized for `frames`.
        let result = unsafe { processor.process(&mut data) };
        *steady += frames as i64;
        // Cleared after the plugin has seen them, so MIDI queued between
        // blocks survives to the next one.
        input_events.clear();

        // The first main output bus -> the bus returns; returns past it are
        // silent.
        let main = outputs.get(*main_out);
        match instrument {
            Some(i) => i.through.mix(&mut io, main, frames),
            None => {
                for channel in 0..io.channels() {
                    let ret = io.ret(channel);
                    match main.and_then(|bus| bus.get(channel)) {
                        Some(samples) => ret[..frames].copy_from_slice(&samples[..frames]),
                        None => ret[..frames].fill(0.0),
                    }
                }
            }
        }

        // Values the plugin changed itself (meters, internal automation).
        output_changes.drain(drained);
        for &(id, _, value) in drained.iter() {
            let _ = reported.try_send((id, value));
        }
        if result == kResultOk {
            Ok(())
        } else {
            Err(ProcessError)
        }
    }

    fn midi(&mut self, msg: &[u8]) {
        // Queued into this block's input events (fixed storage); the list is
        // cleared after each block so they survive to the next one.
        let Some(&status) = msg.first() else { return };
        let Some(&key) = msg.get(1) else { return };
        let velocity = msg.get(2).copied().unwrap_or(0);
        let channel = status & 0x0F; // VST3 channels are 0-based
        let queued = self.input_events.len();
        match status & 0xF0 {
            0x90 if velocity > 0 && queued >= EVENTS_FOR_NOTES => {}
            0x90 if velocity > 0 => self.input_events.push_note(true, channel, key, velocity),
            0x80 | 0x90 => self.input_events.push_note(false, channel, key, velocity),
            // VST3 has no event for the rest: an instrument says which of its
            // parameters they move. A program change has no way in.
            _ => {
                let Some(i) = &mut self.instrument else { return };
                if status & 0xF0 == 0xA0 {
                    if queued < EVENTS_FOR_PRESSURE {
                        self.input_events.push_pressure(channel, key, velocity);
                    }
                } else if let Some((id, value)) = i.controllers.change(status, key, velocity) {
                    if i.pending.len() < PENDING {
                        i.pending.push((id, value));
                    } else if let Some(p) = i.pending.iter_mut().rev().find(|p| p.0 == id) {
                        p.1 = value;
                    }
                }
            }
        }
    }

    fn may_rest(&self) -> bool {
        // An instrument may play by itself: it has a sequencer.
        self.instrument.is_none()
            && !self.inputs.is_empty()
            && self.params.is_empty()
            && self.edits.is_empty()
            && self.input_events.is_empty()
            && !self.editor_open.load(Ordering::Relaxed)
    }

    fn stop(&mut self) {
        // Deactivation is a plugin-thread call: the slot does it after this
        // processor comes back (see `PluginThread::reclaim`).
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use assert_no_alloc::assert_no_alloc;
    use confluence_core::buffer::PlanarBuffer;
    use confluence_core::mailbox;
    use vst3::Steinberg::Vst::{
        BusDirection, IEventListTrait, IParamValueQueueTrait, IParameterChangesTrait, ProcessSetup, SpeakerArrangement,
    };
    use vst3::Steinberg::{int32, tresult, uint32, TBool};
    use vst3::{Class, ComRef, ComWrapper};

    use super::*;

    /// What a block was called with: input buses, whether they were null,
    /// events, and the last value of each parameter moved.
    #[derive(Default)]
    struct Heard {
        inputs: i32,
        null: bool,
        events: i32,
        moved: Vec<(u32, f64)>,
    }

    /// An instrument with no audio input, which plays 0.25 on its output.
    struct Synth(Arc<Mutex<Heard>>);

    impl Class for Synth {
        type Interfaces = (IAudioProcessor,);
    }

    impl IAudioProcessorTrait for Synth {
        unsafe fn setBusArrangements(
            &self,
            _: *mut SpeakerArrangement,
            _: int32,
            _: *mut SpeakerArrangement,
            _: int32,
        ) -> tresult {
            kResultOk
        }
        unsafe fn getBusArrangement(&self, _: BusDirection, _: int32, _: *mut SpeakerArrangement) -> tresult {
            kResultOk
        }
        unsafe fn canProcessSampleSize(&self, _: int32) -> tresult {
            kResultOk
        }
        unsafe fn getLatencySamples(&self) -> uint32 {
            0
        }
        unsafe fn setupProcessing(&self, _: *mut ProcessSetup) -> tresult {
            kResultOk
        }
        unsafe fn setProcessing(&self, _: TBool) -> tresult {
            kResultOk
        }
        unsafe fn process(&self, data: *mut ProcessData) -> tresult {
            let mut heard = self.0.lock().unwrap();
            // SAFETY: the host's data, valid for the call.
            unsafe {
                let data = &*data;
                (heard.inputs, heard.null) = (data.numInputs, data.inputs.is_null());
                heard.events = ComRef::from_raw(data.inputEvents).unwrap().getEventCount();
                heard.moved.clear();
                let changes = ComRef::from_raw(data.inputParameterChanges).unwrap();
                for i in 0..changes.getParameterCount() {
                    let queue = ComRef::from_raw(changes.getParameterData(i)).unwrap();
                    let (mut at, mut value) = (0, 0.0);
                    queue.getPoint(queue.getPointCount() - 1, &mut at, &mut value);
                    heard.moved.push((queue.getParameterId(), value));
                }
                let bus = &*data.outputs;
                for c in 0..bus.numChannels as usize {
                    let ch = *bus.__field0.channelBuffers32.add(c);
                    std::slice::from_raw_parts_mut(ch, data.numSamples as usize).fill(0.25);
                }
            }
            kResultOk
        }
        unsafe fn getTailSamples(&self) -> uint32 {
            0
        }
    }

    fn synth() -> (Processor, Arc<Mutex<Heard>>, Sender<(u32, f64)>) {
        let heard = Arc::new(Mutex::new(Heard { moved: Vec::with_capacity(PARAM_QUEUES), ..Heard::default() }));
        let plugin = ComWrapper::new(Synth(heard.clone())).to_com_ptr::<IAudioProcessor>().unwrap();
        let controllers = Arc::new(ControllerMap::new());
        controllers.fill(|_, controller| Some(1_000 + controller as u32));
        let instrument = Instrument { controllers, through: Through::new(2, 0), pending: Vec::with_capacity(PENDING) };
        let (params_tx, params_rx) = mailbox::channel(1024);
        let (reported_tx, _) = mailbox::channel(16);
        let edits = Arc::new(EditSlots::new(&[]));
        let processor = Processor::new(
            plugin,
            vec![],
            vec![2],
            vec![],
            vec![true],
            None,
            0,
            48_000.0,
            64,
            params_rx,
            reported_tx,
            edits,
            Arc::default(),
            Some(instrument),
        );
        (processor, heard, params_tx)
    }

    fn block(p: &mut Processor, x: f32) -> f32 {
        let mut sends = PlanarBuffer::new(2, 64);
        let mut returns = PlanarBuffer::new(2, 64);
        sends.channel_mut(0).fill(x);
        assert_no_alloc(|| p.process(BusIo::new(&sends, 0, &mut returns, 0, 2)).unwrap());
        returns.channel(0)[63]
    }

    #[test]
    fn a_plugin_without_inputs_is_given_none_and_plays_on_top() {
        let (mut p, heard, _params) = synth();
        assert_eq!(block(&mut p, 0.5), 0.75);
        let heard = heard.lock().unwrap();
        assert_eq!((heard.inputs, heard.null), (0, true));
    }

    #[test]
    fn the_pedal_the_wheels_and_the_pressure_move_the_parameters_the_plugin_names() {
        let (mut p, heard, _params) = synth();
        assert_no_alloc(|| {
            p.midi(&[0x90, 60, 100]);
            p.midi(&[0xA0, 60, 100]);
            p.midi(&[0xB0, 64, 127]);
            p.midi(&[0xE0, 0, 64]);
            p.midi(&[0xD0, 127]);
            p.midi(&[0xC0, 5]);
        });
        block(&mut p, 0.0);
        assert_eq!(heard.lock().unwrap().events, 2, "the note and the pressure on it");
        assert_eq!(heard.lock().unwrap().moved, [(1064, 1.0), (1129, 0.5), (1128, 1.0)]);
        block(&mut p, 0.0);
        assert!(heard.lock().unwrap().moved.is_empty(), "each once");
    }

    #[test]
    fn a_change_that_finds_no_room_waits_for_the_next_block() {
        let (mut p, heard, mut params) = synth();
        for id in 0..PARAM_QUEUES as u32 + 3 {
            params.try_send((id, 0.5)).unwrap();
        }
        block(&mut p, 0.0);
        assert_eq!(heard.lock().unwrap().moved.len(), PARAM_QUEUES);
        block(&mut p, 0.0);
        let late: Vec<u32> = heard.lock().unwrap().moved.iter().map(|m| m.0).collect();
        assert_eq!(late, [64, 65, 66]);
    }

    #[test]
    fn a_flood_never_leaves_a_note_off_without_a_place() {
        let (mut p, heard, _params) = synth();
        for _ in 0..EVENTS {
            p.midi(&[0xA0, 60, 100]);
            p.midi(&[0x90, 60, 100]);
        }
        let before = p.input_events.len();
        p.midi(&[0x80, 60, 0]);
        assert_eq!(p.input_events.len(), before + 1);
        block(&mut p, 0.0);
        assert!((heard.lock().unwrap().events as usize) < EVENTS);
    }
}
