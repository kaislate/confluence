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

use super::host::{EditSlots, EventList, ParameterChanges};

/// Parameter points one block can carry, per direction.
const PARAM_POINTS: usize = 8;
/// Parameters one block can carry, per direction.
const PARAM_QUEUES: usize = 64;
/// Events one block can carry, per direction.
const EVENTS: usize = 32;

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
    main_in: usize,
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
        main_in: usize,
        main_out: usize,
        rate: f64,
        max_frames: usize,
        params: Receiver<(u32, f64)>,
        reported: Sender<(u32, f64)>,
        edits: Arc<EditSlots>,
        editor_open: Arc<AtomicBool>,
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
                if bus == *main_in && channel < io.channels() {
                    dst.copy_from_slice(&io.send(channel)[..frames]);
                } else {
                    dst.fill(0.0);
                }
            }
        }

        // Host parameter changes, then edits made in the plugin's own editor.
        input_changes.clear();
        while let Some((id, value)) = params.try_recv() {
            if !input_changes.push(id, 0, value) {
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
            inputs: input_buses.as_mut_ptr(),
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
        for channel in 0..io.channels() {
            let ret = io.ret(channel);
            match outputs.get(*main_out).and_then(|bus| bus.get(channel)) {
                Some(samples) => ret[..frames].copy_from_slice(&samples[..frames]),
                None => ret[..frames].fill(0.0),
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
        // cleared after each block so they survive to the next one. VST3 has
        // note events only, so other MIDI messages are dropped.
        let Some(&status) = msg.first() else { return };
        let Some(&key) = msg.get(1) else { return };
        let velocity = msg.get(2).copied().unwrap_or(0);
        let channel = status & 0x0F; // VST3 channels are 0-based
        match status & 0xF0 {
            0x90 if velocity > 0 => self.input_events.push_note(true, channel, key, velocity),
            0x80 | 0x90 => self.input_events.push_note(false, channel, key, velocity),
            _ => {}
        }
    }

    fn may_rest(&self) -> bool {
        !self.inputs.is_empty()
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
