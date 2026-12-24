//! GRAIN CONSTELLATION: pattern-placed granular texture.
//!
//! A pool of preallocated grains reads a rolling two-second history of the
//! bus. Each grain has its own playback rate (Pitch) and its own one-pole
//! spectral tilt, and each is placed in the stereo field by a Pattern rather
//! than at random: the grain's position on a ring, a line, a spiral or a star
//! sets both its pan and its spectral lean, and Scatter adds randomness on
//! top. Grains overlap with a Hann window, so Density is heard as texture
//! thickness, not as clicks.
//!
//! The pool is fixed at construction: a spawn fills a free slot, and when the
//! pool is full the grain closest to its end is moved to a small tail pool
//! where it fades out over a few milliseconds instead of being cut. No grain
//! ever allocates. The wet sum is soft-limited, so any combination of settings
//! stays bounded.

use std::f32::consts::PI;
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{db_to_gain, one_pole};
use crate::EffectInfo;

pub(crate) const NAME: &str = "grain-constellation";
const DISPLAY: &str = "Grain Constellation";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "Granular texture whose grains are placed across the stereo field by a ring, line, spiral or star pattern, each with its own pitch and spectral tilt";

// Parameter ids, in the order PARAMS lists them.
const P_SIZE: u32 = 0;
const P_DENSITY: u32 = 1;
const P_PITCH: u32 = 2;
const P_TILT: u32 = 3;
const P_PATTERN: u32 = 4;
const P_SCATTER: u32 = 5;
const P_MIX: u32 = 6;
const P_OUTPUT: u32 = 7;

const PATTERN_NAMES: &[&str] = &["Ring", "Line", "Spiral", "Star"];

pub(crate) const PARAMS: &[ParamSpec] = &[
    // Grain length.
    ParamSpec::new(P_SIZE, "Size", 5.0, 500.0, 80.0).unit("ms"),
    // Grains spawned per second.
    ParamSpec::new(P_DENSITY, "Density", 1.0, 200.0, 30.0),
    // Playback rate of every grain, in semitones.
    ParamSpec::new(P_PITCH, "Pitch", -24.0, 24.0, 0.0).unit("st"),
    // The grains' spectral lean: dark below, bright above.
    ParamSpec::new(P_TILT, "Tilt", -100.0, 100.0, 0.0).unit("%"),
    // The shape grains are placed along.
    ParamSpec::stepped(P_PATTERN, "Pattern", 0.0, (PATTERN_NAMES.len() - 1) as f64, 0.0).labels(PATTERN_NAMES),
    // How far placement wanders from the pattern.
    ParamSpec::new(P_SCATTER, "Scatter", 0.0, 100.0, 15.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// The most grains ringing at once.
const MAX_GRAINS: usize = 64;
/// Stolen grains fade out here while their slot starts a new one.
const MAX_TAILS: usize = 8;
/// How long a stolen grain takes to fade out, in seconds.
const TAIL_FADE_S: f32 = 0.005;
/// How much input history grains read from, in seconds.
const HISTORY_S: f32 = 2.0;
/// The golden-ratio step that walks a grain along its pattern.
pub(crate) const GOLDEN: f32 = 0.618_034;
/// The shortest grain, in samples.
const MIN_GRAIN: usize = 16;
/// The tilt filter's pivot: what a grain leans dark or bright around.
const PIVOT_HZ: f32 = 1_000.0;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const GRAIN_CONSTELLATION: EffectInfo = EffectInfo {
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
    let effect = GrainConstellation::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// Where a grain sits in stereo and spectral space for pattern position
/// `p` in 0..1: `(pan, spectral lean)`, each in -1..1.
pub(crate) fn pattern_pos(pattern: usize, p: f32) -> (f32, f32) {
    match pattern {
        // A circle: pan swings across the field while the tilt turns with it.
        0 => ((2.0 * PI * p).sin(), (2.0 * PI * p).cos()),
        // A straight line from left/dark to right/bright.
        1 => (2.0 * p - 1.0, 2.0 * p - 1.0),
        // Two turns out from the centre: the field widens as the tilt spins.
        2 => (p * (4.0 * PI * p).sin(), p * (4.0 * PI * p).cos()),
        // A star: the pan crosses often while the tilt circles faster.
        _ => ((4.0 * PI * p).sin(), (6.0 * PI * p).cos()),
    }
}

/// One grain: a windowed read of the history at its own rate.
#[derive(Clone, Copy)]
struct Grain {
    active: bool,
    /// Progress through the grain, 0..1.
    phase: f32,
    increment: f32,
    /// How far behind the write head it reads, in samples; it walks toward
    /// the head at the playback rate.
    age: f32,
    rate: f32,
    pan: f32,
    /// The grain's tilt filter: a one-pole pivot and the lean around it.
    lp: f32,
    coeff: f32,
    tilt: f32,
    amp: f32,
    /// Extra gain: 1 while the grain lives, falling to 0 after it is stolen.
    fade: f32,
    /// How much `fade` falls per sample (0 for a grain that was not stolen).
    fade_step: f32,
}

impl Grain {
    const IDLE: Grain = Grain {
        active: false,
        phase: 0.0,
        increment: 1.0,
        age: 0.0,
        rate: 1.0,
        pan: 0.0,
        lp: 0.0,
        coeff: 1.0,
        tilt: 0.0,
        amp: 1.0,
        fade: 1.0,
        fade_step: 0.0,
    };
}

/// The effect itself: one grain cloud per bus, panned across two channels.
pub struct GrainConstellation {
    rate: f32,
    block: usize,
    values: Arc<ParamValues>,
    grains: [Grain; MAX_GRAINS],
    /// Stolen grains fading out after their slot was reused.
    tails: [Grain; MAX_TAILS],
    /// The rolling input history and the next slot to write.
    history: Vec<f32>,
    write: usize,
    /// Fractional grains owed by the density accumulator.
    spawn: f32,
    /// Grains spawned so far: the pattern walks one step per spawn.
    spawned: u64,
    rng: u32,
    smooth: Smooth,
    wet_l: Vec<f32>,
    wet_r: Vec<f32>,
}

impl GrainConstellation {
    fn new(rate: f32, block: usize, _channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let block = block.max(1);
        let history = ((HISTORY_S * rate) as usize).max(1024);
        GrainConstellation {
            rate,
            block,
            values,
            grains: [Grain::IDLE; MAX_GRAINS],
            tails: [Grain::IDLE; MAX_TAILS],
            history: vec![0.0; history],
            write: 0,
            spawn: 0.0,
            spawned: 0,
            rng: 0x9e37_79b9,
            smooth: Smooth::new(rate),
            wet_l: vec![0.0; block],
            wet_r: vec![0.0; block],
        }
    }

    /// The next pseudo-random number in 0..1 (xorshift32).
    fn rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng as f32 / u32::MAX as f32
    }

    /// A fractional read `age` samples behind the newest history sample.
    fn read(history: &[f32], write: usize, age: f32) -> f32 {
        let len = history.len();
        let pos = (write as f32 - 1.0 - age).rem_euclid(len as f32);
        let i = pos as usize % len;
        let j = (i + 1) % len;
        let f = pos - pos.floor();
        history[i] + (history[j] - history[i]) * f
    }

    /// Fills a grain slot: a free one, or the one closest to its end, which
    /// keeps ringing in a tail while it fades out.
    fn spawn_grain(&mut self, settings: &Settings) {
        let slot = match self.grains.iter().position(|g| !g.active) {
            Some(i) => i,
            None => {
                let mut oldest = 0;
                let mut phase = -1.0;
                for (i, g) in self.grains.iter().enumerate() {
                    if g.phase > phase {
                        phase = g.phase;
                        oldest = i;
                    }
                }
                // The stolen grain may still be loud: fade it out in a tail
                // slot instead of cutting it (a cut is a click).
                let tail = match self.tails.iter().position(|g| !g.active) {
                    Some(i) => i,
                    None => {
                        let mut quietest = 0;
                        for (i, g) in self.tails.iter().enumerate() {
                            if g.fade < self.tails[quietest].fade {
                                quietest = i;
                            }
                        }
                        quietest
                    }
                };
                let mut stolen = self.grains[oldest];
                stolen.fade_step = 1.0 / (TAIL_FADE_S * self.rate);
                self.tails[tail] = stolen;
                oldest
            }
        };
        let p = (self.spawned as f32 * GOLDEN).fract();
        let (mut pan, mut spectral) = pattern_pos(settings.pattern, p);
        pan += (self.rand() * 2.0 - 1.0) * settings.scatter;
        spectral += (self.rand() * 2.0 - 1.0) * settings.scatter;
        let tilt = ((settings.tilt + spectral * 60.0) / 100.0).clamp(-1.0, 1.0);
        let rate = settings.pitch;
        let len = (settings.size * self.rate).max(MIN_GRAIN as f32);
        let overlap = (settings.density * len / self.rate).max(1.0);
        self.grains[slot] = Grain {
            active: true,
            phase: 0.0,
            increment: 1.0 / len,
            // Start far enough back that the fastest grain reads only
            // material already written.
            age: (rate - 1.0).max(0.0) * len + 2.0,
            rate,
            pan: pan.clamp(-1.0, 1.0),
            lp: 0.0,
            coeff: one_pole(PIVOT_HZ, self.rate),
            tilt,
            amp: 0.6 / overlap.sqrt(),
            fade: 1.0,
            fade_step: 0.0,
        };
        self.spawned += 1;
    }

    /// How many grains are sounding right now, including stolen grains that
    /// are still fading out.
    #[cfg(test)]
    fn audible(&self) -> usize {
        self.grains.iter().chain(&self.tails).filter(|g| g.active && g.fade > 0.0).count()
    }

    /// Renders and advances one grain into the stereo sum.
    fn render_grain(grain: &mut Grain, history: &[f32], write: usize, l: &mut f32, r: &mut f32) {
        if !grain.active {
            return;
        }
        let x = Self::read(history, write, grain.age);
        grain.lp += (x - grain.lp) * grain.coeff;
        grain.lp = flush_denormal(grain.lp);
        // A tilt around the pivot: negative leans dark (toward the
        // lowpass), positive leans bright (away from it).
        let tilted = x + grain.tilt * (x - grain.lp);
        let window = (PI * grain.phase).sin();
        let y = tilted * window * window * grain.amp * grain.fade;
        let angle = (grain.pan + 1.0) * 0.25 * PI;
        *l += y * angle.cos();
        *r += y * angle.sin();
        grain.age = (grain.age + 1.0 - grain.rate).max(0.0);
        grain.phase += grain.increment;
        if grain.fade_step > 0.0 {
            grain.fade -= grain.fade_step;
            if grain.fade <= 0.0 {
                grain.fade = 0.0;
                grain.active = false;
            }
        }
        if grain.phase >= 1.0 {
            grain.active = false;
        }
    }
}

impl Processor for GrainConstellation {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        let settings = self.smooth.settings(&self.values, frames);
        self.wet_l[..frames].fill(0.0);
        self.wet_r[..frames].fill(0.0);
        let len = self.history.len();
        for n in 0..frames {
            // The cloud listens to the bus as one mono stream; the pattern
            // places every grain across the stereo field.
            let n_in = channels.clamp(1, 2) as f32;
            let mut x = 0.0;
            for c in 0..channels.min(2) {
                let v = io.send(c)[n];
                x += if v.is_finite() { v } else { 0.0 };
            }
            x /= n_in;
            self.history[self.write] = x;
            self.write = (self.write + 1) % len;

            self.spawn += settings.density / self.rate;
            // A very low sample rate must not spawn forever in one sample.
            let mut budget = 4;
            while self.spawn >= 1.0 && budget > 0 {
                self.spawn -= 1.0;
                self.spawn_grain(&settings);
                budget -= 1;
            }

            let mut l = 0.0;
            let mut r = 0.0;
            let write = self.write;
            let (grains, tails, history) = (&mut self.grains, &mut self.tails, &self.history);
            for grain in grains.iter_mut().chain(tails.iter_mut()) {
                Self::render_grain(grain, history, write, &mut l, &mut r);
            }
            // The soft limit keeps any density and size bounded.
            self.wet_l[n] = l.tanh();
            self.wet_r[n] = r.tanh();
        }
        let mix = self.smooth.mix.value().clamp(0.0, 1.0);
        let gain = self.smooth.output.value();
        for n in 0..frames {
            let dry_l = io.send(0)[n];
            let dry_l = if dry_l.is_finite() { dry_l } else { 0.0 };
            let wet_l = self.wet_l[n];
            let out_l = if channels > 1 {
                let dry_r = io.send(1)[n];
                let dry_r = if dry_r.is_finite() { dry_r } else { 0.0 };
                io.ret(1)[n] = flush_denormal((dry_r * (1.0 - mix) + self.wet_r[n] * mix) * gain);
                dry_l * (1.0 - mix) + wet_l * mix
            } else {
                dry_l * (1.0 - mix) + 0.5 * (wet_l + self.wet_r[n]) * mix
            };
            io.ret(0)[n] = flush_denormal(out_l * gain);
        }
        for c in 2..channels {
            for n in 0..frames {
                let v = io.send(c)[n];
                io.ret(c)[n] = if v.is_finite() { v } else { 0.0 };
            }
        }
        Ok(())
    }
}

/// This block's control values.
struct Settings {
    size: f32,
    density: f32,
    pitch: f32,
    tilt: f32,
    pattern: usize,
    scatter: f32,
}

/// The continuous parameters, smoothed once per block.
struct Smooth {
    size: Smoothed,
    density: Smoothed,
    pitch: Smoothed,
    tilt: Smoothed,
    scatter: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            size: Smoothed::new(80.0),
            density: Smoothed::new(30.0),
            pitch: Smoothed::new(0.0),
            tilt: Smoothed::new(0.0),
            scatter: Smoothed::new(15.0),
            mix: Smoothed::new(1.0),
            output: Smoothed::new(1.0),
        };
        for x in [&mut s.size, &mut s.density, &mut s.pitch, &mut s.tilt, &mut s.scatter, &mut s.mix, &mut s.output] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn settings(&mut self, values: &ParamValues, frames: usize) -> Settings {
        self.size.set_target(values.get_f32(P_SIZE));
        self.density.set_target(values.get_f32(P_DENSITY));
        self.pitch.set_target(values.get_f32(P_PITCH));
        self.tilt.set_target(values.get_f32(P_TILT));
        self.scatter.set_target(values.get_f32(P_SCATTER));
        self.mix.set_target(values.get_f32(P_MIX) / 100.0);
        self.output.set_target(db_to_gain(values.get_f32(P_OUTPUT)));
        let size = self.size.advance(frames).clamp(5.0, 500.0) * 0.001;
        let density = self.density.advance(frames).clamp(1.0, 200.0);
        let pitch = 2f32.powf(self.pitch.advance(frames).clamp(-24.0, 24.0) / 12.0);
        let tilt = self.tilt.advance(frames).clamp(-100.0, 100.0);
        let scatter = self.scatter.advance(frames).clamp(0.0, 100.0) / 100.0;
        self.mix.advance(frames);
        self.output.advance(frames);
        Settings {
            size,
            density,
            pitch,
            tilt,
            pattern: (values.get(P_PATTERN).round().max(0.0) as usize).min(PATTERN_NAMES.len() - 1),
            scatter,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_core::buffer::PlanarBuffer;

    const RATE: f32 = 48_000.0;
    const BLOCK: usize = 256;

    fn constellation() -> (GrainConstellation, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (GrainConstellation::new(RATE, BLOCK, 2, values.clone()), values)
    }

    fn run(e: &mut GrainConstellation, left: &[f32], right: &[f32]) -> (Vec<f32>, Vec<f32>) {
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
            e.process(BusIo::new(&sends, 0, &mut rets, 0, 2)).unwrap();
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

    fn sine(hz: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (std::f32::consts::TAU * hz * i as f32 / RATE).sin()).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn crossing_hz(x: &[f32]) -> f32 {
        let crossings = x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        crossings as f32 * RATE / x.len() as f32
    }

    #[test]
    fn the_patterns_place_grains_in_orderly_shapes() {
        for i in 0..=100 {
            let p = i as f32 / 100.0;
            let (ring_pan, ring_tilt) = pattern_pos(0, p);
            assert!((ring_pan * ring_pan + ring_tilt * ring_tilt - 1.0).abs() < 1.0e-3, "the ring is a circle");
            let (line_pan, line_tilt) = pattern_pos(1, p);
            assert!(
                (line_pan - (2.0 * p - 1.0)).abs() < 1.0e-6 && (line_tilt - line_pan).abs() < 1.0e-6,
                "the line is straight"
            );
            let (spiral_pan, spiral_tilt) = pattern_pos(2, p);
            assert!((spiral_pan.hypot(spiral_tilt) - p).abs() < 1.0e-3, "the spiral grows with p");
        }
        // The star crosses the field more often than the ring.
        let crossings = |pattern: usize| {
            (1..1000)
                .filter(|i| {
                    let (a, _) = pattern_pos(pattern, (*i - 1) as f32 / 1000.0);
                    let (b, _) = pattern_pos(pattern, *i as f32 / 1000.0);
                    (a <= 0.0) != (b <= 0.0)
                })
                .count()
        };
        assert!(crossings(3) > crossings(0), "the star crosses more often");
    }

    #[test]
    fn the_pattern_spreads_grains_across_the_stereo_field() {
        let (mut e, values) = constellation();
        values.set(P_DENSITY, 10.0).unwrap();
        values.set(P_SIZE, 20.0).unwrap();
        values.set(P_SCATTER, 0.0).unwrap();
        let input = noise(48_000);
        let mut pans = Vec::new();
        for chunk in input.chunks(BLOCK) {
            let n = chunk.len();
            let mut sends = PlanarBuffer::new(2, n);
            let mut rets = PlanarBuffer::new(2, n);
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(chunk);
            sends.channel_mut(1).copy_from_slice(chunk);
            e.process(BusIo::new(&sends, 0, &mut rets, 0, 2)).unwrap();
            for grain in &e.grains {
                if grain.active {
                    pans.push(grain.pan);
                }
            }
        }
        assert!(pans.len() > 20, "grains were spawned: {}", pans.len());
        let min = pans.iter().fold(f32::MAX, |a, p| a.min(*p));
        let max = pans.iter().fold(f32::MIN, |a, p| a.max(*p));
        assert!(min < -0.3 && max > 0.3, "the ring spans the field: {min}..{max}");
        // And the two sides of the output actually differ.
        let (l, r) = run(&mut e, &input, &input);
        assert!(l.iter().zip(&r).any(|(a, b)| (a - b).abs() > 1.0e-3), "L and R are not the same signal");
    }

    #[test]
    fn density_sets_how_many_grains_sound() {
        // Count grains that are actually audible, not spawns: a spawn that
        // steals a slot does not add a voice.
        let audible = |density: f64| {
            let (mut e, values) = constellation();
            values.set(P_DENSITY, density).unwrap();
            let input = noise(24_000);
            let mut total = 0usize;
            let mut blocks = 0usize;
            for chunk in input.chunks(BLOCK) {
                let n = chunk.len();
                let mut sends = PlanarBuffer::new(2, n);
                let mut rets = PlanarBuffer::new(2, n);
                sends.set_frames(n);
                rets.set_frames(n);
                sends.channel_mut(0).copy_from_slice(chunk);
                sends.channel_mut(1).copy_from_slice(chunk);
                e.process(BusIo::new(&sends, 0, &mut rets, 0, 2)).unwrap();
                total += e.audible();
                blocks += 1;
            }
            total as f32 / blocks as f32
        };
        let sparse = audible(5.0);
        let dense = audible(100.0);
        assert!(dense > sparse * 5.0 + 1.0, "more density is more audible grains: {sparse} -> {dense}");
    }

    #[test]
    fn stealing_a_loud_grain_fades_it_instead_of_cutting_it() {
        let (mut e, _values) = constellation();
        // Every slot at its loudest point: a steal here would step the sum by
        // a whole grain.
        for g in &mut e.grains {
            *g = Grain {
                active: true,
                phase: 0.5,
                increment: 0.0,
                age: 0.0,
                rate: 1.0,
                pan: 0.0,
                lp: 0.0,
                coeff: 1.0,
                tilt: 0.0,
                amp: 0.1,
                fade: 1.0,
                fade_step: 0.0,
            };
        }
        let settings = Settings { size: 0.5, density: 200.0, pitch: 1.0, tilt: 0.0, pattern: 0, scatter: 0.0 };
        e.spawn_grain(&settings);
        let tail = e.tails.iter().find(|g| g.active).expect("the stolen grain keeps sounding in a tail");
        assert!(tail.fade > 0.9 && tail.fade_step > 0.0, "the stolen grain fades out");
        assert_eq!(e.grains.iter().filter(|g| g.active).count(), MAX_GRAINS, "the new grain took its slot");
    }

    #[test]
    fn a_full_pool_at_extreme_density_stays_click_free() {
        let (mut e, values) = constellation();
        for (p, v) in [(P_SIZE, 500.0), (P_DENSITY, 200.0), (P_SCATTER, 0.0)] {
            values.set(p, v).unwrap();
        }
        let input = sine(220.0, 48_000);
        let (l, r) = run(&mut e, &input, &input);
        // 500 ms at 200 grains/s wants 100 grains of overlap for 64 slots,
        // so every spawn after the first second steals.
        assert_eq!(e.grains.iter().filter(|g| g.active).count(), MAX_GRAINS, "the pool is full");
        let step = |x: &[f32]| x[24_000..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(step(&l) < 0.08 && step(&r) < 0.08, "no click on steal: {} / {}", step(&l), step(&r));
    }

    #[test]
    fn pitch_sets_the_grain_playback_rate() {
        let (mut e, values) = constellation();
        values.set(P_PITCH, 12.0).unwrap();
        values.set(P_SCATTER, 0.0).unwrap();
        values.set(P_DENSITY, 60.0).unwrap();
        let input = sine(220.0, 48_000);
        let (l, r) = run(&mut e, &input, &input);
        let mono: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
        let hz = crossing_hz(&mono[8192..]);
        assert!((hz - 440.0).abs() < 60.0, "an octave up reads at twice the rate: {hz} Hz");
    }

    #[test]
    fn tilt_darkens_or_brightens_the_grains() {
        let band = |tilt: f64, lo: f32, hi: f32| {
            let (mut e, values) = constellation();
            values.set(P_TILT, tilt).unwrap();
            values.set(P_SCATTER, 0.0).unwrap();
            let input = noise(48_000);
            let (l, r) = run(&mut e, &input, &input);
            let mono: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
            let n = 2048;
            let mut fft = confluence_core::dsp::Fft::new(n);
            let mut buf = vec![0.0f32; n];
            let mut spec = vec![confluence_core::dsp::Complex::default(); n];
            let bin = |hz: f32| (hz * n as f32 / RATE) as usize;
            let mut total = 0.0;
            let mut chunks = 0;
            for chunk in mono[8192..].chunks_exact(n) {
                buf.copy_from_slice(chunk);
                fft.forward_real(&buf, &mut spec);
                total += (bin(lo)..bin(hi)).map(|k| spec[k].norm_sqr()).sum::<f32>();
                chunks += 1;
            }
            total / chunks.max(1) as f32
        };
        let dark_low = band(-100.0, 200.0, 800.0);
        let dark_high = band(-100.0, 6_000.0, 12_000.0);
        let bright_low = band(100.0, 200.0, 800.0);
        let bright_high = band(100.0, 6_000.0, 12_000.0);
        let dark_ratio = dark_low / dark_high.max(1.0e-9);
        let bright_ratio = bright_low / bright_high.max(1.0e-9);
        assert!(bright_high > dark_high * 3.0, "a bright tilt keeps the highs: {dark_high} vs {bright_high}");
        assert!(dark_ratio > bright_ratio * 5.0, "and a dark tilt leans the other way: {dark_ratio} vs {bright_ratio}");
    }

    #[test]
    fn extreme_settings_stay_bounded_and_finite() {
        let (mut e, values) = constellation();
        for (p, v) in [
            (P_SIZE, 500.0),
            (P_DENSITY, 200.0),
            (P_PITCH, 24.0),
            (P_TILT, 100.0),
            (P_PATTERN, 3.0),
            (P_SCATTER, 100.0),
            (P_MIX, 100.0),
            (P_OUTPUT, 12.0),
        ] {
            values.set(p, v).unwrap();
        }
        let input = noise(48_000 * 2);
        let (l, r) = run(&mut e, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        let peak = l.iter().chain(&r).fold(0.0f32, |a, x| a.max(x.abs()));
        assert!(peak < 5.0, "peak {peak}");
        assert!(rms(&l[4096..]) > 0.001, "and it still sounds");
    }

    #[test]
    fn a_non_finite_input_does_not_poison_the_cloud() {
        let (mut e, _values) = constellation();
        let mut input = noise(24_000);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let (l, r) = run(&mut e, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        assert!(rms(&l[4096..]) > 0.0, "the cloud recovers");
    }

    #[test]
    fn state_round_trips_through_cfb2() {
        let (mut one, _p) = make(RATE as f64, BLOCK, 2);
        one.set_param(P_PATTERN, 2.0).unwrap();
        one.set_param(P_SIZE, 200.0).unwrap();
        one.set_param(P_PITCH, -7.0).unwrap();
        let state = one.save_state();
        assert_eq!(&state[..4], b"CFB2");
        let (mut two, _q) = make(RATE as f64, BLOCK, 2);
        two.load_state(&state).unwrap();
        assert_eq!(two.params(), one.params());
        assert!(two.load_state(b"junk").is_err());
    }
}
