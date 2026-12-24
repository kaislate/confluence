//! MORPHING LADDER: a zero-delay-feedback ladder that morphs lowpass ->
//! bandpass -> highpass -> notch, with a circuit-bend mode.
//!
//! Four one-pole TPT stages sit in a feedback loop. The loop is solved
//! implicitly each sample (the ladder's zero-delay feedback), so resonance is
//! exact rather than a sample late, and the loop's saturation bounds it. The
//! four stage taps are combined into the classic modes: 24 dB lowpass, 2-pole
//! bandpass, 24 dB highpass and a true notch that cancels exactly at the
//! cutoff. `Morph` crossfades between them with a smoothstep, so the filter
//! slides continuously from one mode to the next.
//!
//! `Bend` is the circuit-bend mode: it raises the feedback past the stable
//! ladder's limit and twists the feedback phase with the stage difference,
//! while a slow wobble moves the cutoff. The loop saturates, so the result
//! self-oscillates musically instead of blowing up; every state is clamped and
//! NaN-guarded.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{db_to_gain, soft_clip};
use crate::EffectInfo;

pub(crate) const NAME: &str = "morphing-ladder";
const DISPLAY: &str = "Morphing Ladder";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A zero-delay-feedback ladder morphing lowpass, bandpass, highpass and notch, with a bounded circuit-bend mode";

// Parameter ids, in the order PARAMS lists them.
const P_CUTOFF: u32 = 0;
const P_RESONANCE: u32 = 1;
const P_MORPH: u32 = 2;
const P_DRIVE: u32 = 3;
const P_BEND: u32 = 4;
const P_MIX: u32 = 5;
const P_OUTPUT: u32 = 6;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // Where the ladder turns over.
    ParamSpec::new(P_CUTOFF, "Cutoff", 20.0, 20_000.0, 1_000.0).unit("Hz"),
    // Feedback around the ladder: the resonant peak at the cutoff.
    ParamSpec::new(P_RESONANCE, "Resonance", 0.0, 100.0, 30.0).unit("%"),
    // 0 lowpass, 33 bandpass, 66 highpass, 100 notch.
    ParamSpec::new(P_MORPH, "Morph", 0.0, 100.0, 0.0).unit("%"),
    // How hard the ladder is driven before it saturates.
    ParamSpec::new(P_DRIVE, "Drive", 0.0, 100.0, 20.0).unit("%"),
    // Pushes the ladder into controlled self-oscillation.
    ParamSpec::new(P_BEND, "Bend", 0.0, 100.0, 0.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// A hard bound on every ladder state.
const LIMIT: f32 = 64.0;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const MORPHING_LADDER: EffectInfo = EffectInfo {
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
    let effect = MorphingLadder::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The effect itself: one ladder per bus channel.
pub struct MorphingLadder {
    rate: f32,
    block: usize,
    values: Arc<ParamValues>,
    channels: Vec<Channel>,
    smooth: Smooth,
    /// The circuit-bend cutoff wobble's phase, in cycles.
    bend_phase: f32,
}

impl MorphingLadder {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let block = block.max(1);
        MorphingLadder {
            rate,
            block,
            values,
            channels: (0..channels.max(1)).map(|_| Channel::default()).collect(),
            smooth: Smooth::new(rate),
            bend_phase: 0.0,
        }
    }

    /// Smooths every parameter one sample further and derives the ladder's
    /// coefficients.
    fn settings(&mut self) -> Settings {
        let cutoff = self.smooth.cutoff.step();
        let resonance = self.smooth.resonance.step();
        let morph = self.smooth.morph.step();
        let drive = self.smooth.drive.step();
        let bend = self.smooth.bend.step();
        let mix = self.smooth.mix.step();
        let gain = self.smooth.output.step();
        let bend = (bend / 100.0).clamp(0.0, 1.0);
        // The bend wobbles the cutoff slowly, so its instability sings rather
        // than sitting on one frequency.
        self.bend_phase = (self.bend_phase + 0.3 / self.rate).fract();
        let wobble = (TAU * self.bend_phase).sin();
        let max_hz = (self.rate * 0.45).max(20.0);
        let fc = (cutoff * (1.0 + bend * 0.3 * wobble)).clamp(20.0, max_hz);
        let g = (PI * fc / self.rate).tan().clamp(0.0, 20.0);
        let r = (resonance / 100.0).clamp(0.0, 1.0);
        Settings {
            g,
            k: 3.95 * r.powf(0.75) + bend * 1.2,
            morph: (morph / 100.0).clamp(0.0, 1.0),
            drive: 1.0 + drive * 0.15,
            bend,
            mix: (mix / 100.0).clamp(0.0, 1.0),
            gain,
        }
    }
}

impl Processor for MorphingLadder {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        self.smooth.target(&self.values);
        for n in 0..frames {
            let s = self.settings();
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
    /// The TPT prewarp, tan(π·fc/rate).
    g: f32,
    /// The feedback amount (4 is the linear ladder's edge).
    k: f32,
    /// 0 lowpass, 1/3 bandpass, 2/3 highpass, 1 notch.
    morph: f32,
    drive: f32,
    bend: f32,
    mix: f32,
    gain: f32,
}

/// One channel's four ladder states.
#[derive(Default)]
struct Channel {
    s1: f32,
    s2: f32,
    s3: f32,
    s4: f32,
}

impl Channel {
    fn tick(&mut self, input: f32, out: &mut f32, s: &Settings) {
        let x = if input.is_finite() { input } else { 0.0 };
        let driven = soft_clip(x * s.drive);
        let big_g = s.g / (1.0 + s.g);
        let g2 = big_g * big_g;
        let g3 = g2 * big_g;
        let g4 = g2 * g2;
        // Each TPT stage passes (1−G) of its state on, so the stages' output
        // at this instant is (1−G)·(G³s1 + G²s2 + G·s3 + s4). The feedback
        // solve needs that true output, not the states scaled up by 1/(1−G):
        // at high cutoff the unweighted sum would feed back far too much.
        let state_out = (1.0 - big_g) * (self.s1 * g3 + self.s2 * g2 + self.s3 * big_g + self.s4);
        // Circuit bend: a phase twist that mixes the stage difference into the
        // feedback, pushing the loop past its stable limit. It is scaled with
        // the state term so the bend keeps its character at every cutoff.
        let twisted = state_out + (1.0 - big_g) * s.bend * 0.1 * (self.s3 - self.s4);
        let feedback = s.k * soft_clip(twisted);
        let u = (driven - feedback) / (1.0 + s.k * g4);

        let y1 = tpt(&mut self.s1, u, big_g);
        let y2 = tpt(&mut self.s2, y1, big_g);
        let y3 = tpt(&mut self.s3, y2, big_g);
        let y4 = tpt(&mut self.s4, y3, big_g);

        let lp = y4;
        let bp = 2.0 * (y1 - y2);
        // The highpass and notch are built from the ladder's input `u` (what
        // the stages see), not from `driven`: they are exact only when the
        // solve is exact, and `u` already includes the saturated feedback.
        let hp = u - 4.0 * y1 + 6.0 * y2 - 4.0 * y3 + y4;
        // The notch numerator cancels at the cutoff and is unity at DC and
        // Nyquist.
        let notch = u - 2.0 * (y1 - y2);
        let wet = morph(lp, bp, hp, notch, s.morph);
        *out = flush_denormal((x * (1.0 - s.mix) + wet * s.mix) * s.gain);
    }
}

/// One TPT one-pole: returns the lowpass output, clamped and NaN-guarded.
fn tpt(state: &mut f32, x: f32, big_g: f32) -> f32 {
    let v = (x - *state) * big_g;
    let y = (v + *state).clamp(-LIMIT, LIMIT);
    let next = (y + v).clamp(-LIMIT, LIMIT);
    // Flush the state itself, not just the output: subnormal stage states keep
    // the feedback loop slow long after the sound has gone.
    *state = if next.is_finite() { flush_denormal(next) } else { 0.0 };
    y
}

/// Blends the four modes with a smoothstep at positions 0, 1/3, 2/3 and 1.
pub(crate) fn morph(lp: f32, bp: f32, hp: f32, notch: f32, amount: f32) -> f32 {
    let m = amount.clamp(0.0, 1.0) * 3.0;
    let i = (m.floor() as usize).min(2);
    let t = m - i as f32;
    let t = t * t * (3.0 - 2.0 * t);
    let modes = [lp, bp, hp, notch];
    modes[i] + (modes[i + 1] - modes[i]) * t
}

/// The continuous parameters, smoothed per sample.
struct Smooth {
    cutoff: Smoothed,
    resonance: Smoothed,
    morph: Smoothed,
    drive: Smoothed,
    bend: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            cutoff: Smoothed::new(1_000.0),
            resonance: Smoothed::new(30.0),
            morph: Smoothed::new(0.0),
            drive: Smoothed::new(20.0),
            bend: Smoothed::new(0.0),
            mix: Smoothed::new(100.0),
            output: Smoothed::new(1.0),
        };
        for x in [&mut s.cutoff, &mut s.resonance, &mut s.morph, &mut s.drive, &mut s.bend, &mut s.mix, &mut s.output] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.cutoff.set_target(values.get_f32(P_CUTOFF));
        self.resonance.set_target(values.get_f32(P_RESONANCE));
        self.morph.set_target(values.get_f32(P_MORPH));
        self.drive.set_target(values.get_f32(P_DRIVE));
        self.bend.set_target(values.get_f32(P_BEND));
        self.mix.set_target(values.get_f32(P_MIX));
        self.output.set_target(db_to_gain(values.get_f32(P_OUTPUT)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_core::buffer::PlanarBuffer;
    use confluence_core::dsp::{Complex, Fft};

    const RATE: f32 = 48_000.0;
    const BLOCK: usize = 256;

    fn ladder() -> (MorphingLadder, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (MorphingLadder::new(RATE, BLOCK, 2, values.clone()), values)
    }

    fn run(e: &mut MorphingLadder, input: &[f32]) -> Vec<f32> {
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

    fn sine(hz: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (TAU * hz * i as f32 / RATE).sin()).collect()
    }

    /// Average energy in `lo..hi` Hz (2048-point periodograms).
    fn band_energy(x: &[f32], lo: f32, hi: f32) -> f32 {
        const N: usize = 2048;
        let mut fft = Fft::new(N);
        let mut buf = vec![0.0f32; N];
        let mut spec = vec![Complex::default(); N];
        let bin = |hz: f32| (hz * N as f32 / RATE) as usize;
        let mut total = 0.0;
        let mut chunks = 0;
        for chunk in x.chunks_exact(N) {
            buf.copy_from_slice(chunk);
            fft.forward_real(&buf, &mut spec);
            total += (bin(lo)..bin(hi)).map(|k| spec[k].norm_sqr()).sum::<f32>();
            chunks += 1;
        }
        total / chunks.max(1) as f32
    }

    fn settled(morph: f64, resonance: f64) -> Vec<f32> {
        let (mut e, values) = ladder();
        values.set(P_CUTOFF, 1_000.0).unwrap();
        values.set(P_RESONANCE, resonance).unwrap();
        values.set(P_MORPH, morph).unwrap();
        let out = run(&mut e, &noise(48_000));
        out[16_000..].to_vec()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// Resonance lifts the band around the cutoff, at every cutoff: the
    /// states feed back at their true (1−G)-weighted size, not 1/(1−G) too
    /// large.
    #[test]
    fn resonance_boosts_the_cutoff_band_at_every_cutoff() {
        for cutoff in [200.0f32, 1_000.0, 5_000.0] {
            let band = |resonance: f64| {
                let (mut e, values) = ladder();
                values.set(P_CUTOFF, cutoff as f64).unwrap();
                values.set(P_RESONANCE, resonance).unwrap();
                let out = run(&mut e, &noise(48_000));
                band_energy(&out[16_000..], cutoff * 0.8, cutoff * 1.25)
            };
            let low = band(30.0);
            let high = band(100.0);
            assert!(high > low * 2.0, "cutoff {cutoff}: res 100 {high} vs res 30 {low}");
        }
    }

    /// Full resonance is the edge of stability, not past it: once the input
    /// stops the tail must decay away instead of self-oscillating. The state
    /// must not be left as subnormal dust either.
    #[test]
    fn maximum_resonance_decays_to_silence() {
        for cutoff in [200.0f32, 1_000.0, 5_000.0, 10_000.0] {
            let (mut e, values) = ladder();
            values.set(P_CUTOFF, cutoff as f64).unwrap();
            values.set(P_RESONANCE, 100.0).unwrap();
            run(&mut e, &noise(48_000));
            let tail = run(&mut e, &vec![0.0; 144_000]);
            let late = rms(&tail[96_000..]);
            assert!(late < 1.0e-3, "cutoff {cutoff}: the ladder still rings at {late}");
            let c = &e.channels[0];
            for (name, state) in [("s1", c.s1), ("s2", c.s2), ("s3", c.s3), ("s4", c.s4)] {
                assert!(
                    state == 0.0 || state.abs() >= confluence_core::dsp::denormal::DENORMAL_FLOOR,
                    "cutoff {cutoff}: {name} left at {state}"
                );
            }
        }
    }

    /// Bend is the circuit-bend mode: it pushes the loop past its stable limit
    /// into a bounded self-oscillation that keeps singing, near the cutoff,
    /// after the input has gone.
    #[test]
    fn bend_self_oscillates_near_the_cutoff() {
        for cutoff in [200.0f32, 1_000.0, 5_000.0] {
            let (mut e, values) = ladder();
            values.set(P_CUTOFF, cutoff as f64).unwrap();
            values.set(P_RESONANCE, 100.0).unwrap();
            values.set(P_BEND, 100.0).unwrap();
            run(&mut e, &noise(24_000));
            let tail = run(&mut e, &vec![0.0; 96_000]);
            assert!(tail.iter().all(|x| x.is_finite()), "cutoff {cutoff}: no NaN escapes");
            let peak = tail.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak < 10.0, "cutoff {cutoff}: the bent ladder stays bounded: {peak}");
            let late = &tail[48_000..];
            let level = rms(late);
            assert!(level > 0.1, "cutoff {cutoff}: Bend decayed to silence: {level}");
            let crossings = late.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
            let hz = crossings as f32 / 2.0 / (late.len() as f32 / RATE);
            assert!(hz > cutoff * 0.5 && hz < cutoff * 1.5, "cutoff {cutoff}: it sings at {hz} Hz");
        }
    }

    #[test]
    fn morph_zero_is_a_lowpass() {
        let out = settled(0.0, 0.0);
        let low = band_energy(&out, 100.0, 300.0);
        let high = band_energy(&out, 5_000.0, 8_000.0);
        assert!(low > high * 100.0, "low {low} vs high {high}");
    }

    #[test]
    fn morph_third_is_a_bandpass() {
        let out = settled(100.0 / 3.0, 80.0);
        let mid = band_energy(&out, 800.0, 1_200.0);
        let low = band_energy(&out, 100.0, 300.0);
        let high = band_energy(&out, 5_000.0, 8_000.0);
        assert!(mid > low * 10.0, "mid {mid} vs low {low}");
        assert!(mid > high * 10.0, "mid {mid} vs high {high}");
    }

    #[test]
    fn morph_two_thirds_is_a_highpass() {
        let out = settled(200.0 / 3.0, 0.0);
        let low = band_energy(&out, 100.0, 300.0);
        let high = band_energy(&out, 5_000.0, 8_000.0);
        assert!(high > low * 100.0, "high {high} vs low {low}");
    }

    #[test]
    fn morph_full_is_a_notch_at_the_cutoff() {
        let out = settled(100.0, 0.0);
        let at_cutoff = band_energy(&out, 900.0, 1_100.0);
        let below = band_energy(&out, 400.0, 600.0);
        let above = band_energy(&out, 1_500.0, 2_000.0);
        assert!(at_cutoff < below * 0.1, "notch {at_cutoff} vs below {below}");
        assert!(at_cutoff < above * 0.1, "notch {at_cutoff} vs above {above}");
    }

    #[test]
    fn maximum_resonance_drive_and_bend_stay_bounded() {
        let (mut e, values) = ladder();
        values.set(P_CUTOFF, 20_000.0).unwrap();
        values.set(P_RESONANCE, 100.0).unwrap();
        values.set(P_DRIVE, 100.0).unwrap();
        values.set(P_BEND, 100.0).unwrap();
        values.set(P_MORPH, 100.0).unwrap();
        values.set(P_OUTPUT, 12.0).unwrap();
        let input: Vec<f32> = noise(48_000).iter().map(|x| x * 4.0).collect();
        let out = run(&mut e, &input);
        assert!(out.iter().all(|x| x.is_finite()), "no NaN or infinity escapes");
        let max = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(max < 50.0, "the saturated ladder stays bounded: {max}");
        // And it settles when the input stops instead of running away.
        let silence = vec![0.0; 48_000];
        let tail = run(&mut e, &silence);
        assert!(tail.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn the_cutoff_is_clamped_at_the_extremes() {
        for cutoff in [20.0, 20_000.0] {
            let (mut e, values) = ladder();
            values.set(P_CUTOFF, cutoff).unwrap();
            values.set(P_RESONANCE, 100.0).unwrap();
            values.set(P_BEND, 100.0).unwrap();
            let out = run(&mut e, &sine(440.0, 12_000));
            assert!(out.iter().all(|x| x.is_finite()), "cutoff {cutoff}");
        }
        // Above Nyquist at a low rate: the ladder clamps instead of exploding.
        let values = Arc::new(ParamValues::new(PARAMS));
        let mut e = MorphingLadder::new(8_000.0, BLOCK, 1, values.clone());
        values.set(P_CUTOFF, 20_000.0).unwrap();
        let mut sends = PlanarBuffer::new(1, BLOCK);
        let mut rets = PlanarBuffer::new(1, BLOCK);
        sends.set_frames(BLOCK);
        rets.set_frames(BLOCK);
        sends.channel_mut(0).copy_from_slice(&sine(440.0, BLOCK));
        e.process(BusIo::new(&sends, 0, &mut rets, 0, 1)).unwrap();
        assert!(rets.channel(0).iter().all(|x| x.is_finite()));
    }

    #[test]
    fn a_non_finite_input_does_not_poison_the_ladder() {
        let (mut e, _values) = ladder();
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
        one.set_param(P_MORPH, 66.0).unwrap();
        one.set_param(P_RESONANCE, 90.0).unwrap();
        let state = one.save_state();
        assert_eq!(&state[..4], b"CFB2");
        let (mut two, _q) = make(RATE as f64, BLOCK, 2);
        two.load_state(&state).unwrap();
        let params = two.params();
        assert_eq!(params[P_MORPH as usize].value, 66.0);
        assert_eq!(params[P_RESONANCE as usize].value, 90.0);
        assert!(two.load_state(b"junk").is_err());
    }
}
