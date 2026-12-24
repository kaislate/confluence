//! 4× oversampling around a saturator, a sample at a time: two linear-phase
//! halfband stages up, two down. The core's 2× helper is short and gentle;
//! distortion needs a steeper first stage (flat to 20 kHz at 48 kHz, about
//! 80 dB down past the fold) and the extra octave. The whole round trip is a
//! whole number of samples, so a dry path can be lined up exactly.

/// The first (base ↔ 2×) stage: 63 taps.
const STEEP: usize = 15;
/// The second (2× ↔ 4×) stage works far from its band edge: 23 taps.
const GENTLE: usize = 5;

/// How many samples there are inside [`Oversampler4x::run`] for each outside.
pub(crate) const FACTOR: usize = 4;

/// The round trip, in base-rate samples. The first stage takes its 31 centre
/// taps; the second takes 11 at twice the rate, padded by one to come out even.
pub(crate) const LATENCY: u32 = (2 * STEEP as u32 + 1) + (2 * GENTLE as u32 + 2) / 2;

/// A history whose newest-first window is always contiguous.
struct History {
    buf: Box<[f32]>,
    pos: usize,
    len: usize,
}

impl History {
    fn new(len: usize) -> Self {
        History { buf: vec![0.0; len * 2].into_boxed_slice(), pos: 0, len }
    }

    fn push(&mut self, x: f32) {
        self.pos = if self.pos == 0 { self.len - 1 } else { self.pos - 1 };
        self.buf[self.pos] = x;
        self.buf[self.pos + self.len] = x;
    }

    fn window(&self) -> &[f32] {
        &self.buf[self.pos..self.pos + self.len]
    }
}

/// A dot product in four lanes.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sum = [0.0f32; 4];
    for (a, b) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        for ((s, a), b) in sum.iter_mut().zip(a).zip(b) {
            *s += a * b;
        }
    }
    sum.iter().sum()
}

/// One halfband stage of `4k + 3` taps, both ways. Every other tap of a
/// halfband is zero except the centre (a half), so half of the outputs are
/// plain delays.
struct Halfband {
    k: usize,
    /// The non-zero taps beside the centre: `2k + 2` of them, summing to a half.
    taps: Box<[f32]>,
    up: History,
    down_even: History,
    down_odd: History,
}

impl Halfband {
    fn new(k: usize) -> Self {
        let count = 2 * k + 2;
        let centre = (2 * k + 1) as f64;
        // A Kaiser-windowed sinc, about 80 dB down in its stopband.
        let beta = 7.86;
        let mut taps: Vec<f64> = (0..count)
            .map(|i| {
                let t = 2.0 * i as f64 - centre;
                let x = std::f64::consts::PI * t * 0.5;
                let r = t / (centre + 1.0);
                x.sin() / x * bessel(beta * (1.0 - r * r).sqrt())
            })
            .collect();
        let sum: f64 = taps.iter().sum();
        for t in &mut taps {
            *t *= 0.5 / sum;
        }
        Halfband {
            k,
            taps: taps.iter().map(|t| *t as f32).collect(),
            up: History::new(count),
            down_even: History::new(count),
            down_odd: History::new(k + 1),
        }
    }

    fn up(&mut self, x: f32) -> [f32; 2] {
        self.up.push(x);
        let w = self.up.window();
        [2.0 * dot(&self.taps, w), w[self.k]]
    }

    fn down(&mut self, y: [f32; 2]) -> f32 {
        self.down_even.push(y[0]);
        let out = dot(&self.taps, self.down_even.window()) + 0.5 * self.down_odd.window()[self.k];
        self.down_odd.push(y[1]);
        out
    }
}

/// The modified Bessel function of order zero (the Kaiser window's shape).
fn bessel(x: f64) -> f64 {
    let (mut term, mut sum) = (1.0, 1.0);
    for n in 1..32 {
        let r = x / (2.0 * n as f64);
        term *= r * r;
        sum += term;
    }
    sum
}

/// A 4× oversampler for one channel.
pub(crate) struct Oversampler4x {
    outer: Halfband,
    inner: Halfband,
    /// The one-sample pad (at 2×) that makes the round trip a whole number.
    pad: f32,
}

impl Oversampler4x {
    pub(crate) fn new() -> Self {
        Oversampler4x { outer: Halfband::new(STEEP), inner: Halfband::new(GENTLE), pad: 0.0 }
    }

    /// Runs `f` on four samples at four times the rate for the one sample `x`,
    /// and returns the output of [`LATENCY`] samples ago.
    pub(crate) fn run(&mut self, x: f32, mut f: impl FnMut(f32) -> f32) -> f32 {
        let mut half = [0.0f32; 2];
        let up = self.outer.up(x);
        for (h, u) in half.iter_mut().zip(up) {
            let [a, b] = self.inner.up(u);
            *h = self.inner.down([f(a), f(b)]);
        }
        let out = self.outer.down([self.pad, half[0]]);
        self.pad = half[1];
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_round_trip_is_a_clean_whole_delay() {
        let mut os = Oversampler4x::new();
        for hz in [100.0f32, 1_000.0, 10_000.0, 19_000.0] {
            let sine = |n: usize| (std::f32::consts::TAU * hz * n as f32 / 48_000.0).sin();
            let mut worst = 0.0f32;
            for n in 0..4_096 {
                let y = os.run(sine(n), |x| x);
                if n > 200 {
                    worst = worst.max((y - sine(n - LATENCY as usize)).abs());
                }
            }
            assert!(worst < 2.0e-3, "{hz} Hz: off by {worst}");
        }
    }
}
