//! Read-only audio taps: engine channels published to another program over the
//! shared-memory stream protocol (`confluence-shm`).
//!
//! A tap is opened on the control side, which publishes the stream and sends
//! its writing end to the audio thread through the mailbox. The audio thread
//! only copies samples into a preallocated ring; the stream is unmapped back on
//! the control side when the tap is removed. Taps are runtime-only and never
//! journaled.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use confluence_api::{TapCapacity, TapSource};
use confluence_core::buffer::PlanarBuffer;

/// A stream base name no other tap in this process uses. The engine's tap id
/// alone repeats across engines (tests run several in one process), and two
/// streams sharing a base name would replace each other's generation.
pub fn stream_name() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    format!("confluence-tap-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Most taps one engine can have at a time.
pub const MAX_TAPS: usize = 16;
/// Most channels one tap can carry.
pub const MAX_TAP_CHANNELS: u32 = 64;

/// Engine blocks a tap's ring holds unless its creator asks for another size.
pub const DEFAULT_RING_BLOCKS: usize = 4;
/// Most audio a tap's ring holds, in seconds: a client that falls further
/// behind than this is better off reconnecting than catching up.
pub const MAX_TAP_SECONDS: f64 = 2.0;
/// Most frames any stream ring can hold (the shared-memory layout's cap).
const MAX_RING_FRAMES: usize = 1 << 20;

/// Frames a tap ring holds for `capacity`: whole engine blocks, at least one
/// and at most [`MAX_TAP_SECONDS`] of audio (and the stream layout's cap).
pub fn ring_frames(capacity: TapCapacity, sample_rate: f64, block: usize) -> u32 {
    let block = block.max(1);
    let asked = match capacity {
        TapCapacity::Frames(frames) => frames as usize,
        TapCapacity::Millis(ms) => (f64::from(ms) / 1000.0 * sample_rate).round() as usize,
    };
    let max = ((sample_rate * MAX_TAP_SECONDS) as usize).min(MAX_RING_FRAMES);
    let max_blocks = (max / block).max(1);
    let blocks = asked.min(max).div_ceil(block).clamp(1, max_blocks);
    (blocks * block) as u32
}

/// What the control side asks a tap for.
pub struct TapRequest {
    pub id: u32,
    pub source: TapSource,
    pub first: usize,
    pub channels: usize,
    /// Shared-memory base name, also given to the client in `TapInfo`.
    pub name: String,
    /// Frames the ring holds (see [`ring_frames`]).
    pub capacity_frames: u32,
}

/// What the control side shares with a tap's audio thread.
pub struct TapShared {
    /// Set by the audio side while a client is attached.
    pub attached: Arc<AtomicBool>,
    /// Engine blocks the audio side could not write: the ring was full.
    pub dropped: Arc<AtomicU64>,
}

/// The audio thread's end of a tap.
pub trait TapSide: Send {
    fn id(&self) -> u32;
    /// Copies this block into the stream, or drops it (and counts it) when the
    /// client is behind. Real-time safe.
    fn write(&mut self, inputs: &PlanarBuffer, outputs: &PlanarBuffer);
}

/// Opens tap `req`: its audio-thread end, and the counters it shares with the
/// control side.
pub fn open(req: TapRequest, sample_rate: f64, block: usize) -> Result<(Box<dyn TapSide>, TapShared), String> {
    #[cfg(windows)]
    {
        win::ShmTap::open(req, sample_rate, block)
    }
    #[cfg(not(windows))]
    {
        let _ = (req, sample_rate, block);
        Err("audio taps need Windows (shared-memory streams)".into())
    }
}

#[cfg(windows)]
mod win {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;

    use confluence_api::TapSource;
    use confluence_core::buffer::PlanarBuffer;
    use confluence_shm::ring::RingWriter;
    use confluence_shm::{Layout, Server};

    use super::{TapRequest, TapShared, TapSide};

    pub(super) struct ShmTap {
        id: u32,
        source: TapSource,
        first: usize,
        channels: usize,
        writer: RingWriter,
        // Declared after the ring end so it is dropped first.
        server: Server,
        attached: Arc<AtomicBool>,
        dropped: Arc<AtomicU64>,
    }

    impl ShmTap {
        pub(super) fn open(
            req: TapRequest,
            sample_rate: f64,
            block: usize,
        ) -> Result<(Box<dyn TapSide>, TapShared), String> {
            let layout = Layout {
                sample_rate,
                block: block as u32,
                to_client_channels: req.channels as u32,
                from_client_channels: 0,
                capacity_frames: req.capacity_frames,
            };
            let server = Server::create(&req.name, layout).map_err(|e| format!("tap {}: {e}", req.name))?;
            // SAFETY: the ends are stored next to `server` in `ShmTap`, with the
            // ring end declared before it so it is dropped first; taken once.
            let (writer, _reader) = unsafe { server.ends() };
            let attached = Arc::new(AtomicBool::new(false));
            let dropped = Arc::new(AtomicU64::new(0));
            let shared = TapShared { attached: attached.clone(), dropped: dropped.clone() };
            let tap = ShmTap {
                id: req.id,
                source: req.source,
                first: req.first,
                channels: req.channels,
                writer,
                server,
                attached,
                dropped,
            };
            Ok((Box::new(tap), shared))
        }
    }

    impl TapSide for ShmTap {
        fn id(&self) -> u32 {
            self.id
        }

        fn write(&mut self, inputs: &PlanarBuffer, outputs: &PlanarBuffer) {
            let h = self.server.header();
            h.server_heartbeat.fetch_add(1, Ordering::Release);
            // Nobody reading: do not fill the ring with audio it never takes.
            let attached = h.client_active.load(Ordering::Acquire) != 0;
            self.attached.store(attached, Ordering::Relaxed);
            if !attached {
                return;
            }
            let source = match self.source {
                TapSource::Inputs => inputs,
                TapSource::Outputs => outputs,
            };
            let have = source.channels().saturating_sub(self.first).min(self.channels);
            let frames = source.frames();
            let wrote =
                self.writer.write_frames(
                    frames,
                    |ch, f| {
                        if ch < have {
                            source.channel(self.first + ch)[f]
                        } else {
                            0.0
                        }
                    },
                );
            if wrote {
                self.server.wake_client();
            } else {
                // The client is behind: count the block and move on. The ring
                // keeps what it has, so the client catches up when it reads.
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}
