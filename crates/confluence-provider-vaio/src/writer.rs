//! The audio thread's side of the recording ring: what apps record from VAIO.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::region::Region;
use crate::VaioStats;

/// Float to 32-bit signed PCM. The cast clips beyond full scale (and makes NaN silence).
fn f32_to_pcm(s: f32) -> i32 {
    (s * 2_147_483_648.0) as i32
}

pub struct Writer {
    region: Arc<Region>,
    stats: Arc<VaioStats>,
    /// Frames queued, ever (the engine owns `record_written`).
    written: u64,
}

impl Writer {
    pub fn new(region: Arc<Region>, stats: Arc<VaioStats>) -> Self {
        Writer { region, stats, written: 0 }
    }

    /// Queues `block` frames of `sample(channel, frame)` while an app records;
    /// otherwise nothing, so an app that starts hears nothing old. It never
    /// waits for the driver, which drops what it is too late for. Real-time safe.
    pub fn write(&mut self, block: usize, sample: impl Fn(usize, usize) -> f32) {
        let shape = self.region.shape();
        if shape.recording == 0 {
            return;
        }
        let h = self.region.header();
        let recording = h.recording.load(Ordering::Acquire) != 0;
        self.stats.recording.store(recording, Ordering::Relaxed);
        self.stats.overruns.store(h.record_skips.load(Ordering::Relaxed), Ordering::Relaxed);
        if !recording {
            return;
        }
        for f in 0..block {
            for ch in 0..shape.recording {
                self.region.set_record(self.written + f as u64, ch, f32_to_pcm(sample(ch, f)));
            }
        }
        self.written += block as u64;
        h.record_written.store(self.written, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_scale_clips_and_nan_is_silence() {
        assert_eq!(f32_to_pcm(0.5), 1 << 30);
        assert_eq!(f32_to_pcm(-1.0), i32::MIN);
        assert_eq!(f32_to_pcm(1.0), i32::MAX);
        assert_eq!(f32_to_pcm(7.0), i32::MAX);
        assert_eq!(f32_to_pcm(f32::NEG_INFINITY), i32::MIN);
        assert_eq!(f32_to_pcm(f32::NAN), 0);
    }
}
