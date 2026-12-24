//! SHARDS: multi-stage wavefolding with a spectral shard stage.
//!
//! The input is folded through up to eight triangle-fold stages, each with an
//! asymmetric bias (alternating sign, so both halves of the waveform are bent
//! differently), which turns a tone into a dense stack of harmonics. `Spread`
//! then opens the spectral shard stage: a short-time Fourier transform whose
//! magnitudes are partially flattened inside log-spaced bands (each harmonic's
//! energy is scattered across its band) with a tilt that `Tone` leans. The
//! stage runs at a fixed transform size with a matching dry delay, so its
//! reported latency never changes with a parameter. The result is toned,
//! soft-limited and mixed with the delayed dry path.
//!
//! The fold is a nonlinearity, so it runs at twice the rate around the
//! existing halfband oversampler: a stage change also crossfades between
//! adjacent stage counts instead of stepping. At the extreme (all eight
//! stages at full fold) the spectrum is dense enough that some aliasing is
//! left; that grit is a deliberate part of the effect's character.
//!
//! Everything is preallocated when the effect is made: the process path only
//! reads atomics, does arithmetic and runs preallocated FFTs.

use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Complex, DelayLine, Fft, Oversampler2x, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{db_to_gain, one_pole};
use crate::EffectInfo;

pub(crate) const NAME: &str = "shards";
const DISPLAY: &str = "Shards";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "Multi-stage asymmetric wavefolding with a spectral shard stage that scatters harmonics into bands";

// Parameter ids, in the order PARAMS lists them.
const P_FOLD: u32 = 0;
const P_BIAS: u32 = 1;
const P_SHARDS: u32 = 2;
const P_SPREAD: u32 = 3;
const P_TONE: u32 = 4;
const P_MIX: u32 = 5;
const P_OUTPUT: u32 = 6;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // How hard the signal is driven into the fold stages.
    ParamSpec::new(P_FOLD, "Fold", 0.0, 100.0, 40.0).unit("%"),
    // Asymmetry of the folding: adds even harmonics.
    ParamSpec::new(P_BIAS, "Bias", -100.0, 100.0, 0.0).unit("%"),
    // How many folding stages the signal runs through.
    ParamSpec::stepped(P_SHARDS, "Shards", 1.0, 8.0, 3.0),
    // Spectral scatter: 0 is pure folding, higher spreads each band.
    ParamSpec::new(P_SPREAD, "Spread", 0.0, 100.0, 0.0).unit("%"),
    // Post lowpass, and the lean of the spectral tilt.
    ParamSpec::new(P_TONE, "Tone", 0.0, 100.0, 60.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// The spectral stage's transform: 21 ms at 48 kHz, 47 Hz per bin.
const FFT_SIZE: usize = 1024;
/// A quarter of the transform per frame (75% overlap, Hann sums cleanly).
const HOP: usize = FFT_SIZE / 4;
/// Log-spaced bands the scatter redistributes inside.
const BANDS: usize = 16;
const LOW_HZ: f32 = 40.0;
const HIGH_HZ: f32 = 20_000.0;
/// The most fold stages a setting can run.
const MAX_STAGES: usize = 8;
/// How long a stage-count change takes to glide (a time constant, so the
/// crossfade is complete in a few of these).
const STAGE_FADE_TAU_S: f32 = 0.002;
/// The wet path is one transform behind the dry: the frame for a sample is
/// complete only after the input has reached the end of its window.
const LATENCY: usize = FFT_SIZE - 1;

fn latency(_rate: f64) -> u32 {
    LATENCY as u32
}

pub(crate) const SHARDS: EffectInfo = EffectInfo {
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
    let effect = Shards::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// A triangle wavefolder: unity slope near zero, folding back outside ±1.
fn fold(x: f32) -> f32 {
    let p = (x * 0.25 + 0.25).rem_euclid(1.0);
    1.0 - 4.0 * (p - 0.5).abs()
}

/// The fold chain at a (possibly fractional) stage count: `n` whole stages,
/// crossfaded with one more, so a stage change is a glide rather than a step.
pub(crate) fn fold_mix(x: f32, pos: f32, gain: f32, bias: f32) -> f32 {
    let n = (pos.floor() as usize).clamp(1, MAX_STAGES);
    let f = (pos - n as f32).clamp(0.0, 1.0);
    let mut y = x;
    for stage in 0..n {
        // The bias alternates sign, so the fold is asymmetric without walking
        // the whole waveform off to one side.
        let bias = if stage.is_multiple_of(2) { bias } else { -bias };
        y = fold(y * gain + bias);
    }
    if f > 0.0 && n < MAX_STAGES {
        let bias = if n.is_multiple_of(2) { bias } else { -bias };
        let next = fold(y * gain + bias);
        y += (next - y) * f;
    }
    y
}

/// The effect itself: the fold stages and one spectral stage per channel.
pub struct Shards {
    rate: f32,
    block: usize,
    values: Arc<ParamValues>,
    channels: Vec<Channel>,
    smooth: Smooth,
    window: Vec<f32>,
    ola_norm: f32,
    fft: Fft,
}

impl Shards {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let block = block.max(1);
        let window: Vec<f32> =
            (0..FFT_SIZE).map(|n| 0.5 - 0.5 * (std::f32::consts::TAU * n as f32 / FFT_SIZE as f32).cos()).collect();
        let overlap = FFT_SIZE / HOP;
        let sum: f32 = (0..overlap).map(|j| window[(j * HOP) % FFT_SIZE].powi(2)).sum();
        // The inverse transform is unnormalized, so the analysis-synthesis
        // round trip is `N * sum(w^2)` times the input.
        let ola_norm = if sum > 0.0 { 1.0 / (sum * FFT_SIZE as f32) } else { 1.0 };
        Shards {
            rate,
            block,
            values,
            channels: (0..channels.max(1)).map(|_| Channel::new(rate, block)).collect(),
            smooth: Smooth::new(rate),
            window,
            ola_norm,
            fft: Fft::new(FFT_SIZE),
        }
    }
}

impl Processor for Shards {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        self.smooth.target(&self.values);
        let fold_gain = 1.0 + self.smooth.fold.advance(frames) * 0.1;
        let bias = (self.smooth.bias.advance(frames) / 100.0).clamp(-1.0, 1.0) * 2.0;
        let stages = (self.values.get(P_SHARDS).round().max(1.0) as usize).clamp(1, MAX_STAGES);
        let spread = (self.smooth.spread.advance(frames) / 100.0).clamp(0.0, 1.0);
        let tone = (self.smooth.tone.advance(frames) / 100.0).clamp(0.0, 1.0);
        let mix = self.smooth.mix.advance(frames).clamp(0.0, 1.0);
        let gain = self.smooth.output.advance(frames);
        let settings = Settings {
            fold: fold_gain,
            bias,
            stages,
            spread,
            // Low Tone leans the scatter toward the lows (it also closes the
            // post lowpass), high Tone toward the highs; at Spread 0 the tilt
            // is not applied at all.
            tilt: (0.5 - tone) * 0.5,
            tone: one_pole(300.0 + tone * 17_700.0, self.rate),
            mix,
            gain,
            bin_hz: self.rate / FFT_SIZE as f32,
        };
        let (count, channels, fft, window, ola_norm) =
            (channels, &mut self.channels, &mut self.fft, &self.window, self.ola_norm);
        for c in 0..count.min(channels.len()) {
            let (send, ret) = io.split(c);
            channels[c].process(send, ret, fft, window, ola_norm, &settings);
        }
        Ok(())
    }
}

/// This sample's control values.
#[derive(Clone, Copy)]
struct Settings {
    fold: f32,
    bias: f32,
    stages: usize,
    spread: f32,
    tilt: f32,
    tone: f32,
    mix: f32,
    gain: f32,
    bin_hz: f32,
}

/// One channel's spectral stage and output filter.
struct Channel {
    input: DelayLine,
    output: DelayLine,
    dry: DelayLine,
    ola: Vec<f32>,
    ola_pos: usize,
    frame: Vec<f32>,
    spec: Vec<Complex<f32>>,
    mag: Vec<f32>,
    band_energy: Vec<f32>,
    band_count: Vec<u32>,
    band_of: Vec<usize>,
    lp: f32,
    /// The fold runs oversampled; these are its scratch buffers.
    oversampler: Oversampler2x,
    up: Vec<f32>,
    folded: Vec<f32>,
    /// The crossfaded stage count: a stage change glides instead of stepping.
    stage_pos: f32,
    stage_coeff: f32,
}

impl Channel {
    fn new(rate: f32, block: usize) -> Self {
        let bins = FFT_SIZE / 2 + 1;
        let band_of = (0..bins)
            .map(|k| {
                let f = k as f32 * rate / FFT_SIZE as f32;
                if f <= LOW_HZ { 0 } else { (((f / LOW_HZ).ln() / (HIGH_HZ / LOW_HZ).ln()) * BANDS as f32) as usize }
                    .min(BANDS - 1)
            })
            .collect();
        Channel {
            input: DelayLine::new(FFT_SIZE + block + HOP),
            output: DelayLine::new(block + FFT_SIZE + HOP),
            dry: DelayLine::new(LATENCY + block + 4),
            ola: vec![0.0; FFT_SIZE],
            ola_pos: 0,
            frame: vec![0.0; FFT_SIZE],
            spec: vec![Complex::default(); FFT_SIZE],
            mag: vec![0.0; bins],
            band_energy: vec![0.0; BANDS],
            band_count: vec![0; BANDS],
            band_of,
            lp: 0.0,
            oversampler: Oversampler2x::new(),
            up: vec![0.0; block.max(1) * 2],
            folded: vec![0.0; block.max(1)],
            stage_pos: 3.0,
            stage_coeff: if rate > 0.0 { 1.0 - (-1.0 / (STAGE_FADE_TAU_S * 2.0 * rate)).exp() } else { 1.0 },
        }
    }

    fn process(&mut self, send: &[f32], ret: &mut [f32], fft: &mut Fft, window: &[f32], ola_norm: f32, s: &Settings) {
        // The fold is a nonlinearity, so it runs at twice the rate and is
        // filtered back down: its harmonics stop folding around Nyquist.
        let n = send.len();
        self.oversampler.upsample(&send[..n], &mut self.up[..2 * n]);
        let target = s.stages as f32;
        let mut pos = self.stage_pos;
        for v in &mut self.up[..2 * n] {
            // The stage count glides: adjacent counts are crossfaded, so a
            // stage change cannot step the waveform.
            pos += (target - pos) * self.stage_coeff;
            if (target - pos).abs() < 1.0e-4 {
                pos = target;
            }
            pos = pos.clamp(1.0, MAX_STAGES as f32);
            *v = fold_mix(*v, pos, s.fold, s.bias);
        }
        self.stage_pos = pos;
        self.oversampler.downsample(&self.up[..2 * n], &mut self.folded[..n]);

        for (i, &raw) in send.iter().enumerate() {
            let x = if raw.is_finite() { raw } else { 0.0 };
            self.input.push(self.folded[i]);
            self.dry.push(x);
            while self.input.len() >= FFT_SIZE && self.output.room() >= HOP {
                self.run_frame(fft, window, ola_norm, s);
                for _ in 0..HOP {
                    self.input.pop();
                }
            }
            let wet = self.output.pop().unwrap_or(0.0);
            let dry = if self.dry.len() > LATENCY { self.dry.pop().unwrap_or(0.0) } else { 0.0 };
            self.lp += (wet - self.lp) * s.tone;
            self.lp = flush_denormal(self.lp);
            if !self.lp.is_finite() {
                self.lp = 0.0;
            }
            // The soft limit keeps the scattered spectrum bounded however
            // many bands a harmonic lands in.
            let wet = self.lp.tanh();
            ret[i] = flush_denormal((dry * (1.0 - s.mix) + wet * s.mix) * s.gain);
        }
    }

    /// One analysis frame in, one synthesis frame out (and its hop of output).
    fn run_frame(&mut self, fft: &mut Fft, window: &[f32], ola_norm: f32, s: &Settings) {
        for (i, f) in self.frame.iter_mut().enumerate() {
            *f = self.input.get(i).unwrap_or(0.0) * window[i];
        }
        fft.forward_real(&self.frame, &mut self.spec);
        self.band_energy.fill(0.0);
        self.band_count.fill(0);
        for k in 0..=FFT_SIZE / 2 {
            let m = self.spec[k].norm();
            self.mag[k] = if m.is_finite() { m } else { 0.0 };
            let b = self.band_of[k];
            self.band_energy[b] += self.mag[k] * self.mag[k];
            self.band_count[b] += 1;
        }
        // Scatter: pull each bin toward its band's average magnitude, with a
        // frequency tilt. The phase stays the bin's own, so the frame keeps
        // its time structure instead of collapsing to a pulse.
        for k in 0..=FFT_SIZE / 2 {
            let b = self.band_of[k];
            let avg = (self.band_energy[b] / self.band_count[b].max(1) as f32).sqrt();
            let f = (k as f32 * s.bin_hz).max(20.0);
            let tilt = (f / 1000.0).powf(-s.tilt * s.spread);
            let m = self.mag[k] * (1.0 - s.spread) + avg * tilt * s.spread;
            let m = if m.is_finite() { m } else { 0.0 };
            let phase = self.spec[k].arg();
            self.spec[k] = Complex::from_polar(m, phase);
        }
        // A real signal: DC and Nyquist are real, every other bin is mirrored.
        self.spec[0].im = 0.0;
        self.spec[FFT_SIZE / 2].im = 0.0;
        for k in 1..FFT_SIZE / 2 {
            self.spec[FFT_SIZE - k] = self.spec[k].conj();
        }
        fft.inverse(&mut self.spec);
        for (i, c) in self.spec.iter().enumerate() {
            let y = c.re;
            if y.is_finite() {
                let idx = (self.ola_pos + i) % FFT_SIZE;
                self.ola[idx] = flush_denormal(self.ola[idx] + y * window[i] * ola_norm);
            }
        }
        for _ in 0..HOP {
            let v = self.ola[self.ola_pos];
            self.ola[self.ola_pos] = 0.0;
            self.output.push(if v.is_finite() { v } else { 0.0 });
            self.ola_pos = (self.ola_pos + 1) % FFT_SIZE;
        }
    }
}

/// The continuous parameters, smoothed once per block.
struct Smooth {
    fold: Smoothed,
    bias: Smoothed,
    spread: Smoothed,
    tone: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            fold: Smoothed::new(40.0),
            bias: Smoothed::new(0.0),
            spread: Smoothed::new(0.0),
            tone: Smoothed::new(60.0),
            mix: Smoothed::new(1.0),
            output: Smoothed::new(1.0),
        };
        for x in [&mut s.fold, &mut s.bias, &mut s.spread, &mut s.tone, &mut s.mix, &mut s.output] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.fold.set_target(values.get_f32(P_FOLD));
        self.bias.set_target(values.get_f32(P_BIAS));
        self.spread.set_target(values.get_f32(P_SPREAD));
        self.tone.set_target(values.get_f32(P_TONE));
        self.mix.set_target(values.get_f32(P_MIX) / 100.0);
        self.output.set_target(db_to_gain(values.get_f32(P_OUTPUT)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_core::buffer::PlanarBuffer;

    const RATE: f32 = 48_000.0;
    const BLOCK: usize = 256;
    /// Past the transform latency and the smoothing.
    const SETTLE: usize = 8192;

    fn shards() -> (Shards, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (Shards::new(RATE, BLOCK, 1, values.clone()), values)
    }

    fn run(e: &mut Shards, input: &[f32]) -> Vec<f32> {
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

    fn sine(hz: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (std::f32::consts::TAU * hz * i as f32 / RATE).sin()).collect()
    }

    fn noise(n: usize) -> Vec<f32> {
        let mut state = 0x1234_5678u32;
        (0..n)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state as f32 / u32::MAX as f32) * 2.0 - 1.0
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// The largest sample-to-sample jump: what a click looks like.
    fn max_step(x: &[f32]) -> f32 {
        x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    /// Average energy in `lo..hi` Hz (Hann-windowed 2048-point periodograms,
    /// so a neighbouring harmonic does not leak into the measured band).
    fn band_energy(x: &[f32], lo: f32, hi: f32) -> f32 {
        const N: usize = 2048;
        let mut fft = Fft::new(N);
        let mut buf = vec![0.0f32; N];
        let mut spec = vec![Complex::default(); N];
        let bin = |hz: f32| (hz * N as f32 / RATE) as usize;
        let mut total = 0.0;
        let mut chunks = 0;
        for chunk in x.chunks_exact(N) {
            for (i, (slot, x)) in buf.iter_mut().zip(chunk).enumerate() {
                let window = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos();
                *slot = x * window;
            }
            fft.forward_real(&buf, &mut spec);
            total += (bin(lo)..bin(hi)).map(|k| spec[k].norm_sqr()).sum::<f32>();
            chunks += 1;
        }
        total / chunks.max(1) as f32
    }

    fn third_harmonic(x: &[f32]) -> f32 {
        band_energy(x, 640.0, 680.0) / band_energy(x, 200.0, 240.0).max(1.0e-9)
    }

    #[test]
    fn fold_grows_the_harmonics() {
        let input = sine(220.0, 24_000);
        let harmonic = |fold: f64| {
            let (mut e, values) = shards();
            values.set(P_FOLD, fold).unwrap();
            values.set(P_TONE, 100.0).unwrap();
            let out = run(&mut e, &input);
            third_harmonic(&out[SETTLE..])
        };
        let clean = harmonic(0.0);
        let hot = harmonic(100.0);
        assert!(hot > clean * 10.0, "fold grows the third harmonic: {clean} -> {hot}");
    }

    /// The spectral shard stage scatters a harmonic's energy across its band:
    /// the empty part of the band gains energy and the peak loses it.
    #[test]
    fn spread_scatters_harmonics_into_their_bands() {
        // A 2 kHz tone sits in a band spanning ~1945..2900 Hz: 2300..2600 is
        // empty without scatter (and far enough from the tone to be no
        // window leakage).
        let input = sine(2000.0, 24_000);
        let energy = |spread: f64, lo: f32, hi: f32| {
            let (mut e, values) = shards();
            values.set(P_FOLD, 0.0).unwrap();
            values.set(P_SPREAD, spread).unwrap();
            let out = run(&mut e, &input);
            band_energy(&out[SETTLE..], lo, hi)
        };
        let gap_clean = energy(0.0, 2300.0, 2600.0);
        let gap_scattered = energy(100.0, 2300.0, 2600.0);
        assert!(gap_scattered > gap_clean * 10.0, "spread fills the band: {gap_clean} -> {gap_scattered}");
        // And the harmonic itself gives its energy away.
        let peak_clean = energy(0.0, 1980.0, 2020.0);
        let peak_scattered = energy(100.0, 1980.0, 2020.0);
        assert!(peak_scattered < peak_clean, "spread spreads the peak: {peak_clean} -> {peak_scattered}");
    }

    /// Every stage clamps to ±1 and the spectral stage is soft-limited, so no
    /// combination of settings can run away.
    #[test]
    fn extreme_settings_stay_bounded_and_finite() {
        for tone in [0.0, 100.0] {
            let (mut e, values) = shards();
            for (p, v) in [
                (P_FOLD, 100.0),
                (P_BIAS, 100.0),
                (P_SHARDS, 8.0),
                (P_SPREAD, 100.0),
                (P_TONE, tone),
                (P_MIX, 100.0),
                (P_OUTPUT, 12.0),
            ] {
                values.set(p, v).unwrap();
            }
            let input = noise(48_000 * 2);
            let out = run(&mut e, &input);
            assert!(out.iter().all(|x| x.is_finite()), "tone {tone}: no NaN or infinity escapes");
            let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak < 8.0, "tone {tone}: peak {peak}");
            assert!(rms(&out[SETTLE..]) > 0.01, "tone {tone}: and it still sounds");
        }
    }

    #[test]
    fn a_non_finite_input_does_not_poison_the_shards() {
        let (mut e, _values) = shards();
        let mut input = noise(24_000);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let out = run(&mut e, &input);
        assert!(out.iter().all(|x| x.is_finite()), "no NaN or infinity escapes");
        assert!(rms(&out[SETTLE..]) > 0.0, "the effect recovers");
    }

    #[test]
    fn state_round_trips_through_cfb2() {
        let (mut one, _p) = make(RATE as f64, BLOCK, 1);
        one.set_param(P_FOLD, 80.0).unwrap();
        one.set_param(P_SHARDS, 6.0).unwrap();
        one.set_param(P_SPREAD, 45.0).unwrap();
        let state = one.save_state();
        assert_eq!(&state[..4], b"CFB2");
        let (mut two, _q) = make(RATE as f64, BLOCK, 1);
        two.load_state(&state).unwrap();
        assert_eq!(two.params(), one.params());
        assert!(two.load_state(b"junk").is_err());
    }

    /// CFB2 carries parameters only: loading one keeps the running DSP state
    /// (the analysis and overlap buffers, the stage crossfade, the tone
    /// filter) exactly as it was.
    #[test]
    fn a_state_load_keeps_the_shards_state() {
        let values = Arc::new(ParamValues::new(PARAMS));
        let mut e = Shards::new(RATE, BLOCK, 1, values.clone());
        let mut instance = Instance::new(NAME, DISPLAY, VENDOR, LATENCY as u32, values.clone());
        values.set(P_SPREAD, 60.0).unwrap();
        run(&mut e, &noise(16_384));
        let c = &e.channels[0];
        let before = (c.ola_pos, c.stage_pos, c.lp, c.ola.clone());
        let input: Vec<f32> = (0..c.input.len()).map(|i| c.input.get(i).unwrap_or(0.0)).collect();
        let state = instance.save_state();
        values.set(P_FOLD, 90.0).unwrap();
        instance.load_state(&state).unwrap();
        let c = &e.channels[0];
        assert_eq!((c.ola_pos, c.stage_pos, c.lp, c.ola.clone()), before, "a state load resets the DSP state");
        let after: Vec<f32> = (0..c.input.len()).map(|i| c.input.get(i).unwrap_or(0.0)).collect();
        assert_eq!(input, after, "a state load resets the analysis buffer");
    }

    /// A stage or spread change is a glide, not a step: the stage count moves
    /// through the crossfade, and the loudest sample-to-sample jump around
    /// either change stays near the waveform's own.
    #[test]
    fn stage_and_spread_changes_do_not_click() {
        let (mut e, values) = shards();
        for (p, v) in [(P_FOLD, 40.0), (P_BIAS, 20.0), (P_SPREAD, 0.0), (P_TONE, 100.0)] {
            values.set(p, v).unwrap();
        }
        let input = sine(220.0, 48_000 * 5);
        values.set(P_SHARDS, 1.0).unwrap();
        run(&mut e, &input[..48_000]);
        values.set(P_SHARDS, 8.0).unwrap();
        // A short block in: the count is part way, not snapped to eight.
        run(&mut e, &input[48_000..48_128]);
        let pos = e.channels[0].stage_pos;
        assert!(pos > 1.0 && pos < 8.0, "the stage count glides: {pos}");
        let changed = run(&mut e, &input[48_128..96_128]);
        let stage_step = max_step(&changed);
        let steady = run(&mut e, &input[96_128..144_128]);
        let steady_step = max_step(&steady);
        values.set(P_SPREAD, 100.0).unwrap();
        let spread = run(&mut e, &input[144_128..192_128]);
        let spread_step = max_step(&spread);
        let spread_steady = run(&mut e, &input[192_128..]);
        let spread_steady_step = max_step(&spread_steady);
        assert!(stage_step < steady_step * 1.1 + 0.05, "the stage change clicks: {steady_step} -> {stage_step}");
        assert!(
            spread_step < spread_steady_step * 1.1 + 0.05,
            "the spread change clicks: {spread_steady_step} -> {spread_step}"
        );
    }

    /// One fold stage of a 5 kHz tone: 2x oversampling puts the alias floor
    /// far below the fundamental instead of around it.
    #[test]
    fn the_oversampled_fold_does_not_alias() {
        let (mut e, values) = shards();
        for (p, v) in
            [(P_FOLD, 40.0), (P_BIAS, 0.0), (P_SHARDS, 1.0), (P_SPREAD, 0.0), (P_TONE, 100.0), (P_OUTPUT, -12.0)]
        {
            values.set(p, v).unwrap();
        }
        let input = sine(5000.0, 24_000);
        let out = run(&mut e, &input);
        let tail = &out[SETTLE..];
        let alias = band_energy(tail, 100.0, 4000.0) / band_energy(tail, 4900.0, 5100.0).max(1.0e-12);
        let db = 10.0 * alias.log10();
        assert!(db < -20.0, "the fold aliases back into the lows: {db:+.1} dB");
    }

    /// Eight stages at full gain make a dense spectrum whose aliasing is part
    /// of the effect's character (see the module docs); it still stays
    /// bounded and finite.
    #[test]
    fn extreme_folding_stays_bounded() {
        let (mut e, values) = shards();
        for (p, v) in [(P_FOLD, 100.0), (P_BIAS, 0.0), (P_SHARDS, 8.0), (P_SPREAD, 0.0), (P_TONE, 100.0)] {
            values.set(p, v).unwrap();
        }
        let input = sine(5000.0, 24_000);
        let out = run(&mut e, &input);
        assert!(out.iter().all(|x| x.is_finite()), "no NaN or infinity escapes");
        let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak < 2.0, "peak {peak}");
        assert!(rms(&out[SETTLE..]) > 0.01, "and it still sounds");
    }
}
