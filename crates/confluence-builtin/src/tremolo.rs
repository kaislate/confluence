//! TREMOLO: a level that pulses, in four shapes.
//!
//! `Sine`, `Triangle` and `Square` turn the whole signal down and up again;
//! the LFO is rounded very slightly so that even the square has no click.
//! `Harmonic` splits the signal and pulses its lows against its highs, so the
//! tone sways instead of the level. `Stereo Phase` puts every second channel
//! later in the cycle: at 180° the sound pans from side to side.

use std::f32::consts::TAU;
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{clean, db_to_gain, lerp, one_pole, time_coeff, Choice};
use crate::EffectInfo;

pub(crate) const NAME: &str = "tremolo";
const DISPLAY: &str = "Tremolo";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A pulsing level in sine, triangle, square and harmonic shapes, up to a full side-to-side stereo pan";

// Parameter ids, in the order PARAMS lists them.
const P_RATE: u32 = 0;
const P_DEPTH: u32 = 1;
const P_SHAPE: u32 = 2;
const P_STEREO_PHASE: u32 = 3;
const P_OUTPUT: u32 = 4;

const SINE: usize = 0;
const TRIANGLE: usize = 1;
const SQUARE: usize = 2;
pub(crate) const HARMONIC: usize = 3;

pub(crate) const PARAMS: &[ParamSpec] = &[
    ParamSpec::new(P_RATE, "Rate", 0.1, 20.0, 5.0).unit("Hz"),
    // How far down the level dips: all the way at full depth.
    ParamSpec::new(P_DEPTH, "Depth", 0.0, 100.0, 60.0).unit("%"),
    ParamSpec::stepped(P_SHAPE, "Shape", 0.0, 3.0, 0.0).labels(&["Sine", "Triangle", "Square", "Harmonic"]),
    // How much later every second channel pulses.
    ParamSpec::new(P_STEREO_PHASE, "Stereo Phase", 0.0, 180.0, 0.0).unit("deg"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// Where the harmonic shape splits lows from highs.
const SPLIT_HZ: f32 = 700.0;
/// Rounds the LFO's corners: too quick to hear, too slow to click.
const ROUND_MS: f32 = 1.0;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const TREMOLO: EffectInfo = EffectInfo {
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
    let effect = Tremolo::new(rate as f32, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// How far down shape `kind` is at `phase` (in cycles): 0 up, 1 down.
pub(crate) fn dip(kind: usize, phase: f32) -> f32 {
    let phase = phase.fract();
    match kind {
        SINE | HARMONIC => 0.5 - 0.5 * (TAU * phase).cos(),
        TRIANGLE => 1.0 - (2.0 * phase - 1.0).abs(),
        SQUARE => f32::from(u8::from(phase >= 0.5)),
        _ => 0.0,
    }
}

/// The effect itself.
pub struct Tremolo {
    rate: f32,
    values: Arc<ParamValues>,
    depth: Smoothed,
    offset: Smoothed,
    output: Smoothed,
    shape: Choice,
    /// The LFO's phase, in cycles.
    phase: f32,
    split: f32,
    round: f32,
    channels: Vec<Channel>,
}

/// One channel's band split and rounded gains.
#[derive(Clone, Default)]
struct Channel {
    low: f32,
    /// How far down the lows and the highs are now, twice rounded.
    dips: [[f32; 2]; 2],
}

impl Tremolo {
    fn new(rate: f32, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let smoothed = |value: f32| {
            let mut s = Smoothed::new(value);
            s.set_time(20.0, rate);
            s
        };
        Tremolo {
            rate,
            depth: smoothed(0.6),
            offset: smoothed(0.0),
            output: smoothed(1.0),
            shape: Choice::new(values.get(P_SHAPE) as usize, 20.0, rate),
            values,
            phase: 0.0,
            split: one_pole(SPLIT_HZ, rate),
            round: time_coeff(ROUND_MS * 0.5, rate),
            channels: vec![Channel::default(); channels.max(1)],
        }
    }
}

impl Processor for Tremolo {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let get = |id| self.values.get_f32(id);
        self.depth.set_target(get(P_DEPTH) / 100.0);
        self.offset.set_target(get(P_STEREO_PHASE) / 360.0);
        self.output.set_target(db_to_gain(get(P_OUTPUT)));
        let step = get(P_RATE) / self.rate;
        let shape = self.values.get(P_SHAPE) as usize;
        for n in 0..io.frames() {
            let (depth, offset, gain) = (self.depth.step(), self.offset.step(), self.output.step());
            let (from, to, fade) = self.shape.step(shape);
            self.phase = (self.phase + step).fract();
            for (c, ch) in self.channels.iter_mut().enumerate().take(io.channels()) {
                let (send, ret) = io.split(c);
                let x = clean(send[n]);
                let phase = if c % 2 == 1 { self.phase + offset } else { self.phase };
                ch.low = flush_denormal(ch.low + (x - ch.low) * self.split);
                let bands = [ch.low, x - ch.low];
                let mut y = 0.0;
                for (band, (x, dips)) in bands.into_iter().zip(&mut ch.dips).enumerate() {
                    // The highs run half a cycle behind the lows, in harmonic.
                    let at = |kind| dip(kind, if kind == HARMONIC { phase + 0.5 * band as f32 } else { phase });
                    let mut down = lerp(at(from), at(to), fade);
                    for d in dips {
                        *d = flush_denormal(*d + (down - *d) * self.round);
                        down = *d;
                    }
                    y += x * (1.0 - depth * down);
                }
                ret[n] = flush_denormal(y * gain);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    fn tremolo(channels: usize, settings: &[(u32, f64)]) -> (Tremolo, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        set(&values, settings);
        (Tremolo::new(RATE, channels, values.clone()), values)
    }

    /// The level of `x` in windows of 5 ms.
    fn levels(x: &[f32]) -> Vec<f32> {
        x.chunks_exact(240).map(rms).collect()
    }

    fn correlation(a: &[f32], b: &[f32]) -> f32 {
        let mean = |x: &[f32]| x.iter().sum::<f32>() / x.len() as f32;
        let (ma, mb) = (mean(a), mean(b));
        let dot = |f: &dyn Fn(usize) -> f32| (0..a.len()).map(f).sum::<f32>();
        dot(&|i| (a[i] - ma) * (b[i] - mb)) / (dot(&|i| (a[i] - ma).powi(2)) * dot(&|i| (b[i] - mb).powi(2))).sqrt()
    }

    #[test]
    fn it_dips_by_the_depth_at_the_rate() {
        for (shape, name) in ["Sine", "Triangle", "Square"].iter().enumerate() {
            let (mut e, _values) = tremolo(1, &[(P_SHAPE, shape as f64), (P_DEPTH, 75.0), (P_RATE, 4.0)]);
            // A constant shows the gain itself.
            let out = run_mono(&mut e, &vec![1.0; 96_000]);
            let late = &out[48_000..];
            let low = late.iter().fold(9.0f32, |m, x| m.min(*x));
            println!("{name}: {low:.3} to {:.3}", peak(late));
            assert!((low - 0.25).abs() < 0.01 && (peak(late) - 1.0).abs() < 0.01, "{name}: {low} {}", peak(late));
            let falls = late.windows(2).filter(|w| w[0] >= 0.625 && w[1] < 0.625).count();
            assert_eq!(falls, 4, "{name}: pulses in a second");
        }
    }

    #[test]
    fn no_depth_changes_nothing() {
        let (mut e, _values) = tremolo(1, &[(P_DEPTH, 0.0)]);
        run_mono(&mut e, &vec![0.0; 48_000]);
        let x = noise(4_800);
        for (y, x) in run_mono(&mut e, &x).iter().zip(&x) {
            assert!((y - x).abs() < 1.0e-6);
        }
    }

    #[test]
    fn a_square_does_not_click() {
        let (mut e, _values) = tremolo(1, &[(P_SHAPE, 2.0), (P_DEPTH, 100.0)]);
        let out = run_mono(&mut e, &vec![1.0; 48_000]);
        let step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(step < 0.05, "the steepest step is {step}");
    }

    #[test]
    fn harmonic_pulses_the_lows_against_the_highs() {
        let settings = [(P_SHAPE, 3.0), (P_DEPTH, 100.0), (P_RATE, 5.0)];
        let level = |hz: f64| {
            let out = run_mono(&mut tremolo(1, &settings).0, &sine(hz, 0.5, 96_000));
            levels(&out[48_000..])
        };
        let (low, high) = (level(100.0), level(6_000.0));
        let c = correlation(&low, &high);
        println!("lows against highs: correlation {c:.3}");
        assert!(c < -0.9, "{c}");
    }

    #[test]
    fn half_a_cycle_of_stereo_phase_pans() {
        let x = sine(1_000.0, 0.5, 96_000);
        let settings = [(P_DEPTH, 100.0), (P_STEREO_PHASE, 180.0)];
        let out = run(&mut tremolo(2, &settings).0, &[x.clone(), x], BLOCK);
        let c = correlation(&levels(&out[0][48_000..]), &levels(&out[1][48_000..]));
        assert!(c < -0.95, "{c}");
    }

    #[test]
    fn it_holds_the_audio_thread_rules() {
        for shape in 0..4 {
            let settings = [(P_RATE, 20.0), (P_DEPTH, 100.0), (P_SHAPE, shape as f64), (P_STEREO_PHASE, 90.0)];
            holds_the_rules(make, &settings, 8.0);
        }
        state_round_trips(make, &[(P_SHAPE, 3.0), (P_STEREO_PHASE, 90.0)]);
    }
}
