//! SPECTRAL MEMORY: an FFT freeze with per-bin decay, spectral blur and a
//! hologram mode.
//!
//! A short-time Fourier transform keeps a memory spectrum. While Freeze is
//! off the memory follows the input; while it is on the memory stops
//! listening and each bin decays at its own rate: high bins fade faster than
//! low ones, so a frozen chord melts from the top. Decay sets the base time,
//! Blur smooths each bin's magnitude toward its neighbours (keeping phase),
//! and Hologram shifts every bin individually in time: bin `k` reads the
//! memory from up to `HISTORY - 1` frames earlier (63 hops: 336 ms at 48 kHz,
//! 84 ms at 192 kHz), so the spectrum turns into a stack of moments instead of
//! one frozen slice.
//!
//! Everything is preallocated when the effect is made: the transform, the
//! spectrum history and the overlap-add ring. Every stored value is checked
//! for finiteness, so a NaN in the input can never settle into the memory.

use std::f32::consts::TAU;
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Complex, DelayLine, Fft, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::db_to_gain;
use crate::EffectInfo;

pub(crate) const NAME: &str = "spectral-memory";
const DISPLAY: &str = "Spectral Memory";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "An FFT freeze with per-bin decay, spectral blur and a hologram mode that shifts every bin in time individually";

// Parameter ids, in the order PARAMS lists them.
const P_FREEZE: u32 = 0;
const P_DECAY: u32 = 1;
const P_BLUR: u32 = 2;
const P_HOLOGRAM: u32 = 3;
const P_MIX: u32 = 4;
const P_OUTPUT: u32 = 5;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // Holds the spectrum and stops listening.
    ParamSpec::stepped(P_FREEZE, "Freeze", 0.0, 1.0, 0.0).labels(&["Off", "On"]),
    // How long the frozen spectrum lasts (higher bins fade faster).
    ParamSpec::new(P_DECAY, "Decay", 0.0, 100.0, 50.0).unit("%"),
    // Smooths each bin's magnitude across its neighbours.
    ParamSpec::new(P_BLUR, "Blur", 0.0, 100.0, 0.0).unit("%"),
    // Shifts each bin back in time by its own amount.
    ParamSpec::new(P_HOLOGRAM, "Hologram", 0.0, 100.0, 0.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// The transform: 21 ms at 48 kHz, 47 Hz per bin.
const FFT_SIZE: usize = 1024;
/// A quarter of the transform per frame (75% overlap, Hann sums cleanly).
const HOP: usize = FFT_SIZE / 4;
/// Frames of spectrum kept for the hologram's per-bin time shifts.
const HISTORY: usize = 64;
/// The wet path is one transform behind the dry.
const LATENCY: usize = FFT_SIZE - 1;
/// The most blur radius, in bins.
const MAX_BLUR: usize = 24;

fn latency(_rate: f64) -> u32 {
    LATENCY as u32
}

pub(crate) const SPECTRAL_MEMORY: EffectInfo = EffectInfo {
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
    let effect = SpectralMemory::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The time constant (seconds) of a frozen bin, `position` 0 at the bottom of
/// the spectrum and 1 at the top.
pub(crate) fn ring_seconds(decay: f32, position: f32) -> f32 {
    (0.1 * 2f32.powf(decay / 12.5) * (1.0 - 0.85 * position)).max(0.005)
}

/// The effect itself: one STFT memory per bus channel.
pub struct SpectralMemory {
    rate: f32,
    block: usize,
    values: Arc<ParamValues>,
    window: Vec<f32>,
    ola_norm: f32,
    fft: Fft,
    channels: Vec<Channel>,
    /// Per-bin decay factors for this block.
    decay: Vec<f32>,
    smooth: Smooth,
}

impl SpectralMemory {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let block = block.max(1);
        let window: Vec<f32> = (0..FFT_SIZE).map(|n| 0.5 - 0.5 * (TAU * n as f32 / FFT_SIZE as f32).cos()).collect();
        let overlap = FFT_SIZE / HOP;
        let sum: f32 = (0..overlap).map(|j| window[(j * HOP) % FFT_SIZE].powi(2)).sum();
        // The inverse transform is unnormalized, so the analysis-synthesis
        // round trip is `N * sum(w^2)` times the input.
        let ola_norm = if sum > 0.0 { 1.0 / (sum * FFT_SIZE as f32) } else { 1.0 };
        SpectralMemory {
            rate,
            block,
            values,
            window,
            ola_norm,
            fft: Fft::new(FFT_SIZE),
            channels: (0..channels.max(1)).map(|_| Channel::new(rate, block)).collect(),
            decay: vec![0.0; FFT_SIZE / 2 + 1],
            smooth: Smooth::new(rate),
        }
    }

    /// Fills the per-bin decay factors: each bin's time constant shrinks with
    /// frequency, so the top of a frozen spectrum goes first.
    fn update_decay(&mut self, decay: f32) {
        let dt = HOP as f32 / self.rate;
        let half = (self.decay.len() - 1) as f32;
        for (k, factor) in self.decay.iter_mut().enumerate() {
            *factor = (-dt / ring_seconds(decay, k as f32 / half)).exp();
        }
    }
}

impl Processor for SpectralMemory {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        self.smooth.target(&self.values);
        let decay = self.smooth.decay.advance(frames).clamp(0.0, 100.0);
        let blur = self.smooth.blur.advance(frames).clamp(0.0, 100.0) / 100.0;
        let hologram = self.smooth.hologram.advance(frames).clamp(0.0, 100.0) / 100.0;
        let mix = self.smooth.mix.advance(frames).clamp(0.0, 1.0);
        let gain = self.smooth.output.advance(frames);
        self.update_decay(decay);
        let settings = Settings {
            freeze: self.values.get(P_FREEZE) >= 0.5,
            blur,
            radius: (blur * MAX_BLUR as f32).round() as usize,
            hologram,
            mix,
            gain,
        };
        let count = channels;
        let (channels, fft, window, ola_norm, decay) =
            (&mut self.channels, &mut self.fft, &self.window, self.ola_norm, &self.decay);
        for c in 0..count.min(channels.len()) {
            let (send, ret) = io.split(c);
            channels[c].process(send, ret, fft, window, ola_norm, decay, &settings);
        }
        Ok(())
    }
}

/// This block's control values.
#[derive(Clone, Copy)]
struct Settings {
    freeze: bool,
    blur: f32,
    radius: usize,
    hologram: f32,
    mix: f32,
    gain: f32,
}

/// One channel's transform, memory and overlap-add ring.
struct Channel {
    bins: usize,
    input: DelayLine,
    output: DelayLine,
    dry: DelayLine,
    ola: Vec<f32>,
    ola_pos: usize,
    frame: Vec<f32>,
    spec: Vec<Complex<f32>>,
    out_spec: Vec<Complex<f32>>,
    /// The frozen spectrum.
    memory: Vec<Complex<f32>>,
    /// The last `HISTORY` frames of memory, for the hologram.
    history: Vec<Complex<f32>>,
    frame_index: u64,
    /// Scratch prefix sum for blurring.
    scratch_re: Vec<f32>,
    /// How far into Freeze we are (crossfaded, so toggling never clicks).
    freeze: f32,
    freeze_coeff: f32,
}

impl Channel {
    fn new(rate: f32, block: usize) -> Self {
        let bins = FFT_SIZE / 2 + 1;
        let block = block.max(1);
        Channel {
            bins,
            input: DelayLine::new(FFT_SIZE + block + HOP),
            output: DelayLine::new(block + FFT_SIZE + HOP),
            dry: DelayLine::new(LATENCY + block + 4),
            ola: vec![0.0; FFT_SIZE],
            ola_pos: 0,
            frame: vec![0.0; FFT_SIZE],
            spec: vec![Complex::default(); FFT_SIZE],
            out_spec: vec![Complex::default(); FFT_SIZE],
            memory: vec![Complex::default(); bins],
            history: vec![Complex::default(); HISTORY * bins],
            frame_index: 0,
            scratch_re: vec![0.0; bins],
            freeze: 0.0,
            freeze_coeff: if rate > 0.0 { 1.0 - (-(HOP as f32) / (0.01 * rate)).exp() } else { 1.0 },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn process(
        &mut self,
        send: &[f32],
        ret: &mut [f32],
        fft: &mut Fft,
        window: &[f32],
        ola_norm: f32,
        decay: &[f32],
        s: &Settings,
    ) {
        for (i, raw) in send.iter().enumerate() {
            let x = if raw.is_finite() { *raw } else { 0.0 };
            self.input.push(x);
            self.dry.push(x);
            while self.input.len() >= FFT_SIZE && self.output.room() >= HOP {
                self.run_frame(fft, window, ola_norm, decay, s);
                for _ in 0..HOP {
                    self.input.pop();
                }
            }
            let wet = self.output.pop().unwrap_or(0.0);
            let dry = if self.dry.len() > LATENCY { self.dry.pop().unwrap_or(0.0) } else { 0.0 };
            ret[i] = flush_denormal((dry * (1.0 - s.mix) + wet * s.mix) * s.gain);
        }
    }

    /// One analysis frame into the memory, one synthesis frame out.
    fn run_frame(&mut self, fft: &mut Fft, window: &[f32], ola_norm: f32, decay: &[f32], s: &Settings) {
        for (i, f) in self.frame.iter_mut().enumerate() {
            *f = self.input.get(i).unwrap_or(0.0) * window[i];
        }
        fft.forward_real(&self.frame, &mut self.spec);
        let target = if s.freeze { 1.0 } else { 0.0 };
        self.freeze += (target - self.freeze) * self.freeze_coeff;
        if (target - self.freeze).abs() < 1.0e-5 {
            self.freeze = target;
        }
        let freeze = self.freeze.clamp(0.0, 1.0);
        for (k, memory) in self.memory.iter_mut().enumerate() {
            let input = if self.spec[k].is_finite() { self.spec[k] } else { Complex::default() };
            let decayed = *memory * decay[k];
            let next = input + (decayed - input) * freeze;
            *memory = if next.is_finite() { next } else { Complex::default() };
        }
        // Keep this frame of the memory for the hologram's per-bin delays.
        let slot = (self.frame_index as usize % HISTORY) * self.bins;
        self.history[slot..slot + self.bins].copy_from_slice(&self.memory);
        let half = self.bins - 1;
        for k in 0..self.bins {
            // Each bin reads its own moment: low bins now, high bins earlier.
            let delay = (s.hologram * (k as f32 / half as f32) * (HISTORY - 1) as f32).round() as usize;
            self.out_spec[k] = if delay == 0 {
                self.memory[k]
            } else {
                let at = ((self.frame_index as usize + HISTORY - delay) % HISTORY) * self.bins + k;
                let past = self.history[at];
                self.memory[k] + (past - self.memory[k]) * s.hologram
            };
        }
        if s.blur > 1.0e-4 && s.radius > 0 {
            // Spread each bin's magnitude over its neighbours, keeping its
            // own phase. This is applied to the frame, never written back:
            // the memory itself keeps decaying cleanly instead of being
            // smoothed away frame after frame.
            self.scratch_re[0] = self.out_spec[0].norm_sqr();
            for k in 1..self.bins {
                self.scratch_re[k] = self.scratch_re[k - 1] + self.out_spec[k].norm_sqr();
            }
            for k in 0..self.bins {
                let lo = k.saturating_sub(s.radius);
                let hi = (k + s.radius).min(self.bins - 1);
                let below = if lo > 0 { self.scratch_re[lo - 1] } else { 0.0 };
                let rms = ((self.scratch_re[hi] - below) / (hi - lo + 1) as f32).sqrt();
                let mag = self.out_spec[k].norm();
                self.out_spec[k] = Complex::from_polar(mag + (rms - mag) * s.blur, self.out_spec[k].arg());
            }
        }
        self.frame_index = self.frame_index.wrapping_add(1);
        // A real signal: DC and Nyquist are real, every other bin mirrored.
        self.out_spec[0].im = 0.0;
        self.out_spec[half].im = 0.0;
        for k in 1..half {
            self.out_spec[FFT_SIZE - k] = self.out_spec[k].conj();
        }
        fft.inverse(&mut self.out_spec);
        for (i, c) in self.out_spec.iter().enumerate() {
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
    decay: Smoothed,
    blur: Smoothed,
    hologram: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            decay: Smoothed::new(50.0),
            blur: Smoothed::new(0.0),
            hologram: Smoothed::new(0.0),
            mix: Smoothed::new(1.0),
            output: Smoothed::new(1.0),
        };
        for x in [&mut s.decay, &mut s.blur, &mut s.hologram, &mut s.mix, &mut s.output] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.decay.set_target(values.get_f32(P_DECAY));
        self.blur.set_target(values.get_f32(P_BLUR));
        self.hologram.set_target(values.get_f32(P_HOLOGRAM));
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

    fn spectral() -> (SpectralMemory, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (SpectralMemory::new(RATE, BLOCK, 1, values.clone()), values)
    }

    fn run(e: &mut SpectralMemory, input: &[f32]) -> Vec<f32> {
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
        (0..n).map(|i| (TAU * hz * i as f32 / RATE).sin()).collect()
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

    /// Average energy in `lo..hi` Hz (Hann-windowed periodograms).
    fn band_energy(x: &[f32], lo: f32, hi: f32) -> f32 {
        const N: usize = 2048;
        let mut fft = Fft::new(N);
        let mut buf = vec![0.0f32; N];
        let mut spec = vec![Complex::default(); N];
        let bin = |hz: f32| (hz * N as f32 / RATE) as usize;
        let mut total = 0.0;
        let mut chunks = 0;
        for chunk in x.chunks_exact(N) {
            for (i, (slot, v)) in buf.iter_mut().zip(chunk).enumerate() {
                *slot = v * (0.5 - 0.5 * (TAU * i as f32 / N as f32).cos());
            }
            fft.forward_real(&buf, &mut spec);
            total += (bin(lo)..bin(hi)).map(|k| spec[k].norm_sqr()).sum::<f32>();
            chunks += 1;
        }
        total / chunks.max(1) as f32
    }

    #[test]
    fn with_freeze_off_and_no_colour_it_is_unity_gain_at_its_latency() {
        let (mut e, values) = spectral();
        for (p, v) in [(P_MIX, 100.0), (P_FREEZE, 0.0), (P_DECAY, 0.0), (P_BLUR, 0.0), (P_HOLOGRAM, 0.0)] {
            values.set(p, v).unwrap();
        }
        let input = noise(24_000);
        let out = run(&mut e, &input);
        // The wet path is one transform behind (LATENCY = FFT_SIZE - 1);
        // skip the first transform while the overlap-add ring fills.
        for (i, o) in out.iter().enumerate().skip(LATENCY + FFT_SIZE) {
            let expected = input[i - LATENCY];
            assert!((o - expected).abs() < 1.0e-3, "sample {i}: {o} vs the input {expected} delayed by {LATENCY}");
        }
    }

    #[test]
    fn freeze_holds_a_spectrum() {
        let (mut e, values) = spectral();
        values.set(P_MIX, 100.0).unwrap();
        values.set(P_DECAY, 90.0).unwrap();
        run(&mut e, &noise(24_000));
        values.set(P_FREEZE, 1.0).unwrap();
        let held = run(&mut e, &vec![0.0; 24_000]);
        let first = band_energy(&held[..8192], 200.0, 600.0);
        let late = band_energy(&held[16_384..], 200.0, 600.0);
        assert!(first > 0.0, "the memory holds the noise");
        assert!(late > first * 0.2, "and keeps holding it: {first} -> {late}");
    }

    #[test]
    fn per_bin_decay_takes_the_highs_first() {
        let (mut e, values) = spectral();
        values.set(P_MIX, 100.0).unwrap();
        values.set(P_DECAY, 10.0).unwrap();
        run(&mut e, &noise(24_000));
        let before = run(&mut e, &noise(8192));
        let before_low = band_energy(&before, 200.0, 600.0);
        let before_high = band_energy(&before, 6_000.0, 10_000.0);
        values.set(P_FREEZE, 1.0).unwrap();
        let held = run(&mut e, &vec![0.0; 12_000]);
        let after_low = band_energy(&held[8192..], 200.0, 600.0);
        let after_high = band_energy(&held[8192..], 6_000.0, 10_000.0);
        let low_ratio = after_low / before_low.max(1.0e-9);
        let high_ratio = after_high / before_high.max(1.0e-9);
        assert!(low_ratio > 1.0e-4, "the lows are still there: {low_ratio}");
        assert!(high_ratio < low_ratio * 0.5, "the highs decay first: low {low_ratio}, high {high_ratio}");
    }

    #[test]
    fn blur_spreads_a_bin_into_its_neighbours() {
        let energy = |blur: f64| {
            let (mut e, values) = spectral();
            values.set(P_MIX, 100.0).unwrap();
            run(&mut e, &sine(1000.0, 24_000));
            values.set(P_FREEZE, 1.0).unwrap();
            values.set(P_DECAY, 100.0).unwrap();
            values.set(P_BLUR, blur).unwrap();
            let held = run(&mut e, &vec![0.0; 8192]);
            band_energy(&held[4096..], 1_500.0, 2_000.0)
        };
        let sharp = energy(0.0);
        let blurred = energy(100.0);
        assert!(blurred > sharp * 5.0, "blur fills the neighbouring bins: {sharp} -> {blurred}");
    }

    #[test]
    fn hologram_shifts_each_bin_back_in_time() {
        let energy = |hologram: f64| {
            let (mut e, values) = spectral();
            values.set(P_MIX, 100.0).unwrap();
            run(&mut e, &sine(15_000.0, 24_000));
            values.set(P_FREEZE, 1.0).unwrap();
            values.set(P_DECAY, 10.0).unwrap();
            values.set(P_HOLOGRAM, hologram).unwrap();
            // Long enough for a high bin's per-bin delay to look back at the
            // still-loud part of the memory.
            let held = run(&mut e, &vec![0.0; 16_384]);
            band_energy(&held[12_288..], 14_500.0, 15_500.0)
        };
        let now = energy(0.0);
        let shifted = energy(100.0);
        assert!(shifted > now * 5.0, "the high bins read their earlier, louder selves: {now} -> {shifted}");
    }

    #[test]
    fn extreme_settings_stay_bounded_and_finite() {
        let (mut e, values) = spectral();
        for (p, v) in
            [(P_FREEZE, 1.0), (P_DECAY, 100.0), (P_BLUR, 100.0), (P_HOLOGRAM, 100.0), (P_MIX, 100.0), (P_OUTPUT, 12.0)]
        {
            values.set(p, v).unwrap();
        }
        let input = noise(48_000 * 2);
        let out = run(&mut e, &input);
        assert!(out.iter().all(|x| x.is_finite()));
        let peak = out.iter().fold(0.0f32, |a, x| a.max(x.abs()));
        assert!(peak < 12.0, "peak {peak}");
    }

    #[test]
    fn a_non_finite_input_does_not_poison_the_memory() {
        let (mut e, values) = spectral();
        values.set(P_FREEZE, 1.0).unwrap();
        let mut input = sine(1000.0, 24_000);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let out = run(&mut e, &input);
        assert!(out.iter().all(|x| x.is_finite()));
        assert!(e.channels[0].memory.iter().all(|c| c.re.is_finite() && c.im.is_finite()));
    }

    #[test]
    fn state_round_trips_through_cfb2() {
        let (mut one, _p) = make(RATE as f64, BLOCK, 1);
        one.set_param(P_DECAY, 70.0).unwrap();
        one.set_param(P_BLUR, 35.0).unwrap();
        one.set_param(P_HOLOGRAM, 80.0).unwrap();
        let state = one.save_state();
        assert_eq!(&state[..4], b"CFB2");
        let (mut two, _q) = make(RATE as f64, BLOCK, 1);
        two.load_state(&state).unwrap();
        assert_eq!(two.params(), one.params());
        assert!(two.load_state(b"junk").is_err());
    }
}
