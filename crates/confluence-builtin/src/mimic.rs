//! MIMIC: a sixteen-band vocoder with formant transfer.
//!
//! The bus model has no sidechain input, so the modulator is derived from the
//! same signal: a bank of sixteen log-spaced bandpass filters splits the
//! input, and each band's envelope is followed with its own attack and
//! release. The carrier is an internal oscillator bank, one sine per band at
//! that band's centre, so the carrier has energy everywhere the envelope might
//! be painted. Formant shifts where each output band's envelope comes from:
//! positive shifts move the input's formants up the carrier, negative down.
//! Bands crossfades how many of the sixteen bands are summed.
//!
//! Everything is preallocated when the effect is made (the sine table, the
//! filter states, the phases), the envelope is bounded, and the wet sum is
//! soft-limited.

use std::f32::consts::TAU;
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::db_to_gain;
use crate::EffectInfo;

pub(crate) const NAME: &str = "mimic";
const DISPLAY: &str = "Mimic";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A sixteen-band vocoder that re-paints the signal's spectral envelope onto an oscillator-bank carrier, with formant transfer";

// Parameter ids, in the order PARAMS lists them.
const P_BANDS: u32 = 0;
const P_FORMANT: u32 = 1;
const P_ATTACK: u32 = 2;
const P_RELEASE: u32 = 3;
const P_MIX: u32 = 4;
const P_OUTPUT: u32 = 5;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // How many of the sixteen bands are summed.
    ParamSpec::stepped(P_BANDS, "Bands", 4.0, 16.0, 16.0),
    // How far the envelope is transferred across the spectrum.
    ParamSpec::new(P_FORMANT, "Formant", -12.0, 12.0, 0.0).unit("st"),
    // How fast an envelope rises.
    ParamSpec::new(P_ATTACK, "Attack", 1.0, 100.0, 10.0).unit("ms"),
    // How fast it falls.
    ParamSpec::new(P_RELEASE, "Release", 20.0, 500.0, 80.0).unit("ms"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// The bandpass bank.
pub(crate) const BANDS: usize = 16;
pub(crate) const LOW_HZ: f32 = 100.0;
pub(crate) const HIGH_HZ: f32 = 8_000.0;
/// The bandpass quality: wide enough that neighbouring bands overlap.
const Q: f32 = 3.0;
/// Points in the carrier's sine table.
const TABLE: usize = 2048;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const MIMIC: EffectInfo = EffectInfo {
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
    let effect = Mimic::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// A second-order bandpass (RBJ, constant 0 dB peak gain).
#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn bandpass(center: f32, q: f32, rate: f32) -> Self {
        let w0 = TAU * (center / rate).clamp(1.0e-4, 0.45);
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        Biquad {
            b0: alpha / a0,
            b1: 0.0,
            b2: -alpha / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn tick(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        if y.is_finite() {
            y
        } else {
            self.z1 = 0.0;
            self.z2 = 0.0;
            0.0
        }
    }
}

/// A sine at `phase` (0..1) from a precomputed table, linearly interpolated.
fn table_read(table: &[f32], phase: f32) -> f32 {
    let n = table.len() - 1;
    let pos = phase.clamp(0.0, 1.0) * n as f32;
    let i = pos as usize;
    let f = pos - i as f32;
    table[i] + (table[(i + 1).min(n)] - table[i]) * f
}

/// The effect itself: one vocoder bank per bus channel.
pub struct Mimic {
    rate: f32,
    block: usize,
    values: Arc<ParamValues>,
    centers: [f32; BANDS],
    /// Each carrier oscillator's phase step.
    increments: [f32; BANDS],
    table: Vec<f32>,
    channels: Vec<Channel>,
    smooth: Smooth,
}

impl Mimic {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let centers: [f32; BANDS] = std::array::from_fn(|i| {
            let f = LOW_HZ * (HIGH_HZ / LOW_HZ).powf(i as f32 / (BANDS - 1) as f32);
            f.min(rate * 0.45)
        });
        let increments = centers.map(|f| (f / rate).clamp(0.0, 0.45));
        let table = (0..=TABLE).map(|i| (TAU * i as f32 / TABLE as f32).sin()).collect();
        Mimic {
            rate,
            block: block.max(1),
            values,
            centers,
            increments,
            table,
            channels: (0..channels.max(1)).map(|_| Channel::new(&centers, rate)).collect(),
            smooth: Smooth::new(rate),
        }
    }
}

impl Processor for Mimic {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        self.smooth.target(&self.values);
        let bands = (self.values.get(P_BANDS).round().max(4.0) as usize).clamp(4, BANDS);
        let formant = self.smooth.formant.advance(frames).clamp(-12.0, 12.0);
        let attack = self.smooth.attack.advance(frames).clamp(1.0, 100.0);
        let release = self.smooth.release.advance(frames).clamp(20.0, 500.0);
        let mix = self.smooth.mix.advance(frames).clamp(0.0, 1.0);
        let gain = self.smooth.output.advance(frames);
        let settings = Settings {
            attack: one_pole_ms(attack, self.rate),
            release: one_pole_ms(release, self.rate),
            ratio: 2f32.powf(formant / 12.0),
            mix,
            gain,
        };
        for c in 0..channels.min(self.channels.len()) {
            let (send, ret) = io.split(c);
            self.channels[c].process(send, ret, &self.centers, &self.increments, &self.table, bands, &settings);
        }
        Ok(())
    }
}

/// The one-pole coefficient for a time constant of `ms` at `rate`.
fn one_pole_ms(ms: f32, rate: f32) -> f32 {
    if rate <= 0.0 {
        return 1.0;
    }
    1.0 - (-1.0 / (ms * 0.001 * rate)).exp()
}

/// This block's control values.
#[derive(Clone, Copy)]
struct Settings {
    attack: f32,
    release: f32,
    /// The envelope transfer ratio (2^(formant/12)).
    ratio: f32,
    mix: f32,
    gain: f32,
}

/// One channel's analysis bank, envelopes and carrier phases.
struct Channel {
    filters: [Biquad; BANDS],
    env: [f32; BANDS],
    phase: [f32; BANDS],
    /// Per band: the envelope index its carrier reads, and the smoothed
    /// target it glides toward.
    source: [f32; BANDS],
    target_source: [f32; BANDS],
    /// Per band: how much its carrier is part of the sum, and its target.
    /// Bands entering or leaving crossfade instead of switching.
    weight: [f32; BANDS],
    target_weight: [f32; BANDS],
    /// The one-pole coefficient of that crossfade.
    crossfade: f32,
}

impl Channel {
    fn new(centers: &[f32; BANDS], rate: f32) -> Self {
        Channel {
            filters: std::array::from_fn(|i| Biquad::bandpass(centers[i], Q, rate)),
            env: [0.0; BANDS],
            phase: [0.0; BANDS],
            source: [0.0; BANDS],
            target_source: [0.0; BANDS],
            weight: [0.0; BANDS],
            target_weight: [0.0; BANDS],
            crossfade: one_pole_ms(5.0, rate),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn process(
        &mut self,
        send: &[f32],
        ret: &mut [f32],
        centers: &[f32; BANDS],
        increments: &[f32; BANDS],
        table: &[f32],
        bands: usize,
        s: &Settings,
    ) {
        // Which carrier bands are summed, and where each one's envelope
        // comes from after the formant shift. The set is crossfaded: a band
        // entering or leaving the sum ramps instead of switching.
        let mut wanted = [false; BANDS];
        for b in 0..bands {
            wanted[b * (BANDS - 1) / (bands - 1)] = true;
        }
        for band in 0..BANDS {
            let target = centers[band] / s.ratio;
            let src =
                ((target / LOW_HZ).ln() / (HIGH_HZ / LOW_HZ).ln() * (BANDS - 1) as f32).clamp(0.0, (BANDS - 1) as f32);
            self.target_source[band] = src;
            self.target_weight[band] = if wanted[band] { 1.0 } else { 0.0 };
        }
        for (i, raw) in send.iter().enumerate() {
            let x = if raw.is_finite() { *raw } else { 0.0 };
            // The modulator: the input's own band envelopes.
            for (band, filter) in self.filters.iter_mut().enumerate() {
                let y = filter.tick(x);
                let mag = y.abs();
                let coeff = if mag > self.env[band] { s.attack } else { s.release };
                self.env[band] += (mag - self.env[band]) * coeff;
                self.env[band] = flush_denormal(self.env[band]);
                if !self.env[band].is_finite() {
                    self.env[band] = 0.0;
                }
            }
            // The carrier: one sine per band, its amplitude the transferred
            // envelope.
            let mut wet = 0.0;
            for (band, inc) in increments.iter().enumerate() {
                let osc = table_read(table, self.phase[band]);
                self.phase[band] = (self.phase[band] + *inc).fract();
                self.weight[band] += (self.target_weight[band] - self.weight[band]) * self.crossfade;
                self.source[band] += (self.target_source[band] - self.source[band]) * self.crossfade;
                if self.weight[band] < 1.0e-4 {
                    continue;
                }
                let src = self.source[band].clamp(0.0, (BANDS - 1) as f32);
                let lo = src as usize;
                let f = src - lo as f32;
                let hi = (lo + 1).min(BANDS - 1);
                let env = self.env[lo] + (self.env[hi] - self.env[lo]) * f;
                wet += osc * env * self.weight[band];
            }
            let wet = (wet * 0.1).tanh();
            ret[i] = flush_denormal((x * (1.0 - s.mix) + wet * s.mix) * s.gain);
        }
    }
}

/// The continuous parameters, smoothed once per block.
struct Smooth {
    formant: Smoothed,
    attack: Smoothed,
    release: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            formant: Smoothed::new(0.0),
            attack: Smoothed::new(10.0),
            release: Smoothed::new(80.0),
            mix: Smoothed::new(1.0),
            output: Smoothed::new(1.0),
        };
        for x in [&mut s.formant, &mut s.attack, &mut s.release, &mut s.mix, &mut s.output] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.formant.set_target(values.get_f32(P_FORMANT));
        self.attack.set_target(values.get_f32(P_ATTACK));
        self.release.set_target(values.get_f32(P_RELEASE));
        self.mix.set_target(values.get_f32(P_MIX) / 100.0);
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
    const SETTLE: usize = 8192;

    fn mimic() -> (Mimic, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (Mimic::new(RATE, BLOCK, 1, values.clone()), values)
    }

    fn run(e: &mut Mimic, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(input.len());
        for chunk in input.chunks(BLOCK) {
            let n = chunk.len();
            let mut sends = PlanarBuffer::new(1, n);
            let mut rets = PlanarBuffer::new(1, n);
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(chunk);
            e.process(BusIo::new(&sends, 0, &mut rets, 0, 1)).unwrap();
            out.extend_from_slice(rets.channel(0));
        }
        out
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn sine(hz: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (TAU * hz * i as f32 / RATE).sin()).collect()
    }

    #[test]
    fn a_bands_sweep_does_not_click() {
        // A tone at the centre of a band that only some band counts include:
        // switching the set in or out moves a loud carrier, so an instant
        // switch would step the output.
        let input = sine(416.0, 24_000);
        let max_step = |sweep: bool| {
            let (mut e, values) = mimic();
            let mut out = Vec::with_capacity(input.len());
            for (i, chunk) in input.chunks(BLOCK).enumerate() {
                if sweep {
                    values.set(P_BANDS, if i % 2 == 0 { 4.0 } else { 5.0 }).unwrap();
                }
                let n = chunk.len();
                let mut sends = PlanarBuffer::new(1, n);
                let mut rets = PlanarBuffer::new(1, n);
                sends.set_frames(n);
                rets.set_frames(n);
                sends.channel_mut(0).copy_from_slice(chunk);
                e.process(BusIo::new(&sends, 0, &mut rets, 0, 1)).unwrap();
                out.extend_from_slice(rets.channel(0));
            }
            out[8192..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max)
        };
        let steady = max_step(false);
        let swept = max_step(true);
        assert!(swept < steady * 2.0, "a bands sweep stays as smooth as a static bank: {steady} -> {swept}");
    }

    /// A 100 Hz harmonic series under a formant around `hz`.
    fn formant_signal(hz: f32, n: usize) -> Vec<f32> {
        let weight = |f: f32| (-((f - hz) / 140.0).powi(2)).exp();
        (0..n)
            .map(|i| {
                let t = i as f32 / RATE;
                (1..=40).map(|k| weight(k as f32 * 100.0) * (TAU * k as f32 * 100.0 * t).sin()).sum()
            })
            .collect()
    }

    /// The peak of the smoothed magnitude spectrum, in Hz.
    fn envelope_peak_hz(x: &[f32]) -> f32 {
        const N: usize = 4096;
        let mut fft = Fft::new(N);
        let mut buf = vec![0.0f32; N];
        for (slot, v) in buf.iter_mut().zip(x.iter().take(N)) {
            *slot = *v;
        }
        let mut spec = vec![Complex::default(); N];
        fft.forward_real(&buf, &mut spec);
        let mag: Vec<f32> = spec.iter().take(N / 2).map(|c| c.norm()).collect();
        // Smooth over about 300 Hz so the formant, not one harmonic, wins.
        let half = (300.0 * N as f32 / RATE / 2.0) as usize;
        let mut best = (0usize, 0.0f32);
        for k in half..mag.len() - half {
            let sum: f32 = mag[k - half..=k + half].iter().sum();
            if sum > best.1 {
                best = (k, sum);
            }
        }
        best.0 as f32 * RATE / N as f32
    }

    #[test]
    fn the_envelope_is_transferred_across_the_spectrum() {
        let input = formant_signal(800.0, 48_000);
        let peak = |formant: f64| {
            let (mut e, values) = mimic();
            values.set(P_FORMANT, formant).unwrap();
            let out = run(&mut e, &input);
            envelope_peak_hz(&out[SETTLE..])
        };
        let base = peak(0.0);
        assert!((base - 800.0).abs() < 250.0, "the formant stays put at 0: {base} Hz");
        let up = peak(12.0);
        assert!((up / base - 2.0).abs() < 0.5, "an octave up doubles the formant: {base} -> {up} Hz");
        let down = peak(-12.0);
        assert!((down / base - 0.5).abs() < 0.25, "an octave down halves it: {base} -> {down} Hz");
    }

    #[test]
    fn attack_and_release_shape_the_envelope() {
        // A burst after silence: a fast attack reaches the signal at once, a
        // slow one is still climbing.
        let burst = |attack: f64| {
            let (mut e, values) = mimic();
            values.set(P_ATTACK, attack).unwrap();
            let mut input = vec![0.0; 4800];
            input.extend(std::iter::repeat_n(0.5, 2400));
            let out = run(&mut e, &input);
            rms(&out[4800..4848])
        };
        let fast = burst(1.0);
        let slow = burst(100.0);
        assert!(fast > slow, "a short attack responds sooner: {fast} vs {slow}");
        assert!(fast.is_finite() && slow.is_finite());
    }

    #[test]
    fn bands_select_how_much_of_the_bank_is_summed() {
        let input = formant_signal(800.0, 12_000);
        let out = |bands: f64| {
            let (mut e, values) = mimic();
            values.set(P_BANDS, bands).unwrap();
            run(&mut e, &input)
        };
        let few = out(4.0);
        let all = out(16.0);
        let difference: f32 = few.iter().zip(&all).map(|(a, b)| (a - b).abs()).sum();
        assert!(difference > 1.0, "the band count changes the result: {difference}");
        assert!(few.iter().chain(&all).all(|x| x.is_finite()));
    }

    #[test]
    fn extreme_settings_stay_bounded_and_finite() {
        let (mut e, values) = mimic();
        for (p, v) in [(P_FORMANT, 12.0), (P_ATTACK, 1.0), (P_RELEASE, 500.0), (P_MIX, 100.0), (P_OUTPUT, 12.0)] {
            values.set(p, v).unwrap();
        }
        let input = formant_signal(800.0, 48_000);
        let out = run(&mut e, &input);
        assert!(out.iter().all(|x| x.is_finite()));
        let peak = out.iter().fold(0.0f32, |a, x| a.max(x.abs()));
        assert!(peak < 8.0, "peak {peak}");
        assert!(rms(&out[SETTLE..]) > 0.01, "and it still sounds");
    }

    #[test]
    fn a_non_finite_input_does_not_poison_the_bank() {
        let (mut e, _values) = mimic();
        let mut input = formant_signal(800.0, 24_000);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let out = run(&mut e, &input);
        assert!(out.iter().all(|x| x.is_finite()));
        assert!(rms(&out[SETTLE..]) > 0.0, "the bank recovers");
    }

    #[test]
    fn state_round_trips_through_cfb2() {
        let (mut one, _p) = make(RATE as f64, BLOCK, 1);
        one.set_param(P_FORMANT, 7.0).unwrap();
        one.set_param(P_ATTACK, 30.0).unwrap();
        one.set_param(P_BANDS, 8.0).unwrap();
        let state = one.save_state();
        assert_eq!(&state[..4], b"CFB2");
        let (mut two, _q) = make(RATE as f64, BLOCK, 1);
        two.load_state(&state).unwrap();
        assert_eq!(two.params(), one.params());
        assert!(two.load_state(b"junk").is_err());
    }
}
