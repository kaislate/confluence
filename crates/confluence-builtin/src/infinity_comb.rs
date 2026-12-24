//! INFINITY COMB: through-zero flanging with negative feedback, and a bank of
//! tuned combs that ring like a physical string.
//!
//! The flanger mixes the dry input with one modulated delay line at
//! `manual + depth·LFO`: as the LFO swings negative the wet tap passes through
//! zero delay and crosses the dry one, the through-zero sweep that gives
//! flanging its jet-plane whoosh. The dry tap never moves (a Depth sweep must
//! not pitch-bend it), so the effect adds no latency. Its feedback is inverted,
//! and the loop is both soft-clipped and capped below unity so it cannot run
//! away.
//!
//! The comb bank is a short Karplus-Strong string per harmonic: the input
//! excites a delay line whose feedback is a lowpass (the tone control), so the
//! harmonics ring and die away like a struck string. Every comb state is
//! denormal-guarded, and its loop is saturated so a sustained excitation bows
//! the string instead of blowing it up.

use std::f32::consts::TAU;
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, DelayLine, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{db_to_gain, one_pole, read_frac, soft_clip};
use crate::EffectInfo;

pub(crate) const NAME: &str = "infinity-comb";
const DISPLAY: &str = "Infinity Comb";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "Through-zero flanging with negative feedback, and a bank of tuned combs that ring like a string";

// Parameter ids, in the order PARAMS lists them.
const P_RATE: u32 = 0;
const P_DEPTH: u32 = 1;
const P_MANUAL: u32 = 2;
const P_FEEDBACK: u32 = 3;
const P_COMB_TUNE: u32 = 4;
const P_COMB_COUNT: u32 = 5;
const P_COMB_LEVEL: u32 = 6;
const P_COMB_TONE: u32 = 7;
const P_SPREAD: u32 = 8;
const P_MIX: u32 = 9;
const P_OUTPUT: u32 = 10;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // Flanger sweep speed; 0 freezes the sweep.
    ParamSpec::new(P_RATE, "Rate", 0.0, 10.0, 0.4).unit("Hz"),
    // How far the wet tap sweeps past the dry one.
    ParamSpec::new(P_DEPTH, "Depth", 0.0, 100.0, 55.0).unit("%"),
    // The centre delay the sweep moves around.
    ParamSpec::new(P_MANUAL, "Manual", 0.1, 10.0, 1.5).unit("ms"),
    // Inverted feedback around the flanger: hollows the comb.
    ParamSpec::new(P_FEEDBACK, "Feedback", 0.0, 95.0, 55.0).unit("%"),
    // Fundamental of the comb bank.
    ParamSpec::new(P_COMB_TUNE, "Comb Tune", 40.0, 2000.0, 220.0).unit("Hz"),
    // How many harmonics of the fundamental ring.
    ParamSpec::stepped(P_COMB_COUNT, "Comb Count", 1.0, 8.0, 4.0),
    // How much of the comb bank is heard.
    ParamSpec::new(P_COMB_LEVEL, "Comb Level", 0.0, 100.0, 30.0).unit("%"),
    // Damping of the comb loop: dark rings die fast, bright ones ring on.
    ParamSpec::new(P_COMB_TONE, "Comb Tone", 0.0, 100.0, 50.0).unit("%"),
    // Stereo phase (and comb detune) offset between channels.
    ParamSpec::new(P_SPREAD, "Spread", 0.0, 100.0, 60.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 50.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// The most the sweep reaches either side of the centre, in seconds.
pub(crate) const MAX_DEPTH_S: f32 = 0.005;
/// The longest delay the flanger reads, in seconds (manual 10 ms + depth).
const MAX_DELAY_S: f32 = 0.02;
/// The comb loop's gain: just under one, so a string rings for about a second.
pub(crate) const COMB_LOOP: f32 = 0.999_95;
/// How many combs the bank holds.
pub(crate) const MAX_COMBS: usize = 8;
/// How loud the comb bank is at 100%.
pub(crate) const COMB_GAIN: f32 = 2.0;
/// How long a comb takes to fade in or out when Comb Count changes, in seconds.
const COMB_FADE_S: f32 = 0.005;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const INFINITY_COMB: EffectInfo = EffectInfo {
    name: NAME,
    display: DISPLAY,
    vendor: VENDOR,
    description: DESCRIPTION,
    params: PARAMS,
    latency,
    make,
};

fn make(rate: f64, block: usize, channels: usize) -> (Instance, Box<dyn Processor>) {
    let values = Arc::new(ParamValues::new(PARAMS));
    let effect = InfinityComb::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The effect itself: an independent flanger and comb bank per bus channel.
pub struct InfinityComb {
    rate: f32,
    block: usize,
    values: Arc<ParamValues>,
    channels: Vec<Channel>,
    smooth: Smooth,
    /// The longest delay the flanger lines can read.
    max_delay: f32,
}

impl InfinityComb {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let block = block.max(1);
        let flanger_cap = (MAX_DELAY_S * rate) as usize + block + 8;
        // A comb tuned to 40 Hz needs 25 ms; harmonics divide it.
        let comb_cap = (rate / 40.0) as usize + block + 8;
        let channels = (0..channels.max(1)).map(|index| Channel::new(index, flanger_cap, comb_cap)).collect();
        InfinityComb { rate, block, values, channels, smooth: Smooth::new(rate), max_delay: (flanger_cap - 2) as f32 }
    }

    /// Reads every parameter once and smooths it one sample further.
    fn settings(&mut self, comb_count: usize, comb_damp: f32) -> Settings {
        let rate_hz = self.smooth.rate.step().max(0.0);
        let depth = self.smooth.depth.step().clamp(0.0, 100.0) * 0.01 * MAX_DEPTH_S * self.rate;
        let manual = self.smooth.manual.step() * 0.001 * self.rate;
        let base = manual.clamp(2.0, self.max_delay);
        let tune = self.smooth.comb_tune.step().max(1.0);
        Settings {
            phase_step: rate_hz / self.rate,
            depth,
            base,
            feedback: self.smooth.feedback.step().clamp(0.0, 95.0) * 0.01,
            comb_delay: self.rate / tune,
            comb_count,
            comb_level: self.smooth.comb_level.step().clamp(0.0, 100.0) * 0.01,
            comb_damp,
            comb_fade: one_pole(COMB_FADE_S, self.rate),
            spread: self.smooth.spread.step().clamp(0.0, 100.0) * 0.01,
            mix: self.smooth.mix.step().clamp(0.0, 100.0) * 0.01,
            gain: self.smooth.output.step(),
        }
    }
}

impl Processor for InfinityComb {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        self.smooth.target(&self.values);
        let tone = self.values.get_f32(P_COMB_TONE).clamp(0.0, 100.0) / 100.0;
        let comb_damp = one_pole(300.0 + tone * 11_700.0, self.rate);
        let comb_count = (self.values.get(P_COMB_COUNT).round().max(1.0) as usize).min(MAX_COMBS);
        for n in 0..frames {
            let s = self.settings(comb_count, comb_damp);
            for c in 0..channels.min(self.channels.len()) {
                let (send, ret) = io.split(c);
                self.channels[c].tick(send[n], &mut ret[n], &s);
            }
        }
        Ok(())
    }
}

/// The per-sample parameter snapshot shared by the channels.
#[derive(Clone, Copy)]
struct Settings {
    /// LFO cycles per sample.
    phase_step: f32,
    /// Sweep half-range, in samples.
    depth: f32,
    /// Centre delay, in samples.
    base: f32,
    /// Inverted feedback, 0..0.95.
    feedback: f32,
    /// One period of the tuned fundamental, in samples.
    comb_delay: f32,
    comb_count: usize,
    comb_level: f32,
    comb_damp: f32,
    /// Per-sample one-pole for a comb's fade when Comb Count changes.
    comb_fade: f32,
    /// Stereo offset, 0..1.
    spread: f32,
    mix: f32,
    gain: f32,
}

/// One channel: the flanger's wet tap and its own comb bank.
struct Channel {
    index: usize,
    /// The wet (modulated) tap's line, carrying the inverted feedback.
    wet: DelayLine,
    phase: f32,
    combs: [Comb; MAX_COMBS],
}

impl Channel {
    fn new(index: usize, flanger_cap: usize, comb_cap: usize) -> Self {
        let mut wet = DelayLine::new(flanger_cap);
        // A full line makes every fractional read well defined from the first
        // sample.
        for _ in 0..flanger_cap {
            wet.push(0.0);
        }
        Channel { index, wet, phase: 0.0, combs: std::array::from_fn(|_| Comb::new(comb_cap)) }
    }

    fn tick(&mut self, input: f32, out: &mut f32, s: &Settings) {
        let x = if input.is_finite() { input } else { 0.0 };
        // Spread offsets each channel's LFO phase (and detunes its combs), so
        // a stereo bus sweeps wide instead of moving as one. It is smoothed
        // like every other parameter: a step here would jump the sweep.
        let phase = (self.phase + s.spread * 0.5 * self.index as f32).fract();
        let lfo = (TAU * phase).sin();
        self.phase = (self.phase + s.phase_step).fract();

        let wet_delay = (s.base + s.depth * lfo).clamp(0.0, self.wet.capacity() as f32 - 2.0);
        let wet = read_frac(&self.wet, wet_delay);
        // Inverted feedback, soft-clipped: the loop compresses instead of
        // growing without bound.
        let feedback = -s.feedback * soft_clip(wet);
        self.wet.push(flush_denormal(x + feedback));

        // Every comb keeps running, so a comb switched back in continues from
        // the string's real state; its contribution fades in and out instead
        // of stepping the sum. The weighted average keeps the level steady
        // while the count changes.
        let detune = 1.0 + s.spread * 0.01 * self.index as f32;
        let mut comb_sum = 0.0;
        let mut weight = 0.0;
        for (k, c) in self.combs.iter_mut().enumerate() {
            let delay = (s.comb_delay * detune / (k + 1) as f32).clamp(1.0, c.line.capacity() as f32 - 2.0);
            let y = read_frac(&c.line, delay);
            // The loop's lowpass is the string's damping: bright harmonics
            // ring on, dark ones die away.
            c.lp = flush_denormal(c.lp + (y - c.lp) * s.comb_damp);
            c.line.push(flush_denormal(soft_clip(x * 0.5 + c.lp * COMB_LOOP)));
            let active = if k < s.comb_count { 1.0 } else { 0.0 };
            c.gain += (active - c.gain) * s.comb_fade;
            comb_sum += y * c.gain;
            weight += c.gain;
        }
        let comb = if weight > 1.0e-4 { comb_sum / weight } else { 0.0 };
        let wet = wet + comb * s.comb_level * COMB_GAIN;
        *out = flush_denormal((x * (1.0 - s.mix) + wet * s.mix) * s.gain);
    }
}

/// One tuned comb: a delay line whose lowpassed output feeds back.
struct Comb {
    line: DelayLine,
    lp: f32,
    /// Fade-in/out weight, so Comb Count never steps the bank.
    gain: f32,
}

impl Comb {
    fn new(cap: usize) -> Self {
        let mut line = DelayLine::new(cap);
        for _ in 0..cap {
            line.push(0.0);
        }
        Comb { line, lp: 0.0, gain: 0.0 }
    }
}

/// The continuous parameters, smoothed per sample.
struct Smooth {
    rate: Smoothed,
    depth: Smoothed,
    manual: Smoothed,
    feedback: Smoothed,
    comb_tune: Smoothed,
    comb_level: Smoothed,
    spread: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            rate: Smoothed::new(0.4),
            depth: Smoothed::new(55.0),
            manual: Smoothed::new(1.5),
            feedback: Smoothed::new(55.0),
            comb_tune: Smoothed::new(220.0),
            comb_level: Smoothed::new(30.0),
            spread: Smoothed::new(60.0),
            mix: Smoothed::new(50.0),
            output: Smoothed::new(1.0),
        };
        for x in [
            &mut s.rate,
            &mut s.depth,
            &mut s.manual,
            &mut s.feedback,
            &mut s.comb_tune,
            &mut s.comb_level,
            &mut s.spread,
            &mut s.mix,
            &mut s.output,
        ] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.rate.set_target(values.get_f32(P_RATE));
        self.depth.set_target(values.get_f32(P_DEPTH));
        self.manual.set_target(values.get_f32(P_MANUAL));
        self.feedback.set_target(values.get_f32(P_FEEDBACK));
        self.comb_tune.set_target(values.get_f32(P_COMB_TUNE));
        self.comb_level.set_target(values.get_f32(P_COMB_LEVEL));
        self.spread.set_target(values.get_f32(P_SPREAD));
        self.mix.set_target(values.get_f32(P_MIX));
        self.output.set_target(db_to_gain(values.get_f32(P_OUTPUT)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_core::buffer::PlanarBuffer;

    const RATE: f32 = 48_000.0;
    const BLOCK: usize = 256;

    fn comb() -> (InfinityComb, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (InfinityComb::new(RATE, BLOCK, 2, values.clone()), values)
    }

    fn run(e: &mut InfinityComb, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(input.len());
        for chunk in input.chunks(BLOCK) {
            let n = chunk.len();
            let mut sends = PlanarBuffer::new(2, n);
            let mut rets = PlanarBuffer::new(2, n);
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(chunk);
            sends.channel_mut(1).copy_from_slice(chunk);
            e.process(BusIo::new(&sends, 0, &mut rets, 0, 2)).unwrap();
            out.extend_from_slice(rets.channel(0));
        }
        out
    }

    fn noise(n: usize) -> Vec<f32> {
        let mut state = 0x9e37_79b9u32;
        (0..n)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state as f32 / u32::MAX as f32) * 2.0 - 1.0
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn sine(hz: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (TAU * hz * i as f32 / RATE).sin()).collect()
    }

    fn max_step(x: &[f32]) -> f32 {
        x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
    }

    fn run_stereo(e: &mut InfinityComb, input: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut left = Vec::with_capacity(input.len());
        let mut right = Vec::with_capacity(input.len());
        for chunk in input.chunks(BLOCK) {
            let n = chunk.len();
            let mut sends = PlanarBuffer::new(2, n);
            let mut rets = PlanarBuffer::new(2, n);
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(chunk);
            sends.channel_mut(1).copy_from_slice(chunk);
            e.process(BusIo::new(&sends, 0, &mut rets, 0, 2)).unwrap();
            left.extend_from_slice(rets.channel(0));
            right.extend_from_slice(rets.channel(1));
        }
        (left, right)
    }

    /// The wet tap passes through the dry one: at the frozen peak of the sweep
    /// the wet tap trails the dry input by `manual + depth` samples, so a tone
    /// at `rate / (2·(manual + depth))` cancels while one at twice that
    /// reinforces. At the bottom of the sweep the wet tap reaches zero delay
    /// and the two taps coincide.
    #[test]
    fn through_zero_sweep_combs_the_spectrum() {
        let frozen = |phase: f32| {
            let (mut e, values) = comb();
            values.set(P_RATE, 0.0).unwrap();
            values.set(P_DEPTH, 100.0).unwrap();
            values.set(P_MANUAL, 1.0).unwrap();
            values.set(P_FEEDBACK, 0.0).unwrap();
            values.set(P_COMB_LEVEL, 0.0).unwrap();
            values.set(P_MIX, 50.0).unwrap();
            for ch in &mut e.channels {
                ch.phase = phase;
            }
            e
        };
        let level_at = |phase: f32, hz: f32| {
            let mut e = frozen(phase);
            let input = sine(hz, 24_000);
            let out = run(&mut e, &input);
            rms(&out[12_000..])
        };
        // 1 ms manual + 5 ms depth at 100%: 288 samples behind the dry tap.
        let apart = 48.0 + 240.0;
        let notch = level_at(0.25, RATE / (2.0 * apart));
        let peak = level_at(0.25, RATE / apart);
        assert!(peak > notch * 10.0 + 1.0e-3, "notch {notch} vs peak {peak}");
        // At the bottom of the sweep the tap is clamped to zero: it is the
        // dry input again, whatever the tone.
        let input = sine(300.0, 24_000);
        let mut e = frozen(0.75);
        let out = run(&mut e, &input);
        let want = rms(&input[12_000..]);
        let got = rms(&out[12_000..]);
        assert!((got - want).abs() < 0.02, "zero delay should pass through: {got} vs {want}");
    }

    /// With the LFO actually running, the sweep crosses the dry tap twice a
    /// cycle, so a steady tone is combed and uncombed instead of sitting at
    /// one frozen phase.
    #[test]
    fn a_running_lfo_actually_crosses() {
        let (mut e, values) = comb();
        values.set(P_RATE, 2.0).unwrap();
        values.set(P_DEPTH, 100.0).unwrap();
        values.set(P_MANUAL, 1.0).unwrap();
        values.set(P_FEEDBACK, 0.0).unwrap();
        values.set(P_COMB_LEVEL, 0.0).unwrap();
        values.set(P_MIX, 50.0).unwrap();
        // 500 Hz: half a period is 48 samples, exactly the manual delay, so a
        // crossing cancels it.
        let out = run(&mut e, &sine(500.0, 24_000));
        let window = 100;
        let levels: Vec<f32> = out[12_000..].chunks_exact(window).map(rms).collect();
        let min = levels.iter().fold(f32::MAX, |m, x| m.min(*x));
        let max = levels.iter().fold(0.0f32, |m, x| m.max(*x));
        assert!(max > 0.3, "the tone is heard: {max}");
        assert!(min < max * 0.4, "the crossing combs the tone: min {min} vs max {max}");
    }

    /// Comb Count changes while the bank rings: the new combs fade in (they
    /// were already running) instead of stepping the mix. Measured against the
    /// same ring left alone, so the natural decay slope is not the yardstick.
    #[test]
    fn a_comb_count_change_while_ringing_fades_instead_of_stepping() {
        let ring = |change: bool| {
            let (mut e, values) = comb();
            values.set(P_COMB_LEVEL, 100.0).unwrap();
            values.set(P_COMB_TUNE, 220.0).unwrap();
            values.set(P_COMB_COUNT, 1.0).unwrap();
            values.set(P_MIX, 100.0).unwrap();
            let mut strike = vec![0.0; 24_000];
            strike[0] = 1.0;
            run(&mut e, &strike);
            if change {
                values.set(P_COMB_COUNT, 8.0).unwrap();
            }
            let after = run(&mut e, &vec![0.0; 4_800]);
            assert!(after.iter().all(|x| x.is_finite()));
            max_step(&after[..1_200])
        };
        let control = ring(false);
        let changed = ring(true);
        assert!(changed < control * 4.0, "the count change clicks: {changed} vs {control}");
    }

    /// Spread shifts the LFO phase and the comb detune; a step in it would
    /// jump both. It is smoothed, so changing it does not click.
    #[test]
    fn a_spread_change_does_not_click() {
        let (mut e, values) = comb();
        values.set(P_RATE, 2.0).unwrap();
        values.set(P_DEPTH, 80.0).unwrap();
        values.set(P_MANUAL, 5.0).unwrap();
        values.set(P_FEEDBACK, 40.0).unwrap();
        values.set(P_COMB_LEVEL, 50.0).unwrap();
        values.set(P_MIX, 70.0).unwrap();
        let input = sine(200.0, 9_600);
        let (mut left, mut right) = run_stereo(&mut e, &input);
        let steady = max_step(&right[4_800..]).max(max_step(&left[4_800..]));
        values.set(P_SPREAD, 100.0).unwrap();
        let (l2, r2) = run_stereo(&mut e, &input);
        left.extend_from_slice(&l2);
        right.extend_from_slice(&r2);
        let during = max_step(&right[9_600..10_800]).max(max_step(&left[9_600..10_800]));
        assert!(during < steady * 4.0, "spread change clicks: {during} vs {steady}");
    }

    /// Mix 0 is the dry input itself: the dry tap is not delayed, so the
    /// reported zero latency is honest, and a Depth sweep cannot pitch-bend
    /// it.
    #[test]
    fn mix_zero_is_the_input_and_depth_never_moves_it() {
        let (mut e, values) = comb();
        values.set(P_MIX, 0.0).unwrap();
        let input = sine(220.0, 19_200);
        let first = run(&mut e, &input);
        values.set(P_DEPTH, 100.0).unwrap();
        let second = run(&mut e, &input);
        // Skip the 20 ms mix smoothing, then the dry path must be exact.
        for (name, out) in [("depth 0", &first), ("depth 100", &second)] {
            for (n, (o, i)) in out.iter().zip(&input).enumerate().skip(9_600) {
                assert!((o - i).abs() < 1.0e-3, "{name}: sample {n} is {o}, input {i}");
            }
        }
        assert_eq!(latency(RATE as f64), 0, "the dry path is undelayed");
    }

    #[test]
    fn maximum_feedback_stays_bounded() {
        let (mut e, values) = comb();
        values.set(P_FEEDBACK, 95.0).unwrap();
        values.set(P_DEPTH, 100.0).unwrap();
        values.set(P_MANUAL, 10.0).unwrap();
        values.set(P_COMB_LEVEL, 100.0).unwrap();
        values.set(P_COMB_COUNT, 8.0).unwrap();
        values.set(P_MIX, 100.0).unwrap();
        values.set(P_OUTPUT, 12.0).unwrap();
        let input: Vec<f32> = noise(48_000).iter().map(|x| x * 2.0).collect();
        let out = run(&mut e, &input);
        assert!(out.iter().all(|x| x.is_finite()), "no NaN or infinity escapes");
        let max = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(max < 20.0, "the guarded loop stays bounded: {max}");
    }

    #[test]
    fn the_comb_bank_rings_and_decays() {
        let (mut e, values) = comb();
        values.set(P_COMB_LEVEL, 100.0).unwrap();
        values.set(P_COMB_TUNE, 220.0).unwrap();
        values.set(P_COMB_COUNT, 1.0).unwrap();
        values.set(P_MIX, 100.0).unwrap();
        let mut input = vec![0.0; 48_000];
        input[0] = 1.0;
        let out = run(&mut e, &input);
        let early = rms(&out[1_000..3_000]);
        let late = rms(&out[20_000..22_000]);
        assert!(early > 1.0e-4, "the string rings: {early}");
        assert!(late < early, "the ring decays: {late} vs {early}");
        assert!(late > 0.0, "and is still ringing later: {late}");
        // Long silence: no subnormal dust is left in the comb state.
        let silence = vec![0.0; 96_000];
        run(&mut e, &silence);
        for c in &e.channels[0].combs {
            assert!(c.lp == 0.0 || c.lp.abs() >= confluence_core::dsp::denormal::DENORMAL_FLOOR);
        }
    }

    #[test]
    fn a_non_finite_input_does_not_poison_the_effect() {
        let (mut e, _values) = comb();
        let mut input = noise(24_000);
        input[100] = f32::NAN;
        input[200] = f32::INFINITY;
        input[300] = f32::NEG_INFINITY;
        let out = run(&mut e, &input);
        assert!(out.iter().all(|x| x.is_finite()), "no NaN or infinity escapes");
    }

    #[test]
    fn state_round_trips_through_a_cfb2_chunk() {
        let (mut one, _p) = make(RATE as f64, BLOCK, 2);
        one.set_param(P_DEPTH, 80.0).unwrap();
        one.set_param(P_COMB_TUNE, 330.0).unwrap();
        let state = one.save_state();
        assert_eq!(&state[..4], b"CFB2");
        let (mut two, _q) = make(RATE as f64, BLOCK, 2);
        two.load_state(&state).unwrap();
        let params = two.params();
        assert_eq!(params[P_DEPTH as usize].value, 80.0);
        assert_eq!(params[P_COMB_TUNE as usize].value, 330.0);
        assert!(two.load_state(b"junk").is_err());
        let mut foreign = state.clone();
        foreign[4] ^= 0xff;
        assert!(two.load_state(&foreign).is_err(), "another effect's state is refused");
    }
}
