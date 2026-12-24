//! CHORUS: up to four modulated delays, from a slow shimmer to a flanger.
//!
//! Each voice reads the same delay line at its own point of the LFO, so the
//! voices drift apart in pitch and time. `Width` offsets the LFO from channel
//! to channel, which spreads the voices across the bus. `Feedback` returns the
//! voices to the line: with a short `Delay` and one voice that is a flanger,
//! its comb sharpening towards either extreme. The feedback path rounds off
//! instead of running away, and a change of voice count fades.

use std::f32::consts::TAU;
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, DelayLine, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{clean, lerp, read_cubic};
use crate::EffectInfo;

pub(crate) const NAME: &str = "chorus";
const DISPLAY: &str = "Chorus";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str = "Up to four drifting voices spread across the channels, with feedback down to flanger depths";

// Parameter ids, in the order PARAMS lists them.
const P_RATE: u32 = 0;
const P_DEPTH: u32 = 1;
const P_DELAY: u32 = 2;
const P_VOICES: u32 = 3;
const P_WIDTH: u32 = 4;
const P_FEEDBACK: u32 = 5;
const P_MIX: u32 = 6;

/// The most voices, and where on the LFO each one rides: any first few of them
/// are spread as far apart as they go.
pub(crate) const PHASES: [f32; 4] = [0.0, 0.5, 0.25, 0.75];
const MAX_DELAY_MS: f64 = 30.0;

pub(crate) const PARAMS: &[ParamSpec] = &[
    ParamSpec::new(P_RATE, "Rate", 0.01, 10.0, 0.8).unit("Hz"),
    // How far the voices swing.
    ParamSpec::new(P_DEPTH, "Depth", 0.0, 100.0, 50.0).unit("%"),
    // The delay they swing around: short for a flanger, longer for a chorus.
    ParamSpec::new(P_DELAY, "Delay", 0.5, MAX_DELAY_MS, 12.0).unit("ms"),
    ParamSpec::stepped(P_VOICES, "Voices", 1.0, PHASES.len() as f64, 2.0),
    // How differently the channels swing.
    ParamSpec::new(P_WIDTH, "Width", 0.0, 100.0, 80.0).unit("%"),
    ParamSpec::new(P_FEEDBACK, "Feedback", -95.0, 95.0, 0.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 50.0).unit("%"),
];

/// The widest swing either way; a short delay swings by most of itself.
pub(crate) const MAX_SWING_MS: f32 = 5.0;
pub(crate) const SWING_OF_DELAY: f32 = 0.8;
/// Where the feedback rounds off: well above any normal level.
const FEEDBACK_LIMIT: f32 = 4.0;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const CHORUS: EffectInfo = EffectInfo {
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
    let effect = Chorus::new(rate as f32, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The effect itself: one delay line per channel under one LFO.
pub struct Chorus {
    rate: f32,
    values: Arc<ParamValues>,
    smooth: Smooth,
    /// The LFO's phase, in cycles.
    phase: f32,
    lines: Vec<DelayLine>,
}

impl Chorus {
    fn new(rate: f32, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let cap = ((MAX_DELAY_MS as f32 + MAX_SWING_MS) * 0.001 * rate) as usize + 8;
        let line = || {
            let mut line = DelayLine::new(cap);
            // A full line makes every fractional read well defined.
            for _ in 0..cap {
                line.push(0.0);
            }
            line
        };
        Chorus {
            rate,
            values,
            smooth: Smooth::new(rate),
            phase: 0.0,
            lines: (0..channels.max(1)).map(|_| line()).collect(),
        }
    }
}

impl Processor for Chorus {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        self.smooth.target(&self.values);
        let step = self.values.get_f32(P_RATE) / self.rate;
        let per_ms = 0.001 * self.rate;
        for n in 0..io.frames() {
            let s = &mut self.smooth;
            let (depth, delay, width) = (s.depth.step(), s.delay.step(), s.width.step());
            let (feedback, mix) = (s.feedback.step(), s.mix.step());
            let mut weights = [0.0f32; PHASES.len()];
            for (w, v) in weights.iter_mut().zip(&mut s.voices) {
                *w = v.step();
            }
            let count: f32 = weights.iter().sum();
            let swing = depth * MAX_SWING_MS.min(delay * SWING_OF_DELAY);
            self.phase = (self.phase + step).fract();
            for (c, line) in self.lines.iter_mut().enumerate().take(io.channels()) {
                let (send, ret) = io.split(c);
                let x = clean(send[n]);
                // Neighbouring channels ride a quarter cycle apart at full width.
                let offset = self.phase + width * 0.25 * (c % 4) as f32;
                let mut sum = 0.0;
                for (w, p) in weights.iter().zip(PHASES) {
                    if *w > 0.0 {
                        let ms = delay + swing * (TAU * (offset + p)).sin();
                        // The newest sample in the line is already one back.
                        sum += w * read_cubic(line, ms * per_ms - 1.0);
                    }
                }
                let back = feedback * sum / count.max(1.0);
                line.push(flush_denormal(x + FEEDBACK_LIMIT * (back / FEEDBACK_LIMIT).tanh()));
                // Voices drift against each other: they add up like noise does.
                ret[n] = flush_denormal(lerp(x, sum / count.max(1.0).sqrt(), mix));
            }
        }
        Ok(())
    }
}

/// The continuous parameters, smoothed per sample.
struct Smooth {
    depth: Smoothed,
    delay: Smoothed,
    width: Smoothed,
    feedback: Smoothed,
    mix: Smoothed,
    /// Each voice's level: 1 for the ones in use.
    voices: [Smoothed; PHASES.len()],
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            depth: Smoothed::new(0.5),
            delay: Smoothed::new(12.0),
            width: Smoothed::new(0.8),
            feedback: Smoothed::new(0.0),
            mix: Smoothed::new(0.5),
            voices: [1.0, 1.0, 0.0, 0.0].map(Smoothed::new),
        };
        for x in [&mut s.depth, &mut s.width, &mut s.feedback, &mut s.mix].into_iter().chain(&mut s.voices) {
            x.set_time(20.0, rate);
        }
        // A moving delay bends the pitch: move it gently.
        s.delay.set_time(100.0, rate);
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.depth.set_target(values.get_f32(P_DEPTH) / 100.0);
        self.delay.set_target(values.get_f32(P_DELAY));
        self.width.set_target(values.get_f32(P_WIDTH) / 100.0);
        self.feedback.set_target(values.get_f32(P_FEEDBACK) / 100.0);
        self.mix.set_target(values.get_f32(P_MIX) / 100.0);
        let count = values.get(P_VOICES) as usize;
        for (i, v) in self.voices.iter_mut().enumerate() {
            v.set_target(if i < count { 1.0 } else { 0.0 });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    fn chorus(channels: usize, settings: &[(u32, f64)]) -> Chorus {
        let values = Arc::new(ParamValues::new(PARAMS));
        set(&values, settings);
        Chorus::new(RATE, channels, values)
    }

    /// The settled gain at `hz` of a still one-voice comb of 1 ms.
    fn comb(feedback: f64, hz: f64) -> f32 {
        let settings = [(P_DEPTH, 0.0), (P_DELAY, 1.0), (P_VOICES, 1.0), (P_FEEDBACK, feedback), (P_MIX, 50.0)];
        let mut e = chorus(1, &settings);
        run_mono(&mut e, &vec![0.0; 48_000]);
        gain_at(&mut e, hz)
    }

    /// Held still at 1 ms it is a flanger's comb: a notch at 500 Hz, a peak at
    /// 1 kHz that feedback sharpens to 1/(1 − fb).
    #[test]
    fn a_short_delay_with_feedback_is_a_flanger() {
        let (notch, top) = (comb(0.0, 500.0), comb(0.0, 1_000.0));
        // Half dry, half wet: 0.5 + 0.5 / (1 - 0.8) = 3, or 9.5 dB.
        let sharp = comb(80.0, 1_000.0);
        println!("notch {notch:.1} dB, peak {top:.2} dB, with 80% feedback {sharp:.2} dB");
        assert!(notch < -30.0 && top.abs() < 0.2, "{notch} {top}");
        assert!((sharp - 9.54).abs() < 0.3, "{sharp}");
        // Negative feedback moves the resonance to the odd halves.
        assert!(comb(-80.0, 1_000.0) < comb(0.0, 1_000.0) - 2.0);
    }

    /// One voice alone swings a tone's pitch by exactly what rate and depth
    /// make: 2π · rate · swing.
    #[test]
    fn a_voice_bends_the_pitch_by_rate_times_depth() {
        let settings = [(P_RATE, 2.0), (P_DEPTH, 100.0), (P_VOICES, 1.0), (P_MIX, 100.0)];
        let out = run_mono(&mut chorus(1, &settings), &sine(1_000.0, 0.5, 96_000));
        // The times of the rising zero crossings give the pitch, cycle by cycle.
        let up: Vec<f32> = (48_000..95_999)
            .filter(|&n| out[n] < 0.0 && out[n + 1] >= 0.0)
            .map(|n| (n - 48_000) as f32 + out[n] / (out[n] - out[n + 1]))
            .collect();
        let hz = |i: usize| RATE * 4.0 / (up[i + 4] - up[i]);
        let highest = (0..up.len() - 4).map(hz).fold(0.0f32, f32::max);
        let want = 1_000.0 * (1.0 + TAU * 2.0 * MAX_SWING_MS * 0.001);
        println!("the pitch rises to {highest:.1} Hz (want {want:.1})");
        assert!((highest - want).abs() < 5.0, "{highest} vs {want}");
    }

    #[test]
    fn width_and_voices_do_what_they_say() {
        let x = noise(48_000);
        let apart = |width: f64| {
            let out = run(&mut chorus(2, &[(P_WIDTH, width), (P_MIX, 100.0)]), &[x.clone(), x.clone()], BLOCK);
            let side: Vec<f32> = out[0].iter().zip(&out[1]).map(|(l, r)| l - r).collect();
            rms(&side[24_000..]) / rms(&out[0][24_000..])
        };
        assert!(apart(0.0) < 1.0e-6 && apart(100.0) > 0.5, "{} {}", apart(0.0), apart(100.0));
        // More voices thicken without getting louder.
        for voices in 1..=4 {
            let out = run_mono(&mut chorus(1, &[(P_VOICES, voices as f64), (P_MIX, 100.0)]), &x);
            let level = db(rms(&out[24_000..]) / rms(&x));
            assert!(level.abs() < 1.5, "{voices} voices at {level} dB");
        }
    }

    #[test]
    fn it_holds_the_audio_thread_rules() {
        let settings = [(P_RATE, 10.0), (P_DEPTH, 100.0), (P_DELAY, 0.5), (P_VOICES, 4.0), (P_FEEDBACK, 95.0)];
        holds_the_rules(make, &settings, 30.0);
        holds_the_rules(make, &[(P_DELAY, 30.0), (P_FEEDBACK, -60.0), (P_VOICES, 1.0), (P_MIX, 100.0)], 30.0);
        state_round_trips(make, &settings);
    }
}
