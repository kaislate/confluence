//! OVERDRIVE: four ways to distort, from a gentle push to a wavefolder.
//!
//! A low cut tightens the bass before the clipping stage (bass is what turns
//! distortion to mud), then the signal is driven into one of four shapes:
//! `Midrange` clips the mids and leaves the lows clean beneath them, `Tube`
//! rounds the two halves of the wave differently for even harmonics, `Fuzz`
//! squares it off and sputters out as a note dies, and `Fold` turns the wave
//! back on itself. The shapes run at four times the rate so their harmonics
//! are filtered off instead of folding back as inharmonic tones, and a change
//! of type crossfades. The dry path is delayed to match before `Mix`.

use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, DelayLine, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::filter::{Coeffs, Svf, FLAT_Q};
use crate::oversample::{Oversampler4x, FACTOR, LATENCY};
use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{clean, db_to_gain, lerp, one_pole, saturate, Choice, Glides};
use crate::EffectInfo;

pub(crate) const NAME: &str = "drive";
const DISPLAY: &str = "Overdrive";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "An oversampled overdrive with four characters, a tightening low cut before the clipping and a tone control";

// Parameter ids, in the order PARAMS lists them.
const P_TYPE: u32 = 0;
const P_DRIVE: u32 = 1;
const P_TONE: u32 = 2;
const P_LOW_CUT: u32 = 3;
const P_MIX: u32 = 4;
const P_OUTPUT: u32 = 5;

const MIDRANGE: usize = 0;
const TUBE: usize = 1;
const FUZZ: usize = 2;

pub(crate) const PARAMS: &[ParamSpec] = &[
    ParamSpec::stepped(P_TYPE, "Type", 0.0, 3.0, 0.0).labels(&["Midrange", "Tube", "Fuzz", "Fold"]),
    // How hard the shape is driven.
    ParamSpec::new(P_DRIVE, "Drive", 0.0, 100.0, 40.0).unit("%"),
    // Dark to bright, after the distortion.
    ParamSpec::new(P_TONE, "Tone", 0.0, 100.0, 60.0).unit("%"),
    // Tightens the bass before the distortion.
    ParamSpec::new(P_LOW_CUT, "Low Cut", 20.0, 500.0, 60.0).unit("Hz").off_at(20.0),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// The gain into the shape at full drive.
pub(crate) const MAX_DRIVE_DB: f32 = 40.0;
/// How much of that is taken off again after it, so turning the drive up adds
/// distortion more than level.
pub(crate) const MAKEUP: f32 = -0.25;
/// The part of the drive's decibels the folder uses.
const FOLD_DRIVE: f32 = 0.65;
/// Below this the midrange type leaves the signal clean.
const MIDRANGE_HZ: f32 = 720.0;

fn latency(_rate: f64) -> u32 {
    LATENCY
}

pub(crate) const DRIVE: EffectInfo = EffectInfo {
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
    let effect = Drive::new(rate as f32, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// One sample through shape `kind`: `x` with `low` its clean bass, driven by
/// `pre`. Every shape gives zero for zero and is bounded.
pub(crate) fn shape(kind: usize, x: f32, low: f32, pre: f32) -> f32 {
    match kind {
        MIDRANGE => low + saturate((x - low) * pre),
        TUBE => {
            // Off-centre on the curve: one half rounds before the other.
            const BIAS: f32 = 0.6;
            1.2 * (saturate(x * pre + BIAS) - saturate(BIAS))
        }
        FUZZ => {
            let u = x * pre * 4.0;
            // Too little current to turn on: small signals starve and sputter.
            let on = u * u / (u * u + 0.05);
            0.8 * saturate(u * 2.0) * on
        }
        // Every fold adds harmonics, so the folder gets by on less gain.
        _ => (x * pre.powf(FOLD_DRIVE) * FRAC_PI_2).sin(),
    }
}

/// The effect itself.
pub struct Drive {
    rate: f32,
    values: Arc<ParamValues>,
    smooth: Smooth,
    kind: Choice,
    /// Low cut and tone in octaves above 1 Hz, and how much of the cut is heard.
    filters: Glides<3>,
    cut: Coeffs,
    tone: Coeffs,
    /// The midrange split's coefficient, at the oversampled rate.
    split: f32,
    dc: Coeffs,
    channels: Vec<Channel>,
}

/// One channel's filters, oversampler and matching dry delay.
struct Channel {
    cut: Svf,
    low: f32,
    oversampler: Oversampler4x,
    tone: Svf,
    dc: Svf,
    dry: DelayLine,
}

impl Drive {
    fn new(rate: f32, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let filters = Glides::new(filter_target(&values), 20.0, rate);
        let (cut, tone) = filter_coeffs(&filters, rate);
        Drive {
            rate,
            smooth: Smooth::new(rate),
            kind: Choice::new(values.get(P_TYPE) as usize, 20.0, rate),
            values,
            filters,
            cut,
            tone,
            split: one_pole(MIDRANGE_HZ, rate * FACTOR as f32),
            dc: Coeffs::high_pass(10.0, FLAT_Q, rate),
            channels: (0..channels.max(1))
                .map(|_| Channel {
                    cut: Svf::default(),
                    low: 0.0,
                    oversampler: Oversampler4x::new(),
                    tone: Svf::default(),
                    dc: Svf::default(),
                    dry: DelayLine::new(LATENCY as usize + 1),
                })
                .collect(),
        }
    }
}

fn filter_target(values: &ParamValues) -> [f64; 3] {
    let on = if values.is_off(P_LOW_CUT) { 0.0 } else { 1.0 };
    // 700 Hz to 16 kHz.
    let tone = 700f64.log2() + values.get(P_TONE) / 100.0 * (16_000.0f64 / 700.0).log2();
    [values.get(P_LOW_CUT).log2(), tone, on]
}

fn filter_coeffs(filters: &Glides<3>, rate: f32) -> (Coeffs, Coeffs) {
    let [cut, tone, _] = filters.get();
    (Coeffs::high_pass(cut.exp2(), FLAT_Q, rate), Coeffs::low_pass(tone.exp2(), FLAT_Q, rate))
}

impl Processor for Drive {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        self.smooth.target(&self.values);
        self.filters.set_target(filter_target(&self.values));
        let kind = self.values.get(P_TYPE) as usize;
        for n in 0..io.frames() {
            if self.filters.step() {
                (self.cut, self.tone) = filter_coeffs(&self.filters, self.rate);
            }
            let tight = self.filters.get()[2];
            let (from, to, fade) = self.kind.step(kind);
            let drive_db = self.smooth.drive.step() * MAX_DRIVE_DB;
            let (pre, post) = (db_to_gain(drive_db), db_to_gain(drive_db * MAKEUP));
            let (mix, gain) = (self.smooth.mix.step(), self.smooth.output.step());
            for (c, ch) in self.channels.iter_mut().enumerate().take(io.channels()) {
                let (send, ret) = io.split(c);
                let x = clean(send[n]);
                let dry = ch.dry.delay(x, LATENCY as usize);
                let cut = ch.cut.tick(x as f64, &self.cut);
                let x = (x as f64 + (cut - x as f64) * tight) as f32;
                let (low, split) = (&mut ch.low, self.split);
                let wet = ch.oversampler.run(x, |x| {
                    *low = flush_denormal(*low + (x - *low) * split);
                    let y = shape(from, x, *low, pre);
                    if from == to {
                        y
                    } else {
                        lerp(y, shape(to, x, *low, pre), fade)
                    }
                });
                let wet = ch.dc.tick(ch.tone.tick((wet * post) as f64, &self.tone), &self.dc) as f32;
                ret[n] = flush_denormal(lerp(dry, wet, mix) * gain);
            }
        }
        Ok(())
    }
}

/// The continuous parameters, smoothed per sample.
struct Smooth {
    drive: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth { drive: Smoothed::new(0.4), mix: Smoothed::new(1.0), output: Smoothed::new(1.0) };
        for x in [&mut s.drive, &mut s.mix, &mut s.output] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.drive.set_target(values.get_f32(P_DRIVE) / 100.0);
        self.mix.set_target(values.get_f32(P_MIX) / 100.0);
        self.output.set_target(db_to_gain(values.get_f32(P_OUTPUT)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;
    use confluence_core::dsp::{Complex, Fft};

    fn drive(settings: &[(u32, f64)]) -> Drive {
        let values = Arc::new(ParamValues::new(PARAMS));
        set(&values, settings);
        Drive::new(RATE, 1, values)
    }

    /// The energy of everything that is not a harmonic of bin `k0`, against
    /// the whole, in dB.
    fn inharmonic(x: &[f32], k0: usize) -> f32 {
        let n = x.len();
        let mut spec = vec![Complex::default(); n];
        Fft::new(n).forward_real(x, &mut spec);
        let (mut bad, mut all) = (0.0f32, 0.0f32);
        for (k, s) in spec.iter().enumerate().take(n / 2).skip(4) {
            all += s.norm_sqr();
            if k % k0 != 0 {
                bad += s.norm_sqr();
            }
        }
        10.0 * (bad / all).max(1.0e-12).log10()
    }

    /// The same shape and drive without oversampling folds its harmonics back
    /// as inharmonic tones; oversampled they are far lower.
    #[test]
    fn oversampling_keeps_the_aliases_down() {
        const N: usize = 8_192;
        // 1.2 kHz and 5 kHz: exactly on a bin, and no alias lands on a harmonic.
        for (k0, (kind, name)) in [211, 853]
            .into_iter()
            .flat_map(|k0| PARAMS[P_TYPE as usize].labels.iter().enumerate().map(move |x| (k0, x)))
        {
            let input = sine(k0 as f64 * RATE as f64 / N as f64, 0.5, N * 3);
            let settings = [(P_TYPE, kind as f64), (P_DRIVE, 60.0), (P_TONE, 100.0), (P_LOW_CUT, 20.0)];
            let out = run_mono(&mut drive(&settings), &input);
            let ours = inharmonic(&out[2 * N..], k0);
            let pre = db_to_gain(0.6 * MAX_DRIVE_DB);
            let split = one_pole(MIDRANGE_HZ, RATE);
            let mut low = 0.0;
            let naive: Vec<f32> = input
                .iter()
                .map(|x| {
                    low += (x - low) * split;
                    shape(kind, *x, low, pre)
                })
                .collect();
            let theirs = inharmonic(&naive[2 * N..], k0);
            println!("{name}, bin {k0}: aliases {ours:.1} dB, without oversampling {theirs:.1} dB");
            // The fold is still alias-free at 1.2 kHz without any help.
            assert!(ours < theirs - 15.0 || theirs < -70.0, "{name}: {ours} vs {theirs}");
            assert!(ours < if k0 == 211 { -45.0 } else { -25.0 }, "{name}: {ours}");
        }
    }

    /// Harmonics (2 to 9) against the fundamental, in dB.
    fn distortion(settings: &[(u32, f64)], level: f32) -> f32 {
        let out = run_mono(&mut drive(settings), &sine(1_000.0, level, 24_000));
        let late = &out[12_000..];
        let h: f32 = (2..10).map(|k| tone(late, k as f64 * 1_000.0, RATE).powi(2)).sum();
        db(h.sqrt() / tone(late, 1_000.0, RATE))
    }

    #[test]
    fn drive_adds_harmonics_and_each_type_its_own() {
        for kind in 0..4 {
            let at = |d: f64| distortion(&[(P_TYPE, kind as f64), (P_DRIVE, d), (P_TONE, 100.0)], 0.1);
            let (low, high) = (at(0.0), at(90.0));
            println!("type {kind}: harmonics {low:.1} dB at no drive, {high:.1} dB at 90%");
            assert!(high > low + 10.0 || (kind == FUZZ && high > -15.0), "type {kind}: {low} to {high}");
            assert!(high > -20.0, "type {kind}: {high}");
        }
        // Only the lopsided tube makes even harmonics.
        let second = |kind: usize| {
            let out = run_mono(&mut drive(&[(P_TYPE, kind as f64), (P_TONE, 100.0)]), &sine(1_000.0, 0.1, 24_000));
            db(tone(&out[12_000..], 2_000.0, RATE) / tone(&out[12_000..], 1_000.0, RATE))
        };
        assert!(second(TUBE) > -35.0 && second(FUZZ) < -70.0, "{} {}", second(TUBE), second(FUZZ));
    }

    #[test]
    fn the_low_cut_tightens_and_the_tone_darkens() {
        let base = [(P_TYPE, 1.0), (P_DRIVE, 0.0), (P_TONE, 100.0)];
        let gain = |extra: (u32, f64), hz| {
            let mut s = base.to_vec();
            s.push(extra);
            gain_at(&mut drive(&s), hz)
        };
        let bass = gain((P_LOW_CUT, 500.0), 80.0) - gain((P_LOW_CUT, 20.0), 80.0);
        assert!(bass < -25.0, "80 Hz changes by {bass} dB");
        let treble = gain((P_TONE, 0.0), 6_000.0) - gain((P_TONE, 100.0), 6_000.0);
        assert!(treble < -25.0, "6 kHz changes by {treble} dB");
    }

    /// Dry and wet line up: a barely driven half mix does not comb.
    #[test]
    fn the_dry_path_waits_for_the_oversampler() {
        let input = noise(8_192);
        let out = run_mono(&mut drive(&[(P_MIX, 0.0)]), &input);
        let d = LATENCY as usize;
        assert_eq!(make(RATE as f64, BLOCK, 1).0.latency(), LATENCY);
        let late = 7_000;
        for n in late..8_192 {
            assert!((out[n] - input[n - d]).abs() < 1.0e-3, "{n}");
        }
        for hz in [1_000.0, 3_000.0, 5_000.0] {
            let mixed = gain_at(&mut drive(&[(P_DRIVE, 0.0), (P_TONE, 100.0), (P_MIX, 50.0)]), hz);
            assert!(mixed.abs() < 1.0, "{hz} Hz: {mixed} dB");
        }
    }

    #[test]
    fn it_holds_the_audio_thread_rules() {
        for kind in 0..4 {
            let settings = [(P_TYPE, kind as f64), (P_DRIVE, 100.0), (P_TONE, 100.0), (P_LOW_CUT, 20.0)];
            holds_the_rules(make, &settings, 6.0);
        }
        state_round_trips(make, &[(P_TYPE, 2.0), (P_DRIVE, 80.0), (P_LOW_CUT, 200.0)]);
    }
}
