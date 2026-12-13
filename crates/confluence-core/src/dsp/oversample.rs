//! 2× oversampling around a nonlinear stage: upsample with a zero-stuff and a
//! halfband lowpass, run the nonlinearity at the higher rate, then lowpass and
//! decimate back. Filters and histories are allocated once, in
//! [`Oversampler2x::new`].

/// Taps of the halfband filter (odd, centred).
const TAPS: usize = 31;

/// A preallocated FIR history.
struct Fir {
    hist: Box<[f32]>,
    /// Index of the oldest sample.
    head: usize,
}

impl Fir {
    fn new() -> Self {
        Fir { hist: vec![0.0; TAPS].into_boxed_slice(), head: 0 }
    }

    fn push(&mut self, x: f32) {
        self.hist[self.head] = x;
        self.head = (self.head + 1) % TAPS;
    }

    /// The filter output for the history so far (newest sample first in `c`).
    fn dot(&self, c: &[f32]) -> f32 {
        let mut sum = 0.0f32;
        for (j, coeff) in c.iter().enumerate() {
            // j = 0 is the newest sample, just before `head`.
            let i = (self.head + TAPS - 1 - j) % TAPS;
            sum += self.hist[i] * coeff;
        }
        sum
    }
}

/// A 2× oversampler with a fixed halfband filter.
pub struct Oversampler2x {
    /// Newest-first impulse response.
    coeffs: Box<[f32]>,
    up: Fir,
    down: Fir,
}

impl Oversampler2x {
    pub fn new() -> Self {
        // Windowed sinc, cutoff a quarter of the oversampled rate (the base
        // Nyquist), normalized to unity gain at DC.
        let centre = (TAPS - 1) as f32 / 2.0;
        let mut c = vec![0.0f32; TAPS];
        let mut sum = 0.0f32;
        for (i, tap) in c.iter_mut().enumerate() {
            let t = i as f32 - centre;
            let x = 0.5 * t;
            let sinc =
                if x.abs() < 1.0e-6 { 1.0 } else { (std::f32::consts::PI * x).sin() / (std::f32::consts::PI * x) };
            let hann = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (TAPS - 1) as f32).cos();
            *tap = sinc * hann;
            sum += *tap;
        }
        for tap in &mut c {
            *tap /= sum;
        }
        // Reverse into newest-first order.
        c.reverse();
        Oversampler2x { coeffs: c.into_boxed_slice(), up: Fir::new(), down: Fir::new() }
    }

    /// `input` at the base rate into `out`, twice as many samples.
    pub fn upsample(&mut self, input: &[f32], out: &mut [f32]) {
        assert!(out.len() >= input.len() * 2, "the output must hold twice the input");
        for (n, &x) in input.iter().enumerate() {
            self.up.push(x);
            // Zero-stuffing halves the amplitude: the filter's output is
            // scaled back by two.
            out[2 * n] = 2.0 * self.up.dot(&self.coeffs);
            self.up.push(0.0);
            out[2 * n + 1] = 2.0 * self.up.dot(&self.coeffs);
        }
    }

    /// `input` at twice the base rate into `out`, half as many samples.
    pub fn downsample(&mut self, input: &[f32], out: &mut [f32]) {
        assert!(out.len() >= input.len() / 2, "the output must hold half the input");
        for (n, &x) in input.iter().enumerate() {
            self.down.push(x);
            if n % 2 == 0 {
                out[n / 2] = self.down.dot(&self.coeffs);
            }
        }
    }
}

impl Default for Oversampler2x {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(n: usize, hz: f32, rate: f32) -> Vec<f32> {
        (0..n).map(|i| (std::f32::consts::TAU * hz * i as f32 / rate).sin()).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// Zero crossings per sample: a sine's frequency in cycles per sample.
    fn crossings(x: &[f32]) -> f32 {
        x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f32 / x.len() as f32
    }

    #[test]
    fn a_sine_keeps_its_frequency_up_and_back() {
        let input = sine(4096, 1000.0, 48_000.0);
        let mut up = vec![0.0; input.len() * 2];
        let mut down = vec![0.0; input.len()];
        let mut os = Oversampler2x::new();
        os.upsample(&input, &mut up);
        // `up` runs at twice the rate: the same 1 kHz is half the cycles per sample.
        let up_want = 1000.0 / 96_000.0;
        assert!((crossings(&up) - up_want).abs() < 1.0e-3, "{} vs {up_want}", crossings(&up));
        os.downsample(&up, &mut down);
        // Ignore the filter's start-up transient.
        let (tail_in, tail_out) = (&input[512..], &down[512..]);
        assert!((rms(tail_out) / rms(tail_in) - 1.0).abs() < 0.05, "{}", rms(tail_out) / rms(tail_in));
        let down_want = 1000.0 / 48_000.0;
        assert!((crossings(tail_out) - down_want).abs() < 1.0e-3, "{} vs {down_want}", crossings(tail_out));
    }

    #[test]
    fn dc_passes_with_unity_gain() {
        let input = vec![1.0f32; 1024];
        let mut up = vec![0.0; 2048];
        let mut down = vec![0.0; 1024];
        let mut os = Oversampler2x::new();
        os.upsample(&input, &mut up);
        os.downsample(&up, &mut down);
        assert!((down[512] - 1.0).abs() < 1.0e-3, "{}", down[512]);
    }
}
