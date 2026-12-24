//! PHASER: a chain of allpass stages swept by an LFO.
//!
//! Each stage turns the phase by a quarter cycle at its corner; mixed with the
//! dry signal the chain cancels wherever the total comes to half a cycle, one
//! notch for every two stages. The stages are trapezoidal one-poles and the
//! feedback around them is solved in the same sample, so the resonance is
//! exact at any setting. `Width` offsets the sweep from channel to channel,
//! and a change of stage count crossfades between the two taps of the chain.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{clean, lerp, Choice};
use crate::EffectInfo;

pub(crate) const NAME: &str = "phaser";
const DISPLAY: &str = "Phaser";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str = "Swept allpass stages, two to twelve, with resonant feedback and a stereo sweep";

// Parameter ids, in the order PARAMS lists them.
const P_RATE: u32 = 0;
const P_DEPTH: u32 = 1;
const P_CENTRE: u32 = 2;
const P_STAGES: u32 = 3;
const P_FEEDBACK: u32 = 4;
const P_WIDTH: u32 = 5;
const P_MIX: u32 = 6;

const MAX_STAGES: usize = 12;

pub(crate) const PARAMS: &[ParamSpec] = &[
    ParamSpec::new(P_RATE, "Rate", 0.01, 10.0, 0.4).unit("Hz"),
    // How far it sweeps: two octaves either way at full depth.
    ParamSpec::new(P_DEPTH, "Depth", 0.0, 100.0, 70.0).unit("%"),
    // The middle of the sweep.
    ParamSpec::new(P_CENTRE, "Centre", 100.0, 5_000.0, 800.0).unit("Hz"),
    // Two stages make a notch.
    ParamSpec::stepped(P_STAGES, "Stages", 0.0, 5.0, 1.0).labels(&["2", "4", "6", "8", "10", "12"]),
    ParamSpec::new(P_FEEDBACK, "Feedback", -95.0, 95.0, 30.0).unit("%"),
    // How differently the channels sweep.
    ParamSpec::new(P_WIDTH, "Width", 0.0, 100.0, 50.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 50.0).unit("%"),
];

/// The sweep either way at full depth.
pub(crate) const OCTAVES: f32 = 2.0;
/// A hard bound on every stage's state.
const LIMIT: f32 = 1.0e7;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const PHASER: EffectInfo = EffectInfo {
    name: NAME,
    display: DISPLAY,
    vendor: VENDOR,
    description: DESCRIPTION,
    params: PARAMS,
    latency,
    make,
};

fn make(rate: f64, _block: usize, channels: usize) -> (Instance, Box<dyn Processor>) {
    let values = Arc::new(ParamValues::new(PARAMS));
    let effect = Phaser::new(rate as f32, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The effect itself: one allpass chain per channel under one LFO.
pub struct Phaser {
    rate: f32,
    values: Arc<ParamValues>,
    smooth: Smooth,
    stages: Choice,
    /// The LFO's phase, in cycles.
    phase: f32,
    channels: Vec<Chain>,
}

impl Phaser {
    fn new(rate: f32, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        Phaser {
            rate,
            smooth: Smooth::new(rate),
            stages: Choice::new(values.get(P_STAGES) as usize, 20.0, rate),
            values,
            phase: 0.0,
            channels: vec![Chain::default(); channels.max(1)],
        }
    }
}

/// How many stages choice `index` stands for.
pub(crate) fn stage_count(index: usize) -> usize {
    ((index + 1) * 2).min(MAX_STAGES)
}

impl Processor for Phaser {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        self.smooth.target(&self.values);
        let step = self.values.get_f32(P_RATE) / self.rate;
        let choice = self.values.get(P_STAGES) as usize;
        let top = self.rate * 0.45;
        for n in 0..io.frames() {
            let s = &mut self.smooth;
            let (depth, centre, width) = (s.depth.step(), s.centre.step(), s.width.step());
            let (feedback, mix) = (s.feedback.step(), s.mix.step());
            let (from, to, fade) = self.stages.step(choice);
            self.phase = (self.phase + step).fract();
            for (c, chain) in self.channels.iter_mut().enumerate().take(io.channels()) {
                let (send, ret) = io.split(c);
                let x = clean(send[n]);
                // Neighbouring channels sweep a quarter cycle apart at full width.
                let lfo = (TAU * (self.phase + width * 0.25 * (c % 4) as f32)).sin();
                let hz = (centre + depth * OCTAVES * lfo).exp2().clamp(10.0, top);
                let g = (PI * hz / self.rate).tan();
                let wet = chain.tick(x, g, feedback, (stage_count(from), stage_count(to), fade));
                ret[n] = flush_denormal(lerp(x, wet, mix));
            }
        }
        Ok(())
    }
}

/// One channel's allpass states.
#[derive(Clone, Default)]
struct Chain {
    states: [f32; MAX_STAGES],
}

impl Chain {
    /// One sample through the chain: the output crossfaded between two taps.
    fn tick(&mut self, x: f32, g: f32, feedback: f32, (from, to, fade): (usize, usize, f32)) -> f32 {
        // One stage gives turn·input + hold·state, so the whole chain is
        // linear in its input: work out both parts at each tap, and the
        // feedback loop solves to a single division.
        let turn = (g - 1.0) / (g + 1.0);
        let hold = 2.0 / (g + 1.0);
        let last = from.max(to);
        let (mut slope, mut rest) = (1.0f32, 0.0f32);
        let (mut slopes, mut rests) = ([0.0f32; 2], [0.0f32; 2]);
        for (i, s) in self.states[..last].iter().enumerate() {
            slope *= turn;
            rest = rest * turn + hold * s;
            for (k, tap) in [from, to].into_iter().enumerate() {
                if tap == i + 1 {
                    (slopes[k], rests[k]) = (slope, rest);
                }
            }
        }
        let slope = lerp(slopes[0], slopes[1], fade);
        let rest = lerp(rests[0], rests[1], fade);
        // |feedback·slope| stays under 0.95, so this never divides by zero.
        let input = (x + feedback * rest) / (1.0 - feedback * slope);
        let mut u = input;
        for s in &mut self.states[..last] {
            let v = (u - *s) * g / (1.0 + g);
            let low = v + *s;
            let next = low + v;
            *s = if next.is_finite() { flush_denormal(next.clamp(-LIMIT, LIMIT)) } else { 0.0 };
            u = 2.0 * low - u;
        }
        slope * input + rest
    }
}

/// The continuous parameters, smoothed per sample.
struct Smooth {
    depth: Smoothed,
    /// Octaves above 1 Hz.
    centre: Smoothed,
    feedback: Smoothed,
    width: Smoothed,
    mix: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            depth: Smoothed::new(0.7),
            centre: Smoothed::new(800f32.log2()),
            feedback: Smoothed::new(0.3),
            width: Smoothed::new(0.5),
            mix: Smoothed::new(0.5),
        };
        for x in [&mut s.depth, &mut s.centre, &mut s.feedback, &mut s.width, &mut s.mix] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.depth.set_target(values.get_f32(P_DEPTH) / 100.0);
        self.centre.set_target(values.get_f32(P_CENTRE).log2());
        self.feedback.set_target(values.get_f32(P_FEEDBACK) / 100.0);
        self.width.set_target(values.get_f32(P_WIDTH) / 100.0);
        self.mix.set_target(values.get_f32(P_MIX) / 100.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    fn phaser(channels: usize, settings: &[(u32, f64)]) -> (Phaser, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        set(&values, settings);
        (Phaser::new(RATE, channels, values.clone()), values)
    }

    /// Held still at 1 kHz.
    fn still(stages: f64, feedback: f64, hz: f64) -> f32 {
        let settings = [(P_DEPTH, 0.0), (P_CENTRE, 1_000.0), (P_STAGES, stages), (P_FEEDBACK, feedback)];
        gain_at(&mut phaser(1, &settings).0, hz)
    }

    /// The notches sit where theory puts them: with `n` stages, where each
    /// turns 180°/n (and 540°/n) of phase.
    #[test]
    fn each_pair_of_stages_makes_a_notch() {
        // 2·atan(f/fc) per stage; bilinear warping is negligible here.
        for (choice, notches) in [(0.0, vec![1_000.0]), (1.0, vec![414.2, 2_402.0]), (2.0, vec![267.9, 1_000.0])] {
            for hz in notches {
                let depth = still(choice, 0.0, hz);
                println!("{} stages: {depth:.1} dB at {hz} Hz", stage_count(choice as usize));
                assert!(depth < -30.0, "choice {choice}: {depth} dB at {hz} Hz");
            }
        }
        // Four stages come full circle at the centre: a peak.
        assert!(still(1.0, 0.0, 1_000.0).abs() < 0.2);
        assert!(still(1.0, 0.0, 30.0).abs() < 0.2, "the lows pass");
    }

    /// Feedback lifts that peak to 0.5 + 0.5/(1 − fb).
    #[test]
    fn feedback_sharpens_the_peak_exactly() {
        let got = still(1.0, 80.0, 1_000.0);
        println!("80% feedback: {got:.2} dB");
        assert!((got - 9.54).abs() < 0.2, "{got}");
    }

    #[test]
    fn the_sweep_moves_the_notch() {
        let settings = [(P_RATE, 1.0), (P_DEPTH, 100.0), (P_CENTRE, 1_000.0), (P_FEEDBACK, 0.0), (P_WIDTH, 100.0)];
        let x = sine(414.2, 0.5, 96_000);
        let out = run(&mut phaser(2, &settings).0, &[x.clone(), x], BLOCK);
        let level = |ch: &[f32], n: usize| peak(&ch[48_000 + n..48_000 + n + 480]);
        let swing: Vec<f32> = (0..100).map(|i| level(&out[0], i * 480)).collect();
        let low = swing.iter().fold(1.0f32, |m, x| m.min(*x));
        assert!(low < 0.1 && peak(&swing) > 0.45, "{low} to {}", peak(&swing));
        let apart = (0..100).map(|i| (level(&out[1], i * 480) - swing[i]).abs()).fold(0.0f32, f32::max);
        assert!(apart > 0.1, "the channels sweep apart: {apart}");
    }

    #[test]
    fn a_change_of_stages_does_not_click() {
        let (mut e, values) = phaser(1, &[(P_DEPTH, 0.0), (P_STAGES, 0.0), (P_FEEDBACK, 0.0)]);
        let x = sine(200.0, 0.5, 48_000);
        let mut out = run_mono(&mut e, &x[..24_000]);
        values.set(P_STAGES, 5.0).unwrap();
        out.extend(run_mono(&mut e, &x[24_000..]));
        let step = out[12_000..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        // A 200 Hz tone at 0.5 moves 0.013 a sample by itself.
        assert!(step < 0.02, "{step}");
    }

    #[test]
    fn it_holds_the_audio_thread_rules() {
        let settings = [(P_RATE, 10.0), (P_DEPTH, 100.0), (P_CENTRE, 5_000.0), (P_STAGES, 5.0), (P_FEEDBACK, 95.0)];
        holds_the_rules(make, &settings, 60.0);
        holds_the_rules(make, &[(P_FEEDBACK, -95.0), (P_CENTRE, 600.0), (P_MIX, 100.0)], 80.0);
        state_round_trips(make, &settings);
    }
}
