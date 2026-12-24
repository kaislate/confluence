//! COMPRESSOR: a stereo-linked feed-forward compressor with a soft knee.
//!
//! The detector reads the loudest channel, through a low cut that keeps bass
//! from pumping everything else, and holds its peaks so a tone reads as one
//! steady level. The gain computer turns that level into decibels of
//! reduction along the threshold, ratio and knee, and `Attack` and `Release`
//! smooth the reduction itself, so both are true time constants whatever the
//! programme. Every channel gets the same gain: the image never leans. `Mix`
//! blends the untouched signal back in (parallel compression).

use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::filter::{Coeffs, Svf, FLAT_Q};
use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{clean, db_to_gain, gain_to_db, lerp, time_coeff, Glides, PeakHold};
use crate::EffectInfo;

pub(crate) const NAME: &str = "compressor";
const DISPLAY: &str = "Compressor";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A stereo-linked compressor with a soft knee, makeup gain, a detector low cut and a parallel mix";

// Parameter ids, in the order PARAMS lists them.
const P_THRESHOLD: u32 = 0;
const P_RATIO: u32 = 1;
const P_ATTACK: u32 = 2;
const P_RELEASE: u32 = 3;
const P_KNEE: u32 = 4;
const P_MAKEUP: u32 = 5;
const P_DETECTOR_CUT: u32 = 6;
const P_MIX: u32 = 7;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // The peak level above which it turns down.
    ParamSpec::new(P_THRESHOLD, "Threshold", -60.0, 0.0, -18.0).unit("dB"),
    // How many decibels in make one decibel out above the threshold.
    ParamSpec::new(P_RATIO, "Ratio", 1.0, 20.0, 4.0).unit(":1"),
    ParamSpec::new(P_ATTACK, "Attack", 0.1, 200.0, 10.0).unit("ms"),
    ParamSpec::new(P_RELEASE, "Release", 5.0, 2_000.0, 120.0).unit("ms"),
    // The width of the bend around the threshold.
    ParamSpec::new(P_KNEE, "Knee", 0.0, 24.0, 6.0).unit("dB"),
    ParamSpec::new(P_MAKEUP, "Makeup", 0.0, 24.0, 0.0).unit("dB"),
    // What the detector does not hear, so bass does not pump the rest.
    ParamSpec::new(P_DETECTOR_CUT, "Detector Low Cut", 20.0, 500.0, 80.0).unit("Hz").off_at(20.0),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
];

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const COMPRESSOR: EffectInfo = EffectInfo {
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
    let effect = Compressor::new(rate as f32, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The gain (in dB, never above zero) for a level of `level` dB.
pub(crate) fn reduction(level: f32, threshold: f32, ratio: f32, knee: f32) -> f32 {
    let over = level - threshold;
    let slope = 1.0 / ratio.max(1.0) - 1.0;
    if knee > 0.0 && over.abs() * 2.0 < knee {
        slope * (over + knee * 0.5).powi(2) / (2.0 * knee)
    } else {
        slope * over.max(0.0)
    }
}

/// The effect itself: one detector and one gain for the whole bus.
pub struct Compressor {
    rate: f32,
    values: Arc<ParamValues>,
    smooth: Smooth,
    /// The detector's low cut: octaves above 1 Hz, and how much is heard.
    cut: Glides<2>,
    cut_coeffs: Coeffs,
    /// The detector filter of each channel.
    detectors: Vec<Svf>,
    peak: PeakHold,
    /// The smoothed reduction, in dB.
    gain_db: f32,
}

impl Compressor {
    fn new(rate: f32, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let cut = Glides::new(cut_target(&values), 20.0, rate);
        Compressor {
            rate,
            smooth: Smooth::new(rate),
            cut_coeffs: cut_coeffs(&cut, rate),
            cut,
            values,
            detectors: vec![Svf::default(); channels.max(1)],
            peak: PeakHold::new(rate),
            gain_db: 0.0,
        }
    }
}

fn cut_target(values: &ParamValues) -> [f64; 2] {
    [values.get(P_DETECTOR_CUT).log2(), if values.is_off(P_DETECTOR_CUT) { 0.0 } else { 1.0 }]
}

fn cut_coeffs(cut: &Glides<2>, rate: f32) -> Coeffs {
    Coeffs::high_pass(cut.get()[0].exp2(), FLAT_Q, rate)
}

impl Processor for Compressor {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        self.smooth.target(&self.values);
        self.cut.set_target(cut_target(&self.values));
        let attack = time_coeff(self.values.get_f32(P_ATTACK), self.rate);
        let release = time_coeff(self.values.get_f32(P_RELEASE), self.rate);
        let channels = io.channels().min(self.detectors.len());
        for n in 0..io.frames() {
            if self.cut.step() {
                self.cut_coeffs = cut_coeffs(&self.cut, self.rate);
            }
            let heard = self.cut.get()[1];
            let mut level = 0.0f32;
            for (c, detector) in self.detectors.iter_mut().enumerate().take(channels) {
                let x = clean(io.send(c)[n]) as f64;
                let cut = detector.tick(x, &self.cut_coeffs);
                level = level.max((x + (cut - x) * heard).abs() as f32);
            }
            let s = &mut self.smooth;
            let (threshold, ratio, knee) = (s.threshold.step(), s.ratio.step(), s.knee.step());
            let want = reduction(gain_to_db(self.peak.step(level)), threshold, ratio, knee);
            let coeff = if want < self.gain_db { attack } else { release };
            self.gain_db = flush_denormal(self.gain_db + (want - self.gain_db) * coeff);
            // The makeup belongs to the compressed path only.
            let gain = lerp(1.0, db_to_gain(self.gain_db + s.makeup.step()), s.mix.step());
            for c in 0..channels {
                let (send, ret) = io.split(c);
                ret[n] = flush_denormal(clean(send[n]) * gain);
            }
        }
        Ok(())
    }
}

/// The continuous parameters, smoothed per sample.
struct Smooth {
    threshold: Smoothed,
    ratio: Smoothed,
    knee: Smoothed,
    makeup: Smoothed,
    mix: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            threshold: Smoothed::new(-18.0),
            ratio: Smoothed::new(4.0),
            knee: Smoothed::new(6.0),
            makeup: Smoothed::new(0.0),
            mix: Smoothed::new(1.0),
        };
        for x in [&mut s.threshold, &mut s.ratio, &mut s.knee, &mut s.makeup, &mut s.mix] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.threshold.set_target(values.get_f32(P_THRESHOLD));
        self.ratio.set_target(values.get_f32(P_RATIO));
        self.knee.set_target(values.get_f32(P_KNEE));
        self.makeup.set_target(values.get_f32(P_MAKEUP));
        self.mix.set_target(values.get_f32(P_MIX) / 100.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    fn compressor(channels: usize, settings: &[(u32, f64)]) -> Compressor {
        let values = Arc::new(ParamValues::new(PARAMS));
        set(&values, settings);
        Compressor::new(RATE, channels, values)
    }

    /// The settled output level for a 1 kHz tone of `level` dB peak.
    fn settled(settings: &[(u32, f64)], level: f32, hz: f64) -> f32 {
        let mut e = compressor(1, settings);
        let out = run_mono(&mut e, &sine(hz, db_to_gain(level), 48_000));
        db(tone(&out[24_000..], hz, RATE))
    }

    #[test]
    fn the_static_curve_follows_threshold_ratio_and_knee() {
        let hard = [(P_THRESHOLD, -30.0), (P_RATIO, 4.0), (P_KNEE, 0.0)];
        let soft = [(P_THRESHOLD, -20.0), (P_RATIO, 8.0), (P_KNEE, 12.0)];
        let mut worst = 0.0f32;
        for (settings, level, want) in [
            (&hard, -50.0, -50.0),
            (&hard, -30.0, -30.0),
            (&hard, -18.0, -27.0),
            (&hard, 0.0, -22.5),
            (&soft, -40.0, -40.0),
            // Centre of the knee: slope·(knee/2)²/(2·knee) = -0.875·1.5 dB.
            (&soft, -20.0, -21.3125),
            (&soft, -4.0, -18.0),
        ] {
            let got = settled(settings, level, 1_000.0);
            println!("in {level} dB: out {got:.2} dB (want {want})");
            worst = worst.max((got - want).abs());
        }
        assert!(worst < 1.0, "off the curve by {worst} dB");
    }

    /// After one attack time 63% of the reduction is there, and after one
    /// release time 63% of it has gone.
    #[test]
    fn attack_and_release_are_time_constants() {
        let settings = [(P_THRESHOLD, -40.0), (P_RATIO, 20.0), (P_KNEE, 0.0), (P_ATTACK, 20.0), (P_RELEASE, 200.0)];
        let mut e = compressor(1, &settings);
        run_mono(&mut e, &vec![0.0; 24_000]);
        run_mono(&mut e, &sine(1_000.0, 1.0, 960));
        let full = -38.0;
        println!("after one attack: {:.1} dB of {full}", e.gain_db);
        assert!((e.gain_db / full - 0.632).abs() < 0.05, "{}", e.gain_db);
        run_mono(&mut e, &sine(1_000.0, 1.0, 24_000));
        assert!((e.gain_db - full).abs() < 0.2, "{}", e.gain_db);
        // The detector's hold comes on top of the release.
        run_mono(&mut e, &vec![0.0; 9_600 + 1_000]);
        println!("after one release: {:.1} dB", e.gain_db);
        assert!((e.gain_db / full - 0.368).abs() < 0.06, "{}", e.gain_db);
    }

    #[test]
    fn the_detector_low_cut_ignores_bass() {
        let bass = |cut: f64| {
            settled(&[(P_THRESHOLD, -30.0), (P_KNEE, 0.0), (P_DETECTOR_CUT, cut), (P_ATTACK, 1.0)], -10.0, 50.0) + 10.0
        };
        let (open, cut) = (bass(20.0), bass(500.0));
        println!("50 Hz reduction: {open:.1} dB, with the detector cut {cut:.1} dB");
        assert!((open + 15.0).abs() < 1.0, "off: bass is compressed fully: {open}");
        assert!(cut > -0.5, "the detector no longer hears it: {cut}");
    }

    #[test]
    fn the_channels_share_one_gain_and_mix_blends_the_dry() {
        let settings = [(P_THRESHOLD, -30.0), (P_KNEE, 0.0), (P_MAKEUP, 6.0)];
        let (loud, quiet) = (sine(1_000.0, 0.5, 24_000), sine(700.0, 0.01, 24_000));
        let out = run(&mut compressor(2, &settings), &[loud.clone(), quiet.clone()], BLOCK);
        for n in 12_000..24_000 {
            let same = out[0][n] * quiet[n] - out[1][n] * loud[n];
            assert!(same.abs() < 1.0e-6, "the gains differ at {n}");
        }
        let dry = run_mono(&mut compressor(1, &[settings[0], settings[2], (P_MIX, 0.0)]), &loud);
        assert!((db(rms(&dry[12_000..]) / rms(&loud[12_000..]))).abs() < 0.01, "dry has no makeup");
    }

    #[test]
    fn it_holds_the_audio_thread_rules() {
        let settings = [
            (P_THRESHOLD, -60.0),
            (P_RATIO, 20.0),
            (P_ATTACK, 0.1),
            (P_RELEASE, 5.0),
            (P_KNEE, 24.0),
            (P_MAKEUP, 24.0),
            (P_DETECTOR_CUT, 500.0),
        ];
        holds_the_rules(make, &settings, 80.0);
        holds_the_rules(make, &[(P_KNEE, 0.0), (P_DETECTOR_CUT, 20.0)], 5.0);
        state_round_trips(make, &settings);
    }
}
