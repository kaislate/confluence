//! Shared DSP building blocks for Confluence's processors: smoothed
//! parameters, preallocated delay lines, an FFT helper, 2× oversampling and
//! denormal guards.
//!
//! They live here, in the OS-independent DSP core, rather than in the engine
//! or the built-in effects: both run them (a bus's plugin and a built-in
//! effect are the same `Processor`), as do the resampling bridges, and none of
//! this needs a platform, a device or the control API. Everything is
//! preallocated at construction and safe to call on the audio thread: no
//! `process` path allocates, locks or frees.

pub mod delay;
pub mod denormal;
pub mod fft;
pub mod oversample;
pub mod smooth;

pub use delay::DelayLine;
pub use denormal::flush_denormal;
pub use fft::{Complex, Fft};
pub use oversample::Oversampler2x;
pub use smooth::Smoothed;
