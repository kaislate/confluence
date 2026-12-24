//! ORBIT: a point source circling the listener.
//!
//! The source travels an ellipse around a listener at the origin, so its
//! distance really changes as it orbits. The distance sets a fractional read
//! from a delay line: as the source approaches, the delay shrinks and the
//! pitch rises (Doppler), scaled by `Doppler`. Distance also attenuates the
//! source and, with `Air`, rolls off its highs; the horizontal position pans
//! the wet image left and right. Everything is preallocated: the process path
//! only reads atomics, does arithmetic and reads the delay line.

use std::f32::consts::{FRAC_PI_4, TAU};
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, DelayLine, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{db_to_gain, one_pole, read_frac};
use crate::EffectInfo;

pub(crate) const NAME: &str = "orbit-spatial";
const DISPLAY: &str = "Orbit Spatial";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A source circling the listener: Doppler, distance attenuation, air absorption and a moving stereo image";

// Parameter ids, in the order PARAMS lists them.
const P_RATE: u32 = 0;
const P_RADIUS: u32 = 1;
const P_HEIGHT: u32 = 2;
const P_DOPPLER: u32 = 3;
const P_AIR: u32 = 4;
const P_MIX: u32 = 5;
const P_OUTPUT: u32 = 6;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // Revolutions per second around the listener.
    ParamSpec::new(P_RATE, "Rate", 0.01, 2.0, 0.1).unit("Hz"),
    // How far out the orbit reaches.
    ParamSpec::new(P_RADIUS, "Radius", 0.0, 20.0, 2.0).unit("m"),
    // How far above the listener's plane the source travels.
    ParamSpec::new(P_HEIGHT, "Height", -5.0, 5.0, 0.5).unit("m"),
    // How much of the propagation delay (and so the pitch shift) is applied.
    ParamSpec::new(P_DOPPLER, "Doppler", 0.0, 100.0, 100.0).unit("%"),
    // How much distance dulls the source.
    ParamSpec::new(P_AIR, "Air", 0.0, 100.0, 50.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// The speed of sound, in metres per second.
const SOUND: f32 = 343.0;
/// The furthest the source can be, for sizing the propagation line.
const MAX_DIST: f32 = 30.0;
/// The vertical squash of the orbit: an ellipse, so distance varies.
const SQUASH: f32 = 0.65;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const ORBIT: EffectInfo = EffectInfo {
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
    let effect = OrbitSpatial::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The effect itself: one orbiting source, panned across a stereo bus.
pub struct OrbitSpatial {
    rate: f32,
    stereo: bool,
    values: Arc<ParamValues>,
    /// Where the source is on its orbit, in radians.
    angle: f32,
    /// The propagation delay, read fractionally.
    delay: DelayLine,
    /// The air-absorption lowpass state.
    air_lp: f32,
    smooth: Smooth,
    block: usize,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
}

impl OrbitSpatial {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let block = block.max(1);
        let cap = ((MAX_DIST / SOUND) * rate) as usize + block + 4;
        let mut delay = DelayLine::new(cap);
        // Keep the line full so a fractional read always has a neighbour.
        for _ in 0..cap {
            delay.push(0.0);
        }
        OrbitSpatial {
            rate,
            stereo: channels > 1,
            values,
            angle: 0.0,
            delay,
            air_lp: 0.0,
            smooth: Smooth::new(rate),
            block,
            in_l: vec![0.0; block],
            in_r: vec![0.0; block],
            out_l: vec![0.0; block],
            out_r: vec![0.0; block],
        }
    }
}

impl Processor for OrbitSpatial {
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
        for n in 0..frames {
            self.tick(n);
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

/// The orbit itself is modulated: a slow wobble in radius and height, so the
/// distance (and the Doppler) keeps breathing. This is the radius's.
fn wobble(angle: f32) -> f32 {
    1.0 + 0.18 * (0.37 * angle).sin()
}

/// Where the source is at `angle` radians, in metres: right, forward, up.
pub(crate) fn position(radius: f32, height: f32, angle: f32) -> [f32; 3] {
    let (sin, cos) = angle.sin_cos();
    let r = radius * wobble(angle);
    [r * cos, r * sin * SQUASH, height + 0.15 * radius * (0.53 * angle).sin()]
}

impl OrbitSpatial {
    /// One sample: move the source, read its delayed image, absorb, pan, mix.
    fn tick(&mut self, n: usize) {
        let rate = self.rate;
        let rate_hz = self.smooth.rate.step();
        let radius = self.smooth.radius.step();
        let height = self.smooth.height.step();
        let doppler = self.smooth.doppler.step();
        let air = self.smooth.air.step();
        let mix = self.smooth.mix.step();
        let gain = self.smooth.output.step();

        self.angle = (self.angle + TAU * rate_hz / rate).rem_euclid(TAU);
        let [x, y, z] = position(radius, height, self.angle);
        let r = radius * wobble(self.angle);
        let dist = (x * x + y * y + z * z).sqrt().max(0.01);

        let dry_l = if self.in_l[n].is_finite() { self.in_l[n] } else { 0.0 };
        let dry_r = if self.in_r[n].is_finite() { self.in_r[n] } else { 0.0 };
        let mono = 0.5 * (dry_l + dry_r);
        self.delay.push(flush_denormal(mono));
        // The propagation delay: shrinking as the source approaches (pitch
        // up), growing as it recedes (pitch down).
        let delay_samples = doppler.clamp(0.0, 1.0) * dist / SOUND * rate;
        let delayed = read_frac(&self.delay, delay_samples);

        // Air absorption: the further away, the darker.
        let cutoff = 18_000.0 * (-dist * air * 0.12).exp();
        self.air_lp += (delayed - self.air_lp) * one_pole(cutoff, rate);
        self.air_lp = flush_denormal(self.air_lp);
        // Distance attenuation.
        let wet = self.air_lp / (1.0 + dist * 0.25);

        let (wet_l, wet_r) = if self.stereo {
            let pan = if r > 1.0e-3 { (x / r).clamp(-1.0, 1.0) } else { 0.0 };
            let a = (pan + 1.0) * FRAC_PI_4;
            (wet * a.cos(), wet * a.sin())
        } else {
            (wet, wet)
        };
        self.out_l[n] = flush_denormal((dry_l * (1.0 - mix) + wet_l * mix) * gain);
        self.out_r[n] = flush_denormal((dry_r * (1.0 - mix) + wet_r * mix) * gain);
    }
}

/// The continuous parameters, smoothed per sample.
struct Smooth {
    rate: Smoothed,
    radius: Smoothed,
    height: Smoothed,
    doppler: Smoothed,
    air: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            rate: Smoothed::new(0.1),
            radius: Smoothed::new(2.0),
            height: Smoothed::new(0.5),
            doppler: Smoothed::new(1.0),
            air: Smoothed::new(0.5),
            mix: Smoothed::new(1.0),
            output: Smoothed::new(1.0),
        };
        for x in [&mut s.rate, &mut s.radius, &mut s.height, &mut s.doppler, &mut s.air, &mut s.mix, &mut s.output] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.rate.set_target(values.get_f32(P_RATE));
        self.radius.set_target(values.get_f32(P_RADIUS));
        self.height.set_target(values.get_f32(P_HEIGHT));
        self.doppler.set_target(values.get_f32(P_DOPPLER) / 100.0);
        self.air.set_target(values.get_f32(P_AIR) / 100.0);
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

    fn orbit(channels: usize) -> (OrbitSpatial, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (OrbitSpatial::new(RATE, BLOCK, channels, values.clone()), values)
    }

    /// Runs stereo input in blocks, returning both return channels.
    fn run(o: &mut OrbitSpatial, left: &[f32], right: &[f32]) -> (Vec<f32>, Vec<f32>) {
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
            o.process(BusIo::new(&sends, 0, &mut rets, 0, 2)).unwrap();
            out_l.extend_from_slice(rets.channel(0));
            out_r.extend_from_slice(rets.channel(1));
        }
        (out_l, out_r)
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

    /// The frequency of a clean tone, from its upward zero crossings.
    fn frequency(x: &[f32]) -> f32 {
        let mut count = 0usize;
        let mut first = 0.0f32;
        let mut last = 0.0f32;
        for (i, w) in x.windows(2).enumerate() {
            if w[0] <= 0.0 && w[1] > 0.0 {
                let t = i as f32 + w[0].abs() / (w[0].abs() + w[1].abs()).max(1.0e-9);
                if count == 0 {
                    first = t;
                }
                last = t;
                count += 1;
            }
        }
        if count < 3 {
            return 0.0;
        }
        (count - 1) as f32 * RATE / (last - first)
    }

    /// The Doppler shift is real: at 0.5 Hz the source approaches over the
    /// first quarter orbit and recedes over the second, so the same tone must
    /// come out sharp and then flat.
    #[test]
    fn an_approaching_source_plays_sharp_and_a_receding_one_flat() {
        let tone = |doppler: f64| {
            let (mut o, values) = orbit(1);
            values.set(P_RATE, 0.5).unwrap();
            values.set(P_RADIUS, 8.0).unwrap();
            values.set(P_HEIGHT, 0.0).unwrap();
            values.set(P_AIR, 0.0).unwrap();
            values.set(P_DOPPLER, doppler).unwrap();
            values.set(P_MIX, 100.0).unwrap();
            let input = sine(440.0, 48_000 * 2);
            let (l, r) = run(&mut o, &input, &input);
            // The pan silences one side at the extremes; the mono sum never
            // does.
            let mono: Vec<f32> = l.iter().zip(&r).map(|(a, b)| a + b).collect();
            (frequency(&mono[9600..19_200]), frequency(&mono[28_800..38_400]))
        };
        let (approach, recede) = tone(100.0);
        assert!(approach > 444.0, "approaching is sharp: {approach}");
        assert!(recede < 436.0, "receding is flat: {recede}");
        let (approach, recede) = tone(0.0);
        assert!((approach - 440.0).abs() < 2.0, "no Doppler, no shift: {approach}");
        assert!((recede - 440.0).abs() < 2.0, "no Doppler, no shift: {recede}");
    }

    /// The image must travel: a steady tone comes out swinging from one side
    /// to the other as the source orbits.
    #[test]
    fn the_source_swings_across_the_stereo_image() {
        let (mut o, values) = orbit(2);
        values.set(P_RATE, 0.5).unwrap();
        values.set(P_RADIUS, 5.0).unwrap();
        values.set(P_HEIGHT, 0.0).unwrap();
        values.set(P_AIR, 0.0).unwrap();
        values.set(P_DOPPLER, 0.0).unwrap();
        let input = sine(440.0, 96_000);
        let (l, r) = run(&mut o, &input, &input);
        let mut lo = 1.0f32;
        let mut hi = -1.0f32;
        for (a, b) in l.chunks(2048).skip(2).zip(r.chunks(2048).skip(2)) {
            let (al, ar) = (rms(a), rms(b));
            if al + ar > 0.01 {
                let balance = (al - ar) / (al + ar);
                lo = lo.min(balance);
                hi = hi.max(balance);
            }
        }
        assert!(hi > 0.5, "swings right: {hi}");
        assert!(lo < -0.5, "swings left: {lo}");
    }

    #[test]
    fn a_distant_source_is_quieter() {
        let energy = |radius: f64| {
            let (mut o, values) = orbit(1);
            values.set(P_RATE, 0.01).unwrap();
            values.set(P_RADIUS, radius).unwrap();
            values.set(P_HEIGHT, 0.0).unwrap();
            values.set(P_AIR, 0.0).unwrap();
            values.set(P_DOPPLER, 0.0).unwrap();
            let input = sine(440.0, 24_000);
            let (out, _) = run(&mut o, &input, &input);
            rms(&out[4096..])
        };
        assert!(energy(1.0) > energy(12.0) * 2.0, "{} vs {}", energy(1.0), energy(12.0));
    }

    #[test]
    fn extreme_settings_stay_bounded_and_finite() {
        let (mut o, values) = orbit(2);
        for (p, v) in [
            (P_RATE, 2.0),
            (P_RADIUS, 20.0),
            (P_HEIGHT, 5.0),
            (P_DOPPLER, 100.0),
            (P_AIR, 100.0),
            (P_MIX, 100.0),
            (P_OUTPUT, 12.0),
        ] {
            values.set(p, v).unwrap();
        }
        let input = noise(48_000 * 5);
        let (l, r) = run(&mut o, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        // The line holds the input (1), the air filter cannot exceed it, the
        // distance gain is below one and the pan is a unit vector: with +12 dB
        // output nothing can pass ~4.
        let peak = l.iter().chain(&r).fold(0.0f32, |a, x| a.max(x.abs()));
        assert!(peak < 5.0, "peak {peak}");
        assert!(rms(&l) > 0.01, "and it still sounds");
    }

    #[test]
    fn a_non_finite_input_does_not_escape() {
        let (mut o, _values) = orbit(2);
        let mut input = sine(440.0, 24_000);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let (l, r) = run(&mut o, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        assert!(rms(&l[4096..]).max(rms(&r[4096..])) > 0.01, "the effect recovers");
    }

    #[test]
    fn state_round_trips_through_cfb2() {
        let values = Arc::new(ParamValues::new(PARAMS));
        values.set(P_RADIUS, 7.0).unwrap();
        values.set(P_RATE, 0.5).unwrap();
        let mut one = Instance::new(NAME, DISPLAY, VENDOR, 0, values);
        let state = one.save_state();
        let other = Arc::new(ParamValues::new(PARAMS));
        let mut two = Instance::new(NAME, DISPLAY, VENDOR, 0, other);
        two.load_state(&state).unwrap();
        assert_eq!(two.params(), one.params());
    }
}
