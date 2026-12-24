//! CHOIR OF ONE: an eight-voice ensemble that turns one singer into a choir.
//!
//! Each voice is its own singer, not a copy of one LFO: every voice has a
//! different LFO rate, a golden-ratio phase offset, its own slow random drift,
//! its own timing offset and its own formant centre. The voices read one
//! preallocated delay line fractionally, so the modulation is continuous (no
//! zipper noise), and each voice's formant is a zero-delay state-variable
//! bandpass whose centre moves with `Formant`. `Voices` fades singers in and
//! out through per-voice gains, and the wet level is normalized so the choir
//! does not get louder as it grows.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, DelayLine, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{db_to_gain, read_frac};
use crate::EffectInfo;

pub(crate) const NAME: &str = "choir-of-one";
const DISPLAY: &str = "Choir of One";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "An eight-voice ensemble: every voice drifts, times and formants independently, so one singer becomes a choir";

// Parameter ids, in the order PARAMS lists them.
const P_VOICES: u32 = 0;
const P_DRIFT: u32 = 1;
const P_FORMANT: u32 = 2;
const P_SPREAD: u32 = 3;
const P_RATE: u32 = 4;
const P_MIX: u32 = 5;
const P_OUTPUT: u32 = 6;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // How many singers.
    ParamSpec::stepped(P_VOICES, "Voices", 1.0, 8.0, 8.0),
    // How independently each voice wanders off pitch and time.
    ParamSpec::new(P_DRIFT, "Drift", 0.0, 100.0, 50.0).unit("%"),
    // How strongly each voice is a formant band, spread across the spectrum.
    ParamSpec::new(P_FORMANT, "Formant", 0.0, 100.0, 50.0).unit("%"),
    // Stereo width: how differently the channels modulate.
    ParamSpec::new(P_SPREAD, "Spread", 0.0, 100.0, 70.0).unit("%"),
    // The ensemble's base wobble speed.
    ParamSpec::new(P_RATE, "Rate", 0.0, 8.0, 0.6).unit("Hz"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 50.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// The most singers one choir holds.
pub(crate) const MAX_VOICES: usize = 8;
/// The centre of the chorus delay, in seconds.
pub(crate) const BASE_DELAY_S: f32 = 0.012;
/// How far the wobble sweeps around it.
pub(crate) const DEPTH_S: f32 = 0.003;
/// How far the slow drift wanders.
const DRIFT_S: f32 = 0.004;
/// The longest delay any voice reads.
const MAX_DELAY_S: f32 = 0.024;
/// How long a drift target holds before a new one is drawn, in seconds.
const WANDER_S: f32 = 0.05;
/// Per-voice detune: no two voices share a rate.
pub(crate) const DETUNE: [f32; MAX_VOICES] = [1.0, 1.037, 0.966, 1.071, 0.941, 1.017, 0.988, 1.053];
/// Per-voice phase offsets: the golden ratio, wrapped.
pub(crate) const PHASE_OFFSET: [f32; MAX_VOICES] = [0.0, 0.618, 0.236, 0.854, 0.472, 0.090, 0.708, 0.326];
/// Per-voice formant offsets, -1..1 (voice 0 sits at the centre).
pub(crate) const FORMANT_OFFSET: [f32; MAX_VOICES] = [0.0, -0.7, 0.7, -0.35, 0.35, -0.9, 0.9, -0.5];
/// Per-voice timing offsets, in seconds.
pub(crate) const TIMING_OFFSET: [f32; MAX_VOICES] = [0.0, 0.0021, 0.0013, 0.0034, 0.0007, 0.0028, 0.0018, 0.0039];
/// The formant filter's damping (Q ≈ 3).
const FORMANT_K: f32 = 0.35;
/// How far voices spread around the formant centre at full Formant.
pub(crate) const FORMANT_SPREAD: f32 = 0.6;
/// A hard bound on every filter state.
const LIMIT: f32 = 64.0;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const CHOIR_OF_ONE: EffectInfo = EffectInfo {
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
    let effect = ChoirOfOne::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The effect itself: one eight-voice choir per bus channel.
pub struct ChoirOfOne {
    rate: f32,
    block: usize,
    values: Arc<ParamValues>,
    channels: Vec<Channel>,
    smooth: Smooth,
}

impl ChoirOfOne {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let block = block.max(1);
        let cap = (MAX_DELAY_S * rate) as usize + block + 8;
        let channels = (0..channels.max(1)).map(|index| Channel::new(index, cap)).collect();
        ChoirOfOne { rate, block, values, channels, smooth: Smooth::new(rate) }
    }

    /// Reads the parameters once per block and derives every coefficient.
    fn settings(&mut self, frames: usize) -> Settings {
        self.smooth.target(&self.values);
        let rate_hz = self.smooth.rate.advance(frames).max(0.0);
        let drift = self.smooth.drift.advance(frames).clamp(0.0, 100.0) / 100.0;
        let formant = self.smooth.formant.advance(frames).clamp(0.0, 100.0) / 100.0;
        let spread = self.smooth.spread.advance(frames).clamp(0.0, 100.0) / 100.0;
        let mix = self.smooth.mix.advance(frames).clamp(0.0, 100.0) / 100.0;
        let gain = self.smooth.output.advance(frames);
        let voices = (self.values.get(P_VOICES).round().max(1.0) as usize).min(MAX_VOICES);
        let base_hz = 300.0 * 10f32.powf(formant);
        let max_hz = (self.rate * 0.45).max(40.0);
        let mut svf = [SvfCoeffs::default(); MAX_VOICES];
        for (k, coeffs) in svf.iter_mut().enumerate() {
            // Each voice sings a slightly different vowel: its formant centre
            // sits elsewhere in the spectrum.
            let fc = (base_hz * (1.0 + FORMANT_SPREAD * formant * FORMANT_OFFSET[k])).clamp(40.0, max_hz);
            let g = (PI * fc / self.rate).tan().clamp(0.0, 10.0);
            let a1 = 1.0 / (1.0 + g * (g + FORMANT_K));
            *coeffs = SvfCoeffs { g, a1, a2: g * a1 };
        }
        Settings {
            rate_hz,
            drift,
            formant,
            spread,
            mix,
            gain,
            voices,
            svf,
            wander_coeff: one_pole(1.0 / (WANDER_S * 2.0), self.rate),
            gain_coeff: one_pole(1.0 / 0.01, self.rate),
            level_coeff: one_pole(1.0 / 0.01, self.rate),
        }
    }
}

impl Processor for ChoirOfOne {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        let s = self.settings(frames);
        for c in 0..channels.min(self.channels.len()) {
            let (send, ret) = io.split(c);
            self.channels[c].process(send, ret, &s, self.rate);
        }
        Ok(())
    }
}

/// A one-pole coefficient for a time constant of `seconds`.
fn one_pole(seconds: f32, rate: f32) -> f32 {
    if seconds <= 0.0 || rate <= 0.0 {
        return 1.0;
    }
    (1.0 - (-1.0 / (seconds * rate)).exp()).clamp(0.0, 1.0)
}

/// The per-block parameter snapshot shared by the channels.
#[derive(Clone, Copy)]
struct Settings {
    rate_hz: f32,
    drift: f32,
    formant: f32,
    spread: f32,
    mix: f32,
    gain: f32,
    voices: usize,
    svf: [SvfCoeffs; MAX_VOICES],
    wander_coeff: f32,
    gain_coeff: f32,
    level_coeff: f32,
}

/// One channel's eight singers and their delay line.
struct Channel {
    index: usize,
    line: DelayLine,
    voices: [Voice; MAX_VOICES],
    /// The smoothed 1/sqrt(voices) wet normalization.
    level: f32,
    /// Counts samples since the last drift target.
    tick: usize,
}

impl Channel {
    fn new(index: usize, cap: usize) -> Self {
        let mut line = DelayLine::new(cap);
        // Keep the line full so every fractional read has a neighbour.
        for _ in 0..cap {
            line.push(0.0);
        }
        Channel { index, line, voices: std::array::from_fn(|k| Voice::new(k, index)), level: 1.0, tick: 0 }
    }

    fn process(&mut self, send: &[f32], ret: &mut [f32], s: &Settings, rate: f32) {
        let wander_period = (WANDER_S * rate) as usize;
        let level_target = 1.0 / (s.voices as f32).sqrt();
        for (n, x) in send.iter().enumerate() {
            let x = if x.is_finite() { *x } else { 0.0 };
            self.line.push(x);
            self.tick += 1;
            let new_target = wander_period > 0 && self.tick.is_multiple_of(wander_period);
            self.level = flush_denormal(self.level + (level_target - self.level) * s.level_coeff);
            let mut sum = 0.0;
            for (k, v) in self.voices.iter_mut().enumerate() {
                v.tick(k, s, rate, self.index, new_target);
                let active = if k < s.voices { 1.0 } else { 0.0 };
                v.gain = flush_denormal(v.gain + (active - v.gain) * s.gain_coeff);
                let delay = v.delay.clamp(2.0, self.line.capacity() as f32 - 2.0);
                let dry = read_frac(&self.line, delay);
                let band = v.svf.band(dry, &s.svf[k]);
                let y = dry + (band - dry) * s.formant;
                sum += y * v.gain;
            }
            let wet = sum * self.level;
            ret[n] = flush_denormal((x * (1.0 - s.mix) + wet * s.mix) * s.gain);
        }
    }
}

/// One singer's modulation and formant filter.
struct Voice {
    phase: f32,
    /// The slow drift's current value, -1..1.
    wander: f32,
    /// Where the drift is heading.
    target: f32,
    /// The voice's own random stream.
    seed: u32,
    /// Last sample's read delay (also what the tests inspect).
    delay: f32,
    /// Fade-in/out gain, so Voices never clicks.
    gain: f32,
    svf: Svf,
}

impl Voice {
    fn new(k: usize, channel: usize) -> Self {
        // The voice's seed mixes in its channel too: two channels singing the
        // same voice must not share one drift stream, or the stereo image is
        // an illusion.
        let seed =
            0x9e37_79b9 ^ (k as u32 + 1).wrapping_mul(0x85eb_ca6b) ^ (channel as u32 + 1).wrapping_mul(0xc2b2_ae35);
        Voice {
            phase: 0.0,
            wander: 0.0,
            target: 0.0,
            seed,
            delay: 0.0,
            gain: if k == 0 { 1.0 } else { 0.0 },
            svf: Svf::default(),
        }
    }

    /// Advances one sample of modulation and stores this sample's delay.
    fn tick(&mut self, k: usize, s: &Settings, rate: f32, channel: usize, new_target: bool) {
        if new_target {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 17;
            self.seed ^= self.seed << 5;
            self.target = (self.seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
        }
        self.wander += (self.target - self.wander) * s.wander_coeff;
        let detune = 1.0 + s.drift * (DETUNE[k] - 1.0) * 4.0;
        let phase_step = s.rate_hz * detune.clamp(0.25, 4.0) / rate;
        self.phase = (self.phase + phase_step).fract();
        let lfo = (TAU * (self.phase + PHASE_OFFSET[k] + s.spread * 0.5 * channel as f32)).sin();
        self.delay = BASE_DELAY_S * rate
            + TIMING_OFFSET[k] * rate
            + DEPTH_S * rate * lfo
            + DRIFT_S * rate * s.drift * self.wander;
    }
}

/// The formant bandpass's state (a zero-delay state-variable filter).
#[derive(Default, Clone, Copy)]
struct Svf {
    ic1: f32,
    ic2: f32,
}

impl Svf {
    /// One sample of the bandpass output, normalized to unity at the centre and
    /// NaN-guarded at the extremes.
    fn band(&mut self, x: f32, c: &SvfCoeffs) -> f32 {
        let v3 = x - self.ic2;
        let v1 = c.a1 * self.ic1 + c.a2 * v3;
        let v2 = self.ic2 + c.g * v1;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        if !self.ic1.is_finite() {
            self.ic1 = 0.0;
        }
        if !self.ic2.is_finite() {
            self.ic2 = 0.0;
        }
        // Flush the state, not just the output: subnormal filter states keep
        // the choir slow long after the singers stop.
        self.ic1 = flush_denormal(self.ic1.clamp(-LIMIT, LIMIT));
        self.ic2 = flush_denormal(self.ic2.clamp(-LIMIT, LIMIT));
        v1 * FORMANT_K
    }
}

/// A voice's filter coefficients for this block.
#[derive(Default, Clone, Copy)]
struct SvfCoeffs {
    g: f32,
    a1: f32,
    a2: f32,
}

/// The continuous parameters, smoothed per block.
struct Smooth {
    rate: Smoothed,
    drift: Smoothed,
    formant: Smoothed,
    spread: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            rate: Smoothed::new(0.6),
            drift: Smoothed::new(50.0),
            formant: Smoothed::new(50.0),
            spread: Smoothed::new(70.0),
            mix: Smoothed::new(50.0),
            output: Smoothed::new(1.0),
        };
        for x in [&mut s.rate, &mut s.drift, &mut s.formant, &mut s.spread, &mut s.mix, &mut s.output] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.rate.set_target(values.get_f32(P_RATE));
        self.drift.set_target(values.get_f32(P_DRIFT));
        self.formant.set_target(values.get_f32(P_FORMANT));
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

    fn choir() -> (ChoirOfOne, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (ChoirOfOne::new(RATE, BLOCK, 2, values.clone()), values)
    }

    fn run(e: &mut ChoirOfOne, input: &[f32]) -> Vec<f32> {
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

    fn sine(hz: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (TAU * hz * i as f32 / RATE).sin()).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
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

    fn max_step(x: &[f32]) -> f32 {
        x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
    }

    fn run_stereo(e: &mut ChoirOfOne, input: &[f32]) -> (Vec<f32>, Vec<f32>) {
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

    /// Each channel's voices must drift on their own random stream; sharing
    /// one stream per voice makes the stereo image fake.
    #[test]
    fn each_channel_drifts_on_its_own() {
        let (mut e, values) = choir();
        values.set(P_DRIFT, 100.0).unwrap();
        run(&mut e, &noise(9_600));
        let mut differs = 0;
        for k in 0..MAX_VOICES {
            if (e.channels[0].voices[k].wander - e.channels[1].voices[k].wander).abs() > 1.0e-3 {
                differs += 1;
            }
        }
        assert!(differs >= MAX_VOICES / 2, "the channels share their drift: {differs} voices differ");
    }

    /// Spread pushes the channels apart, so their outputs are not a copy of
    /// one another.
    #[test]
    fn spread_decorrelates_the_channels() {
        let (mut e, values) = choir();
        values.set(P_SPREAD, 100.0).unwrap();
        values.set(P_MIX, 100.0).unwrap();
        let input = noise(24_000);
        let (left, right) = run_stereo(&mut e, &input);
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        let corr = dot(&left, &right) / (dot(&left, &left) * dot(&right, &right)).sqrt().max(1.0e-12);
        assert!(corr < 0.9, "the channels are one signal: correlation {corr}");
    }

    /// Voices and Rate are smoothed: changing them while the choir sings must
    /// not step the output.
    #[test]
    fn voice_and_rate_changes_do_not_click() {
        let (mut e, values) = choir();
        values.set(P_VOICES, 1.0).unwrap();
        values.set(P_RATE, 2.0).unwrap();
        values.set(P_MIX, 100.0).unwrap();
        let input = sine(300.0, 24_000);
        let before = run(&mut e, &input);
        let steady = max_step(&before[12_000..]);
        values.set(P_VOICES, 8.0).unwrap();
        let voices = run(&mut e, &input[..4_800]);
        assert!(max_step(&voices) < steady * 4.0, "a Voices change clicks: {} vs {steady}", max_step(&voices));
        values.set(P_RATE, 8.0).unwrap();
        let rate = run(&mut e, &input[..4_800]);
        assert!(max_step(&rate) < steady * 4.0, "a Rate change clicks: {} vs {steady}", max_step(&rate));
    }

    /// Subnormal state is flushed at the source, not left to slow the filters
    /// down after the sound has gone.
    #[test]
    fn subnormal_state_is_flushed() {
        let (mut e, values) = choir();
        values.set(P_VOICES, 1.0).unwrap();
        e.channels[0].voices[0].svf.ic1 = 1.0e-30;
        e.channels[0].voices[0].svf.ic2 = -1.0e-30;
        e.channels[0].voices[1].gain = 1.0e-30;
        run(&mut e, &vec![0.0; 256]);
        assert_eq!(e.channels[0].voices[0].svf.ic1, 0.0);
        assert_eq!(e.channels[0].voices[0].svf.ic2, 0.0);
        assert_eq!(e.channels[0].voices[1].gain, 0.0);
    }

    /// Eight copies of one LFO would share a phase, a rate and a random
    /// stream; real voices do not.
    #[test]
    fn the_voices_are_decorrelated() {
        let (mut e, _values) = choir();
        run(&mut e, &noise(4800));
        let voices = &e.channels[0].voices;
        let lfo_arg = |k: usize| (voices[k].phase + PHASE_OFFSET[k]).rem_euclid(1.0);
        for i in 0..MAX_VOICES {
            for j in i + 1..MAX_VOICES {
                assert!((DETUNE[i] - DETUNE[j]).abs() > 1.0e-3, "voices {i} and {j} share a rate");
                let d = (lfo_arg(i) - lfo_arg(j)).abs();
                assert!(d.min(1.0 - d) > 1.0e-3, "voices {i} and {j} share a phase");
                assert_ne!(voices[i].seed, voices[j].seed, "voices {i} and {j} share a drift stream");
                assert!((voices[i].delay - voices[j].delay).abs() > 1.0, "voices {i} and {j} share a timing");
            }
        }
    }

    /// One voice, fully formant, is a bandpass at its centre: a tone there
    /// passes, one an octave and a half below does not.
    #[test]
    fn the_formant_is_a_band_around_its_centre() {
        let pass = |hz: f32| {
            let (mut e, values) = choir();
            values.set(P_VOICES, 1.0).unwrap();
            values.set(P_FORMANT, 100.0).unwrap();
            values.set(P_DRIFT, 0.0).unwrap();
            values.set(P_RATE, 0.0).unwrap();
            values.set(P_SPREAD, 0.0).unwrap();
            values.set(P_MIX, 100.0).unwrap();
            let out = run(&mut e, &sine(hz, 24_000));
            rms(&out[12_000..])
        };
        let at_centre = pass(3000.0);
        let below = pass(750.0);
        assert!(at_centre > below * 3.0, "centre {at_centre} vs below {below}");
    }

    /// Changing Voices must fade singers in, not step them.
    #[test]
    fn a_voice_change_fades_instead_of_stepping() {
        let (mut e, values) = choir();
        values.set(P_VOICES, 1.0).unwrap();
        run(&mut e, &noise(2048));
        assert_eq!(e.channels[0].voices[7].gain, 0.0, "voice 8 is off");
        values.set(P_VOICES, 8.0).unwrap();
        run(&mut e, &noise(256));
        let gain = e.channels[0].voices[7].gain;
        assert!(gain > 0.0 && gain < 0.5, "voice 8 fades in: {gain}");
    }

    #[test]
    fn a_non_finite_input_does_not_poison_the_choir() {
        let (mut e, _values) = choir();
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
        one.set_param(P_VOICES, 3.0).unwrap();
        one.set_param(P_FORMANT, 80.0).unwrap();
        let state = one.save_state();
        assert_eq!(&state[..4], b"CFB2");
        let (mut two, _q) = make(RATE as f64, BLOCK, 2);
        two.load_state(&state).unwrap();
        let params = two.params();
        assert_eq!(params[P_VOICES as usize].value, 3.0);
        assert_eq!(params[P_FORMANT as usize].value, 80.0);
        assert!(two.load_state(b"junk").is_err());
    }
}
