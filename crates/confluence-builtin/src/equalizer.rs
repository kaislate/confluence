//! PARAMETRIC EQ: a low cut, a low shelf, three bells, a high shelf and a high
//! cut in series, with no latency.
//!
//! Every band is a trapezoidal state-variable filter (see [`crate::filter`]):
//! the response of the usual cookbook biquad, but well behaved while it moves.
//! Frequencies glide in octaves and gains in decibels, sample by sample, and
//! the coefficients follow them exactly while anything moves and are kept once
//! it has settled, so a turned knob never zips. A flat shelf or bell passes its
//! input untouched. The two cuts switch off at the end of their range: they
//! are faded out against their own input rather than switched.

use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::filter::{Coeffs, Svf, FLAT_Q};
use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{clean, db_to_gain, Glides};
use crate::EffectInfo;

pub(crate) const NAME: &str = "equalizer";
const DISPLAY: &str = "Parametric EQ";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A zero-latency equalizer: low and high cut, low and high shelf, and three bells with frequency, gain and Q";

// Parameter ids, in the order PARAMS lists them.
const P_LOW_CUT: u32 = 0;
const P_LOW_FREQ: u32 = 1;
const P_LOW_GAIN: u32 = 2;
const P_BELL1_FREQ: u32 = 3;
const P_BELL1_GAIN: u32 = 4;
const P_BELL1_Q: u32 = 5;
const P_BELL2_FREQ: u32 = 6;
const P_BELL2_GAIN: u32 = 7;
const P_BELL2_Q: u32 = 8;
const P_BELL3_FREQ: u32 = 9;
const P_BELL3_GAIN: u32 = 10;
const P_BELL3_Q: u32 = 11;
const P_HIGH_FREQ: u32 = 12;
const P_HIGH_GAIN: u32 = 13;
const P_HIGH_CUT: u32 = 14;
const P_OUTPUT: u32 = 15;

const GAIN_DB: f64 = 18.0;

const fn freq(id: u32, name: &'static str, min: f64, max: f64, default: f64) -> ParamSpec {
    ParamSpec::new(id, name, min, max, default).unit("Hz")
}

const fn gain(id: u32, name: &'static str) -> ParamSpec {
    ParamSpec::new(id, name, -GAIN_DB, GAIN_DB, 0.0).unit("dB")
}

pub(crate) const PARAMS: &[ParamSpec] = &[
    // Removes rumble below it (12 dB per octave).
    freq(P_LOW_CUT, "Low Cut", 20.0, 1_000.0, 20.0).off_at(20.0),
    freq(P_LOW_FREQ, "Low Shelf Freq", 30.0, 1_000.0, 100.0),
    gain(P_LOW_GAIN, "Low Shelf Gain"),
    freq(P_BELL1_FREQ, "Bell 1 Freq", 20.0, 20_000.0, 250.0),
    gain(P_BELL1_GAIN, "Bell 1 Gain"),
    ParamSpec::new(P_BELL1_Q, "Bell 1 Q", 0.1, 18.0, 1.0),
    freq(P_BELL2_FREQ, "Bell 2 Freq", 20.0, 20_000.0, 1_000.0),
    gain(P_BELL2_GAIN, "Bell 2 Gain"),
    ParamSpec::new(P_BELL2_Q, "Bell 2 Q", 0.1, 18.0, 1.0),
    freq(P_BELL3_FREQ, "Bell 3 Freq", 20.0, 20_000.0, 4_000.0),
    gain(P_BELL3_GAIN, "Bell 3 Gain"),
    ParamSpec::new(P_BELL3_Q, "Bell 3 Q", 0.1, 18.0, 1.0),
    freq(P_HIGH_FREQ, "High Shelf Freq", 1_000.0, 20_000.0, 8_000.0),
    gain(P_HIGH_GAIN, "High Shelf Gain"),
    // Removes hiss above it (12 dB per octave).
    freq(P_HIGH_CUT, "High Cut", 1_000.0, 20_000.0, 20_000.0).off_at(20_000.0),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// How long a turned knob takes to arrive.
const GLIDE_MS: f32 = 20.0;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const EQUALIZER: EffectInfo = EffectInfo {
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
    let effect = Equalizer::new(rate as f32, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// A band's kind, with the ids of its parameters.
#[derive(Clone, Copy)]
pub(crate) enum Shape {
    LowCut(u32),
    LowShelf(u32, u32),
    Bell(u32, u32, u32),
    HighShelf(u32, u32),
    HighCut(u32),
}

pub(crate) const SHAPES: [Shape; 7] = [
    Shape::LowCut(P_LOW_CUT),
    Shape::LowShelf(P_LOW_FREQ, P_LOW_GAIN),
    Shape::Bell(P_BELL1_FREQ, P_BELL1_GAIN, P_BELL1_Q),
    Shape::Bell(P_BELL2_FREQ, P_BELL2_GAIN, P_BELL2_Q),
    Shape::Bell(P_BELL3_FREQ, P_BELL3_GAIN, P_BELL3_Q),
    Shape::HighShelf(P_HIGH_FREQ, P_HIGH_GAIN),
    Shape::HighCut(P_HIGH_CUT),
];

/// One band's moving settings and the coefficients made from them.
struct Band {
    shape: Shape,
    /// Octaves above 1 Hz, decibels, Q in octaves, and how much is heard.
    glide: Glides<4>,
    coeffs: Coeffs,
}

impl Band {
    fn new(shape: Shape, values: &ParamValues, rate: f32) -> Self {
        let glide = Glides::new(shape.target(values), GLIDE_MS, rate);
        let coeffs = shape.coeffs(glide.get(), rate);
        Band { shape, glide, coeffs }
    }

    fn step(&mut self, rate: f32) {
        if self.glide.step() {
            self.coeffs = self.shape.coeffs(self.glide.get(), rate);
        }
    }
}

impl Shape {
    pub(crate) fn target(self, v: &ParamValues) -> [f64; 4] {
        let flat = FLAT_Q.log2();
        let on = |id: u32| if v.is_off(id) { 0.0 } else { 1.0 };
        match self {
            Shape::LowCut(f) | Shape::HighCut(f) => [v.get(f).log2(), 0.0, flat, on(f)],
            Shape::LowShelf(f, g) | Shape::HighShelf(f, g) => [v.get(f).log2(), v.get(g), flat, 1.0],
            Shape::Bell(f, g, q) => [v.get(f).log2(), v.get(g), v.get(q).log2(), 1.0],
        }
    }

    pub(crate) fn coeffs(self, [octave, db, q, _]: &[f64; 4], rate: f32) -> Coeffs {
        let (hz, q) = (octave.exp2(), q.exp2());
        match self {
            Shape::LowCut(_) => Coeffs::high_pass(hz, q, rate),
            Shape::LowShelf(..) => Coeffs::low_shelf(hz, *db, rate),
            Shape::Bell(..) => Coeffs::bell(hz, *db, q, rate),
            Shape::HighShelf(..) => Coeffs::high_shelf(hz, *db, rate),
            Shape::HighCut(_) => Coeffs::low_pass(hz, q, rate),
        }
    }
}

/// The effect itself: one set of bands, one set of filter states per channel.
pub struct Equalizer {
    rate: f32,
    values: Arc<ParamValues>,
    bands: [Band; SHAPES.len()],
    output: Smoothed,
    channels: Vec<[Svf; SHAPES.len()]>,
}

impl Equalizer {
    fn new(rate: f32, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let mut output = Smoothed::new(1.0);
        output.set_time(GLIDE_MS, rate);
        Equalizer {
            rate,
            bands: SHAPES.map(|s| Band::new(s, &values, rate)),
            values,
            output,
            channels: vec![[Svf::default(); SHAPES.len()]; channels.max(1)],
        }
    }
}

impl Processor for Equalizer {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        for band in &mut self.bands {
            band.glide.set_target(band.shape.target(&self.values));
        }
        self.output.set_target(db_to_gain(self.values.get_f32(P_OUTPUT)));
        for n in 0..io.frames() {
            for band in &mut self.bands {
                band.step(self.rate);
            }
            let gain = self.output.step();
            for (c, states) in self.channels.iter_mut().enumerate().take(io.channels()) {
                let (send, ret) = io.split(c);
                let mut x = clean(send[n]) as f64;
                for (state, band) in states.iter_mut().zip(&self.bands) {
                    let y = state.tick(x, &band.coeffs);
                    x += (y - x) * band.glide.get()[3];
                }
                ret[n] = flush_denormal(x as f32 * gain);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    fn eq(settings: &[(u32, f64)]) -> (Equalizer, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        set(&values, settings);
        (Equalizer::new(RATE, 1, values.clone()), values)
    }

    #[test]
    fn a_flat_equalizer_changes_nothing() {
        let (mut e, _values) = eq(&[]);
        let input = noise(8_192);
        assert_eq!(run_mono(&mut e, &input), input);
    }

    /// Every band's gain, at its own frequency and away from it, against the
    /// analogue prototype.
    #[test]
    fn every_band_has_the_gain_it_shows() {
        let bell = |f, g, q| [(P_BELL2_FREQ, f), (P_BELL2_GAIN, g), (P_BELL2_Q, q)];
        for (what, settings, hz, want) in [
            ("bell boost", &bell(1_000.0, 12.0, 1.0)[..], 1_000.0, 12.0),
            ("bell cut", &bell(100.0, -18.0, 4.0)[..], 100.0, -18.0),
            ("bell high", &bell(10_000.0, 9.0, 2.0)[..], 10_000.0, 9.0),
            ("bell far away", &bell(1_000.0, 12.0, 4.0)[..], 60.0, 0.0),
            ("bell 1", &[(P_BELL1_GAIN, 6.0)][..], 250.0, 6.0),
            ("bell 3", &[(P_BELL3_GAIN, -6.0)][..], 4_000.0, -6.0),
            ("low shelf", &[(P_LOW_GAIN, 10.0)][..], 25.0, 10.0),
            ("low shelf corner", &[(P_LOW_GAIN, 10.0)][..], 100.0, 5.0),
            ("low shelf far away", &[(P_LOW_GAIN, 10.0)][..], 3_000.0, 0.0),
            ("high shelf", &[(P_HIGH_FREQ, 3_000.0), (P_HIGH_GAIN, -10.0)][..], 16_000.0, -10.0),
            ("high shelf corner", &[(P_HIGH_GAIN, 8.0)][..], 8_000.0, 4.0),
            ("low cut corner", &[(P_LOW_CUT, 200.0)][..], 200.0, -3.0),
            ("low cut octave", &[(P_LOW_CUT, 200.0)][..], 100.0, -12.3),
            ("high cut corner", &[(P_HIGH_CUT, 2_000.0)][..], 2_000.0, -3.0),
            ("output", &[(P_OUTPUT, -9.0)][..], 1_000.0, -9.0),
        ] {
            let got = gain_at(&mut eq(settings).0, hz);
            println!("{what}: {got:.2} dB (want {want})");
            assert!((got - want).abs() < 0.5, "{what}: {got:.2} dB, want {want}");
        }
    }

    /// A big move of every control on a steady tone leaves no broadband trace:
    /// what lies above the tone is far below what an abrupt step leaves.
    #[test]
    fn a_turned_knob_does_not_zip() {
        let input = sine(500.0, 0.5, 48_000);
        let trace = |settings: &[(u32, f64)]| {
            let (mut e, values) = eq(&[]);
            run_mono(&mut e, &input[..24_000]);
            set(&values, settings);
            let out = run_mono(&mut e, &input[24_000..]);
            // Everything above 6 kHz, by a steep highpass.
            let c = Coeffs::high_pass(6_000.0, FLAT_Q, RATE);
            let mut f = [Svf::default(); 3];
            let high: Vec<f32> =
                out.iter().map(|x| f.iter_mut().fold(*x as f64, |x, f| f.tick(x, &c)) as f32).collect();
            db(peak(&high[2_000..]).max(peak(&high[64..2_000])))
        };
        for (what, settings) in [
            ("gain", &[(P_BELL2_FREQ, 500.0), (P_BELL2_GAIN, 18.0)][..]),
            ("low cut on", &[(P_LOW_CUT, 1_000.0)][..]),
            ("sweep", &[(P_BELL2_FREQ, 8_000.0), (P_LOW_GAIN, -18.0), (P_HIGH_CUT, 1_000.0)][..]),
        ] {
            let left = trace(settings);
            println!("{what}: {left:.1} dB above 6 kHz");
            assert!(left < -60.0, "{what}: {left:.1} dB");
        }
    }

    #[test]
    fn it_holds_the_audio_thread_rules() {
        let all: Vec<(u32, f64)> = PARAMS.iter().filter(|p| p.unit == "dB").map(|p| (p.id, p.max)).collect();
        holds_the_rules(make, &all, 400.0);
        holds_the_rules(make, &[(P_LOW_CUT, 1_000.0), (P_HIGH_CUT, 1_000.0), (P_BELL1_Q, 18.0)], 8.0);
        state_round_trips(make, &all);
    }

    #[test]
    fn the_cuts_read_off_at_the_end_of_their_range() {
        assert_eq!(PARAMS[P_LOW_CUT as usize].text(20.0), "Off");
        assert_eq!(PARAMS[P_HIGH_CUT as usize].text(20_000.0), "Off");
        assert_eq!(PARAMS[P_HIGH_CUT as usize].text(9_000.0), "9000.00 Hz");
    }
}
