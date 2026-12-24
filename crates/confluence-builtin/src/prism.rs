//! PRISM SHIFTER: a formant-preserving spectral pitch shifter.
//!
//! Each channel runs a short-time Fourier transform (Hann window, 2048 points
//! at 48 kHz and scaled with the sample rate so the window stays ~43 ms, 75%
//! overlap). Every frame is analysed for its instantaneous frequency per bin,
//! its spectral envelope (cepstral liftering) and its fundamental (the
//! cepstral peak). The spectrum is then rebuilt from three source bands with
//! independent semitone ratios, each bin's phase advanced by its true
//! frequency so a shifted sine stays a sine. A band is spread into the output
//! with a crossover crossfade, so overlapping bands sum instead of one
//! replacing the other. Formant preservation corrects each bin by the ratio of
//! the envelope at its destination to the envelope at its source, so a shifted
//! voice keeps its formants instead of turning into a chipmunk. A harmony
//! latch follows the held note and adds chord tones built from the shifted
//! spectrum.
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
pub(crate) const CHORDS: [&[i32]; 5] = [&[12], &[7], &[4, 7], &[3, 7], &[5, 7]];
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

/// The transform at the reference rate: about 43 ms, 23 Hz per bin at 48 kHz.
const BASE_FFT: usize = 2048;
/// The rate the transform is sized for.
const BASE_RATE: f32 = 48_000.0;
/// A quarter of the transform per frame (75% overlap, Hann sums cleanly).
const OVERLAP: usize = 4;
/// Bands the spectrum is split into.
const BANDS: usize = 3;
/// Where the low band ends and the mid band starts, in Hz (source spectrum).
const CROSSOVER_1: f32 = 800.0;
/// Where the mid band ends and the high band starts.
const CROSSOVER_2: f32 = 3500.0;
/// The crossfade around each crossover: bands overlap rather than switch.
const CROSSOVER_WIDTH_1: f32 = 300.0;
const CROSSOVER_WIDTH_2: f32 = 1000.0;
/// Longest cepstral quefrency kept for the envelope, in seconds (a ~330 Hz
/// resolution: enough for formants, well short of a 100 Hz pitch period).
const ENVELOPE_S: f32 = 0.003;

/// The transform size at `rate`: the same ~43 ms window as 2048 points at
/// 48 kHz, so pitch tracking reaches the same notes at any sample rate (a
/// fixed 2048-point cepstrum cannot resolve 60 Hz above 48 kHz).
fn fft_size(rate: f32) -> usize {
    let rate = if rate > 0.0 { rate } else { BASE_RATE };
    let scaled = (BASE_FFT as f32 * (rate / BASE_RATE).max(1.0)) as usize;
    scaled.next_power_of_two().clamp(BASE_FFT, 8 * BASE_FFT)
}

/// The effect's latency: one transform. The wet path is padded to exactly the
/// transform length and the dry path is delayed to match.
fn latency(rate: f64) -> u32 {
    fft_size(rate as f32) as u32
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

/// A smooth 0..1 step across `center`, 0 below `center - width/2` and 1 above
/// `center + width/2`.
fn crossfade(f: f32, center: f32, width: f32) -> f32 {
    let t = ((f - (center - 0.5 * width)) / width).clamp(0.0, 1.0);
    0.5 - 0.5 * (std::f32::consts::PI * t).cos()
}

/// How much band `b` takes of a source frequency `f`. The three weights always
/// sum to one, so the bands crossfade instead of switching.
pub(crate) fn band_weight(b: usize, f: f32) -> f32 {
    let low_mid = crossfade(f, CROSSOVER_1, CROSSOVER_WIDTH_1);
    let mid_high = crossfade(f, CROSSOVER_2, CROSSOVER_WIDTH_2);
    match b {
        0 => 1.0 - low_mid,
        1 => low_mid * (1.0 - mid_high),
        _ => low_mid * mid_high,
    }
}

/// The effect itself: one independent STFT shifter per bus channel.
pub struct PrismShifter {
    fft_size: usize,
    hop: usize,
    window: Vec<f32>,
    /// What the overlap-add sum of squared windows divides by.
    ola_norm: f32,
    fft: Fft,
    values: Arc<ParamValues>,
    channels: Vec<Channel>,
}

impl PrismShifter {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { BASE_RATE };
        let fft_size = fft_size(rate);
        let hop = fft_size / OVERLAP;
        let window: Vec<f32> = (0..fft_size).map(|n| 0.5 - 0.5 * (TAU * n as f32 / fft_size as f32).cos()).collect();
        let overlap = fft_size / hop;
        let sum: f32 = (0..overlap).map(|j| window[(j * hop) % fft_size].powi(2)).sum();
        // The inverse transform is unnormalized and only the positive half of
        // the spectrum is rebuilt: a real signal is the real part times 2/N
        // (DC and Nyquist excepted: they are their own mirror, see run_frame).
        let ola_norm = if sum > 0.0 { 2.0 / (sum * fft_size as f32) } else { 1.0 };
        PrismShifter {
            fft_size,
            hop,
            window,
            ola_norm,
            fft: Fft::new(fft_size),
            values,
            channels: (0..channels.max(1)).map(|_| Channel::new(rate, block, fft_size, hop)).collect(),
        }
    }
}

impl Processor for PrismShifter {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let values = &self.values;
        let (channels, fft, window, norm, fft_size, hop) =
            (&mut self.channels, &mut self.fft, &self.window, self.ola_norm, self.fft_size, self.hop);
        for c in 0..io.channels().min(channels.len()) {
            let (send, ret) = io.split(c);
            channels[c].process(send, ret, values, fft, window, norm, fft_size, hop);
        }
        Ok(())
    }
}

/// One channel's STFT state and parameters.
struct Channel {
    rate: f32,
    fft_size: usize,
    hop: usize,
    /// Positive-frequency bins, DC included.
    bins: usize,
    input: DelayLine,
    output: DelayLine,
    /// The same delay as the wet path, for the dry half of Mix.
    dry: DelayLine,
    /// Pads the wet path by half a hop: the overlap-add reconstructs half a
    /// hop early, so this makes wet and dry both exactly one transform late.
    wet_pad: DelayLine,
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
    /// Per output bin and band: the phase to synthesize at. Every band is
    /// advanced every frame, so a band that leaves and re-enters a bin does not
    /// resume a stale phase.
    band_phase: Vec<[f32; BANDS]>,
    /// Per source bin and band: the crossover weight of that source frequency.
    band_gain: Vec<[f32; BANDS]>,
    harm_phase: Vec<[f32; MAX_HARMONY]>,
    smooth: Smooth,
    latch: Latch,
}

impl Channel {
    fn new(rate: f32, block: usize, fft_size: usize, hop: usize) -> Self {
        let bins = fft_size / 2 + 1;
        let cap = fft_size + block.max(1) + hop;
        let band_gain = (0..bins)
            .map(|i| {
                let f = i as f32 * rate / fft_size as f32;
                let mut g = [0.0; BANDS];
                for (b, slot) in g.iter_mut().enumerate() {
                    *slot = band_weight(b, f);
                }
                g
            })
            .collect();
        Channel {
            rate,
            fft_size,
            hop,
            bins,
            input: DelayLine::new(cap),
            output: DelayLine::new(block.max(1) + fft_size + hop),
            dry: DelayLine::new(fft_size + block.max(1)),
            wet_pad: DelayLine::new(hop / 2 + 1),
            ola: vec![0.0; fft_size],
            ola_pos: 0,
            frame: vec![0.0; fft_size],
            spec: vec![Complex::default(); fft_size],
            out_spec: vec![Complex::default(); fft_size],
            cep: vec![Complex::default(); fft_size],
            prev_phase: vec![0.0; bins],
            true_freq: vec![0.0; bins],
            mag: vec![0.0; bins],
            env: vec![0.0; bins],
            out_mag: vec![0.0; bins],
            out_freq: vec![0.0; bins],
            band_phase: vec![[0.0; BANDS]; bins],
            band_gain,
            harm_phase: vec![[0.0; MAX_HARMONY]; bins],
            smooth: Smooth::new(rate),
            latch: Latch::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn process(
        &mut self,
        send: &[f32],
        ret: &mut [f32],
        values: &ParamValues,
        fft: &mut Fft,
        window: &[f32],
        ola_norm: f32,
        fft_size: usize,
        hop: usize,
    ) {
        self.smooth.target(values);
        for &x in send {
            // One NaN or infinity would otherwise sit in the delay lines for
            // good and silence the channel forever.
            let x = if x.is_finite() { x } else { 0.0 };
            self.input.push(x);
            self.dry.push(x);
        }
        while self.input.len() >= fft_size && self.output.room() >= hop {
            for (i, f) in self.frame.iter_mut().enumerate() {
                *f = self.input.get(i).unwrap_or(0.0) * window[i];
            }
            self.run_frame(values, fft, window, ola_norm);
            for _ in 0..hop {
                self.input.pop();
            }
            self.smooth.advance(hop);
        }
        let (mix, gain) = (self.smooth.mix.value(), self.smooth.output.value());
        for x in ret.iter_mut() {
            let wet = self.output.pop().unwrap_or(0.0);
            // Only once the line holds a full transform's worth is its oldest
            // sample the one the wet path is now playing.
            let dry = if self.dry.len() > fft_size { self.dry.pop().unwrap_or(0.0) } else { 0.0 };
            *x = flush_denormal((dry * (1.0 - mix) + wet * mix) * gain);
        }
    }

    /// One analysis frame in, one synthesis frame out (and its hop of output).
    fn run_frame(&mut self, values: &ParamValues, fft: &mut Fft, window: &[f32], ola_norm: f32) {
        let half = self.bins - 1;
        let bin_hz = self.rate / self.fft_size as f32;
        fft.forward_real(&self.frame, &mut self.spec);
        // Instantaneous frequency per bin from the phase difference.
        for k in 0..self.bins {
            let re = self.spec[k].re;
            let im = self.spec[k].im;
            let mag = (re * re + im * im).sqrt();
            let phase = im.atan2(re);
            let expected = TAU * k as f32 * self.hop as f32 / self.fft_size as f32;
            let mut d = phase - self.prev_phase[k] - expected;
            d -= TAU * (d / TAU).round();
            self.prev_phase[k] = phase;
            self.mag[k] = mag;
            self.true_freq[k] = (k as f32 + d * self.fft_size as f32 / (TAU * self.hop as f32)) * bin_hz;
        }
        // Cepstral envelope: log magnitude, inverse transform, keep the low
        // quefrencies, transform back.
        for k in 0..self.fft_size {
            let source = if k <= half { k } else { self.fft_size - k };
            self.cep[k] = Complex::new(self.mag[source].max(1.0e-12).ln(), 0.0);
        }
        fft.inverse(&mut self.cep);
        // The inverse is unnormalized; the cepstrum is the log magnitude's
        // inverse transform, so scale it back.
        let inv_n = 1.0 / self.fft_size as f32;
        for c in &mut self.cep {
            *c *= inv_n;
        }
        let candidate = self.pitch_candidate();
        let kept = ((self.rate * ENVELOPE_S) as usize).clamp(2, self.fft_size / 2);
        for (i, c) in self.cep.iter_mut().enumerate().skip(1) {
            if i.min(self.fft_size - i) > kept {
                *c = Complex::default();
            }
        }
        fft.forward(&mut self.cep);
        for k in 0..self.bins {
            self.env[k] = self.cep[k].re.exp().clamp(1.0e-6, 1.0e6);
        }
        let seconds = self.hop as f32 / self.rate;
        self.latch.update(candidate, seconds, values.get(P_LATCH) >= 0.5);
        let ratios = [
            ratio(self.smooth.shift[0].value()),
            ratio(self.smooth.shift[1].value()),
            ratio(self.smooth.shift[2].value()),
        ];
        // Advance every band's phase at every output bin, whether or not the
        // band contributes there this frame: a band that re-enters resumes
        // where it would have been, not where it left off.
        for k in 0..self.bins {
            for (b, r) in ratios.iter().enumerate() {
                let s = k as f32 / r;
                let f_out = if s <= half as f32 {
                    let i = s as usize;
                    let frac = s - i as f32;
                    let j = (i + 1).min(half);
                    lerp(self.true_freq[i], self.true_freq[j], frac) * r
                } else {
                    k as f32 * bin_hz
                };
                self.band_phase[k][b] = wrap(self.band_phase[k][b] + TAU * f_out * self.hop as f32 / self.rate);
            }
        }
        // Rebuild the spectrum from the three bands, summing their overlaps.
        for s in &mut self.out_spec {
            *s = Complex::default();
        }
        self.out_mag.fill(0.0);
        self.out_freq.fill(0.0);
        let formant = self.smooth.formant.value();
        for (b, r) in ratios.iter().enumerate() {
            let r = *r;
            if r >= 1.0 {
                // Expanded: every output bin reads its source (interpolated),
                // so no output bin is left empty.
                for k in 0..self.bins {
                    let s = k as f32 / r;
                    if s > half as f32 {
                        continue;
                    }
                    let i = s as usize;
                    let frac = s - i as f32;
                    let j = (i + 1).min(half);
                    let w = lerp(self.band_gain[i][b], self.band_gain[j][b], frac);
                    if w <= 1.0e-4 {
                        continue;
                    }
                    let mag = lerp(self.mag[i], self.mag[j], frac);
                    if mag <= 1.0e-9 {
                        continue;
                    }
                    let freq = lerp(self.true_freq[i], self.true_freq[j], frac) * r;
                    let env_src = lerp(self.env[i], self.env[j], frac).max(1.0e-9);
                    let corr = (self.env[k] / env_src).clamp(0.1, 10.0).powf(formant);
                    let m = mag * corr * w;
                    let phase = self.band_phase[k][b];
                    self.out_spec[k] += Complex::from_polar(m, phase);
                    self.out_mag[k] += m;
                    self.out_freq[k] += freq * m;
                }
            } else {
                // Compressed: every source bin lands in the output
                // (interpolated), so no source bin is dropped.
                for i in 0..=half {
                    let w = self.band_gain[i][b];
                    if w <= 1.0e-4 {
                        continue;
                    }
                    let mag = self.mag[i];
                    if mag <= 1.0e-9 {
                        continue;
                    }
                    let k_f = i as f32 * r;
                    let k0 = k_f as usize;
                    let frac = k_f - k0 as f32;
                    let freq = self.true_freq[i] * r;
                    let env_src = self.env[i].max(1.0e-9);
                    let corr = (self.env[k0] / env_src).clamp(0.1, 10.0).powf(formant);
                    let m0 = mag * corr * w * (1.0 - frac);
                    if m0 > 1.0e-12 {
                        let phase = self.band_phase[k0][b];
                        self.out_spec[k0] += Complex::from_polar(m0, phase);
                        self.out_mag[k0] += m0;
                        self.out_freq[k0] += freq * m0;
                    }
                    let k1 = k0 + 1;
                    if frac > 0.0 && k1 <= half {
                        let corr = (self.env[k1] / env_src).clamp(0.1, 10.0).powf(formant);
                        let m1 = mag * corr * w * frac;
                        if m1 > 1.0e-12 {
                            let phase = self.band_phase[k1][b];
                            self.out_spec[k1] += Complex::from_polar(m1, phase);
                            self.out_mag[k1] += m1;
                            self.out_freq[k1] += freq * m1;
                        }
                    }
                }
            }
        }
        for k in 0..self.bins {
            if self.out_mag[k] > 1.0e-12 {
                self.out_freq[k] /= self.out_mag[k];
            } else {
                self.out_freq[k] = k as f32 * bin_hz;
            }
        }
        // Harmony: copies of the shifted spectrum, transposed by the chord's
        // intervals, while the latch holds a note.
        let harmony = self.smooth.harmony.value() * self.latch.gain;
        if harmony > 1.0e-4 {
            let choice = values.get(P_CHORD).round().max(0.0) as usize;
            let intervals = CHORDS.get(choice).copied().unwrap_or(&[]);
            for (vi, semis) in intervals.iter().enumerate().take(MAX_HARMONY) {
                let h = ratio(*semis as f32);
                for k in 0..self.bins {
                    let s = k as f32 / h;
                    if s >= half as f32 {
                        continue;
                    }
                    let i = s as usize;
                    let frac = s - i as f32;
                    let j = (i + 1).min(half);
                    let m = lerp(self.out_mag[i], self.out_mag[j], frac) * harmony;
                    if m <= 1.0e-9 {
                        continue;
                    }
                    let freq = lerp(self.out_freq[i], self.out_freq[j], frac);
                    let phase = wrap(self.harm_phase[k][vi] + TAU * freq * h * self.hop as f32 / self.rate);
                    self.harm_phase[k][vi] = phase;
                    self.out_spec[k] += Complex::from_polar(m, phase);
                }
            }
        }
        // The uniform 2/N reconstruction is for a bin and its mirror. DC and
        // Nyquist are their own mirror, so they would come out doubled.
        self.out_spec[0] = Complex::new(self.out_spec[0].re * 0.5, 0.0);
        self.out_spec[half] = Complex::new(self.out_spec[half].re * 0.5, 0.0);
        fft.inverse(&mut self.out_spec);
        for (i, o) in self.out_spec.iter().enumerate() {
            let idx = (self.ola_pos + i) % self.fft_size;
            self.ola[idx] = flush_denormal(self.ola[idx] + o.re * window[i] * ola_norm);
        }
        for _ in 0..self.hop {
            let v = self.ola[self.ola_pos];
            self.ola[self.ola_pos] = 0.0;
            // The overlap-add reconstructs half a hop earlier than a whole
            // transform: pad the wet path so it is exactly `latency`.
            let v = self.wet_pad.delay(v, self.hop / 2);
            self.output.push(v);
            self.ola_pos = (self.ola_pos + 1) % self.fft_size;
        }
    }

    /// The fundamental the cepstrum suggests for this frame, if the frame is
    /// loud enough and the peak clear enough.
    fn pitch_candidate(&self) -> Option<f32> {
        let rate = self.rate;
        let lo = ((rate / 1000.0) as usize).max(2);
        let hi = ((rate / 60.0) as usize).min(self.fft_size / 2 - 1);
        let mut best = 0usize;
        let mut best_v = 0.0f32;
        for (q, c) in self.cep.iter().enumerate().take(hi + 1).skip(lo) {
            if c.re > best_v {
                best_v = c.re;
                best = q;
            }
        }
        let energy: f32 = self.frame.iter().map(|x| x * x).sum::<f32>() / self.fft_size as f32;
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
    const SETTLE: usize = 8192;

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

    /// Average energy in `lo..hi` Hz of `x` (averaged 2048-point periodograms,
    /// so a single bin's phase interference does not decide the test).
    fn band_energy(x: &[f32], lo: f32, hi: f32) -> f32 {
        const N: usize = 2048;
        let mut fft = Fft::new(N);
        let mut spec = vec![Complex::default(); N];
        let mut buf = vec![0.0f32; N];
        let bin = |hz: f32| (hz * N as f32 / RATE) as usize;
        let mut total = 0.0;
        let mut chunks = 0;
        for chunk in x.chunks_exact(N) {
            buf.copy_from_slice(chunk);
            fft.forward_real(&buf, &mut spec);
            total += (bin(lo)..bin(hi)).map(|k| spec[k].norm_sqr()).sum::<f32>();
            chunks += 1;
        }
        total / chunks.max(1) as f32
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

    /// Broadband noise limited to 800..3500 Hz (the mid band's source).
    fn mid_noise(n: usize) -> Vec<f32> {
        let n_fft = n.next_power_of_two();
        let mut fft = Fft::new(n_fft);
        let mut spec = vec![Complex::default(); n_fft];
        fft.forward_real(&noise(n_fft), &mut spec);
        for (k, c) in spec.iter_mut().enumerate() {
            let f = k.min(n_fft - k) as f32 * RATE / n_fft as f32;
            if !(800.0..=3500.0).contains(&f) {
                *c = Complex::default();
            }
        }
        fft.inverse(&mut spec);
        spec.iter().take(n).map(|c| c.re / n_fft as f32).collect()
    }

    /// Runs a config and returns the settled output's energy in `lo..hi`.
    fn band_energy_with(input: &[f32], low: f64, mid: f64, lo: f32, hi: f32) -> f32 {
        let (mut s, values) = shifter(1);
        values.set(P_SHIFT_LOW, low).unwrap();
        values.set(P_SHIFT_MID, mid).unwrap();
        values.set(P_FORMANT, 0.0).unwrap();
        let out = run(&mut s, input);
        band_energy(&out[SETTLE..SETTLE + 4096], lo, hi)
    }

    #[test]
    fn an_unshifted_sine_comes_back_at_its_frequency_and_level() {
        let (mut s, _v) = shifter(1);
        let input = sine(440.0, 24_000);
        let out = run(&mut s, &input);
        // Skip the transform latency and the phase-vocoder settling.
        let settled = &out[SETTLE..];
        assert!((crossing_hz(settled) - 440.0).abs() < 8.0, "{}", crossing_hz(settled));
        let ratio = rms(settled) / rms(&input[SETTLE..]);
        assert!((ratio - 1.0).abs() < 0.1, "level ratio {ratio}");
    }

    #[test]
    fn a_shifted_sine_keeps_its_frequency_at_the_expected_ratio() {
        let (mut s, values) = shifter(1);
        // 440 Hz is in the low band.
        values.set(P_SHIFT_LOW, 12.0).unwrap();
        let out = run(&mut s, &sine(440.0, 24_000));
        let settled = &out[SETTLE..];
        assert!((crossing_hz(settled) - 880.0).abs() < 20.0, "{}", crossing_hz(settled));

        // And a mid-band tone through the mid band's shift.
        let (mut s, values) = shifter(1);
        values.set(P_SHIFT_MID, 7.0).unwrap();
        let out = run(&mut s, &sine(1000.0, 24_000));
        let settled = &out[SETTLE..];
        let want = 1000.0 * ratio(7.0);
        assert!((crossing_hz(settled) - want).abs() < want * 0.03, "{} vs {want}", crossing_hz(settled));
    }

    /// Overlapping bands must both reach the output. The input is noise only
    /// in the mid band: shifted down it lands in 400..700 Hz, where the low
    /// band (shifted up) has nothing to read. Picking one band per output bin
    /// lets the low band's empty claim win and drops the mid spectrum.
    #[test]
    fn overlapping_bands_sum_instead_of_one_being_dropped() {
        let input = mid_noise(24_000);
        let low_only = band_energy_with(&input, 12.0, 0.0, 400.0, 700.0);
        let both = band_energy_with(&input, 12.0, -12.0, 400.0, 700.0);
        assert!(both > 1.0, "the shifted mid band reaches the output: {both}");
        assert!(both > low_only * 10.0 + 1.0, "the mid band survives: {both} vs low {low_only}");
    }

    #[test]
    fn the_reported_latency_is_the_wet_and_dry_delay() {
        let want = latency(RATE as f64) as usize;
        for mix in [0.0, 50.0, 100.0] {
            let (mut s, values) = shifter(1);
            values.set(P_MIX, mix).unwrap();
            let at = 5000;
            let mut input = vec![0.0; 12_000];
            input[at] = 1.0;
            let out = run(&mut s, &input);
            let (peak, v) = out
                .iter()
                .enumerate()
                .skip(at)
                .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                .map(|(i, v)| (i, *v))
                .unwrap();
            assert_eq!(peak, at + want, "mix {mix}: peak at {peak}, latency {want}");
            assert!(v.abs() > 0.9, "mix {mix}: both paths arrive together ({v})");
        }
    }

    #[test]
    fn dc_and_nyquist_are_not_doubled() {
        let (mut s, values) = shifter(1);
        values.set(P_MIX, 100.0).unwrap();
        let out = run(&mut s, &vec![1.0; 24_000]);
        let level = rms(&out[SETTLE..]);
        assert!((level - 1.0).abs() < 0.05, "DC at {level}");

        let (mut s, values) = shifter(1);
        values.set(P_MIX, 100.0).unwrap();
        let nyquist: Vec<f32> = (0..24_000).map(|i| if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
        let out = run(&mut s, &nyquist);
        let level = rms(&out[SETTLE..]);
        assert!((level - 1.0).abs() < 0.05, "Nyquist at {level}");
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
        let peak = envelope_peak_hz(&out[SETTLE..]);
        assert!((peak - 400.0).abs() < 120.0, "envelope kept at {peak} Hz");

        let (mut plain, values) = shifter(1);
        values.set(P_SHIFT_LOW, 7.0).unwrap();
        values.set(P_FORMANT, 0.0).unwrap();
        let out = run(&mut plain, &input);
        let peak = envelope_peak_hz(&out[SETTLE..]);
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
        assert!(rms(&out[SETTLE..]) > 0.3, "harmony sounds: {}", rms(&out[SETTLE..]));
    }

    /// The harmony copies `out_mag`/`out_freq`: they must be cleared every
    /// frame, or a bin no band reaches keeps the previous frame's spectrum.
    #[test]
    fn a_frame_no_band_reaches_clears_the_harmony_source_spectrum() {
        let fft_size = fft_size(RATE);
        let hop = fft_size / OVERLAP;
        let mut ch = Channel::new(RATE, BLOCK, fft_size, hop);
        let values = ParamValues::new(PARAMS);
        let window: Vec<f32> = (0..fft_size).map(|n| 0.5 - 0.5 * (TAU * n as f32 / fft_size as f32).cos()).collect();
        let mut fft = Fft::new(fft_size);
        // A tone frame, so every bin holds something.
        for (i, f) in ch.frame.iter_mut().enumerate() {
            *f = (TAU * 440.0 * i as f32 / RATE).sin() * window[i];
        }
        ch.run_frame(&values, &mut fft, &window, 1.0);
        assert!(ch.out_mag.iter().any(|m| *m > 0.0));
        // Silence with a deep downshift: source bins above half/4 do not exist,
        // so those output bins are reached by no band.
        ch.smooth.shift[0].snap(-24.0);
        ch.frame.fill(0.0);
        ch.run_frame(&values, &mut fft, &window, 1.0);
        assert!(ch.out_mag.iter().all(|m| *m == 0.0), "no stale magnitudes");
        assert!(ch.out_freq.iter().all(|f| f.is_finite()));
    }

    /// At 96 kHz a 2048-point cepstrum cannot see below 94 Hz; the transform
    /// scales with the rate so the same 60 Hz..1 kHz range is tracked.
    #[test]
    fn pitch_tracking_reaches_low_notes_at_high_rates() {
        let rate = 96_000.0f32;
        let values = Arc::new(ParamValues::new(PARAMS));
        let mut s = PrismShifter::new(rate, BLOCK, 1, values);
        // A harmonic tone: a pure sine's cepstrum is not peaked at its period.
        let input: Vec<f32> = (0..48_000)
            .map(|i| {
                let t = i as f32 / rate;
                (1..=20).map(|k| (TAU * k as f32 * 70.0 * t).sin()).sum::<f32>()
            })
            .collect();
        for chunk in input.chunks(BLOCK) {
            let n = chunk.len();
            let mut sends = PlanarBuffer::new(1, n);
            let mut rets = PlanarBuffer::new(1, n);
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(chunk);
            s.process(BusIo::new(&sends, 0, &mut rets, 0, 1)).unwrap();
        }
        let tracked = s.channels[0].latch.hz;
        assert!((tracked - 70.0).abs() < 5.0, "tracked {tracked} Hz");
    }

    #[test]
    fn a_non_finite_input_does_not_poison_the_channel() {
        let (mut s, _values) = shifter(1);
        let mut input = sine(440.0, 24_000);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let out = run(&mut s, &input);
        assert!(out.iter().all(|x| x.is_finite()), "no NaN or infinity escapes");
        assert!(rms(&out[SETTLE..]) > 0.1, "the channel recovers");
    }
}
