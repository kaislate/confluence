//! The shared region: header, playback ring, recording ring. Page-aligned and committed up
//! front; the driver locks these pages while the attach request is pending.

use windows::Win32::System::Memory::{VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE};

use crate::abi::{Header, BYTES_PER_SAMPLE, HEADER_BYTES, MAGIC, VERSION, VERSION_1};
use crate::{Shape, VaioError};

pub struct Region {
    ptr: *mut u8,
    len: usize,
    shape: Shape,
}

// SAFETY: the region is plain memory; all shared fields are atomics, and the
// samples are only accessed through raw volatile reads and writes: the
// playback ring is written by the driver and read by the one reader, the
// recording ring the other way round.
unsafe impl Send for Region {}
unsafe impl Sync for Region {}

impl Region {
    pub fn new(shape: Shape) -> Result<Region, VaioError> {
        let len = HEADER_BYTES
            + (shape.capacity as usize * shape.playback + shape.record_capacity as usize * shape.recording)
                * BYTES_PER_SAMPLE;
        // SAFETY: plain allocation; checked for null below.
        let ptr = unsafe { VirtualAlloc(None, len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) }.cast::<u8>();
        if ptr.is_null() {
            return Err(VaioError::Io("could not allocate the VAIO ring".into()));
        }
        // SAFETY: freshly committed, zeroed, page-aligned and at least a Header long.
        unsafe {
            let h = ptr.cast::<Header>();
            (*h).magic = MAGIC;
            (*h).version = if shape.is_version_1() { VERSION_1 } else { VERSION };
            (*h).capacity_frames = shape.capacity;
            (*h).target_frames = shape.target;
            if !shape.is_version_1() {
                (*h).playback_channels = shape.playback as u32;
                (*h).record_channels = shape.recording as u32;
                (*h).record_capacity = shape.record_capacity;
            }
        }
        Ok(Region { ptr, len, shape })
    }

    pub fn header(&self) -> &Header {
        // SAFETY: valid for the region's lifetime; see `new`.
        unsafe { &*self.ptr.cast::<Header>() }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn shape(&self) -> Shape {
        self.shape
    }

    /// For the attach request's output buffer.
    pub fn as_mut_ptr(&self) -> *mut u8 {
        self.ptr
    }

    fn sample_ptr(&self, start: usize, capacity: u32, channels: usize, frame: u64, channel: usize) -> *mut i32 {
        assert!(channel < channels);
        let at = (frame % u64::from(capacity)) as usize * channels + channel;
        // SAFETY: `start` is one of the two rings' offsets, and `at` is inside
        // that ring (checked above), so inside the allocation.
        unsafe { self.ptr.add(start + at * BYTES_PER_SAMPLE).cast::<i32>() }
    }

    fn playback_ptr(&self, frame: u64, channel: usize) -> *mut i32 {
        self.sample_ptr(HEADER_BYTES, self.shape.capacity, self.shape.playback, frame, channel)
    }

    fn record_ptr(&self, frame: u64, channel: usize) -> *mut i32 {
        let start = HEADER_BYTES + self.shape.capacity as usize * self.shape.playback * BYTES_PER_SAMPLE;
        self.sample_ptr(start, self.shape.record_capacity, self.shape.recording, frame, channel)
    }

    /// Channel `channel` of the playback ring's frame `frame` (modulo capacity).
    pub fn playback(&self, frame: u64, channel: usize) -> i32 {
        // SAFETY: inside the region and aligned. The driver never writes frames
        // the reader may read (it stays within `target` of its position).
        unsafe { self.playback_ptr(frame, channel).read_volatile() }
    }

    /// Puts a sample in the playback ring, as the driver (or a test) does.
    pub fn set_playback(&self, frame: u64, channel: usize, sample: i32) {
        // SAFETY: as above.
        unsafe { self.playback_ptr(frame, channel).write_volatile(sample) }
    }

    /// Channel `channel` of the recording ring's frame `frame`, as the driver
    /// (or a test) reads it.
    pub fn record(&self, frame: u64, channel: usize) -> i32 {
        // SAFETY: as above.
        unsafe { self.record_ptr(frame, channel).read_volatile() }
    }

    /// Puts a sample in the recording ring.
    pub fn set_record(&self, frame: u64, channel: usize, sample: i32) {
        // SAFETY: as above. The driver drops out of the way when the writer
        // gets half a ring ahead of it.
        unsafe { self.record_ptr(frame, channel).write_volatile(sample) }
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: allocated in `new`; the attach thread (the only other owner)
        // holds an Arc, so this runs only after its request has completed.
        let _ = unsafe { VirtualFree(self.ptr.cast(), 0, MEM_RELEASE) };
    }
}
