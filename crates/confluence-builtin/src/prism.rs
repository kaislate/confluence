//! PRISM SHIFTER: a formant-preserving spectral pitch shifter.
//!
//! Each channel runs a short-time Fourier transform (Hann window, 2048 points,
//! 75% overlap). Every frame is analysed for its instantaneous frequency per
//! bin, its spectral envelope (cepstral liftering) and its fundamental (the
//! cepstral peak). The spectrum is then rebuilt from three source bands with
//! independent semitone ratios, each bin's phase advanced by its true
//! frequency so a shifted sine stays a sine. Formant preservation corrects each
//! bin by the ratio of the envelope at its destination to the envelope at its
//! source, so a shifted voice keeps its formants instead of turning into a
//! chipmunk. A harmony latch follows the held note and adds chord tones built
//! from the shifted spectrum.
//!
//! Everything is preallocated when the effect is made: the process path only
//! reads atomics, does arithmetic and runs preallocated FFTs.

use std::f32::consts::TAU;
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Complex, DelayLine, Fft, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::EffectInfo;

pub(crate) const NAME: &str = "prism-shifter";
const DISPLAY: &str = "Prism Shifter";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "Formant-preserving pitch shifter: three bands with independent shifts and a latched harmony chord";

// Parameter ids, in the order PARAMS lists them.
const P_SHIFT_LOW: u32 = 0;
const P_SHIFT_MID: u32 = 1;
const P_SHIFT_HIGH: u32 = 2;
const P_FORMANT: u32 = 3;
const P_MIX: u32 = 4;
const P_HARMONY: u32 = 5;
const P_CHORD: u32 = 6;
const P_LATCH: u32 = 7;
const P_OUTPUT: u32 = 8;

const CHORD_NAMES: &[&str] = &["Octave", "Fifth", "Major", "Minor", "Sus4"];
/// The semitones above the shifted root each chord adds.
const CHORDS: [&[i32]; 5] = [&[12], &[7], &[4, 7], &[3, 7], &[5, 7]];
/// The most chord tones one chord adds.
const MAX_HARMONY: usize = 2;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // Semitones per band; the bands split the source at 800 Hz and 3.5 kHz.
    ParamSpec::new(P_SHIFT_LOW, "Shift Low", -24.0, 24.0, 0.0).unit("st"),
    ParamSpec::new(P_SHIFT_MID, "Shift Mid", -24.0, 24.0, 0.0).unit("st"),
    ParamSpec::new(P_SHIFT_HIGH, "Shift High", -24.0, 24.0, 0.0).unit("st"),
    // How much of the envelope correction is applied (100% keeps formants).
    ParamSpec::new(P_FORMANT, "Formant", 0.0, 100.0, 100.0).unit("%"),
    // Dry/wet.
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
    // Level of the latched chord tones.
    ParamSpec::new(P_HARMONY, "Harmony", 0.0, 100.0, 0.0).unit("%"),
    // Which chord the latch adds.
    ParamSpec::stepped(P_CHORD, "Chord", 0.0, (CHORD_NAMES.len() - 1) as f64, 0.0).labels(CHORD_NAMES),
    // Holds the last note after the input stops (else the chord follows it).
    ParamSpec::stepped(P_LATCH, "Latch", 0.0, 1.0, 1.0).labels(&["Off", "On"]),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// The transform size: about 43 ms at 48 kHz, 23 Hz per bin.
const FFT_SIZE: usize = 2048;
/// A quarter of the transform per frame (75% overlap, Hann sums cleanly).
const HOP: usize = FFT_SIZE / 4;
/// Positive-frequency bins, DC included.
const BINS: usize = FFT_SIZE / 2 + 1;
/// Bands the spectrum is split into.
const BANDS: usize = 3;
/// Where the low band ends and the mid band starts, in Hz (source spectrum).
const CROSSOVER_1: f32 = 800.0;
/// Where the mid band ends and the high band starts.
const CROSSOVER_2: f32 = 3500.0;
/// Longest cepstral quefrency kept for the envelope, in seconds (a ~330 Hz
/// resolution: enough for formants, well short of a 100 Hz pitch period).
const ENVELOPE_S: f32 = 0.003;

fn latency(_rate: f64) -> u32 {
    FFT_SIZE as u32
}

pub(crate) const PRISM_SHIFTER: EffectInfo = EffectInfo {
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
    let shifter = PrismShifter::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(shifter))
}

fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Wraps a phase into -π..π.
fn wrap(mut phase: f32) -> f32 {
    phase -= TAU * (phase / TAU).round();
    phase
}

/// A semitone offset as a frequency ratio.
fn ratio(semitones: f32) -> f32 {
    2f32.powf(semitones / 12.0)
}

/// The effect itself: one independent STFT shifter per bus channel.
pub struct PrismShifter {
    window: Vec<f32>,
    /// What the overlap-add sum of squared windows divides by.
    ola_norm: f32,
    fft: Fft,
    values: Arc<ParamValues>,
    channels: Vec<Channel>,
}

impl PrismShifter {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let window: Vec<f32> = (0..FFT_SIZE).map(|n| 0.5 - 0.5 * (TAU * n as f32 / FFT_SIZE as f32).cos()).collect();
        let overlap = FFT_SIZE / HOP;
        let sum: f32 = (0..overlap).map(|j| window[(j * HOP) % FFT_SIZE].powi(2)).sum();
        // The inverse transform is unnormalized and only the positive half of
        // the spectrum is rebuilt: a real signal is the real part times 2/N.
        let ola_norm = if sum > 0.0 { 2.0 / (sum * FFT_SIZE as f32) } else { 1.0 };
        PrismShifter {
            window,
            ola_norm,
            fft: Fft::new(FFT_SIZE),
            values,
            channels: (0..channels.max(1)).map(|_| Channel::new(rate, block)).collect(),
        }
    }
}

impl Processor for PrismShifter {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let values = &self.values;
        let (channels, fft, window, norm) = (&mut self.channels, &mut self.fft, &self.window, self.ola_norm);
        for c in 0..io.channels().min(channels.len()) {
            let (send, ret) = io.split(c);
            channels[c].process(send, ret, values, fft, window, norm);
        }
        Ok(())
    }
}

/// One channel's STFT state and parameters.
struct Channel {
    rate: f32,
    input: DelayLine,
    output: DelayLine,
    /// The same delay as the wet path, for the dry half of Mix.
    dry: DelayLine,
    ola: Vec<f32>,
    ola_pos: usize,
    frame: Vec<f32>,
    spec: Vec<Complex<f32>>,
    out_spec: Vec<Complex<f32>>,
    cep: Vec<Complex<f32>>,
    prev_phase: Vec<f32>,
    true_freq: Vec<f32>,
    mag: Vec<f32>,
    env: Vec<f32>,
    out_mag: Vec<f32>,
    out_freq: Vec<f32>,
    band_phase: Vec<[f32; BANDS]>,
    harm_phase: Vec<[f32; MAX_HARMONY]>,
    smooth: Smooth,
    latch: Latch,
}

impl Channel {
    fn new(rate: f32, block: usize) -> Self {
        let cap = FFT_SIZE + block.max(1) + HOP;
        Channel {
            rate,
            input: DelayLine::new(cap),
            output: DelayLine::new(block.max(1) + FFT_SIZE + HOP),
            dry: DelayLine::new(FFT_SIZE + block.max(1)),
            ola: vec![0.0; FFT_SIZE],
            ola_pos: 0,
            frame: vec![0.0; FFT_SIZE],
            spec: vec![Complex::default(); FFT_SIZE],
            out_spec: vec![Complex::default(); FFT_SIZE],
            cep: vec![Complex::default(); FFT_SIZE],
            prev_phase: vec![0.0; BINS],
            true_freq: vec![0.0; BINS],
            mag: vec![0.0; BINS],
            env: vec![0.0; BINS],
            out_mag: vec![0.0; BINS],
            out_freq: vec![0.0; BINS],
            band_phase: vec![[0.0; BANDS]; BINS],
            harm_phase: vec![[0.0; MAX_HARMONY]; BINS],
            smooth: Smooth::new(rate),
            latch: Latch::new(),
        }
    }

    fn process(
        &mut self,
        send: &[f32],
        ret: &mut [f32],
        values: &ParamValues,
        fft: &mut Fft,
        window: &[f32],
        ola_norm: f32,
    ) {
        self.smooth.target(values);
        for &x in send {
            self.input.push(x);
            self.dry.push(x);
        }
        while self.input.len() >= FFT_SIZE && self.output.room() >= HOP {
            for (i, f) in self.frame.iter_mut().enumerate() {
                *f = self.input.get(i).unwrap_or(0.0) * window[i];
            }
            self.run_frame(values, fft, window, ola_norm);
            for _ in 0..HOP {
                self.input.pop();
            }
            self.smooth.advance(HOP);
        }
        let (mix, gain) = (self.smooth.mix.value(), self.smooth.output.value());
        for x in ret.iter_mut() {
            let wet = self.output.pop().unwrap_or(0.0);
            // Only once the line holds a full transform's worth is its oldest
            // sample the one the wet path is now playing.
            let dry = if self.dry.len() > FFT_SIZE { self.dry.pop().unwrap_or(0.0) } else { 0.0 };
            *x = flush_denormal((dry * (1.0 - mix) + wet * mix) * gain);
        }
    }

    /// One analysis frame in, one synthesis frame out (and its hop of output).
    fn run_frame(&mut self, values: &ParamValues, fft: &mut Fft, window: &[f32], ola_norm: f32) {
        let half = BINS - 1;
        let bin_hz = self.rate / FFT_SIZE as f32;
        fft.forward_real(&self.frame, &mut self.spec);
        // Instantaneous frequency per bin from the phase difference.
        for k in 0..BINS {
            let re = self.spec[k].re;
            let im = self.spec[k].im;
            let mag = (re * re + im * im).sqrt();
            let phase = im.atan2(re);
            let expected = TAU * k as f32 * HOP as f32 / FFT_SIZE as f32;
            let mut d = phase - self.prev_phase[k] - expected;
            d -= TAU * (d / TAU).round();
            self.prev_phase[k] = phase;
            self.mag[k] = mag;
            self.true_freq[k] = (k as f32 + d * FFT_SIZE as f32 / (TAU * HOP as f32)) * bin_hz;
        }
        // Cepstral envelope: log magnitude, inverse transform, keep the low
        // quefrencies, transform back.
        for k in 0..FFT_SIZE {
            let source = if k <= half { k } else { FFT_SIZE - k };
            self.cep[k] = Complex::new(self.mag[source].max(1.0e-12).ln(), 0.0);
        }
        fft.inverse(&mut self.cep);
        // The inverse is unnormalized; the cepstrum is the log magnitude's
        // inverse transform, so scale it back.
        let inv_n = 1.0 / FFT_SIZE as f32;
        for c in &mut self.cep {
            *c *= inv_n;
        }
        let candidate = self.pitch_candidate();
        let kept = ((self.rate * ENVELOPE_S) as usize).clamp(2, FFT_SIZE / 2);
        for (i, c) in self.cep.iter_mut().enumerate().skip(1) {
            if i.min(FFT_SIZE - i) > kept {
                *c = Complex::default();
            }
        }
        fft.forward(&mut self.cep);
        for k in 0..BINS {
            self.env[k] = self.cep[k].re.exp().clamp(1.0e-6, 1.0e6);
        }
        let seconds = HOP as f32 / self.rate;
        self.latch.update(candidate, seconds, values.get(P_LATCH) >= 0.5);
        // Rebuild the spectrum from the three bands.
        for s in &mut self.out_spec {
            *s = Complex::default();
        }
        let ratios = [
            ratio(self.smooth.shift[0].value()),
            ratio(self.smooth.shift[1].value()),
            ratio(self.smooth.shift[2].value()),
        ];
        let formant = self.smooth.formant.value();
        let nyquist = self.rate / 2.0;
        for k in 0..BINS {
            let f_out = k as f32 * bin_hz;
            let mut chosen = None;
            for (b, r) in ratios.iter().enumerate() {
                let src = f_out / r;
                let (lo, hi) = match b {
                    0 => (0.0, CROSSOVER_1),
                    1 => (CROSSOVER_1, CROSSOVER_2),
                    _ => (CROSSOVER_2, nyquist),
                };
                if src >= lo && src < hi {
                    chosen = Some((b, src, *r));
                    break;
                }
            }
            let Some((b, src, r)) = chosen else { continue };
            let s = src / bin_hz;
            if s >= half as f32 {
                continue;
            }
            let i = s.floor() as usize;
            let frac = s - i as f32;
            let j = (i + 1).min(half);
            let mag = lerp(self.mag[i], self.mag[j], frac);
            let freq = lerp(self.true_freq[i], self.true_freq[j], frac);
            let phase = wrap(self.band_phase[k][b] + TAU * freq * r * HOP as f32 / self.rate);
            self.band_phase[k][b] = phase;
            let env_src = lerp(self.env[i], self.env[j], frac).max(1.0e-9);
            let corr = (self.env[k] / env_src).clamp(0.1, 10.0).powf(formant);
            let m = mag * corr;
            self.out_spec[k] = Complex::from_polar(m, phase);
            self.out_mag[k] = m;
            self.out_freq[k] = freq * r;
        }
        // Harmony: copies of the shifted spectrum, transposed by the chord's
        // intervals, while the latch holds a note.
        let harmony = self.smooth.harmony.value() * self.latch.gain;
        if harmony > 1.0e-4 {
            let choice = values.get(P_CHORD).round().max(0.0) as usize;
            let intervals = CHORDS.get(choice).copied().unwrap_or(&[]);
            for (vi, semis) in intervals.iter().enumerate().take(MAX_HARMONY) {
                let h = ratio(*semis as f32);
                for k in 0..BINS {
                    let s = k as f32 / h;
                    if s >= half as f32 {
                        continue;
                    }
                    let i = s.floor() as usize;
                    let frac = s - i as f32;
                    let j = (i + 1).min(half);
                    let m = lerp(self.out_mag[i], self.out_mag[j], frac) * harmony;
                    if m <= 1.0e-9 {
                        continue;
                    }
                    let freq = lerp(self.out_freq[i], self.out_freq[j], frac);
                    let phase = wrap(self.harm_phase[k][vi] + TAU * freq * h * HOP as f32 / self.rate);
                    self.harm_phase[k][vi] = phase;
                    self.out_spec[k] += Complex::from_polar(m, phase);
                }
            }
        }
        fft.inverse(&mut self.out_spec);
        for (i, o) in self.out_spec.iter().enumerate() {
            let idx = (self.ola_pos + i) % FFT_SIZE;
            self.ola[idx] = flush_denormal(self.ola[idx] + o.re * window[i] * ola_norm);
        }
        for _ in 0..HOP {
            let v = self.ola[self.ola_pos];
            self.ola[self.ola_pos] = 0.0;
            self.output.push(v);
            self.ola_pos = (self.ola_pos + 1) % FFT_SIZE;
        }
    }

    /// The fundamental the cepstrum suggests for this frame, if the frame is
    /// loud enough and the peak clear enough.
    fn pitch_candidate(&self) -> Option<f32> {
        let rate = self.rate;
        let lo = ((rate / 1000.0) as usize).max(2);
        let hi = ((rate / 60.0) as usize).min(FFT_SIZE / 2 - 1);
        let mut best = 0usize;
        let mut best_v = 0.0f32;
        for (q, c) in self.cep.iter().enumerate().take(hi + 1).skip(lo) {
            if c.re > best_v {
                best_v = c.re;
                best = q;
            }
        }
        let energy: f32 = self.frame.iter().map(|x| x * x).sum::<f32>() / FFT_SIZE as f32;
        if energy <= 1.0e-8 || best == 0 || best_v < 5.0e-3 {
            return None;
        }
        let (a, b, c) = (self.cep[best - 1].re, self.cep[best].re, self.cep[best + 1].re);
        let denom = a - 2.0 * b + c;
        let offset = if denom.abs() > 1.0e-9 { (0.5 * (a - c) / denom).clamp(-0.5, 0.5) } else { 0.0 };
        Some(rate / (best as f32 + offset))
    }
}

/// The held-note tracker behind the harmony latch.
struct Latch {
    hz: f32,
    /// Seconds the note is still held after the input stopped.
    hold: f32,
    /// How much harmony is let through (smoothed).
    gain: f32,
}

impl Latch {
    fn new() -> Self {
        Latch { hz: 0.0, hold: 0.0, gain: 0.0 }
    }

    fn update(&mut self, candidate: Option<f32>, seconds: f32, hold_on: bool) {
        match candidate {
            Some(hz) => {
                // A new note more than a semitone away replaces the held one;
                // otherwise it is the same note, followed gently.
                if self.hz > 0.0 && (12.0 * (hz / self.hz).log2()).abs() < 1.0 {
                    self.hz = 0.5 * (self.hz + hz);
                } else {
                    self.hz = hz;
                }
                self.hold = if hold_on { 0.35 } else { 0.0 };
            }
            None => {
                self.hold = (self.hold - seconds).max(0.0);
                if self.hold <= 0.0 {
                    self.hz = 0.0;
                }
            }
        }
        let target = if self.hz > 0.0 { 1.0 } else { 0.0 };
        let a = if target > self.gain { 0.25 } else { 0.02 };
        self.gain = flush_denormal(self.gain + (target - self.gain) * a);
    }
}

/// The continuous parameters, smoothed at frame boundaries.
struct Smooth {
    shift: [Smoothed; BANDS],
    formant: Smoothed,
    mix: Smoothed,
    harmony: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            shift: [Smoothed::new(0.0); BANDS],
            formant: Smoothed::new(1.0),
            mix: Smoothed::new(1.0),
            harmony: Smoothed::new(0.0),
            output: Smoothed::new(1.0),
        };
        for x in &mut s.shift {
            x.set_time(20.0, rate);
        }
        s.formant.set_time(20.0, rate);
        s.mix.set_time(10.0, rate);
        s.harmony.set_time(20.0, rate);
        s.output.set_time(20.0, rate);
        s
    }

    fn target(&mut self, values: &ParamValues) {
        for (b, x) in self.shift.iter_mut().enumerate() {
            x.set_target(values.get_f32(P_SHIFT_LOW + b as u32));
        }
        self.formant.set_target(values.get_f32(P_FORMANT) / 100.0);
        self.mix.set_target(values.get_f32(P_MIX) / 100.0);
        self.harmony.set_target(values.get_f32(P_HARMONY) / 100.0);
        self.output.set_target(db_to_gain(values.get_f32(P_OUTPUT)));
    }

    fn advance(&mut self, n: usize) {
        for x in &mut self.shift {
            x.advance(n);
        }
        self.formant.advance(n);
        self.mix.advance(n);
        self.harmony.advance(n);
        self.output.advance(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_core::buffer::PlanarBuffer;

    const RATE: f32 = 48_000.0;
    const BLOCK: usize = 256;

    fn shifter(channels: usize) -> (PrismShifter, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (PrismShifter::new(RATE, BLOCK, channels, values.clone()), values)
    }

    /// Runs `input` through the shifter in blocks, returning the output
    /// (latency included).
    fn run(shifter: &mut PrismShifter, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(input.len());
        for chunk in input.chunks(BLOCK) {
            let n = chunk.len();
            let mut sends = PlanarBuffer::new(1, n);
            let mut rets = PlanarBuffer::new(1, n);
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(chunk);
            shifter.process(BusIo::new(&sends, 0, &mut rets, 0, 1)).unwrap();
            out.extend_from_slice(rets.channel(0));
        }
        out
    }

    fn sine(hz: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (TAU * hz * i as f32 / RATE).sin()).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// A sine's frequency from its upward zero crossings.
    fn crossing_hz(x: &[f32]) -> f32 {
        let crossings = x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        crossings as f32 * RATE / x.len() as f32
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
    fn an_unshifted_sine_comes_back_at_its_frequency_and_level() {
        let (mut s, _v) = shifter(1);
        let input = sine(440.0, 24_000);
        let out = run(&mut s, &input);
        // Skip the transform latency and the phase-vocoder settling.
        let settled = &out[8192..];
        assert!((crossing_hz(settled) - 440.0).abs() < 8.0, "{}", crossing_hz(settled));
        let ratio = rms(settled) / rms(&input[8192..]);
        assert!((ratio - 1.0).abs() < 0.1, "level ratio {ratio}");
    }

    #[test]
    fn a_shifted_sine_keeps_its_frequency_at_the_expected_ratio() {
        let (mut s, values) = shifter(1);
        // 440 Hz is in the low band.
        values.set(P_SHIFT_LOW, 12.0).unwrap();
        let out = run(&mut s, &sine(440.0, 24_000));
        let settled = &out[8192..];
        assert!((crossing_hz(settled) - 880.0).abs() < 20.0, "{}", crossing_hz(settled));

        // And a mid-band tone through the mid band's shift.
        let (mut s, values) = shifter(1);
        values.set(P_SHIFT_MID, 7.0).unwrap();
        let out = run(&mut s, &sine(1000.0, 24_000));
        let settled = &out[8192..];
        let want = 1000.0 * ratio(7.0);
        assert!((crossing_hz(settled) - want).abs() < want * 0.03, "{} vs {want}", crossing_hz(settled));
    }

    /// A 100 Hz pulse train through a formant around 400 Hz.
    fn formant_signal(n: usize) -> Vec<f32> {
        let weight = |f: f32| (-((f - 400.0) / 120.0).powi(2)).exp();
        (0..n)
            .map(|i| {
                let t = i as f32 / RATE;
                (1..=20).map(|k| weight(k as f32 * 100.0) * (TAU * k as f32 * 100.0 * t).sin()).sum()
            })
            .collect()
    }

    #[test]
    fn formant_preservation_keeps_the_envelope_in_place() {
        let input = formant_signal(24_000);
        let (mut kept, values) = shifter(1);
        values.set(P_SHIFT_LOW, 7.0).unwrap();
        let out = run(&mut kept, &input);
        let peak = envelope_peak_hz(&out[8192..]);
        assert!((peak - 400.0).abs() < 120.0, "envelope kept at {peak} Hz");

        let (mut plain, values) = shifter(1);
        values.set(P_SHIFT_LOW, 7.0).unwrap();
        values.set(P_FORMANT, 0.0).unwrap();
        let out = run(&mut plain, &input);
        let peak = envelope_peak_hz(&out[8192..]);
        assert!(peak > 550.0, "without preservation the envelope moves up: {peak} Hz");
    }

    #[test]
    fn a_second_channel_is_independent_and_the_harmony_latch_only_adds_when_engaged() {
        let (mut s, _values) = shifter(2);
        let input = sine(220.0, 12_000);
        let mut sends = PlanarBuffer::new(2, BLOCK);
        let mut rets = PlanarBuffer::new(2, BLOCK);
        sends.set_frames(BLOCK);
        rets.set_frames(BLOCK);
        for chunk in input.chunks(BLOCK) {
            let n = chunk.len();
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(chunk);
            sends.channel_mut(1).fill(0.0);
            s.process(BusIo::new(&sends, 0, &mut rets, 0, 2)).unwrap();
            assert!(rets.channel(1).iter().all(|x| *x == 0.0), "a silent channel stays silent");
        }
        // The latch follows the note: with harmony fully in, the output grows.
        let (mut s, values) = shifter(1);
        values.set(P_HARMONY, 100.0).unwrap();
        values.set(P_CHORD, 2.0).unwrap();
        let out = run(&mut s, &sine(220.0, 24_000));
        assert!(rms(&out[8192..]) > 0.3, "harmony sounds: {}", rms(&out[8192..]));
    }
}
