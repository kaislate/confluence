//! The real-time half of an insert bus's effect chain: up to [`MAX_CHAIN`]
//! processors run in order, each with a bypass that crossfades to the dry
//! signal. The dry signal is delayed by the effect's latency, so a bypass
//! never shifts the sound in time, and a bypassed effect keeps running, so it
//! comes back without a jump.
//!
//! A change of the chain's order or contents while it plays fades the bus out,
//! is made in silence, and fades back in once the sound still inside the
//! effects (their latency) has passed. Nothing here allocates, locks or frees:
//! effects are built on the control side and go back there.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use confluence_api::MAX_CHAIN;
use confluence_core::buffer::PlanarBuffer;
use confluence_core::processor::{BusIo, Processor};

use crate::audio::Delay;

/// How long a bypass crossfade, and each half of the fade around a change of
/// the chain, takes.
pub(crate) const FADE_S: f64 = 0.01;

/// Longest wait for old sound to leave the effects after a change.
const MAX_HOLD_S: f64 = 0.5;

/// How long an effect must have been silent on silence before it rests: longer
/// than the pause between two echoes.
const REST_AFTER_S: f64 = 5.0;

/// Below this (-120 dB) is silence to an effect that may rest.
const SILENCE: f32 = 1.0e-6;

/// Smoothing time constant of an effect's load, in seconds.
const LOAD_TIME_CONSTANT_S: f64 = 1.0;

/// Most changes waiting for a fade-out. Past it they are all made at once: a
/// click is better than losing one.
const MAX_PENDING: usize = 64;

/// Most MIDI messages kept for an effect on its way from another bus. What
/// presses or bends something only gets half of it: a key that is down can
/// always be let go.
const MAX_KEPT: usize = 256;

/// Where a block comes from and goes to.
pub(crate) struct Io<'a> {
    pub sends: &'a PlanarBuffer,
    pub first_send: usize,
    pub returns: &'a mut PlanarBuffer,
    pub first_return: usize,
    pub channels: usize,
}

impl Io<'_> {
    pub(crate) fn bus(&mut self) -> BusIo<'_> {
        BusIo::new(self.sends, self.first_send, self.returns, self.first_return, self.channels)
    }
}

/// What the audio side tells the control side about one effect.
#[derive(Default)]
pub(crate) struct Watch {
    /// Faults of this effect (a panic or a processing error).
    pub faults: AtomicU64,
    /// Its loudest sample since the last read, as bits. Only measured in a
    /// chain: a bus's lone effect puts out what the bus does.
    peak: AtomicU32,
    /// The share of a block's time it takes, smoothed, as bits; negative
    /// while it rests.
    load: AtomicU32,
}

impl Watch {
    pub(crate) fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Ordering::Relaxed))
    }

    /// The share of a block's time the effect takes, and whether it rests.
    pub(crate) fn load(&self) -> (f32, bool) {
        let x = f32::from_bits(self.load.load(Ordering::Relaxed));
        (x.max(0.0), x < 0.0)
    }

    fn measure(&self, out: &PlanarBuffer, channels: usize) {
        // A NaN compares false: ignored.
        let louder = |m: f32, x: &f32| if x.abs() > m { x.abs() } else { m };
        let peak = (0..channels).fold(0.0, |m, c| out.channel(c).iter().fold(m, louder));
        // Non-negative floats order like their bits.
        self.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
    }
}

/// One effect on the audio side.
pub(crate) struct Effect {
    pub key: u32,
    /// `None`: an effect that could not be loaded. It passes silence.
    pub processor: Option<Box<dyn Processor>>,
    watch: Arc<Watch>,
    /// It faulted: it is not called again, and passes silence.
    faulted: bool,
    bypass: bool,
    /// Where the bypass crossfade is: 1 the effect, 0 the dry signal.
    wet: f32,
    latency: usize,
    /// Per channel, the dry signal's delay (empty without latency).
    dry: Vec<Delay>,
    rate: f64,
    /// Frames it has been silent on silence.
    quiet: usize,
    load: f64,
    /// Its processor is on its way here from another bus: what comes in goes
    /// on until it arrives.
    waiting: bool,
    /// What was played on it while it was on its way.
    kept: Vec<[u8; 3]>,
    /// It is leaving for this effect: the bus, and its key there.
    pub bound_for: Option<(u32, u32)>,
}

/// Whether every channel is silent. A NaN is not.
fn silent<'a>(mut channels: impl Iterator<Item = &'a [f32]>) -> bool {
    channels.all(|c| c.iter().all(|x| x.abs() < SILENCE))
}

impl Effect {
    pub(crate) fn new(
        key: u32,
        processor: Option<Box<dyn Processor>>,
        watch: Arc<Watch>,
        latency: usize,
        channels: usize,
        rate: f64,
    ) -> Effect {
        let dry = if latency > 0 { (0..channels).map(|_| Delay::new(latency)).collect() } else { Vec::new() };
        Effect {
            key,
            processor,
            watch,
            faulted: false,
            bypass: false,
            wet: 1.0,
            latency,
            dry,
            rate,
            quiet: 0,
            load: 0.0,
            waiting: false,
            kept: Vec::new(),
            bound_for: None,
        }
    }

    /// The place of an effect that is still running on another bus (see
    /// [`ChainOp::Leave`]); `watch` is its own.
    pub(crate) fn awaited(
        key: u32,
        watch: Arc<Watch>,
        latency: usize,
        channels: usize,
        rate: f64,
        bypass: bool,
    ) -> Effect {
        let kept = Vec::with_capacity(MAX_KEPT);
        Effect { waiting: true, kept, wet: 0.0, bypass, ..Effect::new(key, None, watch, latency, channels, rate) }
    }

    /// The place of an effect that could not be loaded.
    pub(crate) fn empty(key: u32, watch: Arc<Watch>, channels: usize, rate: f64, bypass: bool) -> Effect {
        let wet = if bypass { 0.0 } else { 1.0 };
        Effect { wet, bypass, ..Effect::new(key, None, watch, 0, channels, rate) }
    }

    fn fault(&mut self, bus_faults: &AtomicU64) {
        self.watch.faults.fetch_add(1, Ordering::Relaxed);
        bus_faults.fetch_add(1, Ordering::Relaxed);
        self.faulted = true;
    }

    /// A MIDI message; kept if the processor is not here yet.
    fn midi(&mut self, bytes: [u8; 3], bus_faults: &AtomicU64) {
        if self.waiting {
            let lets_go = bytes[0] & 0xF0 == 0x80 || bytes[2] == 0;
            if self.kept.len() < if lets_go { MAX_KEPT } else { MAX_KEPT / 2 } {
                self.kept.push(bytes);
            }
            return;
        }
        let Some(p) = self.processor.as_mut().filter(|_| !self.faulted) else { return };
        self.quiet = 0;
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.midi(&bytes))).is_err() {
            self.fault(bus_faults);
        }
    }

    /// Runs the processor; silence without a working one, so a bad effect
    /// never lets the untreated signal through.
    fn run(&mut self, io: &mut Io<'_>, bus_faults: &AtomicU64) {
        let Some(p) = self.processor.as_mut().filter(|_| !self.faulted) else {
            io.bus().silence();
            return;
        };
        let (channels, frames) = (io.channels, io.sends.frames());
        let nothing_in = silent((0..channels).map(|c| &io.sends.channel(io.first_send + c)[..frames]));
        if !nothing_in {
            self.quiet = 0;
        } else if self.quiet as f64 >= self.rate * REST_AFTER_S && p.may_rest() {
            io.bus().silence();
            self.load = 0.0;
            self.watch.load.store((-1.0f32).to_bits(), Ordering::Relaxed);
            return;
        }
        let start = std::time::Instant::now();
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.process(io.bus())));
        if !matches!(ran, Ok(Ok(()))) {
            io.bus().silence();
            self.fault(bus_faults);
        }
        if nothing_in {
            let still = silent((0..channels).map(|c| &io.returns.channel(io.first_return + c)[..frames]));
            self.quiet = if still { self.quiet.saturating_add(frames) } else { 0 };
        }
        let period = frames as f64 / self.rate;
        if period > 0.0 {
            let busy = start.elapsed().as_secs_f64() / period;
            self.load += (period / LOAD_TIME_CONSTANT_S).min(1.0) * (busy - self.load);
            self.watch.load.store((self.load as f32).to_bits(), Ordering::Relaxed);
        }
    }

    fn wet_target(&self) -> f32 {
        if self.bypass || self.waiting {
            0.0
        } else {
            1.0
        }
    }
}

/// A change of a chain.
pub(crate) enum ChainOp {
    Insert {
        effect: Box<Effect>,
        position: usize,
    },
    /// Takes the place of the effect with the same key, or joins as the first.
    Replace(Box<Effect>),
    Remove {
        key: u32,
    },
    /// Hands the running effect over to the place kept for it elsewhere: the
    /// bus, and its key there.
    Leave {
        key: u32,
        to: (u32, u32),
    },
    Move {
        key: u32,
        position: usize,
    },
    Bypass {
        key: u32,
        bypass: bool,
    },
}

pub(crate) struct Chain {
    // Effects stay boxed: they arrive in a Box, and unboxing them would free
    // that allocation here on the audio thread.
    #[allow(clippy::vec_box)]
    effects: Vec<Box<Effect>>,
    /// Changes waiting for the bus to be silent.
    pending: Vec<ChainOp>,
    /// The signal between effects, and the one being written.
    work: PlanarBuffer,
    next: PlanarBuffer,
    /// The dry signal of the effect being run.
    dry: PlanarBuffer,
    /// The bus's output gain in the fade around a change.
    gain: f32,
    /// Frames to stay silent after a change.
    hold: usize,
    max_hold: usize,
    /// Gain per frame of every fade.
    step: f32,
    /// It has played: changes can be heard from now on.
    playing: bool,
}

impl Chain {
    pub(crate) fn new(first: Option<Box<Effect>>, channels: usize, block: usize, rate: f64) -> Chain {
        let mut effects = Vec::with_capacity(MAX_CHAIN);
        effects.extend(first);
        Chain {
            effects,
            pending: Vec::with_capacity(MAX_PENDING),
            work: PlanarBuffer::new(channels, block),
            next: PlanarBuffer::new(channels, block),
            dry: PlanarBuffer::new(channels, block),
            gain: 1.0,
            hold: 0,
            max_hold: (rate * MAX_HOLD_S) as usize,
            step: (1.0 / (rate * FADE_S)) as f32,
            playing: false,
        }
    }

    /// The effects, for the control side once the bus came back.
    pub(crate) fn take_processors(&mut self) -> Vec<Box<dyn Processor>> {
        let waiting = self.pending.drain(..).filter_map(|op| match op {
            ChainOp::Insert { effect, .. } | ChainOp::Replace(effect) => Some(effect),
            _ => None,
        });
        self.effects.drain(..).chain(waiting).filter_map(|e| e.processor).collect()
    }

    /// Stops every processor (the bus is being removed).
    pub(crate) fn stop(&mut self) {
        for e in &mut self.effects {
            if let Some(p) = e.processor.as_mut() {
                p.stop();
            }
        }
    }

    /// Takes a change in: a bypass starts its crossfade, anything else waits
    /// for a fade-out. `at_once` changes a bus with one effect (or none) right
    /// away, and so does a chain nobody hears. Effects no longer in the chain
    /// go to `give_back`.
    pub(crate) fn change(&mut self, op: ChainOp, at_once: bool, give_back: &mut impl FnMut(Box<Effect>)) {
        if !self.playing || self.pending.len() == MAX_PENDING {
            self.settle(give_back);
            self.apply(op, give_back);
            return;
        }
        if self.pending.is_empty() {
            let alone = match &op {
                ChainOp::Bypass { key, bypass } => {
                    if let Some(e) = self.effects.iter_mut().find(|e| e.key == *key) {
                        e.bypass = *bypass;
                    }
                    return;
                }
                ChainOp::Insert { .. } => self.effects.is_empty(),
                ChainOp::Replace(_) | ChainOp::Remove { .. } => self.effects.len() <= 1,
                ChainOp::Move { .. } | ChainOp::Leave { .. } => false,
            };
            if at_once && alone {
                self.apply(op, give_back);
                return;
            }
        }
        self.pending.push(op);
    }

    /// Makes every waiting change now and ends all fades.
    fn settle(&mut self, give_back: &mut impl FnMut(Box<Effect>)) {
        self.apply_pending(give_back);
        self.gain = 1.0;
        self.hold = 0;
        for e in &mut self.effects {
            e.wet = e.wet_target();
        }
    }

    fn apply_pending(&mut self, give_back: &mut impl FnMut(Box<Effect>)) {
        // Taken out so `apply` can borrow the chain; an empty Vec holds no
        // allocation, and this one is put back.
        let mut pending = std::mem::take(&mut self.pending);
        for op in pending.drain(..) {
            self.apply(op, give_back);
        }
        self.pending = pending;
    }

    /// Makes one change. Only for a silent (or unheard) chain, or a bus that
    /// has always switched at once.
    fn apply(&mut self, op: ChainOp, give_back: &mut impl FnMut(Box<Effect>)) {
        match op {
            ChainOp::Insert { effect, position } => {
                if self.effects.len() < self.effects.capacity() {
                    let at = position.min(self.effects.len());
                    self.effects.insert(at, effect);
                } else {
                    give_back(effect);
                }
            }
            ChainOp::Replace(effect) => match self.effects.iter_mut().find(|e| e.key == effect.key) {
                Some(e) => {
                    let mut old = std::mem::replace(e, effect);
                    if let Some(p) = old.processor.as_mut() {
                        p.stop();
                    }
                    give_back(old);
                }
                None => self.apply(ChainOp::Insert { effect, position: 0 }, give_back),
            },
            ChainOp::Remove { key } => {
                if let Some(i) = self.effects.iter().position(|e| e.key == key) {
                    let mut old = self.effects.remove(i);
                    if let Some(p) = old.processor.as_mut() {
                        p.stop();
                    }
                    give_back(old);
                }
            }
            ChainOp::Leave { key, to } => {
                if let Some(i) = self.effects.iter().position(|e| e.key == key) {
                    let mut e = self.effects.remove(i);
                    e.bound_for = Some(to);
                    give_back(e);
                }
            }
            ChainOp::Move { key, position } => {
                if let Some(i) = self.effects.iter().position(|e| e.key == key) {
                    let e = self.effects.remove(i);
                    self.effects.insert(position.min(self.effects.len()), e);
                }
            }
            ChainOp::Bypass { key, bypass } => {
                if let Some(e) = self.effects.iter_mut().find(|e| e.key == key) {
                    e.bypass = bypass;
                    e.wet = e.wet_target();
                }
            }
        }
    }

    /// An effect comes from another bus: its processor goes on in the place
    /// kept for it. Gives the effect back as it is to go to the control side:
    /// emptied, or with its processor if the place is gone.
    pub(crate) fn arrive(&mut self, key: u32, mut from: Box<Effect>, bus_faults: &AtomicU64) -> Box<Effect> {
        if let Some(e) = self.awaiting().find(|e| e.key == key) {
            e.processor = from.processor.take();
            e.faulted = from.faulted;
            e.waiting = false;
            for i in 0..e.kept.len() {
                e.midi(e.kept[i], bus_faults);
            }
            e.kept.clear();
        }
        from
    }

    /// The places kept for effects on their way here, also the ones that wait
    /// for a fade-out themselves.
    fn awaiting(&mut self) -> impl Iterator<Item = &mut Box<Effect>> {
        let pending = self.pending.iter_mut().filter_map(|op| match op {
            ChainOp::Insert { effect, .. } => Some(effect),
            _ => None,
        });
        self.effects.iter_mut().chain(pending).filter(|e| e.waiting)
    }

    /// Makes every waiting change now: the bus is going.
    pub(crate) fn flush(&mut self, give_back: &mut impl FnMut(Box<Effect>)) {
        self.settle(give_back);
    }

    /// The bus is not processing: nobody hears a change, so make them all.
    pub(crate) fn idle(&mut self, give_back: &mut impl FnMut(Box<Effect>)) {
        self.settle(give_back);
        self.playing = false;
    }

    /// A MIDI message, for every effect. One that panics on it faults like one
    /// that panics on audio.
    pub(crate) fn midi(&mut self, bytes: [u8; 3], bus_faults: &AtomicU64) {
        for e in self.effects.iter_mut().filter(|e| !e.waiting) {
            e.midi(bytes, bus_faults);
        }
        for e in self.awaiting() {
            e.midi(bytes, bus_faults);
        }
    }

    /// One block, from the bus's sends to its returns.
    pub(crate) fn run(&mut self, mut io: Io<'_>, bus_faults: &AtomicU64, give_back: &mut impl FnMut(Box<Effect>)) {
        self.playing = true;
        if self.gain == 0.0 && !self.pending.is_empty() {
            self.apply_pending(give_back);
            let latency: usize = self.effects.iter().map(|e| e.latency).sum();
            self.hold = latency.min(self.max_hold);
        }
        let steady = self.pending.is_empty() && self.gain == 1.0;
        match self.effects.as_mut_slice() {
            [] if steady => return io.bus().passthrough(),
            // The usual bus: one effect straight from sends to returns.
            [e] if steady && !e.bypass && e.wet == 1.0 && e.dry.is_empty() => return e.run(&mut io, bus_faults),
            _ => {}
        }
        let mut bus = io.bus();
        let (channels, frames) = (bus.channels(), bus.frames());
        for b in [&mut self.work, &mut self.next, &mut self.dry] {
            b.set_frames(frames);
        }
        for c in 0..channels {
            self.work.channel_mut(c).copy_from_slice(bus.send(c));
        }
        for e in &mut self.effects {
            for (c, line) in e.dry.iter_mut().enumerate().take(channels) {
                let d = self.dry.channel_mut(c);
                d.copy_from_slice(self.work.channel(c));
                line.process(d);
            }
            let (sends, returns) = (&self.work, &mut self.next);
            e.run(&mut Io { sends, first_send: 0, returns, first_return: 0, channels }, bus_faults);
            let target = e.wet_target();
            if e.wet != 1.0 || target != 1.0 {
                let dry = if e.dry.is_empty() { &self.work } else { &self.dry };
                let mut end = e.wet;
                for c in 0..channels {
                    end = e.wet;
                    for (y, x) in self.next.channel_mut(c).iter_mut().zip(dry.channel(c)) {
                        end = toward(end, target, self.step);
                        // Fully dry: the effect's own output (even a NaN) is out.
                        *y = if end == 0.0 { *x } else { *x + (*y - *x) * end };
                    }
                }
                e.wet = end;
            }
            e.watch.measure(&self.next, channels);
            std::mem::swap(&mut self.work, &mut self.next);
        }
        let target = if self.pending.is_empty() && self.hold == 0 { 1.0 } else { 0.0 };
        let mut end = self.gain;
        for c in 0..channels {
            end = self.gain;
            for (y, x) in bus.ret(c).iter_mut().zip(self.work.channel(c)) {
                end = toward(end, target, self.step);
                *y = if end == 0.0 { 0.0 } else { *x * end };
            }
        }
        self.gain = end;
        self.hold = self.hold.saturating_sub(frames);
    }
}

fn toward(x: f32, target: f32, step: f32) -> f32 {
    if x < target {
        (x + step).min(target)
    } else {
        (x - step).max(target)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use confluence_core::processor::ProcessError;

    const RATE: f64 = 1_000.0;
    const BLOCK: usize = 100;

    /// Rings for `tail` blocks after sound, and counts its calls.
    struct Ringing {
        calls: Arc<AtomicU64>,
        tail: u32,
        left: u32,
        rests: bool,
    }

    impl Processor for Ringing {
        fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let heard = io.send(0).iter().any(|x| *x != 0.0);
            self.left = if heard { self.tail } else { self.left.saturating_sub(1) };
            let y = if self.left > 0 { 0.1 } else { 0.0 };
            io.ret(0).fill(y);
            Ok(())
        }

        fn may_rest(&self) -> bool {
            self.rests
        }
    }

    /// Runs `blocks` of `x` through `e` and returns the last sample out.
    fn run(e: &mut Effect, x: f32, blocks: usize) -> f32 {
        let (mut sends, mut returns) = (PlanarBuffer::new(1, BLOCK), PlanarBuffer::new(1, BLOCK));
        for _ in 0..blocks {
            sends.channel_mut(0).fill(x);
            returns.channel_mut(0).fill(9.0);
            let mut io = Io { sends: &sends, first_send: 0, returns: &mut returns, first_return: 0, channels: 1 };
            e.run(&mut io, &AtomicU64::new(0));
        }
        returns.channel(0)[BLOCK - 1]
    }

    fn effect(rests: bool, tail: u32) -> (Effect, Arc<AtomicU64>) {
        let calls = Arc::new(AtomicU64::new(0));
        let p = Ringing { calls: calls.clone(), tail, left: 0, rests };
        (Effect::new(1, Some(Box::new(p)), Arc::default(), 0, 1, RATE), calls)
    }

    #[test]
    fn an_effect_rests_once_its_tail_is_over_and_wakes_with_the_sound() {
        // A tail of 8 s, then the 5 s it must have been silent.
        let (mut e, calls) = effect(true, 80);
        assert_eq!(run(&mut e, 1.0, 1), 0.1);
        assert_eq!(run(&mut e, 0.0, 79), 0.1, "the tail rings out whole");
        assert_eq!(run(&mut e, 0.0, 100), 0.0);
        let rested = calls.load(Ordering::Relaxed);
        assert!((130..=131).contains(&rested), "called {rested} times");
        assert!(e.watch.load().1, "it says it rests");
        assert_eq!(run(&mut e, 0.5, 1), 0.1, "the first block of sound goes through it");
        assert_eq!(calls.load(Ordering::Relaxed), rested + 1);
        assert!(!e.watch.load().1);
    }

    #[test]
    fn an_effect_that_may_not_rest_is_always_called() {
        let (mut e, calls) = effect(false, 0);
        run(&mut e, 0.0, 200);
        assert_eq!(calls.load(Ordering::Relaxed), 200);
    }
}
