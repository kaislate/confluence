//! TESSERACT: a rhythmic multi-tap echo with cross-feedback and deja vu.
//!
//! Two long stereo lines hold the last ten seconds of input and echoes. Four
//! taps read them at multiples of `Time` set by `Pattern`, each with its own
//! gain and pitch. The tap sum feeds back into both lines, cross-mixed by
//! `Cross` and dulled by `Tone`; a soft clipper keeps the loop bounded. Because
//! the lines hold ten seconds, moving `Time` re-reads material that already
//! played: with `Re-time` high the read head jumps to the new timing at once
//! (deja vu), with it low the timing glides like tape.

use std::f32::consts::PI;
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, DelayLine, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{db_to_gain, lerp, one_pole, read_frac, soft_clip};
use crate::EffectInfo;

pub(crate) const NAME: &str = "tesseract-delay";
const DISPLAY: &str = "Tesseract Delay";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A rhythmic tap grid with cross-feedback, per-tap pitch and a ten-second deja vu buffer that lets the echo timing be re-set after playing";

// Parameter ids, in the order PARAMS lists them.
const P_TIME: u32 = 0;
const P_PATTERN: u32 = 1;
const P_FEEDBACK: u32 = 2;
const P_CROSS: u32 = 3;
const P_TONE: u32 = 4;
const P_PITCH: u32 = 5;
const P_RETIME: u32 = 6;
const P_MIX: u32 = 7;
const P_OUTPUT: u32 = 8;

const PATTERN_NAMES: &[&str] = &["Dotted", "Triplet", "Eighth", "Wide"];

pub(crate) const PARAMS: &[ParamSpec] = &[
    // The base tap spacing.
    ParamSpec::new(P_TIME, "Time", 10.0, 1000.0, 375.0).unit("ms"),
    // Which rhythmic grid the taps sit on.
    ParamSpec::stepped(P_PATTERN, "Pattern", 0.0, (PATTERN_NAMES.len() - 1) as f64, 0.0).labels(PATTERN_NAMES),
    // How much of the taps returns to the lines.
    ParamSpec::new(P_FEEDBACK, "Feedback", 0.0, 95.0, 40.0).unit("%"),
    // How much left and right feed each other.
    ParamSpec::new(P_CROSS, "Cross", 0.0, 100.0, 0.0).unit("%"),
    // Lowpass in the feedback path.
    ParamSpec::new(P_TONE, "Tone", 0.0, 100.0, 50.0).unit("%"),
    // Each tap reads a little faster (up) or slower (down) than the last.
    ParamSpec::new(P_PITCH, "Tap Pitch", -12.0, 12.0, 0.0).unit("st"),
    // How fast a Time change re-reads the buffer: 100 is deja vu, 0 is tape.
    ParamSpec::new(P_RETIME, "Re-time", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 35.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

const TAPS: usize = 4;

/// Tap positions (multiples of Time) and gains per pattern.
const PATTERNS: &[&[(f32, f32)]] = &[
    // Dotted eighth feel: 1, 1.5, 2.25, 3.375.
    &[(1.0, 1.0), (1.5, 0.6), (2.25, 0.35), (3.375, 0.2)],
    // Triplet feel.
    &[(0.667, 1.0), (1.333, 0.6), (2.0, 0.35), (2.667, 0.2)],
    // Straight eighths.
    &[(0.5, 1.0), (1.0, 0.6), (1.5, 0.35), (2.0, 0.2)],
    // Wide spacing.
    &[(1.0, 1.0), (2.0, 0.5), (3.0, 0.3), (4.0, 0.15)],
];

/// How much history the lines keep: enough to re-time what already played.
const DEJA_VU_S: f32 = 10.0;
/// How far a pitched tap sweeps before it wraps (and fades).
const SPAN_S: f32 = 2.0;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const TESSERACT: EffectInfo = EffectInfo {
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
    let effect = TesseractDelay::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// A tap's pitch ratio: the first tap is untouched, later taps spread up or
/// down by `Tap Pitch` in total.
fn tap_ratio(pitch: f32, tap: usize) -> f32 {
    let step = tap as f32 / (TAPS - 1).max(1) as f32;
    2f32.powf(pitch * step / 12.0)
}

/// One tap's read age and window for this sample: at pitch 0 exactly `base`
/// samples back; otherwise a head sweeps `span` samples, windowed so the wrap
/// is silent.
fn tap_read(phase: &mut f32, base: f32, ratio: f32, span: f32) -> (f32, f32) {
    if (ratio - 1.0).abs() < 1.0e-6 {
        *phase = 0.0;
        return (base, 1.0);
    }
    *phase = (*phase + (1.0 - ratio) / span).rem_euclid(1.0);
    (base + *phase * span, (PI * *phase).sin())
}

/// The effect itself: two stereo lines, four taps and a deja vu buffer (the
/// lines are the buffer).
pub struct TesseractDelay {
    rate: f32,
    values: Arc<ParamValues>,
    lines: [DelayLine; 2],
    /// The smoothed base tap spacing, in samples.
    time: f32,
    /// The target spacing, in samples (set once per block).
    time_target: f32,
    /// Per-sample coefficient for the spacing glide.
    time_coeff: f32,
    pattern: usize,
    /// Per-tap sweep position for the pitch.
    phase: [f32; TAPS],
    /// Per-tap, per-line lowpass state: each tap of the grid has its own
    /// filter colour, and later taps are darker.
    tap_lp: [[f32; 2]; TAPS],
    /// The per-tap lowpass coefficients, derived once per block.
    tap_damp: [f32; TAPS],
    smooth: Smooth,
    block: usize,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
}

impl TesseractDelay {
    fn new(rate: f32, block: usize, _channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let block = block.max(1);
        let cap = (DEJA_VU_S * rate) as usize + block + 8;
        let line = || {
            let mut l = DelayLine::new(cap);
            for _ in 0..cap {
                l.push(0.0);
            }
            l
        };
        let time = values.get_f32(P_TIME) * 0.001 * rate;
        TesseractDelay {
            rate,
            values,
            lines: [line(), line()],
            time,
            time_target: time,
            time_coeff: 0.0,
            pattern: 0,
            phase: [0.0; TAPS],
            tap_lp: [[0.0; 2]; TAPS],
            tap_damp: [1.0; TAPS],
            smooth: Smooth::new(rate),
            block,
            in_l: vec![0.0; block],
            in_r: vec![0.0; block],
            out_l: vec![0.0; block],
            out_r: vec![0.0; block],
        }
    }
}

impl Processor for TesseractDelay {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        self.in_l[..frames].copy_from_slice(&io.send(0)[..frames]);
        if channels > 1 {
            self.in_r[..frames].copy_from_slice(&io.send(1)[..frames]);
        } else {
            self.in_r[..frames].copy_from_slice(&self.in_l[..frames]);
        }
        self.smooth.target(&self.values);
        self.pattern = (self.values.get(P_PATTERN).round().max(0.0) as usize).min(PATTERNS.len() - 1);
        // Re-time decides how fast a Time change moves the read heads: at 100
        // they jump (and re-read the buffer) at once, at 0 they glide.
        let retime = self.values.get_f32(P_RETIME) / 100.0;
        let tau = lerp(0.15, 0.002, retime.clamp(0.0, 1.0));
        self.time_coeff = 1.0 - (-1.0 / (tau * self.rate)).exp();
        // Each tap's own filter: the grid gets darker tap by tap.
        let tone = self.smooth.tone.advance(frames);
        let cutoff = 200.0 + tone * 17_800.0;
        for (k, damp) in self.tap_damp.iter_mut().enumerate() {
            *damp = one_pole(cutoff / (1.0 + 0.5 * k as f32), self.rate);
        }
        let span = ((SPAN_S * self.rate) as usize).min(self.lines[0].capacity() / 4);
        let max_time = (self.lines[0].capacity() - span - 8) as f32;
        self.time_target = (self.values.get_f32(P_TIME) * 0.001 * self.rate).clamp(1.0, max_time);
        for n in 0..frames {
            self.tick(n, span);
        }
        io.ret(0)[..frames].copy_from_slice(&self.out_l[..frames]);
        if channels > 1 {
            io.ret(1)[..frames].copy_from_slice(&self.out_r[..frames]);
        }
        for c in 2..channels {
            self.in_l[..frames].copy_from_slice(&io.send(c)[..frames]);
            io.ret(c)[..frames].copy_from_slice(&self.in_l[..frames]);
        }
        Ok(())
    }
}

impl TesseractDelay {
    fn tick(&mut self, n: usize, span: usize) {
        let feedback = self.smooth.feedback.step();
        let cross = self.smooth.cross.step();
        let pitch = self.smooth.pitch.step();
        let mix = self.smooth.mix.step();
        let gain = self.smooth.output.step();

        self.time += (self.time_target - self.time) * self.time_coeff;
        let x_l = if self.in_l[n].is_finite() { self.in_l[n] } else { 0.0 };
        let x_r = if self.in_r[n].is_finite() { self.in_r[n] } else { 0.0 };

        let taps = PATTERNS[self.pattern];
        let mut wet_l = 0.0;
        let mut wet_r = 0.0;
        let mut fb_l = 0.0;
        let mut fb_r = 0.0;
        for (k, &(pos, tap_gain)) in taps.iter().enumerate().take(TAPS) {
            let base = (self.time * pos).min((self.lines[0].capacity() - span - 4) as f32);
            let ratio = tap_ratio(pitch, k);
            let (age, window) = tap_read(&mut self.phase[k], base, ratio, span as f32);
            let l = read_frac(&self.lines[0], age) * window;
            let r = read_frac(&self.lines[1], age) * window;
            wet_l += tap_gain * l;
            wet_r += tap_gain * r;
            // Each tap returns through its own filter, and a pitched tap can
            // duplicate energy: compensate its return.
            let a = self.tap_damp[k];
            self.tap_lp[k][0] += (l - self.tap_lp[k][0]) * a;
            self.tap_lp[k][1] += (r - self.tap_lp[k][1]) * a;
            let fb_gain = tap_gain / ratio.max(1.0);
            fb_l += fb_gain * self.tap_lp[k][0];
            fb_r += fb_gain * self.tap_lp[k][1];
        }

        let fl = soft_clip(fb_l * feedback);
        let fr = soft_clip(fb_r * feedback);
        let fbl = (1.0 - cross) * fl + cross * fr;
        let fbr = (1.0 - cross) * fr + cross * fl;
        self.lines[0].push(flush_denormal(x_l + fbl));
        self.lines[1].push(flush_denormal(x_r + fbr));

        self.out_l[n] = flush_denormal((x_l * (1.0 - mix) + wet_l * mix) * gain);
        self.out_r[n] = flush_denormal((x_r * (1.0 - mix) + wet_r * mix) * gain);
    }
}

/// The continuous parameters, smoothed per sample.
struct Smooth {
    feedback: Smoothed,
    cross: Smoothed,
    tone: Smoothed,
    pitch: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            feedback: Smoothed::new(0.4),
            cross: Smoothed::new(0.0),
            tone: Smoothed::new(0.5),
            pitch: Smoothed::new(0.0),
            mix: Smoothed::new(0.35),
            output: Smoothed::new(1.0),
        };
        for x in [&mut s.feedback, &mut s.cross, &mut s.tone, &mut s.pitch, &mut s.mix, &mut s.output] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.feedback.set_target(values.get_f32(P_FEEDBACK) / 100.0);
        self.cross.set_target(values.get_f32(P_CROSS) / 100.0);
        self.tone.set_target(values.get_f32(P_TONE) / 100.0);
        self.pitch.set_target(values.get_f32(P_PITCH));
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

    fn tesseract(channels: usize) -> (TesseractDelay, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (TesseractDelay::new(RATE, BLOCK, channels, values.clone()), values)
    }

    fn run(t: &mut TesseractDelay, left: &[f32], right: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut out_l = Vec::with_capacity(left.len());
        let mut out_r = Vec::with_capacity(right.len());
        for (cl, cr) in left.chunks(BLOCK).zip(right.chunks(BLOCK)) {
            let n = cl.len();
            let mut sends = PlanarBuffer::new(2, n);
            let mut rets = PlanarBuffer::new(2, n);
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(cl);
            sends.channel_mut(1).copy_from_slice(cr);
            t.process(BusIo::new(&sends, 0, &mut rets, 0, 2)).unwrap();
            out_l.extend_from_slice(rets.channel(0));
            out_r.extend_from_slice(rets.channel(1));
        }
        (out_l, out_r)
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

    /// The peak within `±slack` of `at`, and where it actually is.
    fn peak_near(x: &[f32], at: usize, slack: usize) -> (usize, f32) {
        let lo = at.saturating_sub(slack);
        let hi = (at + slack + 1).min(x.len());
        x[lo..hi]
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .map(|(i, v)| (lo + i, v.abs()))
            .unwrap_or((at, 0.0))
    }

    #[test]
    fn an_impulse_makes_discrete_taps_at_the_pattern_times() {
        let (mut t, values) = tesseract(1);
        values.set(P_TIME, 100.0).unwrap();
        values.set(P_PATTERN, 0.0).unwrap();
        values.set(P_FEEDBACK, 0.0).unwrap();
        values.set(P_MIX, 100.0).unwrap();
        values.set(P_OUTPUT, 0.0).unwrap();
        let mut input = vec![0.0; 24_000];
        input[0] = 1.0;
        let (out, _) = run(&mut t, &input, &input);
        let ms = |t: f32| (t * 0.001 * RATE) as usize;
        let expected = [(ms(100.0), 1.0f32), (ms(150.0), 0.6), (ms(225.0), 0.35), (ms(337.5), 0.2)];
        for (at, gain) in expected {
            let (found, level) = peak_near(&out, at, 4);
            assert!((found as isize - at as isize).abs() <= 4, "tap at {at}, found {found}");
            assert!((level - gain).abs() < 0.1, "tap at {at} has gain {level}, want {gain}");
        }
    }

    /// The deja vu buffer keeps what played, so moving Time after the fact
    /// reads the old material again at the new timing.
    #[test]
    fn a_time_change_re_reads_the_deja_vu_buffer() {
        let (mut t, values) = tesseract(1);
        values.set(P_TIME, 100.0).unwrap();
        values.set(P_FEEDBACK, 0.0).unwrap();
        values.set(P_MIX, 100.0).unwrap();
        values.set(P_OUTPUT, 0.0).unwrap();
        values.set(P_RETIME, 100.0).unwrap();
        let mut input = vec![0.0; 24_000];
        input[0] = 1.0;
        // The first pass reads the impulse at 100 ms.
        let (first, _) = run(&mut t, &input[..9600], &input[..9600]);
        let (_, early) = peak_near(&first, 4800, 8);
        assert!(early > 0.5, "the first echo: {early}");
        // Now ask for 300 ms: the buffer still holds the impulse 300 ms back,
        // so the sweeping read head crosses it right away.
        values.set(P_TIME, 300.0).unwrap();
        let (second, _) = run(&mut t, &input[9600..19200], &input[9600..19200]);
        // The read head now sits 300 ms back, so the impulse written at the
        // start passes under it 300 ms after it was written: 100 ms in.
        let (_, late) = peak_near(&second, 4800, 200);
        assert!(late > 0.2, "the impulse is re-read at the new timing: {late}");
    }

    #[test]
    fn maximum_feedback_and_pitch_stay_bounded_and_finite() {
        let (mut t, values) = tesseract(2);
        for (p, v) in [
            (P_TIME, 1000.0),
            (P_PATTERN, 3.0),
            (P_FEEDBACK, 95.0),
            (P_CROSS, 100.0),
            (P_TONE, 100.0),
            (P_PITCH, 12.0),
            (P_RETIME, 100.0),
            (P_MIX, 100.0),
            (P_OUTPUT, 12.0),
        ] {
            values.set(p, v).unwrap();
        }
        let mut input = noise(48_000 * 8);
        input[0] = 1.0;
        let (l, r) = run(&mut t, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        assert!(l.iter().chain(&r).all(|x| x.abs() < 100.0));
        // And the other extreme, pitched down.
        values.set(P_PITCH, -12.0).unwrap();
        values.set(P_TIME, 10.0).unwrap();
        let (l, r) = run(&mut t, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() < 100.0));
    }

    #[test]
    fn a_non_finite_input_does_not_escape() {
        let (mut t, _values) = tesseract(2);
        let mut input = noise(24_000);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let (l, r) = run(&mut t, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        assert!(rms(&l[4096..]) > 0.0);
    }

    #[test]
    fn state_round_trips_through_cfb2() {
        let values = Arc::new(ParamValues::new(PARAMS));
        values.set(P_TIME, 250.0).unwrap();
        values.set(P_PATTERN, 2.0).unwrap();
        values.set(P_FEEDBACK, 70.0).unwrap();
        let mut one = Instance::new(NAME, DISPLAY, VENDOR, 0, values);
        let state = one.save_state();
        let other = Arc::new(ParamValues::new(PARAMS));
        let mut two = Instance::new(NAME, DISPLAY, VENDOR, 0, other);
        two.load_state(&state).unwrap();
        assert_eq!(two.params(), one.params());
    }
}
