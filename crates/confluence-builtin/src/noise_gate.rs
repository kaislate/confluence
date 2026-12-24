//! NOISE GATE: shuts the hum and hiss out between the notes.
//!
//! One detector reads the loudest channel and opens every channel together.
//! Three things keep it from chattering: the detector holds each peak across
//! the waveform's zero crossings; the level must fall `Hysteresis` below the
//! opening threshold before it counts as gone; and it must then stay gone for
//! `Hold`. Opening swells in along a one-pole curve; closing falls at a steady
//! rate in decibels, down to `Range`, so a decaying string fades naturally.

use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{clean, db_to_gain, time_coeff, PeakHold};
use crate::EffectInfo;

pub(crate) const NAME: &str = "noise-gate";
const DISPLAY: &str = "Noise Gate";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A stereo-linked gate with hysteresis and hold, so it opens on the note and closes once without chatter";

// Parameter ids, in the order PARAMS lists them.
const P_THRESHOLD: u32 = 0;
const P_HYSTERESIS: u32 = 1;
const P_ATTACK: u32 = 2;
const P_HOLD: u32 = 3;
const P_RELEASE: u32 = 4;
const P_RANGE: u32 = 5;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // The peak level that opens the gate.
    ParamSpec::new(P_THRESHOLD, "Threshold", -80.0, 0.0, -45.0).unit("dB"),
    // How far below that the level must fall before it may close.
    ParamSpec::new(P_HYSTERESIS, "Hysteresis", 0.0, 24.0, 6.0).unit("dB"),
    // How long it takes to open (to 95%).
    ParamSpec::new(P_ATTACK, "Attack", 0.1, 100.0, 1.0).unit("ms"),
    // How long the level must stay down before it closes.
    ParamSpec::new(P_HOLD, "Hold", 0.0, 500.0, 50.0).unit("ms"),
    // How long it takes to close all the way.
    ParamSpec::new(P_RELEASE, "Release", 5.0, 2_000.0, 100.0).unit("ms"),
    // The gain while closed.
    ParamSpec::new(P_RANGE, "Range", -90.0, 0.0, -80.0).unit("dB"),
];

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const NOISE_GATE: EffectInfo = EffectInfo {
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
    let effect = NoiseGate::new(rate as f32, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The effect itself: one detector and one gain for the whole bus.
pub struct NoiseGate {
    rate: f32,
    channels: usize,
    values: Arc<ParamValues>,
    peak: PeakHold,
    open: bool,
    /// Samples the level has been down for.
    down: u32,
    /// The gate's gain now.
    gain: f32,
    /// The closed gain, in dB.
    range: Smoothed,
}

impl NoiseGate {
    fn new(rate: f32, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let mut range = Smoothed::new(values.get_f32(P_RANGE));
        range.set_time(20.0, rate);
        let gain = db_to_gain(range.value());
        NoiseGate {
            rate,
            channels: channels.max(1),
            values,
            peak: PeakHold::new(rate),
            open: false,
            down: 0,
            gain,
            range,
        }
    }
}

impl Processor for NoiseGate {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let get = |id| self.values.get_f32(id);
        let samples = |ms: f32| (ms * 0.001 * self.rate).max(1.0);
        let opens = db_to_gain(get(P_THRESHOLD));
        let closes = db_to_gain(get(P_THRESHOLD) - get(P_HYSTERESIS));
        let hold = samples(get(P_HOLD)) as u32;
        // Three time constants make 95%.
        let attack = time_coeff(get(P_ATTACK) / 3.0, self.rate);
        self.range.set_target(get(P_RANGE));
        let fall = db_to_gain(self.range.target() / samples(get(P_RELEASE)));
        // The floor may move while the gate is shut: follow it without a step.
        let settle = time_coeff(5.0, self.rate);
        let channels = io.channels().min(self.channels);
        for n in 0..io.frames() {
            let level = (0..channels).fold(0.0f32, |m, c| m.max(clean(io.send(c)[n]).abs()));
            let level = self.peak.step(level);
            if level >= opens {
                self.open = true;
                self.down = 0;
            } else if self.open {
                self.down = if level < closes { self.down + 1 } else { 0 };
                self.open = self.down <= hold;
            }
            let floor = db_to_gain(self.range.step());
            if self.open {
                self.gain += (1.0 - self.gain) * attack;
            } else if self.gain > floor {
                self.gain = (self.gain * fall).max(floor);
            } else {
                self.gain += (floor - self.gain) * settle;
            }
            for c in 0..channels {
                let (send, ret) = io.split(c);
                ret[n] = flush_denormal(clean(send[n]) * self.gain);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    fn gate(channels: usize, settings: &[(u32, f64)]) -> NoiseGate {
        let values = Arc::new(ParamValues::new(PARAMS));
        set(&values, settings);
        NoiseGate::new(RATE, channels, values)
    }

    /// How often the gate changes between open and shut over `input`.
    fn flips(e: &mut NoiseGate, input: &[f32]) -> usize {
        let (mut flips, mut open) = (0, e.open);
        for x in input.chunks(16) {
            run_mono(e, x);
            flips += usize::from(e.open != open);
            open = e.open;
        }
        flips
    }

    #[test]
    fn it_passes_notes_and_shuts_out_noise_by_the_range() {
        for range in [-80.0, -20.0] {
            let mut e = gate(1, &[(P_THRESHOLD, -40.0), (P_RANGE, range)]);
            let hum = sine(100.0, db_to_gain(-50.0), 24_000);
            let out = run_mono(&mut e, &hum);
            let shut = db(rms(&out[12_000..]) / rms(&hum[12_000..]));
            println!("closed at {range} dB: {shut:.2} dB");
            assert!((shut as f64 - range).abs() < 0.5, "closed: {shut} dB, want {range}");
            let note = sine(100.0, db_to_gain(-10.0), 24_000);
            let out = run_mono(&mut e, &note);
            let through = db(rms(&out[2_400..]) / rms(&note[2_400..]));
            assert!(through.abs() < 0.1, "open: {through} dB");
        }
    }

    /// A noisy level sitting on the threshold, and a slow decay through it,
    /// must not flutter.
    #[test]
    fn it_never_chatters() {
        let mut e = gate(1, &[(P_THRESHOLD, -30.0), (P_HOLD, 20.0), (P_HYSTERESIS, 6.0)]);
        // 60 Hz with noise on it, its level wandering ±2.5 dB about the threshold.
        let wander: Vec<f32> = noise(96_000)
            .iter()
            .zip(sine(60.0, 1.0, 96_000))
            .zip(sine(3.0, 2.5, 96_000))
            .map(|((n, s), w)| (0.95 * s + 0.05 * n) * db_to_gain(-30.0 + w))
            .collect();
        assert_eq!(flips(&mut e, &wander), 1, "it opens once and stays open");
        let decay: Vec<f32> =
            wander.iter().enumerate().map(|(n, x)| x * db_to_gain(-40.0 * n as f32 / 96_000.0)).collect();
        assert_eq!(flips(&mut e, &decay), 1, "it closes once on the way down");
        assert!(!e.open);
    }

    #[test]
    fn hold_and_release_take_the_time_they_say() {
        let mut e = gate(1, &[(P_HOLD, 100.0), (P_RELEASE, 200.0), (P_RANGE, -60.0), (P_ATTACK, 1.0)]);
        run_mono(&mut e, &vec![0.0; 24_000]);
        run_mono(&mut e, &[0.5; 48]);
        assert!(e.gain > 0.93, "open to 95% after the attack: {}", e.gain);
        run_mono(&mut e, &vec![0.5; 4_800]);
        // The detector adds its 10 ms hold and a short fall of its own.
        run_mono(&mut e, &vec![0.0; 4_800]);
        assert!(e.open && e.gain > 0.99, "still held at 100 ms");
        run_mono(&mut e, &vec![0.0; 2_400]);
        assert!(!e.open, "closing by 150 ms");
        run_mono(&mut e, &vec![0.0; 9_600]);
        assert!(db(e.gain) < -59.0, "shut within the release: {} dB", db(e.gain));
    }

    #[test]
    fn the_loud_channel_opens_the_quiet_one() {
        let mut e = gate(2, &[(P_THRESHOLD, -30.0)]);
        let quiet = sine(300.0, 0.001, 24_000);
        let out = run(&mut e, &[sine(100.0, 0.5, 24_000), quiet.clone()], BLOCK);
        assert!(db(rms(&out[1][2_400..]) / rms(&quiet[2_400..])).abs() < 0.1);
    }

    #[test]
    fn it_holds_the_audio_thread_rules() {
        let settings = [
            (P_THRESHOLD, -80.0),
            (P_HYSTERESIS, 0.0),
            (P_ATTACK, 0.1),
            (P_HOLD, 0.0),
            (P_RELEASE, 5.0),
            (P_RANGE, -90.0),
        ];
        holds_the_rules(make, &settings, 4.5);
        holds_the_rules(make, &[(P_RANGE, 0.0)], 4.5);
        state_round_trips(make, &settings);
    }
}
