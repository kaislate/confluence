//! TUNER: names the note that is sounding, and how many cents it is off.
//!
//! The bus is summed, filtered to where fundamentals live and brought down to
//! about 12 kHz. On a snapshot of that signal McLeod's normalized difference
//! measures how well it matches itself at every lag; the first lag that
//! matches nearly as well as any is the period. That is then refined at two,
//! four, eight periods for as long as they fit, which divides the error of
//! reading a peak between two samples.
//!
//! The work never lands on one block: each sample of the slowed-down signal
//! pays for one lag, so the cost per frame is the same small constant whatever
//! the block size, and a reading comes every 35 ms or so. The readings go out
//! through read-only parameters. The sound itself passes untouched, or is
//! muted while tuning.

use std::sync::Arc;

use confluence_core::dsp::Smoothed;
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::filter::{Coeffs, Svf, FLAT_Q};
use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::clean;
use crate::EffectInfo;

pub(crate) const NAME: &str = "tuner";
const DISPLAY: &str = "Tuner";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str = "Shows the note being played and how far off it is in cents, and can mute the bus meanwhile";

// Parameter ids, in the order PARAMS lists them.
const P_MUTE: u32 = 0;
const P_REFERENCE: u32 = 1;
const P_NOTE: u32 = 2;
const P_CENTS: u32 = 3;

/// The MIDI number of the first note in [`NOTES`] (which starts one later).
const FIRST_NOTE: usize = 21;

/// What `Note` shows: nothing, then every note from A0 to G6.
#[rustfmt::skip]
const NOTES: &[&str] = &[
    "-", "A0", "A#0", "B0",
    "C1", "C#1", "D1", "D#1", "E1", "F1", "F#1", "G1", "G#1", "A1", "A#1", "B1",
    "C2", "C#2", "D2", "D#2", "E2", "F2", "F#2", "G2", "G#2", "A2", "A#2", "B2",
    "C3", "C#3", "D3", "D#3", "E3", "F3", "F#3", "G3", "G#3", "A3", "A#3", "B3",
    "C4", "C#4", "D4", "D#4", "E4", "F4", "F#4", "G4", "G#4", "A4", "A#4", "B4",
    "C5", "C#5", "D5", "D#5", "E5", "F5", "F#5", "G5", "G#5", "A5", "A#5", "B5",
    "C6", "C#6", "D6", "D#6", "E6", "F6", "F#6", "G6",
];

pub(crate) const PARAMS: &[ParamSpec] = &[
    ParamSpec::stepped(P_MUTE, "Mute While Tuning", 0.0, 1.0, 0.0).labels(&["Off", "On"]),
    // What A4 is tuned to.
    ParamSpec::new(P_REFERENCE, "Reference A", 430.0, 450.0, 440.0).unit("Hz"),
    // The nearest note ("-" when nothing clear is sounding).
    ParamSpec::stepped(P_NOTE, "Note", 0.0, (NOTES.len() - 1) as f64, 0.0).labels(NOTES).read_only(),
    // How far off it is: negative is flat.
    ParamSpec::new(P_CENTS, "Cents", -50.0, 50.0, 0.0).unit("ct").read_only(),
];

/// The pitches it covers.
const LOWEST_HZ: f32 = 30.0;
const HIGHEST_HZ: f32 = 1_500.0;
/// The rate the analysis runs at, or as near as a whole divisor comes.
const ANALYSIS_HZ: f32 = 12_000.0;
/// The length each lag is compared over: more than a period of the lowest note.
const WINDOW_S: f32 = 0.043;
/// Quieter than this (RMS, about -60 dBFS) nothing is sounding.
const QUIET: f64 = 1.0e-3;
/// How well a period must match for a reading at all.
const CLEAR: f32 = 0.8;
/// The first match this near the best one is the period; later ones are its
/// multiples.
const NEARLY: f32 = 0.9;
/// How many unclear snapshots in a row blank the display.
const PATIENCE: u32 = 6;
/// How far each new reading moves the shown pitch, and the jump (in octaves)
/// that counts as another note and is shown at once.
const EASE: f32 = 0.4;
const JUMP: f32 = 0.04;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const TUNER: EffectInfo = EffectInfo {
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
    let effect = Tuner::new(rate as f32, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// What one finished analysis found.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reading {
    /// Nothing is sounding.
    Quiet,
    /// Something is, but it has no clear pitch.
    Unclear,
    /// The period, in samples.
    Period(f32),
}

/// The pitch detector: a ring that always listens, and one snapshot of it that
/// is worked through a lag at a time.
struct Detector {
    ring: Box<[f32]>,
    pos: usize,
    filled: usize,
    /// The snapshot, oldest first.
    snapshot: Box<[f32]>,
    window: usize,
    /// How well the snapshot matches itself at each lag, from 1 (perfectly)
    /// to -1.
    matches: Box<[f32]>,
    /// The next lag to work out; none while waiting for a snapshot.
    lag: Option<usize>,
    /// The energy of the window at lag zero and at the current lag.
    energy: [f64; 2],
    shortest: f32,
}

impl Detector {
    fn new(rate: f32) -> Self {
        let window = ((WINDOW_S * rate) as usize).next_multiple_of(8).max(8);
        // A little past the longest period, so its peak has both its sides.
        let lags = (rate / LOWEST_HZ * 1.03) as usize + 4;
        Detector {
            ring: vec![0.0; window + lags].into_boxed_slice(),
            pos: 0,
            filled: 0,
            snapshot: vec![0.0; window + lags].into_boxed_slice(),
            window,
            matches: vec![0.0; lags].into_boxed_slice(),
            lag: None,
            energy: [0.0; 2],
            shortest: rate / (HIGHEST_HZ * 1.03),
        }
    }

    /// Takes in one sample and does one lag's work.
    fn push(&mut self, x: f32) -> Option<Reading> {
        self.ring[self.pos] = x;
        self.pos = (self.pos + 1) % self.ring.len();
        self.filled = (self.filled + 1).min(self.ring.len());
        match self.lag {
            None if self.filled == self.ring.len() => {
                let (newer, older) = self.ring.split_at(self.pos);
                let (first, rest) = self.snapshot.split_at_mut(older.len());
                first.copy_from_slice(older);
                rest.copy_from_slice(newer);
                let energy = self.snapshot[..self.window].iter().map(|x| (*x as f64).powi(2)).sum::<f64>();
                if (energy / self.window as f64).sqrt() < QUIET {
                    return Some(Reading::Quiet);
                }
                self.energy = [energy; 2];
                self.lag = Some(0);
                None
            }
            None => None,
            Some(lag) => {
                let (a, b) = (&self.snapshot[..self.window], &self.snapshot[lag..lag + self.window]);
                let total = self.energy[0] + self.energy[1];
                let m = 2.0 * dot(a, b) as f64 / total.max(1.0e-12);
                self.matches[lag] = m as f32;
                if lag + 1 < self.matches.len() {
                    let gone = self.snapshot[lag] as f64;
                    let come = self.snapshot[lag + self.window] as f64;
                    self.energy[1] = (self.energy[1] - gone * gone + come * come).max(0.0);
                    self.lag = Some(lag + 1);
                    return None;
                }
                self.lag = None;
                Some(self.read())
            }
        }
    }

    /// The period, from a finished set of matches.
    fn read(&self) -> Reading {
        let m = &self.matches;
        // Lag zero always matches: skip to where the match first turns negative.
        let Some(start) = m.iter().position(|x| *x < 0.0) else { return Reading::Unclear };
        let is_peak = |i: &usize| m[*i] > 0.0 && m[*i] >= m[*i - 1] && m[*i] > m[*i + 1];
        let peaks = || (start.max(1)..m.len() - 1).filter(is_peak);
        let best = peaks().fold(0.0f32, |b, i| b.max(m[i]));
        if best < CLEAR {
            return Reading::Unclear;
        }
        let Some(first) = peaks().find(|i| m[*i] >= best * NEARLY) else { return Reading::Unclear };
        let mut period = self.vertex(first);
        if period < self.shortest {
            return Reading::Unclear;
        }
        let mut times = 2;
        while let Some(top) = self.peak_near(period * times as f32) {
            if m[top] < m[first] * NEARLY {
                break;
            }
            period = self.vertex(top) / times as f32;
            times *= 2;
        }
        Reading::Period(period)
    }

    /// The highest match within a sample or two of `lag`, if it is a peak.
    fn peak_near(&self, lag: f32) -> Option<usize> {
        let m = &self.matches;
        let at = lag.round() as usize;
        if at + 3 >= m.len() {
            return None;
        }
        let mut top = at;
        for i in at.saturating_sub(2).max(1)..=at + 2 {
            if m[i] > m[top] {
                top = i;
            }
        }
        (m[top] >= m[top - 1] && m[top] >= m[top + 1]).then_some(top)
    }

    /// The top of the parabola through the peak at `i` and its neighbours.
    fn vertex(&self, i: usize) -> f32 {
        let (a, b, c) = (self.matches[i - 1], self.matches[i], self.matches[i + 1]);
        let bend = a - 2.0 * b + c;
        let shift = if bend < 0.0 { (0.5 * (a - c) / bend).clamp(-0.5, 0.5) } else { 0.0 };
        i as f32 + shift
    }
}

/// A dot product in eight lanes.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sum = [0.0f32; 8];
    for (a, b) in a.chunks_exact(8).zip(b.chunks_exact(8)) {
        for ((s, a), b) in sum.iter_mut().zip(a).zip(b) {
            *s += a * b;
        }
    }
    sum.iter().sum()
}

/// The effect itself.
pub struct Tuner {
    channels: usize,
    values: Arc<ParamValues>,
    gain: Smoothed,
    /// Off with the rumble, then off with what the slower rate cannot hold.
    filters: [(Svf, Coeffs); 3],
    divide: u32,
    count: u32,
    analysis_rate: f32,
    detector: Detector,
    /// The shown pitch, in octaves above 1 Hz.
    pitch: Option<f32>,
    unclear: u32,
}

impl Tuner {
    fn new(rate: f32, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let divide = (rate / ANALYSIS_HZ).round().max(1.0);
        let mut gain = Smoothed::new(1.0);
        gain.set_time(10.0, rate);
        let low = |q| (Svf::default(), Coeffs::low_pass(2_500.0, q, rate));
        Tuner {
            channels: channels.max(1),
            values,
            gain,
            filters: [(Svf::default(), Coeffs::high_pass(20.0, FLAT_Q, rate)), low(0.541), low(1.307)],
            divide: divide as u32,
            count: 0,
            analysis_rate: rate / divide,
            detector: Detector::new(rate / divide),
            pitch: None,
            unclear: 0,
        }
    }

    /// Takes in a reading and publishes what the display should show.
    fn show(&mut self, reading: Reading) {
        match reading {
            Reading::Quiet => self.pitch = None,
            Reading::Unclear => {
                self.unclear += 1;
                if self.unclear >= PATIENCE {
                    self.pitch = None;
                }
            }
            Reading::Period(period) => {
                self.unclear = 0;
                let now = (self.analysis_rate / period).log2();
                self.pitch = Some(match self.pitch {
                    Some(shown) if (now - shown).abs() < JUMP => shown + (now - shown) * EASE,
                    _ => now,
                });
            }
        }
        let place = self.pitch.map(|p| 69.0 + 12.0 * (p as f64 - self.values.get(P_REFERENCE).log2()));
        let index = place.map_or(0.0, |p| p.round() - FIRST_NOTE as f64 + 1.0);
        let known = index >= 1.0 && index < NOTES.len() as f64;
        self.values.report(P_NOTE, if known { index } else { 0.0 });
        self.values.report(P_CENTS, place.filter(|_| known).map_or(0.0, |p| 100.0 * (p - p.round())));
    }
}

impl Processor for Tuner {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        self.gain.set_target(if self.values.get(P_MUTE) >= 0.5 { 0.0 } else { 1.0 });
        let channels = io.channels().min(self.channels);
        for n in 0..io.frames() {
            let gain = self.gain.step();
            let mut sum = 0.0f64;
            for c in 0..channels {
                let (send, ret) = io.split(c);
                let x = clean(send[n]);
                sum += x as f64;
                ret[n] = x * gain;
            }
            for (f, c) in &mut self.filters {
                sum = f.tick(sum, c);
            }
            self.count += 1;
            if self.count >= self.divide {
                self.count = 0;
                if let Some(reading) = self.detector.push(clean(sum as f32)) {
                    self.show(reading);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    fn tuner(rate: f32, settings: &[(u32, f64)]) -> (Tuner, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        set(&values, settings);
        (Tuner::new(rate, 1, values.clone()), values)
    }

    /// What it shows for `input`: the note and the cents.
    fn shown(rate: f32, settings: &[(u32, f64)], input: &[f32]) -> (&'static str, f64) {
        let (mut e, values) = tuner(rate, settings);
        run_mono(&mut e, input);
        (NOTES[values.get(P_NOTE) as usize], values.get(P_CENTS))
    }

    /// A string: `partials` falling off, slightly stretched, dying away.
    fn string(hz: f64, partials: usize, rate: f32) -> Vec<f32> {
        let n = (rate * 0.5) as usize;
        let mut out = vec![0.0f32; n];
        for k in 1..=partials {
            // A weak fundamental under a strong second partial, as pickups give.
            let level = if k == 1 { 0.15 } else { 0.5 / k as f32 };
            let partial = sine_at(hz * k as f64, level, n, rate);
            for (i, (o, x)) in out.iter_mut().zip(partial).enumerate() {
                *o += x * (-(i as f32) * k as f32 / rate).exp();
            }
        }
        out
    }

    #[test]
    fn it_reads_the_guitar_strings_within_two_cents() {
        for (note, hz) in [
            ("B0", 30.868),
            ("E1", 41.203),
            ("E2", 82.407),
            ("A2", 110.0),
            ("D3", 146.832),
            ("G3", 195.998),
            ("B3", 246.942),
            ("E4", 329.628),
            ("E5", 659.255),
            ("F#6", 1_479.978),
        ] {
            for (what, input) in [("sine", sine(hz, 0.2, 24_000)), ("string", string(hz, 6, RATE))] {
                let (name, cents) = shown(RATE, &[], &input);
                println!("{note} {what}: {name} {cents:+.3} ct");
                assert_eq!(name, note, "{what} at {hz} Hz");
                assert!(cents.abs() < 2.0, "{note} {what}: {cents} cents");
            }
        }
    }

    #[test]
    fn it_reads_detuning_and_the_reference() {
        for off in [-40.0f64, -7.0, 3.0, 25.0] {
            let input = string(82.407 * (off / 1200.0).exp2(), 6, RATE);
            let (name, cents) = shown(RATE, &[], &input);
            println!("E2 {off:+} ct reads {cents:+.2}");
            assert_eq!(name, "E2");
            assert!((cents - off).abs() < 2.0, "{off}: {cents}");
        }
        // 440 Hz against a 432 Hz reference is 31.8 cents sharp.
        let (name, cents) = shown(RATE, &[(P_REFERENCE, 432.0)], &sine(440.0, 0.2, 24_000));
        assert!(name == "A4" && (cents - 31.77).abs() < 1.0, "{name} {cents}");
    }

    #[test]
    fn it_reads_at_any_rate() {
        for rate in [8_000.0, 11_025.0, 16_000.0, 44_100.0, 96_000.0, 192_000.0] {
            for hz in [82.407, 1_318.51] {
                let (name, cents) = shown(rate, &[], &sine_at(hz, 0.2, (rate * 0.4) as usize, rate));
                assert!(name == if hz < 100.0 { "E2" } else { "E6" }, "{rate} Hz: {name} for {hz}");
                assert!(cents.abs() < 2.0, "{rate} Hz: {cents} cents");
            }
        }
    }

    #[test]
    fn it_shows_nothing_for_silence_and_noise() {
        let (mut e, values) = tuner(RATE, &[]);
        run_mono(&mut e, &sine(110.0, 0.2, 24_000));
        assert_eq!(NOTES[values.get(P_NOTE) as usize], "A2");
        run_mono(&mut e, &vec![0.0; 12_000]);
        assert_eq!((values.get(P_NOTE), values.get(P_CENTS)), (0.0, 0.0), "blank after the note");
        run_mono(&mut e, &sine(110.0, 0.2, 24_000));
        run_mono(&mut e, &noise(48_000));
        assert_eq!(values.get(P_NOTE), 0.0, "noise has no note");
    }

    #[test]
    fn it_passes_the_sound_or_mutes_it() {
        let input = noise(9_600);
        let (mut e, values) = tuner(RATE, &[]);
        assert_eq!(run_mono(&mut e, &input), input, "untouched");
        values.set(P_MUTE, 1.0).unwrap();
        run_mono(&mut e, &input);
        assert!(peak(&run_mono(&mut e, &input)) < 1.0e-6, "muted");
        run_mono(&mut e, &sine(110.0, 0.2, 24_000));
        assert_eq!(NOTES[values.get(P_NOTE) as usize], "A2", "it still listens");
    }

    /// The readings reach the control half, which can neither set nor save
    /// them.
    #[test]
    fn the_readings_are_published_read_only() {
        let (mut instance, mut p) = make(RATE as f64, BLOCK, 1);
        let before = instance.save_state();
        run_mono(&mut *p, &sine(82.407, 0.2, 24_000));
        let params = instance.params();
        assert_eq!(params[P_NOTE as usize].text, "E2");
        assert!(params[P_NOTE as usize].read_only && params[P_CENTS as usize].read_only);
        assert!(!params[P_MUTE as usize].read_only);
        assert!(instance.set_param(P_NOTE, 3.0).is_err());
        assert_eq!(instance.save_state(), before, "a reading is not state");
        instance.load_state(&before).unwrap();
        assert_eq!(instance.params()[P_NOTE as usize].text, "E2");
    }

    /// The analysis pays its way a lag at a time: a reading takes as many
    /// samples as there are lags, never one lump of work.
    #[test]
    fn a_reading_is_spread_over_its_lags() {
        let mut d = Detector::new(12_000.0);
        let mut readings = Vec::new();
        for (n, x) in sine_at(100.0, 0.5, 12_000, 12_000.0).into_iter().enumerate() {
            if d.push(x).is_some() {
                readings.push(n);
            }
        }
        let lags = d.matches.len();
        println!("a reading every {} samples of 12 kHz", readings[1] - readings[0]);
        assert!(readings.windows(2).all(|w| w[1] - w[0] == lags + 1), "{readings:?} for {lags} lags");
    }

    #[test]
    fn it_holds_the_audio_thread_rules() {
        holds_the_rules(make, &[], 4.5);
        holds_the_rules(make, &[(P_MUTE, 1.0)], 4.5);
        state_round_trips(make, &[(P_MUTE, 1.0), (P_REFERENCE, 442.0)]);
    }
}
