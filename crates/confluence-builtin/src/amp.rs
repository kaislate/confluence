//! AMP STAGE: a compact guitar amplifier, from clean to crushing.
//!
//! The signal is tightened and brightened, driven through two lopsided gain
//! stages with a coupling capacitor between them, shaped by a tone stack, and
//! pushed into a power stage by `Master`: all of it at four times the rate, so
//! the distortion stays free of aliases. `Voicing` moves every value inside:
//! `Glass` is clean, `Ember` breaks up under the fingers, `Anvil` is a singing
//! lead and `Monolith` a tight modern wall. The cabinet is made of filters
//! (the cone's low resonance, the box's hollow, the breakup peak and the steep
//! fall above it), not of recordings. A change of voicing or cabinet glides.

use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::filter::{Coeffs, Svf, FLAT_Q};
use crate::oversample::{Oversampler4x, FACTOR, LATENCY};
use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{clean, db_to_gain, one_pole, saturate, Glides};
use crate::EffectInfo;

pub(crate) const NAME: &str = "amp";
const DISPLAY: &str = "Amp Stage";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A compact amplifier: four voicings from clean to high gain, a tone stack, a power stage and a built-in cabinet";

// Parameter ids, in the order PARAMS lists them.
const P_VOICING: u32 = 0;
const P_GAIN: u32 = 1;
const P_BASS: u32 = 2;
const P_MIDDLE: u32 = 3;
const P_TREBLE: u32 = 4;
const P_PRESENCE: u32 = 5;
const P_MASTER: u32 = 6;
const P_CABINET: u32 = 7;

pub(crate) const PARAMS: &[ParamSpec] = &[
    ParamSpec::stepped(P_VOICING, "Voicing", 0.0, 3.0, 1.0).labels(&["Glass", "Ember", "Anvil", "Monolith"]),
    // How hard the gain stages are driven.
    ParamSpec::new(P_GAIN, "Gain", 0.0, 100.0, 50.0).unit("%"),
    // The tone stack: 50 is flat, 12 dB either way.
    ParamSpec::new(P_BASS, "Bass", 0.0, 100.0, 50.0).unit("%"),
    ParamSpec::new(P_MIDDLE, "Middle", 0.0, 100.0, 50.0).unit("%"),
    ParamSpec::new(P_TREBLE, "Treble", 0.0, 100.0, 50.0).unit("%"),
    // The bite after the power stage: 50 is flat, 9 dB either way.
    ParamSpec::new(P_PRESENCE, "Presence", 0.0, 100.0, 50.0).unit("%"),
    // The level into the power stage, which rounds off when it is pushed.
    ParamSpec::new(P_MASTER, "Master", 0.0, 100.0, 50.0).unit("%"),
    ParamSpec::stepped(P_CABINET, "Cabinet", 0.0, 4.0, 2.0).labels(&[
        "Off",
        "1x12 Open",
        "2x12 Open",
        "4x12 Closed",
        "4x10 Open",
    ]),
];

/// What a voicing sets inside the amplifier.
struct Voicing {
    /// The low cut before the gain, in Hz.
    tight: f64,
    /// Treble added before the gain, in dB.
    bright: f64,
    /// The first stage's gain with `Gain` at zero and at full, in dB.
    gain: [f64; 2],
    /// The second stage's gain, in dB.
    second: f64,
    /// How lopsided the stages are.
    bias: f64,
    /// The rolloff after the gain stages, in Hz.
    smooth: f64,
    /// The mid contour, in dB.
    contour: f64,
    /// The level into the power stage, in dB: the voicings come out alike.
    level: f64,
}

const VOICINGS: [Voicing; 4] = [
    Voicing {
        tight: 50.0,
        bright: 4.0,
        gain: [0.0, 24.0],
        second: 0.0,
        bias: 0.1,
        smooth: 12_000.0,
        contour: -3.0,
        level: 6.0,
    },
    Voicing {
        tight: 80.0,
        bright: 3.0,
        gain: [6.0, 38.0],
        second: 6.0,
        bias: 0.35,
        smooth: 9_000.0,
        contour: 1.0,
        level: 0.0,
    },
    Voicing {
        tight: 130.0,
        bright: 5.0,
        gain: [18.0, 52.0],
        second: 12.0,
        bias: 0.3,
        smooth: 6_500.0,
        contour: 3.0,
        level: -3.0,
    },
    Voicing {
        tight: 190.0,
        bright: 7.0,
        gain: [26.0, 62.0],
        second: 18.0,
        bias: 0.2,
        smooth: 7_500.0,
        contour: -3.0,
        level: -3.0,
    },
];

/// A cabinet as filters: frequencies in Hz, gains in dB.
struct Cabinet {
    /// Below this the cone moves no air.
    bottom: f64,
    /// The cone's resonance in the box.
    thump: [f64; 2],
    /// The hollow above it.
    hollow: [f64; 2],
    /// Where the cone breaks up.
    bite: [f64; 2],
    /// Above this it falls off, 24 dB per octave.
    top: f64,
}

const CABINETS: [Cabinet; 4] = [
    Cabinet { bottom: 95.0, thump: [130.0, 2.5], hollow: [450.0, -3.0], bite: [2_600.0, 4.0], top: 4_800.0 },
    Cabinet { bottom: 85.0, thump: [120.0, 3.0], hollow: [420.0, -3.5], bite: [3_000.0, 4.5], top: 5_200.0 },
    Cabinet { bottom: 70.0, thump: [105.0, 4.5], hollow: [380.0, -4.0], bite: [2_700.0, 5.0], top: 4_600.0 },
    Cabinet { bottom: 80.0, thump: [150.0, 2.0], hollow: [500.0, -2.5], bite: [3_400.0, 5.0], top: 5_800.0 },
];

/// The two resonances that make a flat 24 dB per octave from two filters.
const STEEP_Q: [f64; 2] = [0.541, 1.307];
/// The coupling capacitor between the gain stages.
const COUPLING_HZ: f32 = 30.0;
/// The power stage's ceiling, and the gain into it at full `Master`.
pub(crate) const POWER_LEVEL: f32 = 0.7;
const POWER_DRIVE: f32 = 4.0;

fn latency(_rate: f64) -> u32 {
    LATENCY
}

pub(crate) const AMP: EffectInfo = EffectInfo {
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
    let effect = Amp::new(rate as f32, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

// What glides in the amplifier, by index (frequencies in octaves above 1 Hz,
// gains in decibels).
const TIGHT: usize = 0;
const BRIGHT: usize = 1;
const FIRST: usize = 2;
const SECOND: usize = 3;
const BIAS: usize = 4;
const SMOOTH: usize = 5;
const BASS: usize = 6;
const MIDDLE: usize = 7;
const TREBLE: usize = 8;
const PRESENCE: usize = 9;
pub(crate) const LEVEL: usize = 10;

pub(crate) fn amp_target(values: &ParamValues) -> [f64; 11] {
    let v = &VOICINGS[(values.get(P_VOICING) as usize).min(VOICINGS.len() - 1)];
    let knob = |id: u32, db: f64| (values.get(id) / 50.0 - 1.0) * db;
    [
        v.tight.log2(),
        v.bright,
        v.gain[0] + (v.gain[1] - v.gain[0]) * values.get(P_GAIN) / 100.0,
        v.second,
        v.bias,
        v.smooth.log2(),
        knob(P_BASS, 12.0),
        knob(P_MIDDLE, 12.0) + v.contour,
        knob(P_TREBLE, 12.0),
        knob(P_PRESENCE, 9.0),
        v.level,
    ]
}

/// The cabinet's eight filter settings, and how much of it is heard. Switched
/// off it keeps the last cabinet (`now`), and only fades out.
pub(crate) fn cabinet_target(values: &ParamValues, now: &[f64; 9]) -> [f64; 9] {
    let choice = values.get(P_CABINET) as usize;
    let Some(c) = choice.checked_sub(1).and_then(|i| CABINETS.get(i)) else {
        let mut off = *now;
        off[8] = 0.0;
        return off;
    };
    [
        c.bottom.log2(),
        c.thump[0].log2(),
        c.thump[1],
        c.hollow[0].log2(),
        c.hollow[1],
        c.bite[0].log2(),
        c.bite[1],
        c.top.log2(),
        1.0,
    ]
}

/// Everything the channels share, worked out from the glides.
pub(crate) struct Settings {
    pub(crate) tight: Coeffs,
    pub(crate) bright: Coeffs,
    pub(crate) presence: Coeffs,
    /// The tone stack, at the oversampled rate.
    pub(crate) stack: [Coeffs; 3],
    pub(crate) first: f32,
    pub(crate) second: f32,
    pub(crate) bias: f32,
    pub(crate) smooth: f32,
    pub(crate) level: f32,
}

impl Settings {
    pub(crate) fn new(g: &[f64; 11], rate: f32) -> Self {
        let over = rate * FACTOR as f32;
        let gain = |i: usize| db_to_gain(g[i] as f32);
        Settings {
            tight: Coeffs::high_pass(g[TIGHT].exp2(), FLAT_Q, rate),
            bright: Coeffs::high_shelf(1_500.0, g[BRIGHT], rate),
            presence: Coeffs::high_shelf(3_500.0, g[PRESENCE], rate),
            stack: [
                Coeffs::low_shelf(150.0, g[BASS], over),
                Coeffs::bell(650.0, g[MIDDLE], 0.7, over),
                Coeffs::high_shelf(2_200.0, g[TREBLE], over),
            ],
            first: gain(FIRST),
            second: gain(SECOND),
            bias: g[BIAS] as f32,
            smooth: one_pole(g[SMOOTH].exp2() as f32, over),
            level: gain(LEVEL),
        }
    }
}

pub(crate) fn cabinet_coeffs(g: &[f64; 9], rate: f32) -> [Coeffs; 6] {
    [
        Coeffs::high_pass(g[0].exp2(), 0.9, rate),
        Coeffs::bell(g[1].exp2(), g[2], 1.4, rate),
        Coeffs::bell(g[3].exp2(), g[4], 0.8, rate),
        Coeffs::bell(g[5].exp2(), g[6], 1.2, rate),
        Coeffs::low_pass(g[7].exp2(), STEEP_Q[0], rate),
        Coeffs::low_pass(g[7].exp2(), STEEP_Q[1], rate),
    ]
}

/// The effect itself: one amplifier's settings, one signal path per channel.
pub struct Amp {
    rate: f32,
    values: Arc<ParamValues>,
    glides: Glides<11>,
    settings: Settings,
    cabinet: Glides<9>,
    cabinet_coeffs: [Coeffs; 6],
    master: Smoothed,
    coupling: f32,
    dc: Coeffs,
    channels: Vec<Channel>,
}

/// One channel's filters and oversampler.
struct Channel {
    tight: Svf,
    bright: Svf,
    oversampler: Oversampler4x,
    coupling: f32,
    smooth: f32,
    stack: [Svf; 3],
    dc: Svf,
    presence: Svf,
    cabinet: [Svf; 6],
}

impl Amp {
    fn new(rate: f32, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let glides = Glides::new(amp_target(&values), 20.0, rate);
        let cabinet = Glides::new(cabinet_target(&values, &[1.0; 9]), 20.0, rate);
        let mut master = Smoothed::new(master_gain(&values));
        master.set_time(20.0, rate);
        Amp {
            rate,
            settings: Settings::new(glides.get(), rate),
            glides,
            cabinet_coeffs: cabinet_coeffs(cabinet.get(), rate),
            cabinet,
            master,
            values,
            coupling: one_pole(COUPLING_HZ, rate * FACTOR as f32),
            dc: Coeffs::high_pass(15.0, FLAT_Q, rate),
            channels: (0..channels.max(1))
                .map(|_| Channel {
                    tight: Svf::default(),
                    bright: Svf::default(),
                    oversampler: Oversampler4x::new(),
                    coupling: 0.0,
                    smooth: 0.0,
                    stack: [Svf::default(); 3],
                    dc: Svf::default(),
                    presence: Svf::default(),
                    cabinet: [Svf::default(); 6],
                })
                .collect(),
        }
    }
}

/// `Master` as a gain into the power stage: a knob that starts at silence.
pub(crate) fn master_gain(values: &ParamValues) -> f32 {
    (values.get_f32(P_MASTER) / 100.0).powi(2) * POWER_DRIVE
}

impl Processor for Amp {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        self.glides.set_target(amp_target(&self.values));
        self.cabinet.set_target(cabinet_target(&self.values, self.cabinet.get()));
        self.master.set_target(master_gain(&self.values));
        for n in 0..io.frames() {
            if self.glides.step() {
                self.settings = Settings::new(self.glides.get(), self.rate);
            }
            if self.cabinet.step() {
                self.cabinet_coeffs = cabinet_coeffs(self.cabinet.get(), self.rate);
            }
            let boxed = self.cabinet.get()[8];
            let power = self.master.step() * self.settings.level;
            for (c, ch) in self.channels.iter_mut().enumerate().take(io.channels()) {
                let (send, ret) = io.split(c);
                let x = ch.amplify(clean(send[n]), &self.settings, power, self.coupling);
                let mut x = ch.dc.tick(ch.presence.tick(x as f64, &self.settings.presence), &self.dc);
                let dry = x;
                for (f, coeffs) in ch.cabinet.iter_mut().zip(&self.cabinet_coeffs) {
                    x = f.tick(x, coeffs);
                }
                ret[n] = flush_denormal((dry + (x - dry) * boxed) as f32);
            }
        }
        Ok(())
    }
}

impl Channel {
    /// The input filters, both gain stages, the tone stack and the power stage.
    fn amplify(&mut self, x: f32, s: &Settings, power: f32, coupling: f32) -> f32 {
        let x = self.bright.tick(self.tight.tick(x as f64, &s.tight), &s.bright) as f32;
        let (blocked, smooth, stack) = (&mut self.coupling, &mut self.smooth, &mut self.stack);
        // Taking off what each stage gives at rest keeps silence silent.
        let rest = saturate(s.bias);
        self.oversampler.run(x, |x| {
            let one = saturate(x * s.first + s.bias) - rest;
            *blocked = flush_denormal(*blocked + (one - *blocked) * coupling);
            // The second stage turns the wave over: it leans the other way.
            let two = saturate((*blocked - one) * s.second + s.bias) - rest;
            *smooth = flush_denormal(*smooth + (two - *smooth) * s.smooth);
            let toned = stack.iter_mut().zip(&s.stack).fold(*smooth as f64, |x, (f, c)| f.tick(x, c));
            POWER_LEVEL * saturate(toned as f32 * power)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    fn amp(settings: &[(u32, f64)]) -> (Amp, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        set(&values, settings);
        (Amp::new(RATE, 1, values.clone()), values)
    }

    /// Harmonics (2 to 12) of a 200 Hz tone against the fundamental, in dB.
    fn distortion(settings: &[(u32, f64)], level: f32) -> f32 {
        let out = run_mono(&mut amp(settings).0, &sine(200.0, level, 24_000));
        let late = &out[12_000..];
        let h: f32 = (2..=12).map(|k| tone(late, k as f64 * 200.0, RATE).powi(2)).sum();
        db(h.sqrt() / tone(late, 200.0, RATE))
    }

    #[test]
    fn gain_and_voicing_go_from_clean_to_crushing() {
        let at = |voicing: usize, gain: f64| {
            distortion(&[(P_VOICING, voicing as f64), (P_GAIN, gain), (P_MASTER, 25.0), (P_CABINET, 0.0)], 0.05)
        };
        let mut last = -200.0;
        for (v, name) in PARAMS[0].labels.iter().enumerate() {
            let (low, half, full) = (at(v, 0.0), at(v, 50.0), at(v, 100.0));
            println!("{name}: harmonics {low:.1}, {half:.1}, {full:.1} dB at gain 0, 50, 100");
            assert!(low < half && half < full + 1.0, "{name}: more gain, more dirt");
            // Compared with the gain down: turned up, the last two are both
            // close to a square wave.
            assert!(low > last, "{name} is dirtier than the one before");
            last = low;
        }
        assert!(at(0, 0.0) < -35.0, "Glass is clean at low gain: {}", at(0, 0.0));
        assert!(at(3, 100.0) > -12.0, "Monolith is not: {}", at(3, 100.0));
    }

    /// Each tone control moves its own band by the decibels it promises.
    #[test]
    fn the_tone_stack_moves_its_bands() {
        let clean = [(P_VOICING, 0.0), (P_GAIN, 0.0), (P_MASTER, 20.0), (P_CABINET, 0.0)];
        for (id, name, hz, want) in [
            (P_BASS, "Bass", 50.0, 24.0),
            (P_MIDDLE, "Middle", 650.0, 24.0),
            (P_TREBLE, "Treble", 9_000.0, 24.0),
            (P_PRESENCE, "Presence", 12_000.0, 18.0),
        ] {
            let at = |v: f64| {
                let mut s = clean.to_vec();
                s.push((id, v));
                let out = run_mono(&mut amp(&s).0, &sine(hz, 0.01, 24_000));
                db(tone(&out[12_000..], hz, RATE))
            };
            let range = at(100.0) - at(0.0);
            println!("{name}: {range:.1} dB at {hz} Hz");
            assert!((range - want).abs() < 1.5, "{name}: {range} dB");
        }
    }

    #[test]
    fn a_cabinet_takes_the_fizz_off() {
        let at = |cabinet: usize, hz: f64| {
            let s = [(P_VOICING, 0.0), (P_GAIN, 0.0), (P_MASTER, 20.0), (P_CABINET, cabinet as f64)];
            let out = run_mono(&mut amp(&s).0, &sine(hz, 0.01, 24_000));
            db(tone(&out[12_000..], hz, RATE))
        };
        for (c, name) in PARAMS[P_CABINET as usize].labels.iter().enumerate().skip(1) {
            let [low, mid, bite, fizz] = [30.0, 1_000.0, 2_800.0, 12_000.0].map(|hz| at(c, hz) - at(0, hz));
            println!("{name}: {low:.1} dB at 30 Hz, {mid:.1} at 1 kHz, {bite:.1} at 2.8 kHz, {fizz:.1} at 12 kHz");
            assert!(low < -12.0 && mid.abs() < 3.0 && bite > 1.5 && fizz < -24.0, "{name}");
        }
    }

    #[test]
    fn master_starts_at_silence_and_the_voicings_come_out_alike() {
        let level = |settings: &[(u32, f64)]| {
            let out = run_mono(&mut amp(settings).0, &sine(220.0, 0.15, 24_000));
            db(rms(&out[12_000..]))
        };
        assert!(level(&[(P_MASTER, 0.0)]) < -120.0);
        let levels = [0.0, 1.0, 2.0, 3.0].map(|v| level(&[(P_VOICING, v)]));
        println!("voicing levels: {levels:.1?} dB");
        let (low, high) = levels.iter().fold((99.0f32, -99.0f32), |(l, h), x| (l.min(*x), h.max(*x)));
        assert!(high - low < 8.0 && high < 0.0, "{levels:?}");
    }

    /// Switching voicing or cabinet on a held note makes no click: nothing
    /// jumps further in one sample than the notes themselves do.
    #[test]
    fn a_change_of_voicing_or_cabinet_does_not_click() {
        let x = sine(110.0, 0.1, 24_000);
        for (id, a, b) in [(P_VOICING, 0.0, 1.0), (P_CABINET, 3.0, 0.0), (P_CABINET, 1.0, 4.0)] {
            let step = |out: &[f32]| out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
            let settings = |v: f64| [(P_GAIN, 20.0), (P_CABINET, 0.0), (id, v)];
            let (mut e, values) = amp(&settings(a));
            let mut out = run_mono(&mut e, &x);
            let before = step(&out[12_000..]);
            values.set(id, b).unwrap();
            out = run_mono(&mut e, &x);
            let (during, after) = (step(&out[..6_000]), step(&out[12_000..]));
            assert!(during < before.max(after) * 1.5, "{id}: {during} between {before} and {after}");
        }
    }

    #[test]
    fn it_holds_the_audio_thread_rules() {
        let hot = |voicing: usize, cabinet: usize| {
            [
                (P_VOICING, voicing as f64),
                (P_GAIN, 100.0),
                (P_BASS, 100.0),
                (P_MIDDLE, 100.0),
                (P_TREBLE, 100.0),
                (P_PRESENCE, 100.0),
                (P_MASTER, 100.0),
                (P_CABINET, cabinet as f64),
            ]
        };
        holds_the_rules(make, &hot(3, 0), 8.0);
        holds_the_rules(make, &hot(0, 3), 8.0);
        state_round_trips(make, &hot(2, 1));
    }
}
