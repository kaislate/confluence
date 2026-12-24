//! VARIABLE TAPE: tape saturation with wow, flutter and motor-stop inertia.
//!
//! The write head advances with the stream while the read head follows at the
//! transport's speed, so the tape is a short delay whose spacing the motor
//! changes. Wow and flutter wobble that speed; `Stop` glides the motor to zero
//! with inertia, so the pitch slides down and the material stretches instead
//! of being faded out. A capstan servo keeps the spacing near nominal with a
//! tiny authority while the tape is heard (a restart never overshoots the
//! pitch); once the line saturates the wet fades to silence and the spacing
//! snaps back while nothing is heard. The read signal is saturated (asymmetric
//! bias included), toned and mixed with the dry path. Every state is bounded
//! and NaN-guarded.

use std::f32::consts::TAU;
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, DelayLine, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{db_to_gain, one_pole, read_frac};
use crate::EffectInfo;

pub(crate) const NAME: &str = "variable-tape";
const DISPLAY: &str = "Variable Tape";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "Tape saturation with wow, flutter and motor-stop inertia: the pitch slides down as the tape spins down";

// Parameter ids, in the order PARAMS lists them.
const P_DRIVE: u32 = 0;
const P_BIAS: u32 = 1;
const P_WOW: u32 = 2;
const P_FLUTTER: u32 = 3;
const P_SPEED: u32 = 4;
const P_STOP: u32 = 5;
const P_TONE: u32 = 6;
const P_MIX: u32 = 7;
const P_OUTPUT: u32 = 8;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // How hard the tape is driven into saturation.
    ParamSpec::new(P_DRIVE, "Drive", 0.0, 100.0, 35.0).unit("%"),
    // Asymmetric offset before the saturator: adds even harmonics.
    ParamSpec::new(P_BIAS, "Bias", -100.0, 100.0, 0.0).unit("%"),
    // Slow speed wobble.
    ParamSpec::new(P_WOW, "Wow", 0.0, 100.0, 20.0).unit("%"),
    // Fast speed wobble.
    ParamSpec::new(P_FLUTTER, "Flutter", 0.0, 100.0, 10.0).unit("%"),
    // Tape speed: faster tape is a shorter delay between the heads.
    ParamSpec::new(P_SPEED, "Speed", 25.0, 400.0, 100.0).unit("%"),
    // Cuts the motor: the read speed glides to zero and back.
    ParamSpec::stepped(P_STOP, "Stop", 0.0, 1.0, 0.0).labels(&["Off", "On"]),
    // High-frequency loss of the tape and head.
    ParamSpec::new(P_TONE, "Tone", 0.0, 100.0, 60.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// The read head's spacing at 100% speed: enough delay for wow to bend pitch.
const BASE_DELAY_S: f32 = 0.05;
/// How much tape the line holds: a long motor stop still fits.
const MAX_DELAY_S: f32 = 3.0;
/// The motor's spin-up/down time constant.
const SPIN_TAU_S: f32 = 0.1;
/// Wow depth at 100%, as a fraction of the read speed.
pub(crate) const WOW_DEPTH: f32 = 0.03;
/// Flutter depth at 100%.
pub(crate) const FLUTTER_DEPTH: f32 = 0.008;
pub(crate) const WOW_HZ: f32 = 0.6;
pub(crate) const FLUTTER_HZ: f32 = 6.5;
/// The capstan servo's pull toward the nominal spacing.
const SERVO_GAIN: f32 = 0.1;
/// The servo's authority while the tape is heard: at most a percent of
/// pitch, so winding a long spacing back never overshoots the input pitch.
const SERVO_LIMIT: f32 = 0.01;
/// The spacing (a multiple of nominal) beyond which a silent tape snaps back.
const SNAP_FACTOR: f32 = 2.0;
/// The wet fades out over this long before the line saturates.
const WET_FADE_S: f32 = 0.05;
/// The fade reaches zero this long before saturation, so its smoother has
/// settled by the time the read head clamps.
const WET_MARGIN_S: f32 = 0.01;
/// The wet fade's smoothing time.
const WET_TAU_S: f32 = 0.002;
/// The fastest the read head may move (this tape never reverses).
const MAX_READ_SPEED: f32 = 2.0;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const VARIABLE_TAPE: EffectInfo = EffectInfo {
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
    let effect = VariableTape::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The effect itself: one tape line per bus channel, one shared transport.
pub struct VariableTape {
    rate: f32,
    block: usize,
    values: Arc<ParamValues>,
    channels: Vec<Channel>,
    smooth: Smooth,
    wow_phase: f32,
    flutter_phase: f32,
    /// The motor's spin: 0 stopped, 1 running.
    spin: f32,
    /// Per-sample motor inertia.
    spin_coeff: f32,
    /// The read head's spacing behind the write head, in samples.
    delay: f32,
    /// The spacing at 100% speed, in samples.
    base_delay: f32,
    /// The longest spacing the line can hold.
    max_delay: f32,
    /// How much of the wet is heard: 1 normally, 0 once the line saturates.
    wet: f32,
    /// Per-sample smoothing of the wet fade.
    wet_coeff: f32,
}

impl VariableTape {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let block = block.max(1);
        let cap = (MAX_DELAY_S * rate) as usize + block + 8;
        let channels = (0..channels.max(1))
            .map(|_| {
                let mut line = DelayLine::new(cap);
                // A full line makes every fractional read well defined.
                for _ in 0..cap {
                    line.push(0.0);
                }
                Channel { line, lp: 0.0 }
            })
            .collect();
        let base_delay = BASE_DELAY_S * rate;
        VariableTape {
            rate,
            block,
            values,
            channels,
            smooth: Smooth::new(rate),
            wow_phase: 0.0,
            flutter_phase: 0.0,
            spin: 1.0,
            spin_coeff: 1.0 - (-1.0 / (SPIN_TAU_S * rate)).exp(),
            delay: base_delay,
            base_delay,
            max_delay: (MAX_DELAY_S * rate).min((cap - 2) as f32),
            wet: 1.0,
            wet_coeff: 1.0 - (-1.0 / (WET_TAU_S * rate)).exp(),
        }
    }

    /// Advances the transport one sample and returns this sample's settings.
    fn settings(&mut self) -> Settings {
        let drive = self.smooth.drive.step();
        let bias = self.smooth.bias.step();
        let wow = self.smooth.wow.step();
        let flutter = self.smooth.flutter.step();
        let speed = self.smooth.speed.step();
        let tone = self.smooth.tone.step();
        let mix = self.smooth.mix.step();
        let gain = self.smooth.output.step();

        let stopped = self.values.get(P_STOP) >= 0.5;
        let target = if stopped { 0.0 } else { 1.0 };
        self.spin += (target - self.spin) * self.spin_coeff;
        if (target - self.spin).abs() < 1.0e-4 {
            self.spin = target;
        }

        let speed_ratio = (speed / 100.0).clamp(0.25, 4.0);
        let nominal = self.base_delay / speed_ratio;
        // Wow and flutter ride the transport speed.
        self.wow_phase = (self.wow_phase + WOW_HZ * speed_ratio / self.rate).fract();
        self.flutter_phase = (self.flutter_phase + FLUTTER_HZ * speed_ratio / self.rate).fract();
        let wobble = (wow / 100.0) * WOW_DEPTH * (TAU * self.wow_phase).sin()
            + (flutter / 100.0) * FLUTTER_DEPTH * (TAU * self.flutter_phase).sin();

        // The capstan servo: a spacing longer than nominal reads faster to
        // catch up, a shorter one reads slower to fall back. Its authority
        // while the tape is heard is a fraction of a percent, so a restart
        // cannot overshoot the pitch; a saturated line is silent and snaps
        // back instead (below).
        let servo = ((self.delay - nominal) / nominal * SERVO_GAIN).clamp(-SERVO_LIMIT, SERVO_LIMIT);
        let read_speed = (self.spin * (1.0 + servo * self.spin) * (1.0 + wobble)).clamp(0.0, MAX_READ_SPEED);
        let delay = (self.delay + 1.0 - read_speed).clamp(0.0, self.max_delay);
        self.delay = if delay.is_finite() { delay } else { nominal };

        // Once the line has saturated, the read head would otherwise advance
        // with the write head and the tape would play again at normal pitch.
        // The wet is silent by then, so the spacing can snap back to nominal
        // without a click.
        if !stopped && self.wet < 1.0e-3 && self.delay > nominal * SNAP_FACTOR {
            self.delay = nominal;
        }

        // Fade the wet out before the line saturates, so a stop longer than
        // the line ends in silence instead of a jump back to normal pitch.
        let fade = WET_FADE_S * self.rate;
        let margin = WET_MARGIN_S * self.rate;
        let wet_target = ((self.max_delay - self.delay - margin) / fade).clamp(0.0, 1.0);
        self.wet += (wet_target - self.wet) * self.wet_coeff;
        self.wet = self.wet.clamp(0.0, 1.0);

        let bias = (bias / 100.0).clamp(-1.0, 1.0) * 2.0;
        Settings {
            delay: self.delay,
            drive: 1.0 + drive * 0.15,
            bias,
            bias_dc: bias.tanh(),
            tone: one_pole(300.0 + tone * 180.0, self.rate),
            mix: mix.clamp(0.0, 1.0),
            gain,
            wet: self.wet,
        }
    }
}

impl Processor for VariableTape {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        self.smooth.target(&self.values);
        for n in 0..frames {
            let settings = self.settings();
            for c in 0..channels.min(self.channels.len()) {
                let (send, ret) = io.split(c);
                ret[n] = self.channels[c].tick(send[n], &settings);
            }
        }
        Ok(())
    }
}

/// One channel's tape line, filter and saturation state.
struct Channel {
    line: DelayLine,
    /// The tone filter's state.
    lp: f32,
}

impl Channel {
    fn tick(&mut self, x: f32, s: &Settings) -> f32 {
        let x = if x.is_finite() { x } else { 0.0 };
        let read = read_frac(&self.line, s.delay);
        self.line.push(x);
        let driven = read * s.drive + s.bias;
        // Subtracting the bias's own DC keeps silence silent.
        let sat = driven.tanh() - s.bias_dc;
        self.lp += (sat - self.lp) * s.tone;
        self.lp = flush_denormal(self.lp);
        flush_denormal((x * (1.0 - s.mix) + self.lp * s.mix * s.wet) * s.gain)
    }
}

/// This sample's transport and control values.
#[derive(Clone, Copy)]
struct Settings {
    delay: f32,
    drive: f32,
    bias: f32,
    bias_dc: f32,
    tone: f32,
    mix: f32,
    gain: f32,
    wet: f32,
}

/// The continuous parameters, smoothed per sample.
struct Smooth {
    drive: Smoothed,
    bias: Smoothed,
    wow: Smoothed,
    flutter: Smoothed,
    speed: Smoothed,
    tone: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            drive: Smoothed::new(35.0),
            bias: Smoothed::new(0.0),
            wow: Smoothed::new(20.0),
            flutter: Smoothed::new(10.0),
            speed: Smoothed::new(100.0),
            tone: Smoothed::new(60.0),
            mix: Smoothed::new(1.0),
            output: Smoothed::new(1.0),
        };
        for x in [
            &mut s.drive,
            &mut s.bias,
            &mut s.wow,
            &mut s.flutter,
            &mut s.speed,
            &mut s.tone,
            &mut s.mix,
            &mut s.output,
        ] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.drive.set_target(values.get_f32(P_DRIVE));
        self.bias.set_target(values.get_f32(P_BIAS));
        self.wow.set_target(values.get_f32(P_WOW));
        self.flutter.set_target(values.get_f32(P_FLUTTER));
        self.speed.set_target(values.get_f32(P_SPEED));
        self.tone.set_target(values.get_f32(P_TONE));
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

    fn tape() -> (VariableTape, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (VariableTape::new(RATE, BLOCK, 1, values.clone()), values)
    }

    fn run(t: &mut VariableTape, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(input.len());
        for chunk in input.chunks(BLOCK) {
            let n = chunk.len();
            let mut sends = PlanarBuffer::new(1, n);
            let mut rets = PlanarBuffer::new(1, n);
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(chunk);
            t.process(BusIo::new(&sends, 0, &mut rets, 0, 1)).unwrap();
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

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// The largest sample-to-sample jump: what a click looks like.
    fn max_step(x: &[f32]) -> f32 {
        x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    /// A sine's frequency from its upward zero crossings.
    fn crossing_hz(x: &[f32]) -> f32 {
        let crossings = x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        crossings as f32 * RATE / x.len() as f32
    }

    /// Average energy in `lo..hi` Hz (2048-point periodograms).
    fn band_energy(x: &[f32], lo: f32, hi: f32) -> f32 {
        const N: usize = 2048;
        let mut fft = Fft::new(N);
        let mut buf = vec![0.0f32; N];
        let mut spec = vec![Complex::default(); N];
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

    /// The third harmonic relative to the fundamental.
    fn third_harmonic(x: &[f32]) -> f32 {
        band_energy(x, 640.0, 680.0) / band_energy(x, 200.0, 240.0).max(1.0e-9)
    }

    #[test]
    fn drive_grows_the_harmonics() {
        let input = sine(220.0, 24_000);
        let harmonic = |drive: f64| {
            let (mut t, values) = tape();
            values.set(P_DRIVE, drive).unwrap();
            values.set(P_TONE, 100.0).unwrap();
            values.set(P_WOW, 0.0).unwrap();
            values.set(P_FLUTTER, 0.0).unwrap();
            let out = run(&mut t, &input);
            third_harmonic(&out[8192..])
        };
        let clean = harmonic(0.0);
        let hot = harmonic(100.0);
        assert!(hot > clean * 10.0, "drive grows the third harmonic: {clean} -> {hot}");
    }

    /// The motor stop is a read-speed ramp, not a gain fade: the tone's pitch
    /// falls window by window as the tape spins down.
    #[test]
    fn the_motor_stop_drops_the_pitch() {
        let (mut t, values) = tape();
        values.set(P_DRIVE, 0.0).unwrap();
        values.set(P_WOW, 0.0).unwrap();
        values.set(P_FLUTTER, 0.0).unwrap();
        let input = sine(440.0, 24_000);
        run(&mut t, &input);
        values.set(P_STOP, 1.0).unwrap();
        let out = run(&mut t, &input);
        let window = |i: usize| crossing_hz(&out[i..i + 4800]);
        let (early, middle, late) = (window(2400), window(7200), window(12000));
        assert!(early > middle && middle >= late, "the pitch falls: {early} {middle} {late}");
        assert!(early < 440.0 * 0.9, "already below the input pitch: {early}");
        assert!(late < 440.0 * 0.25, "the motor has nearly stopped: {late}");
        assert!(rms(&out[..4800]) > 0.05, "the tape still sounds through the stop");
    }

    #[test]
    fn a_restart_is_bounded_and_click_free() {
        let (mut t, values) = tape();
        values.set(P_DRIVE, 0.0).unwrap();
        values.set(P_WOW, 0.0).unwrap();
        values.set(P_FLUTTER, 0.0).unwrap();
        let input = sine(440.0, 24_000);
        run(&mut t, &input);
        values.set(P_STOP, 1.0).unwrap();
        let stopping = run(&mut t, &input);
        values.set(P_STOP, 0.0).unwrap();
        let out = run(&mut t, &input);
        assert!(out.iter().all(|x| x.is_finite()));
        // The step across the toggle boundary counts too: the last stretch of
        // the stop and the whole restart are one continuous signal.
        let mut joined = stopping[stopping.len() - 1024..].to_vec();
        joined.extend_from_slice(&out);
        assert!(max_step(&joined) < 0.2, "the restart clicks: {}", max_step(&joined));
        assert!(rms(&out[12_000..]) > 0.1, "the tape is playing again");
    }

    /// A stop longer than the line used to clamp the read head, after which
    /// the tape played again at normal pitch. It now fades to silence, at
    /// both a slow and a fast tape.
    #[test]
    fn a_stop_longer_than_the_line_fades_to_silence() {
        for speed in [25.0, 400.0] {
            let (mut t, values) = tape();
            values.set(P_DRIVE, 0.0).unwrap();
            values.set(P_WOW, 0.0).unwrap();
            values.set(P_FLUTTER, 0.0).unwrap();
            values.set(P_SPEED, speed).unwrap();
            let input = sine(440.0, 48_000 * 2);
            run(&mut t, &input);
            values.set(P_STOP, 1.0).unwrap();
            let stopped = run(&mut t, &sine(440.0, 48_000 * 4));
            let tail = rms(&stopped[stopped.len() - 24_000..]);
            assert!(tail < 1.0e-3, "speed {speed}: the stop does not fade out: {tail}");
            assert!(t.delay <= t.max_delay, "speed {speed}: the spacing stays inside the line");
            // And the tape comes back.
            values.set(P_STOP, 0.0).unwrap();
            let back = run(&mut t, &sine(440.0, 48_000));
            assert!(rms(&back[24_000..]) > 0.05, "speed {speed}: the tape plays again");
        }
    }

    /// A restart winds back the spacing without overshooting the pitch.
    #[test]
    fn a_restart_does_not_overshoot_the_pitch() {
        let (mut t, values) = tape();
        values.set(P_DRIVE, 0.0).unwrap();
        values.set(P_WOW, 0.0).unwrap();
        values.set(P_FLUTTER, 0.0).unwrap();
        let input = sine(440.0, 48_000);
        run(&mut t, &input);
        values.set(P_STOP, 1.0).unwrap();
        run(&mut t, &input[..24_000]);
        values.set(P_STOP, 0.0).unwrap();
        let out = run(&mut t, &input);
        let peak = out.chunks_exact(4800).map(crossing_hz).fold(0.0, f32::max);
        assert!(peak <= 450.0, "the restart overshoots the pitch: {peak} Hz");
        assert!(rms(&out[24_000..]) > 0.1, "the tape is playing again");
    }

    #[test]
    fn rapid_stop_toggling_stays_clean() {
        let (mut t, values) = tape();
        values.set(P_DRIVE, 0.0).unwrap();
        values.set(P_WOW, 0.0).unwrap();
        values.set(P_FLUTTER, 0.0).unwrap();
        let input = sine(440.0, 48_000 * 3);
        let mut out = Vec::new();
        for (i, chunk) in input.chunks(2400).enumerate() {
            values.set(P_STOP, if i % 2 == 0 { 1.0 } else { 0.0 }).unwrap();
            out.extend(run(&mut t, chunk));
        }
        assert!(out.iter().all(|x| x.is_finite()), "no NaN or infinity escapes");
        assert!(max_step(&out) < 0.2, "toggling clicks: {}", max_step(&out));
        assert!(t.delay >= 0.0 && t.delay <= t.max_delay, "the spacing stays inside the line: {}", t.delay);
    }

    #[test]
    fn extreme_settings_stay_bounded_and_finite() {
        let (mut t, values) = tape();
        for (p, v) in [
            (P_DRIVE, 100.0),
            (P_BIAS, 100.0),
            (P_WOW, 100.0),
            (P_FLUTTER, 100.0),
            (P_SPEED, 400.0),
            (P_STOP, 1.0),
            (P_TONE, 100.0),
            (P_MIX, 100.0),
            (P_OUTPUT, 12.0),
        ] {
            values.set(p, v).unwrap();
        }
        let out = run(&mut t, &noise(48_000 * 2));
        assert!(out.iter().all(|x| x.is_finite()), "no NaN or infinity escapes");
        let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak < 16.0, "peak {peak}");
        assert!(rms(&out[24_000..]) > 0.01, "and it still sounds");
        // The other corner: fast tape, no stop, no wobble.
        for (p, v) in [(P_SPEED, 25.0), (P_STOP, 0.0), (P_WOW, 0.0), (P_FLUTTER, 0.0), (P_DRIVE, 0.0)] {
            values.set(p, v).unwrap();
        }
        let out = run(&mut t, &noise(48_000));
        assert!(out.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn a_non_finite_input_does_not_poison_the_tape() {
        let (mut t, values) = tape();
        values.set(P_WOW, 0.0).unwrap();
        values.set(P_FLUTTER, 0.0).unwrap();
        let mut input = noise(24_000);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let out = run(&mut t, &input);
        assert!(out.iter().all(|x| x.is_finite()), "no NaN or infinity escapes");
        assert!(rms(&out[4096..]) > 0.0, "the tape recovers");
    }

    #[test]
    fn state_round_trips_through_cfb2() {
        let (mut one, _p) = make(RATE as f64, BLOCK, 1);
        one.set_param(P_DRIVE, 80.0).unwrap();
        one.set_param(P_SPEED, 200.0).unwrap();
        one.set_param(P_STOP, 1.0).unwrap();
        let state = one.save_state();
        assert_eq!(&state[..4], b"CFB2");
        let (mut two, _q) = make(RATE as f64, BLOCK, 1);
        two.load_state(&state).unwrap();
        assert_eq!(two.params(), one.params());
        assert!(two.load_state(b"junk").is_err());
    }

    /// CFB2 carries parameters only: loading one keeps the running DSP state
    /// (the tape contents, the motor's spin and the filter memory) exactly as
    /// it was.
    #[test]
    fn a_state_load_keeps_the_tape_state() {
        let values = Arc::new(ParamValues::new(PARAMS));
        let mut t = VariableTape::new(RATE, BLOCK, 1, values.clone());
        let mut instance = Instance::new(NAME, DISPLAY, VENDOR, 0, values.clone());
        values.set(P_STOP, 1.0).unwrap();
        run(&mut t, &sine(440.0, 12_000));
        let (delay, spin, lp) = (t.delay, t.spin, t.channels[0].lp);
        let line: Vec<f32> = (0..t.channels[0].line.len()).map(|i| t.channels[0].line.get(i).unwrap_or(0.0)).collect();
        let state = instance.save_state();
        values.set(P_STOP, 0.0).unwrap();
        values.set(P_SPEED, 300.0).unwrap();
        instance.load_state(&state).unwrap();
        assert_eq!((t.delay, t.spin, t.channels[0].lp), (delay, spin, lp), "a state load resets the transport");
        let after: Vec<f32> = (0..t.channels[0].line.len()).map(|i| t.channels[0].line.get(i).unwrap_or(0.0)).collect();
        assert_eq!(line, after, "a state load resets the tape contents");
    }
}
