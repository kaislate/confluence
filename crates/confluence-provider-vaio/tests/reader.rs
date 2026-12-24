//! The engine's VAIO reader and writer against a fake driver on the region.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::Ordering;
use std::sync::Arc;

use confluence_provider_vaio::abi::{HEADER_BYTES, VERSION, VERSION_1};
use confluence_provider_vaio::{check_rate, Reader, Region, Shape, VaioError, VaioStats, Writer};

/// Does what the driver does: puts 32-bit PCM frames (n, -n) / 32768 in the
/// ring and bumps the write counter.
fn driver_writes(region: &Region, frames: u64) {
    let h = region.header();
    let start = h.write_frames.load(Ordering::Acquire);
    for n in start..start + frames {
        for ch in 0..region.shape().playback {
            let v = (n as i32 % 32768) << 16;
            region.set_playback(n, ch, if ch % 2 == 0 { v } else { -v });
        }
    }
    h.write_frames.store(start + frames, Ordering::Release);
}

fn setup(block: usize) -> (Arc<Region>, Reader, Arc<VaioStats>) {
    let region = Arc::new(Region::new(Shape::new(block, 2, 2).unwrap()).unwrap());
    let stats = Arc::new(VaioStats::default());
    let reader = Reader::new(region.clone(), stats.clone());
    (region, reader, stats)
}

#[test]
fn a_block_comes_out_in_order_and_deinterleaved() {
    let (region, mut reader, _) = setup(256);
    region.header().streaming.store(1, Ordering::Release);
    driver_writes(&region, 448);
    let mut got = vec![(0usize, 0usize, 0f32); 0];
    assert!(reader.read(256, |ch, f, s| got.push((ch, f, s))));
    assert_eq!(got.len(), 512);
    // 32-bit PCM becomes float: 255 << 16 is 255 / 32768 of full scale.
    assert!(got.contains(&(0, 0, 0.0)) && got.contains(&(1, 255, -255.0 / 32768.0)), "{:?}", &got[..4]);
    assert_eq!(region.header().read_frames.load(Ordering::Acquire), 256);
    assert!(!reader.read(256, |_, _, _| {}), "only 192 left");
}

#[test]
fn every_read_is_a_heartbeat() {
    let (region, mut reader, _) = setup(256);
    for _ in 0..3 {
        reader.read(256, |_, _, _| {});
    }
    assert_eq!(region.header().engine_heartbeat.load(Ordering::Acquire), 3);
}

#[test]
fn nothing_playing_is_silence_not_underruns() {
    let (region, mut reader, stats) = setup(256);
    for _ in 0..10 {
        assert!(!reader.read(256, |_, _, _| {}));
    }
    assert_eq!(stats.underruns.load(Ordering::Relaxed), 0, "no app stream: silence is expected");
    // An app starts: the empty ring before its first block is not an underrun either.
    region.header().streaming.store(1, Ordering::Release);
    assert!(!reader.read(256, |_, _, _| {}));
    assert_eq!(stats.underruns.load(Ordering::Relaxed), 0);
    driver_writes(&region, 448);
    assert!(reader.read(256, |_, _, _| {}));
    // Now a dry ring is an underrun, counted once per dry spell.
    assert!(!reader.read(256, |_, _, _| {}));
    assert!(!reader.read(256, |_, _, _| {}));
    assert_eq!(stats.underruns.load(Ordering::Relaxed), 1);
    assert!(stats.streaming.load(Ordering::Relaxed));
}

/// The driver fills the ring only a little faster than real time: reading from
/// the first block on would leave no margin for a late timer, and the start of
/// every sound would have a gap in it.
#[test]
fn a_sound_starts_when_the_ring_has_its_margin() {
    let (region, mut reader, stats) = setup(64); // a target of 256 frames
    region.header().streaming.store(1, Ordering::Release);
    for _ in 0..3 {
        driver_writes(&region, 64);
        assert!(!reader.read(64, |_, _, _| {}));
    }
    driver_writes(&region, 64);
    let mut first = None;
    for _ in 0..4 {
        assert!(reader.read(64, |_, _, s| {
            first.get_or_insert(s);
        }));
    }
    assert_eq!((first, stats.underruns.load(Ordering::Relaxed)), (Some(0.0), 0), "nothing is lost, nor late");
    // A sound shorter than that is heard all the same.
    region.header().streaming.store(0, Ordering::Release);
    assert!(!reader.read(64, |_, _, _| {}));
    region.header().streaming.store(1, Ordering::Release);
    driver_writes(&region, 128);
    assert!(!reader.read(64, |_, _, _| {}));
    region.header().streaming.store(0, Ordering::Release);
    assert!(reader.read(64, |_, _, _| {}) && reader.read(64, |_, _, _| {}));
}

#[test]
fn a_nonsense_write_counter_is_skipped_not_trusted() {
    let (region, mut reader, _) = setup(256);
    region.header().streaming.store(1, Ordering::Release);
    region.header().write_frames.store(1 << 40, Ordering::Release); // far more than a ring
    assert!(!reader.read(256, |_, _, _| {}));
    assert_eq!(region.header().read_frames.load(Ordering::Acquire), 1 << 40, "resynced to the writer");
    driver_writes(&region, 448);
    assert!(reader.read(256, |_, _, _| {}));
}

#[test]
fn the_engine_rate_and_block_are_checked_first() {
    assert!(check_rate(48_000.0).is_ok());
    assert!(matches!(check_rate(44_100.0), Err(VaioError::Rate(r)) if r == 44_100.0));
    let msg = check_rate(96_000.0).unwrap_err().to_string();
    assert!(msg.contains("48") && msg.contains("96"), "{msg}");
    let s = Shape::new(256, 2, 2).unwrap();
    assert_eq!((s.capacity, s.target, s.record_capacity), (1024, 448, 2048));
    let s = Shape::new(4096, 2, 0).unwrap();
    assert_eq!((s.capacity, s.target, s.record_capacity), (16_384, 4288, 0));
    assert_eq!(Shape::new(8192, 8, 8).unwrap().record_capacity, 65_536, "the longest block still fits");
    assert!(matches!(Shape::new(20_000, 2, 2), Err(VaioError::Block(20_000))));
    assert!(matches!(Shape::new(0, 2, 2), Err(VaioError::Block(0))));
    for (play, rec) in [(0, 2), (1, 2), (9, 2), (2, 9)] {
        assert_eq!(Shape::new(256, play, rec), Err(VaioError::Channels(play, rec)));
    }
}

#[test]
fn an_older_drivers_region_is_version_1_and_nothing_more() {
    let shape = Shape::new(256, 8, 2).unwrap();
    let new = Region::new(shape).unwrap();
    let h = new.header();
    assert_eq!((h.version, h.playback_channels, h.record_channels, h.record_capacity), (VERSION, 8, 2, 2048));
    assert_eq!(new.len(), HEADER_BYTES + 1024 * 8 * 4 + 2048 * 2 * 4);
    let old = Region::new(shape.version_1()).unwrap();
    let h = old.header();
    assert_eq!((h.version, h.playback_channels, h.record_channels, h.record_capacity), (VERSION_1, 0, 0, 0));
    assert_eq!(old.len(), HEADER_BYTES + 1024 * 8, "exactly what a version 1 engine sent");
    // And nothing is written for recording.
    let mut w = Writer::new(Arc::new(old), Arc::new(VaioStats::default()));
    w.write(256, |_, _| panic!("no recording side"));
}

#[test]
fn eight_channels_come_out_in_order() {
    let region = Arc::new(Region::new(Shape::new(64, 8, 0).unwrap()).unwrap());
    let mut reader = Reader::new(region.clone(), Arc::new(VaioStats::default()));
    for n in 0..64 {
        for ch in 0..8 {
            region.set_playback(n, ch, ((n as i32) * 8 + ch as i32) << 16);
        }
    }
    region.header().write_frames.store(64, Ordering::Release);
    let mut got = Vec::new();
    assert!(reader.read(64, |ch, f, s| got.push((ch, f, s))));
    assert_eq!(got.len(), 512);
    assert!(got.iter().all(|&(ch, f, s)| s == (f * 8 + ch) as f32 / 32768.0));
}

#[test]
fn a_recording_gets_every_block_exactly_and_only_while_it_runs() {
    let shape = Shape::new(256, 2, 2).unwrap();
    let region = Arc::new(Region::new(shape).unwrap());
    let stats = Arc::new(VaioStats::default());
    let mut writer = Writer::new(region.clone(), stats.clone());
    let h = region.header();
    writer.write(256, |_, _| 1.0);
    assert_eq!(h.record_written.load(Ordering::Acquire), 0, "no app records: nothing is queued");
    assert!(!stats.recording.load(Ordering::Relaxed));
    h.recording.store(1, Ordering::Release);
    for block in 0..20u64 {
        writer.write(256, |ch, f| (block * 256 + f as u64) as f32 / 65536.0 * if ch == 0 { 1.0 } else { -1.0 });
        assert_eq!(h.record_written.load(Ordering::Acquire), (block + 1) * 256);
        for f in 0..256 {
            let n = block * 256 + f; // wraps the 2048-frame ring twice
            let want = (n as i32) << 15;
            assert_eq!((region.record(n, 0), region.record(n, 1)), (want, -want));
        }
    }
    h.record_skips.store(3, Ordering::Relaxed);
    writer.write(256, |_, _| 0.0);
    assert!(stats.recording.load(Ordering::Relaxed));
    assert_eq!(stats.overruns.load(Ordering::Relaxed), 3);
}
