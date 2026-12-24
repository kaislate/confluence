//! Engine side of VAIO, the virtual Windows playback and recording endpoints.
//!
//! What apps play to "Confluence VAIO" arrives here as a strict slot's inputs,
//! on the engine's clock: the driver advances the endpoint only as fast as
//! this side takes audio out of the shared ring. What the slot's outputs carry
//! is what apps record from it, on the same clock.
#![cfg(windows)]

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

use confluence_core::buffer::PlanarBuffer;

pub mod abi;
mod attach;
mod reader;
mod region;
mod writer;

pub use abi::{CHANNELS, MAX_CHANNELS};
pub use reader::Reader;
pub use region::Region;
pub use writer::Writer;

/// Frames queued beyond one engine block, so the driver's 1 ms refill and
/// DPC jitter never starve the engine (4 ms at 48 kHz).
pub const TARGET_MARGIN_FRAMES: u32 = 192;

#[derive(Debug, Default)]
pub struct VaioStats {
    /// Engine blocks with too little audio while an app was playing.
    pub underruns: AtomicU64,
    /// The driver holds this engine's region.
    pub attached: AtomicBool,
    /// An app stream is playing to the endpoint.
    pub streaming: AtomicBool,
    /// An app is recording from it.
    pub recording: AtomicBool,
    /// Times a recording fell too far behind the engine and lost audio.
    pub overruns: AtomicU64,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum VaioError {
    #[error("VAIO runs at 48 kHz, but the engine runs at {0} Hz")]
    Rate(f64),
    #[error("an engine block of {0} frames does not fit VAIO's ring (1-8192)")]
    Block(usize),
    #[error("VAIO carries 2-{MAX_CHANNELS} playback and 0-{MAX_CHANNELS} recording channels, not {0} and {1}")]
    Channels(usize, usize),
    #[error("the Confluence VAIO driver is not installed")]
    NotInstalled,
    #[error("Confluence VAIO is already in use by another engine (or this account may not open it)")]
    InUse,
    #[error("the Confluence VAIO driver refused the engine's ring")]
    Rejected,
    #[error("VAIO: {0}")]
    Io(String),
}

pub fn check_rate(sample_rate: f64) -> Result<(), VaioError> {
    if (sample_rate - f64::from(abi::SAMPLE_RATE)).abs() < 0.5 {
        Ok(())
    } else {
        Err(VaioError::Rate(sample_rate))
    }
}

/// The shared region's shape: both rings' frames and channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Playback ring frames.
    pub capacity: u32,
    /// Most frames the driver queues in it.
    pub target: u32,
    /// Playback channels.
    pub playback: usize,
    /// Recording channels (0 = no recording side).
    pub recording: usize,
    /// Recording ring frames.
    pub record_capacity: u32,
}

impl Shape {
    /// The target is one engine block plus the margin, and the
    /// capacity at least twice that. The recording ring is twice as long
    /// again: the driver lets the engine get half a ring ahead of it.
    pub fn new(block: usize, playback: usize, recording: usize) -> Result<Shape, VaioError> {
        if !(CHANNELS..=MAX_CHANNELS).contains(&playback) || recording > MAX_CHANNELS {
            return Err(VaioError::Channels(playback, recording));
        }
        if block == 0 || block > 8192 {
            return Err(VaioError::Block(block));
        }
        let target = block as u32 + TARGET_MARGIN_FRAMES;
        let capacity = (target * 2).next_power_of_two().max(abi::MIN_CAPACITY);
        let record_capacity = if recording == 0 { 0 } else { capacity * 2 };
        if capacity.max(record_capacity) > abi::MAX_CAPACITY {
            return Err(VaioError::Block(block));
        }
        Ok(Shape { capacity, target, playback, recording, record_capacity })
    }

    /// The same for a driver from before the recording side: stereo playback only.
    pub fn version_1(self) -> Shape {
        Shape { playback: CHANNELS, recording: 0, record_capacity: 0, ..self }
    }

    /// Whether version 1 of the layout can express it.
    pub fn is_version_1(&self) -> bool {
        self.playback == CHANNELS && self.recording == 0
    }
}

/// Whether the driver's control device exists (it does not open it).
pub fn installed() -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
    let mut buf = [0u16; 512];
    // SAFETY: valid name and buffer.
    unsafe { QueryDosDeviceW(&HSTRING::from(abi::DOS_NAME), Some(&mut buf)) != 0 }
}

/// The engine's end of the VAIO endpoints. Dropping it detaches the driver,
/// which keeps them running on their own clock, on silence.
pub struct VaioSlot {
    reader: Reader,
    writer: Writer,
    shape: Shape,
    block: usize,
    stats: Arc<VaioStats>,
    // Dropped last: cancels the request and waits for it before the region can go.
    _attachment: attach::Attachment,
}

impl VaioSlot {
    /// Attaches with `playback` channels from apps and `recording` channels to
    /// them. A driver from before the recording side gives stereo playback
    /// only: see [`playback_channels`](Self::playback_channels).
    pub fn open(sample_rate: f64, block: usize, playback: usize, recording: usize) -> Result<VaioSlot, VaioError> {
        check_rate(sample_rate)?;
        let shape = Shape::new(block, playback, recording)?;
        match Self::attach(shape, block) {
            // An older driver does not know version 2.
            Err(VaioError::Rejected) if !shape.is_version_1() => Self::attach(shape.version_1(), block),
            other => other,
        }
    }

    fn attach(shape: Shape, block: usize) -> Result<VaioSlot, VaioError> {
        let region = Arc::new(Region::new(shape)?);
        let stats = Arc::new(VaioStats::default());
        let attachment = attach::Attachment::start(region.clone(), stats.clone())?;
        Ok(VaioSlot {
            reader: Reader::new(region.clone(), stats.clone()),
            writer: Writer::new(region, stats.clone()),
            shape,
            block,
            stats,
            _attachment: attachment,
        })
    }

    pub fn stats(&self) -> Arc<VaioStats> {
        self.stats.clone()
    }

    /// Channels received from apps (the engine's inputs).
    pub fn playback_channels(&self) -> usize {
        self.shape.playback
    }

    /// Channels apps record (the engine's outputs); 0 with an older driver.
    pub fn recording_channels(&self) -> usize {
        self.shape.recording
    }

    /// Before routing: writes what apps played into the engine inputs from
    /// `first_channel`, or silence. Real-time safe.
    pub fn receive(&mut self, inputs: &mut PlanarBuffer, first_channel: usize) {
        let block = self.block.min(inputs.frames());
        if !self.reader.read(block, |ch, f, s| inputs.channel_mut(first_channel + ch)[f] = s) {
            for ch in 0..self.shape.playback {
                inputs.channel_mut(first_channel + ch)[..block].fill(0.0);
            }
        }
    }

    /// After routing: hands the engine outputs from `first_channel` to the app
    /// that records. Real-time safe.
    pub fn send(&mut self, outputs: &PlanarBuffer, first_channel: usize) {
        let block = self.block.min(outputs.frames());
        self.writer.write(block, |ch, f| outputs.channel(first_channel + ch)[f]);
    }
}
