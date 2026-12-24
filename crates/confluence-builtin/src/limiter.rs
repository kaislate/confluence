//! LIMITER: a lookahead brickwall. Nothing leaves it above the ceiling.
//!
//! The signal is delayed by the lookahead while the detector reads ahead: the
//! gain each sample needs is held (as a sliding minimum) for as long as that
//! sample is on its way, released slowly, then averaged over the lookahead.
//! Every value in the average already allows for the sample leaving the delay,
//! so the gain has fully arrived, along a smooth ramp, exactly when the peak
//! does: no overshoot, and no clipping to hide one. One gain drives every
//! channel. A last clamp only covers rounding, and the moment a lowered ceiling
//! catches samples already in the delay.

use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, DelayLine, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{clean, db_to_gain, time_coeff};
use crate::EffectInfo;

pub(crate) const NAME: &str = "limiter";
const DISPLAY: &str = "Limiter";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str = "A lookahead brickwall limiter: drive it as hard as you like, no sample passes the ceiling";

// Parameter ids, in the order PARAMS lists them.
const P_DRIVE: u32 = 0;
const P_CEILING: u32 = 1;
const P_RELEASE: u32 = 2;

pub(crate) const PARAMS: &[ParamSpec] = &[
    // Gain into the ceiling: louder, never higher.
    ParamSpec::new(P_DRIVE, "Drive", 0.0, 24.0, 0.0).unit("dB"),
    // The highest sample that comes out.
    ParamSpec::new(P_CEILING, "Ceiling", -24.0, 0.0, -1.0).unit("dB"),
    ParamSpec::new(P_RELEASE, "Release", 1.0, 1_000.0, 100.0).unit("ms"),
];

/// How far ahead it looks.
const LOOKAHEAD_S: f64 = 0.002;

fn latency(rate: f64) -> u32 {
    let rate = if rate > 0.0 { rate } else { 48_000.0 };
    (LOOKAHEAD_S * rate).round().max(1.0) as u32
}

pub(crate) const LIMITER: EffectInfo = EffectInfo {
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
    let effect = Limiter::new(rate, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The smallest of the last `span` values, in constant time on average: a ring
/// of rising candidates, each dropped once a smaller one follows it.
struct SlidingMin {
    values: Box<[(u64, f32)]>,
    head: usize,
    len: usize,
    span: u64,
    now: u64,
}

impl SlidingMin {
    fn new(span: usize) -> Self {
        SlidingMin { values: vec![(0, 1.0); span + 1].into_boxed_slice(), head: 0, len: 0, span: span as u64, now: 0 }
    }

    fn push(&mut self, x: f32) -> f32 {
        let cap = self.values.len();
        while self.len > 0 && self.values[(self.head + self.len - 1) % cap].1 >= x {
            self.len -= 1;
        }
        self.values[(self.head + self.len) % cap] = (self.now, x);
        self.len += 1;
        while self.values[self.head].0 + self.span <= self.now {
            self.head = (self.head + 1) % cap;
            self.len -= 1;
        }
        self.now += 1;
        self.values[self.head].1
    }
}

/// The mean of the last `span` values. The sum is replaced by a freshly added
/// one every lap, so rounding never builds up.
struct Average {
    ring: Box<[f32]>,
    pos: usize,
    sum: f64,
    fresh: f64,
}

impl Average {
    fn new(span: usize) -> Self {
        Average { ring: vec![1.0; span].into_boxed_slice(), pos: 0, sum: span as f64, fresh: 0.0 }
    }

    fn push(&mut self, x: f32) -> f32 {
        self.sum += x as f64 - self.ring[self.pos] as f64;
        self.fresh += x as f64;
        self.ring[self.pos] = x;
        self.pos += 1;
        if self.pos == self.ring.len() {
            self.pos = 0;
            self.sum = self.fresh;
            self.fresh = 0.0;
        }
        (self.sum / self.ring.len() as f64) as f32
    }
}

/// Turns the gain each arriving sample needs into the gain for the sample
/// leaving the delay.
struct Lookahead {
    least: SlidingMin,
    average: Average,
    env: f32,
}

impl Lookahead {
    fn new(delay: usize) -> Self {
        // The leaving sample and every one behind it must be covered.
        Lookahead { least: SlidingMin::new(delay + 1), average: Average::new(delay + 1), env: 1.0 }
    }

    fn step(&mut self, need: f32, release: f32) -> f32 {
        let least = self.least.push(need);
        // Down at once (the average makes the ramp), back up slowly.
        self.env = least.min(self.env + (least - self.env) * release);
        self.average.push(self.env)
    }
}

/// The effect itself: a delay per channel under one shared gain.
pub struct Limiter {
    rate: f32,
    delay: usize,
    values: Arc<ParamValues>,
    drive: Smoothed,
    lookahead: Lookahead,
    lines: Vec<DelayLine>,
}

impl Limiter {
    fn new(rate: f64, channels: usize, values: Arc<ParamValues>) -> Self {
        let delay = latency(rate) as usize;
        let rate = if rate > 0.0 { rate as f32 } else { 48_000.0 };
        let mut drive = Smoothed::new(1.0);
        drive.set_time(20.0, rate);
        Limiter {
            rate,
            delay,
            values,
            drive,
            lookahead: Lookahead::new(delay),
            lines: (0..channels.max(1)).map(|_| DelayLine::new(delay + 1)).collect(),
        }
    }
}

impl Processor for Limiter {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        self.drive.set_target(db_to_gain(self.values.get_f32(P_DRIVE)));
        // The ceiling needs no smoothing of its own: the lookahead ramps to it.
        let ceiling = db_to_gain(self.values.get_f32(P_CEILING));
        let release = time_coeff(self.values.get_f32(P_RELEASE), self.rate);
        let channels = io.channels().min(self.lines.len());
        for n in 0..io.frames() {
            let drive = self.drive.step();
            let mut peak = 0.0f32;
            for (c, line) in self.lines.iter_mut().enumerate().take(channels) {
                let (send, ret) = io.split(c);
                let x = clean(send[n]) * drive;
                peak = peak.max(x.abs());
                ret[n] = line.delay(x, self.delay);
            }
            let need = if peak > ceiling { ceiling / peak } else { 1.0 };
            let gain = self.lookahead.step(need, release);
            for c in 0..channels {
                let out = &mut io.ret(c)[n];
                *out = flush_denormal((*out * gain).clamp(-ceiling, ceiling));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    fn limiter(channels: usize, settings: &[(u32, f64)]) -> (Limiter, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        set(&values, settings);
        (Limiter::new(RATE as f64, channels, values.clone()), values)
    }

    /// Bursts, spikes and steps at wildly different levels.
    fn rough(n: usize) -> Vec<f32> {
        let level = noise(n / 100 + 1);
        noise(n).iter().enumerate().map(|(i, x)| x * db_to_gain(level[i / 100] * 40.0 - 10.0)).collect()
    }

    #[test]
    fn no_sample_ever_passes_the_ceiling() {
        for (ceiling, drive, release) in [(-1.0, 0.0, 100.0), (-6.0, 24.0, 1.0), (0.0, 12.0, 1_000.0)] {
            let (mut e, _values) = limiter(2, &[(P_CEILING, ceiling), (P_DRIVE, drive), (P_RELEASE, release)]);
            let input = rough(96_000);
            let out = run(&mut e, &[input.clone(), sine(50.0, 8.0, 96_000)], BLOCK);
            let top = peak(&out[0]).max(peak(&out[1]));
            println!("ceiling {ceiling} dB, drive {drive} dB: peak {:.4} dB", db(top));
            assert!(top <= db_to_gain(ceiling as f32), "{top} over {ceiling} dB");
        }
    }

    /// The gain alone holds the ceiling: the final clamp has nothing to do.
    #[test]
    fn the_lookahead_arrives_in_time_without_the_clamp() {
        let delay = 96;
        let mut l = Lookahead::new(delay);
        let mut line = DelayLine::new(delay + 1);
        let mut worst = 0.0f32;
        for x in rough(200_000) {
            let need = if x.abs() > 1.0 { 1.0 / x.abs() } else { 1.0 };
            let gain = l.step(need, 0.01);
            worst = worst.max((line.delay(x, delay) * gain).abs());
        }
        println!("the highest sample before the clamp: {worst}");
        assert!(worst <= 1.0 + 1.0e-5, "{worst}");
    }

    #[test]
    fn a_lowered_ceiling_holds_from_the_next_block() {
        let (mut e, values) = limiter(1, &[(P_DRIVE, 12.0), (P_CEILING, 0.0)]);
        run_mono(&mut e, &noise(9_600));
        values.set(P_CEILING, -12.0).unwrap();
        assert!(peak(&run_mono(&mut e, &noise(9_600))) <= db_to_gain(-12.0));
    }

    #[test]
    fn under_the_ceiling_it_is_only_the_delay_it_reports() {
        let (mut e, _values) = limiter(1, &[]);
        let input: Vec<f32> = noise(9_600).iter().map(|x| x * 0.8).collect();
        let out = run_mono(&mut e, &input);
        let d = latency(RATE as f64) as usize;
        assert_eq!(d, 96);
        assert_eq!(out[d..], input[..input.len() - d]);
        assert_eq!(create_latency(), 96);
    }

    fn create_latency() -> u32 {
        make(RATE as f64, BLOCK, 2).0.latency()
    }

    /// A tone driven 12 dB over comes out clean at the ceiling, not clipped.
    #[test]
    fn a_steady_tone_is_turned_down_not_clipped() {
        let (mut e, _values) = limiter(1, &[(P_DRIVE, 12.0), (P_CEILING, -6.0), (P_RELEASE, 1_000.0)]);
        let out = run_mono(&mut e, &sine(1_000.0, 1.0, 48_000));
        let late = &out[24_000..];
        let (first, third) = (db(tone(late, 1_000.0, RATE)), db(tone(late, 3_000.0, RATE)));
        println!("1 kHz at {first:.2} dB, its third harmonic at {third:.1} dB");
        assert!((first + 6.0).abs() < 0.2, "{first}");
        assert!(third < first - 60.0, "{third}");
    }

    #[test]
    fn it_holds_the_audio_thread_rules() {
        holds_the_rules(make, &[(P_DRIVE, 24.0), (P_CEILING, -3.0), (P_RELEASE, 1.0)], 0.71);
        holds_the_rules(make, &[(P_CEILING, 0.0)], 1.0001);
        state_round_trips(make, &[(P_DRIVE, 6.0), (P_CEILING, -2.0)]);
    }
}
