//! The real-time half of the engine: one call per master block, either
//! [`AudioEngine::process_block`] (internal clock) or
//! [`AudioEngine::process_master_block`] (hardware master). Slots are added and
//! removed through a mailbox; removed slot state goes back to the control side
//! to be dropped there.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use confluence_core::meter::MeterBank;

use crate::chain::{Chain, ChainOp, Effect, Io};
use crate::engine::macros::SendLevel;
use crate::soundboard::{DuckAudio, SoundClipEntry, SoundboardAudio};
use crate::tap::TapSide;
use confluence_core::bridge::{InputEngineSide, OutputEngineSide};
use confluence_core::buffer::PlanarBuffer;
use confluence_core::clock::{RateEstimator, DEFAULT_RATE_BANDWIDTH_HZ};
use confluence_core::mailbox::{Receiver, Sender};
use confluence_core::matrix::MatrixRouter;
use confluence_core::plan::{PlanRunner, Step};

/// Maximum soft input plus soft output slots the audio side can hold.
pub const MAX_SLOTS: usize = 64;

/// Maximum insert buses the audio side can hold.
pub const MAX_BUSES: usize = 64;

/// Most effects on their way from one bus to another at once: every change a
/// bus can have waiting (see [`crate::chain`]) fits.
pub(crate) const MAX_MOVING: usize = 64;

pub(crate) struct InputEntry {
    pub id: u32,
    pub first_channel: usize,
    pub channels: usize,
    pub side: InputEngineSide,
}

pub(crate) struct OutputEntry {
    pub id: u32,
    pub first_channel: usize,
    pub side: OutputEngineSide,
}

/// The audio-thread end of a *strict* slot: a device on the engine's own
/// clock (no resampling), such as a VASIO driver, exchanging exactly one
/// block each way per master block. Both calls must be real-time safe.
pub trait StrictSide: Send {
    /// Before routing: writes the slot's input channels of `inputs`.
    fn receive(&mut self, inputs: &mut PlanarBuffer);
    /// After routing: takes the slot's output channels of `outputs`.
    fn send(&mut self, outputs: &PlanarBuffer);
}

pub(crate) struct StrictEntry {
    pub id: u32,
    pub first_input: usize,
    pub inputs: usize,
    pub side: Box<dyn StrictSide>,
}

/// The level a tail must stay under to count as silent, in dBFS.
pub(crate) const TAIL_SILENCE_DB: f32 = -90.0;
/// How long a tail must stay under it before its path is suspended.
pub(crate) const TAIL_SILENCE_S: f64 = 0.25;

/// The audio-thread end of an insert bus: its channels and what it runs.
pub(crate) struct BusEntry {
    pub id: u32,
    pub first_send: usize,
    pub first_return: usize,
    pub channels: usize,
    /// Its effects; without any it is a summing bus (returns = sends).
    pub chain: Chain,
    /// Faults of all its effects, ever.
    pub faults: Arc<AtomicU64>,
    /// What it receives, for envelope followers.
    pub level: Arc<SendLevel>,
    /// A rack that moved out of a scene: its inputs are muted and it keeps
    /// running until its output is silent (or its timeout cuts it).
    pub draining: bool,
    /// A drained rack: instantiated but not processing until a scene needs it.
    pub suspended: bool,
    /// Frames since the drain began.
    pub drain_frames: u64,
    /// Frames the output has been under the silence level.
    pub silent_frames: u64,
    /// Which drain this is: a `RackDrained` carries it so a stale one (the
    /// rack was activated and drained again since) is ignored.
    pub drain_generation: u64,
}

impl BusEntry {
    fn run(&mut self, sends: &PlanarBuffer, returns: &mut PlanarBuffer, give_back: &mut impl FnMut(Box<Effect>)) {
        let (first_send, first_return, channels) = (self.first_send, self.first_return, self.channels);
        self.level.measure(sends, first_send, channels);
        let mut io = Io { sends, first_send, returns, first_return, channels };
        if self.suspended {
            io.bus().silence();
            self.chain.idle(give_back);
        } else {
            self.chain.run(io, &self.faults, give_back);
        }
    }

    /// Measures a draining block's output; `Some(())` when the drain ends
    /// (silent long enough, or past its timeout) and the rack is suspended.
    /// No allocation, locking or freeing.
    fn drain_block(
        &mut self,
        returns: &mut PlanarBuffer,
        frames: usize,
        enabled: bool,
        timeout_frames: u64,
        silence_frames: u64,
        silence_level: f32,
    ) -> Option<()> {
        if enabled {
            let mut peak = 0.0f32;
            for ch in self.first_return..self.first_return + self.channels {
                for &s in returns.channel(ch) {
                    let a = s.abs();
                    // A NaN is not silence.
                    let a = if a.is_nan() { f32::INFINITY } else { a };
                    if a > peak {
                        peak = a;
                    }
                }
            }
            if peak.is_finite() && peak <= silence_level {
                self.silent_frames += frames as u64;
            } else {
                self.silent_frames = 0;
            }
            self.drain_frames += frames as u64;
            let silent = self.silent_frames >= silence_frames;
            if !silent && self.drain_frames < timeout_frames {
                return None;
            }
        }
        // Done: stop calling it and give back silence, not the last tail block.
        // The processor is not stopped here: `stop` may not be real-time safe
        // (a CLAP host has to stop processing), and deactivation already
        // happens on the plugin thread when the processor is replaced or
        // removed. A suspended processor simply stays activated and idle.
        self.draining = false;
        self.suspended = true;
        for ch in self.first_return..self.first_return + self.channels {
            returns.channel_mut(ch).fill(0.0);
        }
        Some(())
    }
}

pub(crate) enum AudioMsg {
    AddInput(Box<InputEntry>),
    AddOutput(Box<OutputEntry>),
    AddStrict(Box<StrictEntry>),
    AddBus(Box<BusEntry>),
    /// Change a bus's chain; an effect that leaves it is stopped and returned.
    /// `at_once`: no fade when the bus has no other effect.
    Chain {
        bus: u32,
        op: ChainOp,
        at_once: bool,
    },
    Remove(u32),
    /// The channels to meter from now on; the previous ranges are returned.
    SetMeterRanges(Box<MeterRanges>),
    /// A new tap to feed from now on.
    AddTap(Box<dyn TapSide>),
    /// Stop and return the tap with this id.
    RemoveTap(u32),
    /// Replace the delay compensation; the old one is returned.
    SetDelays(Box<DelayBank>),
    /// A short MIDI message for a bus's effects (held notes, patch persist).
    Midi {
        bus: u32,
        bytes: [u8; 3],
    },
    /// The rack on this bus left the scene: mute its inputs and let it drain.
    DrainBus(u32),
    /// The rack on this bus is needed again: stop draining and process.
    ActivateBus(u32),
    /// How tails are handled from now on.
    SetTail {
        enabled: bool,
        timeout_frames: u64,
    },
    /// A soundboard clip was loaded or replaced; the old one is returned.
    SetSoundClip(Box<SoundClipEntry>),
    /// A loaded clip's settings changed (its PCM stays).
    UpdateSoundClip(Box<SoundClipEntry>),
    RemoveSoundClip(u32),
    /// Start pad `id`; `gen` labels the request so its notices can be told
    /// from an older voice's.
    PlaySoundClip {
        id: u32,
        gen: u64,
    },
    StopSoundClip(u32),
    StopAllSounds,
    /// New ducking settings.
    SetDucking(DuckAudio),
}

/// Slot state handed back to the control side (never dropped on the audio thread).
pub(crate) enum Returned {
    Input(Box<InputEntry>),
    Output(Box<OutputEntry>),
    Strict(Box<StrictEntry>),
    Bus(Box<BusEntry>),
    Effect(Box<Effect>),
    MeterRanges(Box<MeterRanges>),
    Tap(Box<dyn TapSide>),
    Delays(Box<DelayBank>),
    /// A draining rack ended: its tail ran out or its timeout cut it. `drain`
    /// is which drain (a stale one is ignored by the control side).
    RackDrained {
        bus: u32,
        drain: u64,
    },
    /// A removed or replaced soundboard clip, to be dropped on the control side.
    SoundClip(Box<SoundClipEntry>),
    /// A clip voice started: the pad shows as playing only from here.
    SoundStarted {
        pad: u32,
        gen: u64,
    },
    /// A clip request ended (one-shot, queue, a stop's fade, or a restart that
    /// could not start); `remaining` is how many voices of that pad still
    /// play, and `gen` which request it was.
    SoundFinished {
        pad: u32,
        gen: u64,
        remaining: u16,
    },
}

/// The slot channels the audio thread meters, as (first, count) ranges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MeterRanges {
    pub inputs: Vec<(usize, usize)>,
    pub outputs: Vec<(usize, usize)>,
}

/// Level meters of the engine's channels, measured on the audio thread.
pub(crate) struct Metering {
    pub inputs: Arc<MeterBank>,
    pub outputs: Arc<MeterBank>,
    /// Running mean squares per channel (allocated once).
    pub ms_in: Box<[f32]>,
    pub ms_out: Box<[f32]>,
    pub coeff: f32,
    pub ranges: Option<Box<MeterRanges>>,
}

impl Metering {
    fn measure(&mut self, inputs: &PlanarBuffer, outputs: &PlanarBuffer) {
        let Some(r) = self.ranges.as_deref() else { return };
        for &(first, n) in &r.inputs {
            for c in first..(first + n).min(inputs.channels()).min(self.ms_in.len()) {
                self.inputs.measure(c, inputs.channel(c), &mut self.ms_in[c], self.coeff);
            }
        }
        for &(first, n) in &r.outputs {
            for c in first..(first + n).min(outputs.channels()).min(self.ms_out.len()) {
                self.outputs.measure(c, outputs.channel(c), &mut self.ms_out[c], self.coeff);
            }
        }
    }
}

pub struct AudioEngine {
    pub(crate) router: MatrixRouter,
    pub(crate) inputs: PlanarBuffer,
    pub(crate) outputs: PlanarBuffer,
    // Entries stay boxed: they arrive in a Box, and unboxing them would free
    // that allocation here on the audio thread.
    #[allow(clippy::vec_box)]
    pub(crate) soft_inputs: Vec<Box<InputEntry>>,
    #[allow(clippy::vec_box)]
    pub(crate) soft_outputs: Vec<Box<OutputEntry>>,
    #[allow(clippy::vec_box)]
    pub(crate) strict: Vec<Box<StrictEntry>>,
    #[allow(clippy::vec_box)]
    pub(crate) buses: Vec<Box<BusEntry>>,
    /// Effects between two buses: they left one, and reach the other at the
    /// next block.
    #[allow(clippy::vec_box)]
    pub(crate) moving: Vec<Box<Effect>>,
    /// Read-only streams to other programs (see [`crate::tap`]).
    pub(crate) taps: Vec<Box<dyn TapSide>>,
    /// Clips mixed into the soundboard's input channels (see [`crate::soundboard`]).
    pub(crate) soundboard: SoundboardAudio,
    /// Plugin delay compensation for the input channels (see [`DelayBank`]).
    /// Boxed so replacing it hands the old one back without allocating here.
    pub(crate) delays: Box<DelayBank>,
    /// The order of matrix mixing and bus processing.
    pub(crate) plan: PlanRunner,
    pub(crate) inbox: Receiver<AudioMsg>,
    pub(crate) returns: Sender<Returned>,
    pub(crate) blocks: Arc<AtomicU64>,
    pub(crate) sample_rate: f64,
    /// Drift of a hardware master against the engine time base; `None` on the internal clock.
    pub(crate) master_est: Option<RateEstimator>,
    pub(crate) master_ppm: Arc<AtomicU64>,
    pub(crate) load: LoadMeter,
    pub(crate) meters: Metering,
    /// Keep the outgoing path of a scene change running until silent.
    pub(crate) tail_enabled: bool,
    /// Longest a tail may run, in frames.
    pub(crate) tail_timeout_frames: u64,
    /// How long a tail must stay silent before it ends, in frames.
    pub(crate) tail_silence_frames: u64,
    /// The linear level under which a tail counts as silent.
    pub(crate) tail_silence_level: f32,
}

/// Smoothing time constant of the DSP load, in seconds.
const LOAD_TIME_CONSTANT_S: f64 = 1.0;

/// Smoothed fraction of the block period the audio thread spends processing.
/// Written on the audio thread (atomics only), read by the control side.
pub(crate) struct LoadMeter {
    smoothed: f64,
    shared: Arc<AtomicU32>,
}

impl LoadMeter {
    pub(crate) fn new(shared: Arc<AtomicU32>) -> Self {
        LoadMeter { smoothed: 0.0, shared }
    }

    pub(crate) fn record(&mut self, busy_s: f64, period_s: f64) {
        if period_s <= 0.0 {
            return;
        }
        let x = (busy_s / period_s).clamp(0.0, 1.0);
        let alpha = (period_s / LOAD_TIME_CONSTANT_S).min(1.0);
        self.smoothed += alpha * (x - self.smoothed);
        self.shared.store((self.smoothed as f32).to_bits(), Ordering::Relaxed);
    }
}

impl AudioEngine {
    /// Runs one master block. `now` is the block time in seconds on the clock
    /// shared with device timestamps. Never allocates, locks or frees.
    pub fn process_block(&mut self, now: f64) {
        self.run(now, 0.0);
    }

    /// Runs one block clocked by a hardware master whose callback delivered
    /// `frames` frames since its previous callback, ending at `now` (engine time
    /// base). The master's own drift is measured here and passed to every soft
    /// slot's resampler. The caller copies the master's inputs into
    /// [`inputs_mut`](Self::inputs_mut) before, and its outputs out of
    /// [`outputs`](Self::outputs) after, this call.
    pub fn process_master_block(&mut self, now: f64, frames: u32) {
        let rate = self.sample_rate;
        let est = self.master_est.get_or_insert_with(|| RateEstimator::new(rate, DEFAULT_RATE_BANDWIDTH_HZ));
        est.update(frames, now);
        let ppm = if est.updates() > 1 { est.ppm() } else { 0.0 };
        self.master_ppm.store(ppm.to_bits(), Ordering::Relaxed);
        self.run(now, ppm);
    }

    /// The engine's input channel space, for a master device to write into.
    pub fn inputs_mut(&mut self) -> &mut PlanarBuffer {
        &mut self.inputs
    }

    /// The engine's output channel space, for a master device to read from.
    pub fn outputs(&self) -> &PlanarBuffer {
        &self.outputs
    }

    fn run(&mut self, now: f64, master_ppm: f64) {
        let start = std::time::Instant::now();
        self.apply_messages();
        for e in self.strict.iter_mut() {
            e.side.receive(&mut self.inputs);
        }
        for e in self.soft_inputs.iter_mut() {
            e.side.read(&mut self.inputs, e.first_channel, now, master_ppm);
        }
        // The soundboard is a source like a device: its clips are mixed into
        // its own input rows first, then routed with everything else.
        self.soundboard.process(&mut self.inputs, &mut self.returns);
        self.router.begin_block();
        self.plan.begin_block();
        let (tail_enabled, tail_timeout, tail_silence_frames, tail_silence_level) =
            (self.tail_enabled, self.tail_timeout_frames, self.tail_silence_frames, self.tail_silence_level);
        {
            let Self { router, plan, buses, inputs, outputs, delays, returns, moving, .. } = self;
            let steps = plan.steps();
            // The plan mixes every bus send and runs every bus before the dry
            // mix, so PDC goes in at that boundary: sends are tapped undelayed
            // and the dry paths (device inputs and bus returns) wait for the
            // longest chain before they meet it.
            let after_buses = steps.iter().rposition(|s| matches!(s, Step::Bus(_))).map_or(0, |i| i + 1);
            for (i, step) in steps.iter().enumerate() {
                if i == after_buses {
                    delays.apply(inputs);
                }
                match step {
                    Step::Mix(cols) => router.mix(inputs, outputs, cols.start as usize..cols.end as usize),
                    Step::Bus(id) => {
                        // A bus not (or no longer) here is skipped: its returns stay silent.
                        if let Some(b) = buses.iter_mut().find(|b| b.id == *id) {
                            if b.draining {
                                // The outgoing rack's inputs are muted; its
                                // processor still runs on what is inside it.
                                for ch in b.first_send..b.first_send + b.channels {
                                    outputs.channel_mut(ch).fill(0.0);
                                }
                            }
                            b.run(outputs, inputs, &mut |e| let_go(moving, returns, e));
                            if b.draining {
                                let frames = outputs.frames();
                                if b.drain_block(
                                    inputs,
                                    frames,
                                    tail_enabled,
                                    tail_timeout,
                                    tail_silence_frames,
                                    tail_silence_level,
                                )
                                .is_some()
                                {
                                    let _ = returns
                                        .try_send(Returned::RackDrained { bus: b.id, drain: b.drain_generation });
                                }
                            }
                        }
                    }
                }
            }
            if after_buses == steps.len() {
                delays.apply(inputs);
            }
        }
        for e in self.soft_outputs.iter_mut() {
            e.side.write(&self.outputs, e.first_channel, now, master_ppm);
        }
        for e in self.strict.iter_mut() {
            e.side.send(&self.outputs);
        }
        self.meters.measure(&self.inputs, &self.outputs);
        // Last: the devices already have the block, and a tap is a plain copy
        // into its ring (dropped, never waited on, if its client is behind).
        for t in self.taps.iter_mut() {
            t.write(&self.inputs, &self.outputs);
        }
        self.blocks.fetch_add(1, Ordering::Relaxed);
        let period = self.outputs.frames() as f64 / self.sample_rate;
        self.load.record(start.elapsed().as_secs_f64(), period);
    }

    /// Master block size in frames.
    pub fn block(&self) -> usize {
        self.outputs.frames()
    }

    /// Applies the messages queued for the audio side without running a block
    /// (used after journal replay, before the engine starts).
    pub fn drain_messages(&mut self) {
        self.apply_messages();
    }

    fn apply_messages(&mut self) {
        while let Some(msg) = self.inbox.try_recv() {
            match msg {
                AudioMsg::AddInput(e) => {
                    if self.soft_inputs.len() < self.soft_inputs.capacity() {
                        self.soft_inputs.push(e);
                    } else {
                        self.give_back(Returned::Input(e));
                    }
                }
                AudioMsg::AddOutput(e) => {
                    if self.soft_outputs.len() < self.soft_outputs.capacity() {
                        self.soft_outputs.push(e);
                    } else {
                        self.give_back(Returned::Output(e));
                    }
                }
                AudioMsg::AddStrict(e) => {
                    if self.strict.len() < self.strict.capacity() {
                        self.strict.push(e);
                    } else {
                        self.give_back(Returned::Strict(e));
                    }
                }
                AudioMsg::AddBus(e) => {
                    if self.buses.len() < self.buses.capacity() {
                        self.buses.push(e);
                    } else {
                        self.give_back(Returned::Bus(e));
                    }
                }
                AudioMsg::Chain { bus, op, at_once } => {
                    let Self { buses, returns, moving, .. } = self;
                    if let Some(b) = buses.iter_mut().find(|b| b.id == bus) {
                        // A new effect wakes a rack the scene left; the control
                        // side drains it again if nothing feeds it.
                        if !matches!(op, ChainOp::Move { .. } | ChainOp::Bypass { .. }) {
                            b.draining = false;
                            b.suspended = false;
                            b.drain_frames = 0;
                            b.silent_frames = 0;
                        }
                        b.chain.change(op, at_once, &mut |e| let_go(moving, returns, e));
                    } else if let ChainOp::Insert { effect, .. } | ChainOp::Replace(effect) = op {
                        give_back(returns, Returned::Effect(effect));
                    }
                }
                AudioMsg::SetMeterRanges(r) => {
                    if let Some(old) = self.meters.ranges.replace(r) {
                        self.give_back(Returned::MeterRanges(old));
                    }
                }
                AudioMsg::SetDelays(d) => {
                    let old = std::mem::replace(&mut self.delays, d);
                    self.give_back(Returned::Delays(old));
                }
                AudioMsg::Midi { bus, bytes } => {
                    // Held notes keep reaching a draining (or suspended) rack:
                    // its effects are still there to take the note-off.
                    if let Some(b) = self.buses.iter_mut().find(|b| b.id == bus) {
                        b.chain.midi(bytes, &b.faults);
                    }
                }
                AudioMsg::DrainBus(bus) => {
                    if let Some(b) = self.buses.iter_mut().find(|b| b.id == bus) {
                        b.drain_generation += 1;
                        b.draining = true;
                        b.suspended = false;
                        b.drain_frames = 0;
                        b.silent_frames = 0;
                    }
                }
                AudioMsg::ActivateBus(bus) => {
                    if let Some(b) = self.buses.iter_mut().find(|b| b.id == bus) {
                        b.draining = false;
                        b.suspended = false;
                        b.drain_frames = 0;
                        b.silent_frames = 0;
                    }
                }
                AudioMsg::SetTail { enabled, timeout_frames } => {
                    self.tail_enabled = enabled;
                    self.tail_timeout_frames = timeout_frames;
                }
                AudioMsg::SetSoundClip(e) => {
                    if let Some(old) = self.soundboard.set_clip(e) {
                        self.give_back(Returned::SoundClip(old));
                    }
                }
                AudioMsg::UpdateSoundClip(e) => {
                    let e = self.soundboard.update_clip(e);
                    self.give_back(Returned::SoundClip(e));
                }
                AudioMsg::RemoveSoundClip(id) => {
                    if let Some(old) = self.soundboard.remove_clip(id) {
                        self.give_back(Returned::SoundClip(old));
                    }
                }
                AudioMsg::PlaySoundClip { id, gen } => self.soundboard.play(id, gen, &mut self.returns),
                AudioMsg::StopSoundClip(id) => self.soundboard.stop(id),
                AudioMsg::StopAllSounds => self.soundboard.stop_all(),
                AudioMsg::SetDucking(d) => self.soundboard.set_duck(d),
                AudioMsg::AddTap(t) => {
                    if self.taps.len() < self.taps.capacity() {
                        self.taps.push(t);
                    } else {
                        self.give_back(Returned::Tap(t));
                    }
                }
                AudioMsg::RemoveTap(id) => {
                    if let Some(i) = self.taps.iter().position(|t| t.id() == id) {
                        let t = self.taps.swap_remove(i);
                        self.give_back(Returned::Tap(t));
                    }
                }
                AudioMsg::Remove(id) => {
                    if let Some(i) = self.buses.iter().position(|e| e.id == id) {
                        let mut e = self.buses.swap_remove(i);
                        // One on its way to another bus still gets there.
                        let Self { returns, moving, .. } = self;
                        e.chain.flush(&mut |e| let_go(moving, returns, e));
                        e.chain.stop();
                        for ch in e.first_return..e.first_return + e.channels {
                            self.inputs.channel_mut(ch).fill(0.0);
                        }
                        self.give_back(Returned::Bus(e));
                    }
                    if let Some(i) = self.soft_inputs.iter().position(|e| e.id == id) {
                        let e = self.soft_inputs.swap_remove(i);
                        // Nothing writes these channels any more: silence them so
                        // the router does not keep mixing the last delivered block.
                        for ch in e.first_channel..e.first_channel + e.channels {
                            self.inputs.channel_mut(ch).fill(0.0);
                        }
                        self.give_back(Returned::Input(e));
                    }
                    if let Some(i) = self.soft_outputs.iter().position(|e| e.id == id) {
                        let e = self.soft_outputs.swap_remove(i);
                        self.give_back(Returned::Output(e));
                    }
                    if let Some(i) = self.strict.iter().position(|e| e.id == id) {
                        let e = self.strict.swap_remove(i);
                        for ch in e.first_input..e.first_input + e.inputs {
                            self.inputs.channel_mut(ch).fill(0.0);
                        }
                        self.give_back(Returned::Strict(e));
                    }
                }
            }
        }
        self.deliver();
    }

    /// Effects that left a bus go on in the places kept for them on others.
    fn deliver(&mut self) {
        while let Some(e) = self.moving.pop() {
            let place = e.bound_for.and_then(|(id, key)| Some((self.buses.iter_mut().find(|b| b.id == id)?, key)));
            let mut left = match place {
                Some((b, key)) => b.chain.arrive(key, e, &b.faults),
                None => e,
            };
            if let Some(p) = left.processor.as_mut() {
                p.stop();
            }
            self.give_back(Returned::Effect(left));
        }
    }

    fn give_back(&mut self, r: Returned) {
        give_back(&mut self.returns, r);
    }
}

/// An effect that left a chain: to the bus it is bound for, else to the
/// control side.
#[allow(clippy::vec_box)]
fn let_go(moving: &mut Vec<Box<Effect>>, returns: &mut Sender<Returned>, e: Box<Effect>) {
    if e.bound_for.is_some() && moving.len() < moving.capacity() {
        moving.push(e);
    } else {
        give_back(returns, Returned::Effect(e));
    }
}

fn give_back(returns: &mut Sender<Returned>, r: Returned) {
    if let Err(r) = returns.try_send(r) {
        // The return queue is sized for every slot plus every message in
        // flight, so this cannot happen; leaking beats freeing here.
        std::mem::forget(r);
    }
}

/// One channel's compensating delay: a ring of exactly `frames`.
pub(crate) struct Delay {
    buf: Box<[f32]>,
    at: usize,
}

impl Delay {
    pub(crate) fn new(frames: usize) -> Delay {
        Delay { buf: vec![0.0; frames.max(1)].into_boxed_slice(), at: 0 }
    }

    fn frames(&self) -> usize {
        self.buf.len()
    }

    pub(crate) fn process(&mut self, x: &mut [f32]) {
        for v in x {
            // What comes out is what went in `buf.len()` frames ago.
            std::mem::swap(&mut self.buf[self.at], v);
            self.at = (self.at + 1) % self.buf.len();
        }
    }
}

/// Plugin delay compensation: how long each input channel waits so that
/// parallel paths through plugins line up. Built on the control side; the
/// audio thread only swaps it in and runs it.
#[derive(Default)]
pub(crate) struct DelayBank {
    /// By input channel; `None` where nothing is delayed.
    lines: Vec<Option<Box<Delay>>>,
    /// Channels delayed before the dry mix: device inputs, by the longest chain.
    pre: Vec<u32>,
    /// Bus return channels delayed before the dry mix, by the rest of the chain.
    post: Vec<u32>,
}

impl DelayBank {
    pub(crate) fn new(lines: Vec<Option<Box<Delay>>>, pre: Vec<u32>, post: Vec<u32>) -> DelayBank {
        DelayBank { lines, pre, post }
    }

    /// The longest delay any channel waits, in frames (0: none).
    pub(crate) fn max_frames(&self) -> usize {
        self.lines.iter().flatten().map(|d| d.frames()).max().unwrap_or(0)
    }

    /// The delay one input channel waits, in frames (0: none).
    #[cfg(test)]
    pub(crate) fn frames_at(&self, channel: u32) -> usize {
        self.lines.get(channel as usize).and_then(|l| l.as_ref()).map_or(0, |d| d.frames())
    }

    /// Delays the channels this bank names, once per block. The audio thread
    /// calls it after every bus has run and before the dry mix: sends are
    /// tapped undelayed, so a path through a bus carries only that bus's own
    /// latency, and the dry path waits for the longest chain.
    pub(crate) fn apply(&mut self, inputs: &mut PlanarBuffer) {
        for &ch in self.pre.iter().chain(&self.post) {
            if let Some(Some(d)) = self.lines.get_mut(ch as usize) {
                d.process(inputs.channel_mut(ch as usize));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delay_line_delays_by_its_length() {
        let mut d = Delay::new(2);
        let mut x = [1.0, 2.0, 3.0, 4.0];
        d.process(&mut x);
        assert_eq!(x, [0.0, 0.0, 1.0, 2.0]);
        let mut y = [5.0, 6.0];
        d.process(&mut y);
        assert_eq!(y, [3.0, 4.0], "it carries on from where it was");
    }

    #[test]
    fn the_bank_delays_exactly_the_channels_it_names() {
        let mut bank =
            DelayBank::new(vec![Some(Box::new(Delay::new(2))), None, Some(Box::new(Delay::new(1)))], vec![0], vec![2]);
        let mut buf = PlanarBuffer::new(3, 4);
        buf.channel_mut(0).copy_from_slice(&[1.0, 2.0, 3.0, 4.0]);
        buf.channel_mut(1).copy_from_slice(&[1.0, 2.0, 3.0, 4.0]);
        buf.channel_mut(2).copy_from_slice(&[1.0, 2.0, 3.0, 4.0]);
        bank.apply(&mut buf);
        assert_eq!(buf.channel(0), &[0.0, 0.0, 1.0, 2.0], "pre channel delayed");
        assert_eq!(buf.channel(1), &[1.0, 2.0, 3.0, 4.0], "no line, untouched");
        assert_eq!(buf.channel(2), &[0.0, 1.0, 2.0, 3.0], "post channel delayed");
        assert_eq!(bank.max_frames(), 2);
    }

    #[test]
    fn dsp_load_is_the_smoothed_busy_fraction() {
        let shared = Arc::new(AtomicU32::new(0));
        let mut m = LoadMeter::new(shared.clone());
        let period = 256.0 / 48_000.0;
        for _ in 0..2000 {
            m.record(period * 0.25, period); // a quarter of every block
        }
        let v = f32::from_bits(shared.load(Ordering::Relaxed));
        assert!((v - 0.25).abs() < 0.01, "{v}");
        m.record(period * 10.0, period); // one overlong block: a bump, clamped
        let v = f32::from_bits(shared.load(Ordering::Relaxed));
        assert!(v > 0.25 && v <= 1.0, "{v}");
    }
}
