//! A preallocated complex FFT (rustfft, already in the dependency graph
//! through rubato). The plan and its scratch buffer are made once, in
//! [`Fft::new`]; transforming never allocates.

pub use rustfft::num_complex::Complex;
use rustfft::{Fft as RustFft, FftPlanner};

/// A forward and inverse complex FFT of one fixed size.
pub struct Fft {
    size: usize,
    forward: std::sync::Arc<dyn RustFft<f32>>,
    inverse: std::sync::Arc<dyn RustFft<f32>>,
    scratch: Vec<Complex<f32>>,
}

impl Fft {
    /// Plans a transform of `size` points (rounded up to at least 1).
    pub fn new(size: usize) -> Self {
        let size = size.max(1);
        let mut planner = FftPlanner::new();
        let forward = planner.plan_fft_forward(size);
        let inverse = planner.plan_fft_inverse(size);
        let scratch =
            vec![Complex::default(); forward.get_inplace_scratch_len().max(inverse.get_inplace_scratch_len())];
        Fft { size, forward, inverse, scratch }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// The transform of `buf`, in place.
    pub fn forward(&mut self, buf: &mut [Complex<f32>]) {
        assert_eq!(buf.len(), self.size, "the buffer must be Fft::size() long");
        self.forward.process_with_scratch(buf, &mut self.scratch);
    }

    /// The (unnormalized: divide by `size`) inverse transform of `buf`, in place.
    pub fn inverse(&mut self, buf: &mut [Complex<f32>]) {
        assert_eq!(buf.len(), self.size, "the buffer must be Fft::size() long");
        self.inverse.process_with_scratch(buf, &mut self.scratch);
    }

    /// The transform of a real signal: `input` (of `size` samples) into `out`.
    pub fn forward_real(&mut self, input: &[f32], out: &mut [Complex<f32>]) {
        assert_eq!(input.len(), self.size, "the input must be Fft::size() long");
        assert_eq!(out.len(), self.size, "the output must be Fft::size() long");
        for (o, x) in out.iter_mut().zip(input) {
            *o = Complex::new(*x, 0.0);
        }
        self.forward(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bin's frequency in cycles per sample.
    fn bin_hz(k: usize, n: usize) -> f32 {
        k as f32 / n as f32
    }

    #[test]
    fn a_sine_lands_in_its_bin_and_comes_back() {
        const N: usize = 64;
        let mut fft = Fft::new(N);
        let k = 7;
        let input: Vec<f32> = (0..N).map(|n| (std::f32::consts::TAU * bin_hz(k, N) * n as f32).sin()).collect();
        let mut spec = vec![Complex::default(); N];
        fft.forward_real(&input, &mut spec);
        let peak = (0..=N / 2).max_by(|a, b| spec[*a].norm().total_cmp(&spec[*b].norm())).unwrap_or(0);
        assert_eq!(peak, k);
        let mut back = spec;
        fft.inverse(&mut back);
        let scale = 1.0 / N as f32;
        for (n, x) in input.iter().enumerate() {
            assert!((back[n].re * scale - x).abs() < 1.0e-5, "{n}: {} vs {x}", back[n].re * scale);
        }
    }

    #[test]
    fn a_non_power_of_two_size_works() {
        let mut fft = Fft::new(60);
        let mut buf = vec![Complex::new(0.0, 0.0); 60];
        buf[0] = Complex::new(1.0, 0.0);
        fft.forward(&mut buf);
        assert!(buf.iter().all(|c| (c.re - 1.0).abs() < 1.0e-5 && c.im.abs() < 1.0e-5));
    }
}
