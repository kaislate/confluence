//! IMPACT: a per-band transient designer, `Hit` versus `Body`.
//!
//! The signal is split into a low and a high band at `Split`. Each band runs a
//! punch envelope follower: a peak envelope with an instant attack and a short
//! release, and a slower reference envelope of it. While the peak leads the
//! reference the band is in its hit and `Attack` shapes it; while the
//! reference trails it the band is in its body and `Sustain` shapes it.
//! `Punch` scales both. A steady tone settles with the two envelopes equal, so
//! it passes untouched; an impulse leaves the reference behind, so it is
//! lifted. Both band gains are bounded, and every state is NaN-guarded.

use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{db_to_gain, one_pole};
use crate::EffectInfo;

pub(crate) const NAME: &str = "impact";
const DISPLAY: &str = "Impact";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A per-band transient designer shaping the hit and the body of a sound, driven by a punch envelope follower";

// Parameter ids, in the order PARAMS lists them.
const P_ATTACK: u32 = 0;
const P_SUSTAIN: u32 = 1;
const P_PUNCH: u32 = 2;
const P_SPLIT: u32 = 3;
const P_MIX: u32 = 4;
const P_OUTPUT: u32 = 5;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // The hit: how much the leading edge is lifted (or, below 50, cut).
    ParamSpec::new(P_ATTACK, "Attack", 0.0, 100.0, 50.0).unit("%"),
    // The body: how much the tail after a hit is lifted (or cut).
    ParamSpec::new(P_SUSTAIN, "Sustain", 0.0, 100.0, 50.0).unit("%"),
    // How hard the follower reacts: the strength of both shapes.
    ParamSpec::new(P_PUNCH, "Punch", 0.0, 100.0, 50.0).unit("%"),
    // Where the low band ends and the high band starts.
    ParamSpec::new(P_SPLIT, "Split", 100.0, 10_000.0, 1_000.0).unit("Hz"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// How fast the peak envelope lets go: short enough to catch a hit, long
/// enough that a tone's own ripple does not read as one.
pub(crate) const FAST_RELEASE_MS: f32 = 60.0;
/// The reference envelope of the peak: it follows a sound's average level.
pub(crate) const SLOW_ATTACK_MS: f32 = 120.0;
pub(crate) const SLOW_RELEASE_MS: f32 = 250.0;
/// The normalized lead below which an envelope movement is just ripple.
const DEAD_ZONE: f32 = 0.2;
/// The most a band's gain can be shaped either way.
const MIN_GAIN: f32 = 0.25;
const MAX_GAIN: f32 = 4.0;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const IMPACT: EffectInfo = EffectInfo {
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
    let effect = Impact::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The one-pole coefficient for a time constant of `ms` at `rate`.
pub(crate) fn one_pole_ms(ms: f32, rate: f32) -> f32 {
    if rate <= 0.0 {
        return 1.0;
    }
    1.0 - (-1.0 / (ms * 0.001 * rate)).exp()
}

/// One envelope follower step: instant to rise (`attack` 1) and exponential
/// to fall.
pub(crate) fn follow(env: &mut f32, x: f32, attack: f32, release: f32) -> f32 {
    let x = if x.is_finite() { x } else { 0.0 };
    let coeff = if x > *env { attack } else { release };
    *env += (x - *env) * coeff;
    *env = flush_denormal(*env);
    if !env.is_finite() {
        *env = 0.0;
    }
    *env
}

/// A band's shaped gain: `hit` follows how far the peak leads the reference,
/// `body` how far it trails, both past a dead zone so steady signals pass.
pub(crate) fn band_gain(peak: f32, reference: f32, hit: f32, body: f32, punch: f32) -> f32 {
    let lead = ((peak - reference) / (reference + 1.0e-3) - DEAD_ZONE).clamp(0.0, 8.0);
    let trail = ((reference - peak) / (peak + 1.0e-3) - DEAD_ZONE).clamp(0.0, 8.0);
    let gain = (1.0 + hit * lead * punch + body * trail * punch).clamp(MIN_GAIN, MAX_GAIN);
    if gain.is_finite() {
        gain
    } else {
        1.0
    }
}

/// The effect itself: one two-band transient shaper per bus channel.
pub struct Impact {
    rate: f32,
    block: usize,
    values: Arc<ParamValues>,
    channels: Vec<Channel>,
    smooth: Smooth,
}

impl Impact {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        Impact {
            rate,
            block: block.max(1),
            values,
            channels: (0..channels.max(1)).map(|_| Channel::default()).collect(),
            smooth: Smooth::new(rate),
        }
    }

    fn settings(&mut self, frames: usize) -> Settings {
        self.smooth.target(&self.values);
        let split = self.smooth.split.advance(frames).clamp(100.0, 10_000.0);
        let attack = (self.smooth.attack.advance(frames) / 50.0 - 1.0).clamp(-1.0, 1.0);
        let sustain = (self.smooth.sustain.advance(frames) / 50.0 - 1.0).clamp(-1.0, 1.0);
        let punch = 0.25 + (self.smooth.punch.advance(frames) / 100.0).clamp(0.0, 1.0) * 3.75;
        Settings {
            split: one_pole(split, self.rate),
            fast_release: one_pole_ms(FAST_RELEASE_MS, self.rate),
            slow_attack: one_pole_ms(SLOW_ATTACK_MS, self.rate),
            slow_release: one_pole_ms(SLOW_RELEASE_MS, self.rate),
            attack,
            sustain,
            punch,
            mix: self.smooth.mix.advance(frames).clamp(0.0, 1.0),
            gain: self.smooth.output.advance(frames),
        }
    }
}

impl Processor for Impact {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        let settings = self.settings(frames);
        for c in 0..channels.min(self.channels.len()) {
            let (send, ret) = io.split(c);
            self.channels[c].process(send, ret, &settings);
        }
        Ok(())
    }
}

/// This block's control values.
#[derive(Clone, Copy)]
struct Settings {
    split: f32,
    fast_release: f32,
    slow_attack: f32,
    slow_release: f32,
    attack: f32,
    sustain: f32,
    punch: f32,
    mix: f32,
    gain: f32,
}

/// One channel's band split and four envelope followers.
#[derive(Default)]
struct Channel {
    low: f32,
    peak_low: f32,
    ref_low: f32,
    peak_high: f32,
    ref_high: f32,
}

impl Channel {
    fn process(&mut self, send: &[f32], ret: &mut [f32], s: &Settings) {
        for (n, &raw) in send.iter().enumerate() {
            let x = if raw.is_finite() { raw } else { 0.0 };
            let low = self.low + (x - self.low) * s.split;
            self.low = flush_denormal(low);
            let high = x - low;

            // The peak envelope rises at once (a hit is caught on its first
            // sample) and lets go quickly; the reference is its slow average.
            let peak_low = follow(&mut self.peak_low, low.abs(), 1.0, s.fast_release);
            let ref_low = follow(&mut self.ref_low, peak_low, s.slow_attack, s.slow_release);
            let peak_high = follow(&mut self.peak_high, high.abs(), 1.0, s.fast_release);
            let ref_high = follow(&mut self.ref_high, peak_high, s.slow_attack, s.slow_release);

            // The low band is where a sound's body lives; the high band is
            // where its hit does, so each control leans to its own band.
            let gain_low = band_gain(peak_low, ref_low, s.attack * 0.4, s.sustain, s.punch);
            let gain_high = band_gain(peak_high, ref_high, s.attack, s.sustain * 0.4, s.punch);
            let wet = low * gain_low + high * gain_high;
            ret[n] = flush_denormal((x * (1.0 - s.mix) + wet * s.mix) * s.gain);
        }
    }
}

/// The continuous parameters, smoothed once per block.
struct Smooth {
    attack: Smoothed,
    sustain: Smoothed,
    punch: Smoothed,
    split: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            attack: Smoothed::new(50.0),
            sustain: Smoothed::new(50.0),
            punch: Smoothed::new(50.0),
            split: Smoothed::new(1_000.0),
            mix: Smoothed::new(1.0),
            output: Smoothed::new(1.0),
        };
        for x in [&mut s.attack, &mut s.sustain, &mut s.punch, &mut s.split, &mut s.mix, &mut s.output] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.attack.set_target(values.get_f32(P_ATTACK));
        self.sustain.set_target(values.get_f32(P_SUSTAIN));
        self.punch.set_target(values.get_f32(P_PUNCH));
        self.split.set_target(values.get_f32(P_SPLIT));
        self.mix.set_target(values.get_f32(P_MIX) / 100.0);
        self.output.set_target(db_to_gain(values.get_f32(P_OUTPUT)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_core::buffer::PlanarBuffer;

    const RATE: f32 = 48_000.0;
    const BLOCK: usize = 256;

    fn impact() -> (Impact, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (Impact::new(RATE, BLOCK, 1, values.clone()), values)
    }

    fn run(e: &mut Impact, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(input.len());
        for chunk in input.chunks(BLOCK) {
            let n = chunk.len();
            let mut sends = PlanarBuffer::new(1, n);
            let mut rets = PlanarBuffer::new(1, n);
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(chunk);
            e.process(BusIo::new(&sends, 0, &mut rets, 0, 1)).unwrap();
            out.extend_from_slice(rets.channel(0));
        }
        out
    }

    /// Two channels at once, as a stereo bus runs them.
    fn run_stereo(e: &mut Impact, left: &[f32], right: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let (mut out_l, mut out_r) = (Vec::with_capacity(left.len()), Vec::with_capacity(right.len()));
        for (cl, cr) in left.chunks(BLOCK).zip(right.chunks(BLOCK)) {
            let n = cl.len();
            let mut sends = PlanarBuffer::new(2, n);
            let mut rets = PlanarBuffer::new(2, n);
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(cl);
            sends.channel_mut(1).copy_from_slice(cr);
            e.process(BusIo::new(&sends, 0, &mut rets, 0, 2)).unwrap();
            out_l.extend_from_slice(rets.channel(0));
            out_r.extend_from_slice(rets.channel(1));
        }
        (out_l, out_r)
    }

    fn sine(hz: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (std::f32::consts::TAU * hz * i as f32 / RATE).sin()).collect()
    }

    fn noise(n: usize) -> Vec<f32> {
        let mut state = 0x1234_5678u32;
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

    #[test]
    fn an_impulse_is_boosted_while_a_sustained_tone_is_left_alone() {
        // An impulse: the hit path lifts its attack.
        let (mut e, values) = impact();
        values.set(P_ATTACK, 100.0).unwrap();
        values.set(P_PUNCH, 100.0).unwrap();
        let mut input = vec![0.0; 24_000];
        input[1000] = 1.0;
        let out = run(&mut e, &input);
        let peak = out[990..1100].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak > 1.2, "the impulse's attack is boosted: {peak}");

        // A steady tone: after the follower settles, the level is unchanged.
        let (mut e, values) = impact();
        values.set(P_ATTACK, 100.0).unwrap();
        values.set(P_SUSTAIN, 100.0).unwrap();
        values.set(P_PUNCH, 100.0).unwrap();
        let input = sine(220.0, 96_000);
        let out = run(&mut e, &input);
        let before = rms(&input[48_000..]);
        let after = rms(&out[48_000..]);
        let db = 20.0 * (after / before).log10();
        assert!(db.abs() < 1.0, "a sustained tone is left alone: {db:+.2} dB");
    }

    #[test]
    fn extreme_settings_stay_bounded_and_finite() {
        let (mut e, values) = impact();
        for (p, v) in [
            (P_ATTACK, 100.0),
            (P_SUSTAIN, 100.0),
            (P_PUNCH, 100.0),
            (P_SPLIT, 10_000.0),
            (P_MIX, 100.0),
            (P_OUTPUT, 12.0),
        ] {
            values.set(p, v).unwrap();
        }
        let out = run(&mut e, &noise(48_000 * 2));
        assert!(out.iter().all(|x| x.is_finite()), "no NaN or infinity escapes");
        let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak < 40.0, "peak {peak}");
        // The other corner: cutting everything, low split.
        for (p, v) in [(P_ATTACK, 0.0), (P_SUSTAIN, 0.0), (P_SPLIT, 100.0), (P_OUTPUT, -24.0)] {
            values.set(p, v).unwrap();
        }
        let out = run(&mut e, &noise(48_000));
        assert!(out.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn a_non_finite_input_does_not_poison_the_envelopes() {
        let (mut e, _values) = impact();
        let mut input = noise(24_000);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let out = run(&mut e, &input);
        assert!(out.iter().all(|x| x.is_finite()), "no NaN or infinity escapes");
        assert!(rms(&out[4096..]) > 0.0, "the effect recovers");
    }

    #[test]
    fn state_round_trips_through_cfb2() {
        let (mut one, _p) = make(RATE as f64, BLOCK, 1);
        one.set_param(P_ATTACK, 80.0).unwrap();
        one.set_param(P_SPLIT, 2_500.0).unwrap();
        let state = one.save_state();
        assert_eq!(&state[..4], b"CFB2");
        let (mut two, _q) = make(RATE as f64, BLOCK, 1);
        two.load_state(&state).unwrap();
        assert_eq!(two.params(), one.params());
        assert!(two.load_state(b"junk").is_err());
    }

    /// A hit in one channel must not move the other: the envelopes are per
    /// channel, so the stereo image does not shift.
    #[test]
    fn a_hit_in_one_channel_does_not_shift_the_other() {
        let values = Arc::new(ParamValues::new(PARAMS));
        for (p, v) in [(P_ATTACK, 100.0), (P_SUSTAIN, 0.0), (P_PUNCH, 100.0)] {
            values.set(p, v).unwrap();
        }
        let mut hit = vec![0.0; 24_000];
        hit[1000] = 1.0;
        let quiet = vec![0.0; 24_000];
        let tone = sine(220.0, 24_000);
        let (mut one, mut two) =
            (Impact::new(RATE, BLOCK, 2, values.clone()), Impact::new(RATE, BLOCK, 2, values.clone()));
        let (left, right_with_hit) = run_stereo(&mut one, &hit, &tone);
        let (_, right_without) = run_stereo(&mut two, &quiet, &tone);
        assert_eq!(right_with_hit, right_without, "the left hit moves the right channel");
        let peak = left[990..1100].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak > 1.2, "the hit is boosted: {peak}");
    }

    /// CFB2 carries parameters only: loading one keeps the running DSP state
    /// (filter memory and the four envelope followers) exactly as it was.
    #[test]
    fn a_state_load_keeps_the_envelopes() {
        let values = Arc::new(ParamValues::new(PARAMS));
        let mut e = Impact::new(RATE, BLOCK, 1, values.clone());
        let mut instance = Instance::new(NAME, DISPLAY, VENDOR, 0, values.clone());
        run(&mut e, &noise(8_192));
        let c = &e.channels[0];
        let before = (c.low, c.peak_low, c.ref_low, c.peak_high, c.ref_high);
        let state = instance.save_state();
        values.set(P_ATTACK, 10.0).unwrap();
        instance.load_state(&state).unwrap();
        let c = &e.channels[0];
        assert_eq!(
            before,
            (c.low, c.peak_low, c.ref_low, c.peak_high, c.ref_high),
            "a state load resets the envelopes"
        );
    }
}
