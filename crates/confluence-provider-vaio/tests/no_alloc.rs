//! Both rings' audio-thread sides never allocate.
#![cfg(all(windows, debug_assertions))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::Ordering;
use std::sync::Arc;

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use confluence_provider_vaio::{Reader, Region, Shape, VaioStats, Writer};

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

#[test]
fn reading_and_writing_a_block_does_not_allocate() {
    let region = Arc::new(Region::new(Shape::new(256, 8, 8).unwrap()).unwrap());
    let stats = Arc::new(VaioStats::default());
    let mut reader = Reader::new(region.clone(), stats.clone());
    let mut writer = Writer::new(region.clone(), stats);
    region.header().streaming.store(1, Ordering::Release);
    region.header().recording.store(1, Ordering::Release);
    let mut sum = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..8u64 {
            region.header().write_frames.store(block * 128, Ordering::Release); // dry every other block
            reader.read(256, |_, _, s| sum += s);
            writer.write(256, |ch, f| (ch * f) as f32 / 4096.0);
        }
    });
    assert_eq!(sum, 0.0);
    assert_eq!(region.header().record_written.load(Ordering::Acquire), 8 * 256);
}
