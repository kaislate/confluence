//! What goes through the driver, sample for sample, in the VAIO test VM only
//! (tools/vaio-vm/Invoke-VaioVmTests.ps1). The tests open the driver's streams
//! themselves, with a buffer of a second, so nothing but the driver can lose a
//! frame: not the Windows audio service, nor a VM that is stopped for a while.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod ks;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use confluence_core::buffer::PlanarBuffer;
use confluence_provider_vaio::{Shape, VaioSlot};
use ks::*;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, SetThreadPriority, WaitForSingleObject, THREAD_PRIORITY_TIME_CRITICAL,
};

fn enabled() -> bool {
    std::env::var("CONFLUENCE_VM_VAIO").is_ok_and(|v| v == "1")
}

/// The formats Windows offers, by channel count.
fn format(channels: u16) -> Format {
    let mask = match channels {
        2 => 0x3,
        4 => 0x33,
        6 => 0x60F,
        _ => 0x63F,
    };
    Format { channels, mask, align: channels * 4, avg: 192_000 * u32::from(channels), ..STEREO }
}

/// A stream of the driver with its buffer mapped here, and its packet event.
struct Raw {
    pin: Handle,
    buffer: *mut i32,
    frames: usize,
    channels: usize,
    event: Handle,
}

impl Raw {
    /// A buffer of `frames` frames, in two packets.
    fn open(filter: &str, pin: u32, channels: usize, frames: usize) -> Raw {
        let filter = open(&filter_path(filter));
        let pin = create_pin(&filter, pin, &format(channels as u16)).expect("the pin opens");
        let bytes = (frames * channels * 4) as u64;
        let mut out = [0u64; 2];
        assert!(send(&pin, &property(KS_RTAUDIO, 5, 1, &[0, bytes | 2 << 32]), &mut out, 16), "a buffer");
        assert_eq!(out[1] as u32 as u64, bytes, "the size asked for");
        // SAFETY: a plain event.
        let event = Handle(unsafe { CreateEventW(None, false, false, None) }.unwrap());
        assert!(send(&pin, &property(KS_RTAUDIO, 6, 1, &[event.0 .0 as u64]), &mut out, 0), "an event");
        Raw { pin, buffer: out[0] as *mut i32, frames, channels, event }
    }

    fn run(&self) {
        assert!([1, 2, 3].iter().all(|s| set_state(&self.pin, *s)));
    }

    /// Packets done since the start.
    fn packets(&self) -> usize {
        let mut v = [0u64; 1];
        assert!(send(&self.pin, &property(KS_RTAUDIO, 9, 1, &[]), &mut v, 4), "the packet count");
        v[0] as u32 as usize
    }

    fn sample(&self, frame: usize, ch: usize) -> *mut i32 {
        assert!(ch < self.channels);
        // SAFETY: inside the mapped buffer, which lives as long as the pin.
        unsafe { self.buffer.add(frame % self.frames * self.channels + ch) }
    }
}

/// Every frame and channel has its own value, never zero, exact in a float.
fn signal(frame: usize, ch: usize) -> i32 {
    let v = ((frame + ch * 4099) % (1 << 20) + 1) as i32;
    if ch.is_multiple_of(2) {
        v
    } else {
        -v
    }
}

fn to_float(v: i32) -> f32 {
    v as f32 / 4_194_304.0
}

fn from_float(v: f32) -> i32 {
    (v * 4_194_304.0) as i32
}

const SECOND: usize = 48_000;

/// Apps with `apps` channels and an engine with `engine` and blocks of `block`
/// frames, both ways at once: every frame arrives, once and in order.
fn both_ways(block: usize, apps: usize, engine: usize) {
    assert!(
        (0..20).any(|_| once_both_ways(block, apps, engine)),
        "block {block}, apps {apps}, engine {engine}: this program was too late every time, so this was not tested"
    );
}

/// False when this program was so late that the driver, by design, left out
/// audio: more than half the recording ring was waiting for it at once.
fn once_both_ways(block: usize, apps: usize, engine: usize) -> bool {
    let what = format!("block {block}, apps {apps}, engine {engine}");
    // SAFETY: the pseudo handle of this thread.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) }.unwrap();
    let mut slot = VaioSlot::open(48_000.0, block, engine, engine).unwrap();
    assert_eq!((slot.playback_channels(), slot.recording_channels()), (engine, engine));
    let play = Raw::open("\\wavespeaker", 0, apps, SECOND);
    for f in 0..SECOND {
        for ch in 0..apps {
            // SAFETY: the driver only reads this, and has not started.
            unsafe { play.sample(f, ch).write_volatile(signal(f, ch) << 9) };
        }
    }
    let rec = Raw::open("\\waverecord", 1, apps, SECOND);
    let (mut inputs, mut outputs) = (PlanarBuffer::new(engine, block), PlanarBuffer::new(engine, block));
    play.run();
    rec.run();

    let (start, mut sent, mut heard, mut dry) = (Instant::now(), 0usize, Vec::new(), 0);
    let (mut recorded, mut packets) = (Vec::with_capacity(SECOND * 4 * apps), 0);
    let (mut last, mut quiet) = (start, Duration::ZERO);
    let mut k = 0u32;
    while k as usize * block < SECOND * 5 / 2 {
        let due = start + Duration::from_secs_f64(f64::from(k) * block as f64 / 48_000.0);
        while Instant::now() < due {
            std::thread::sleep(Duration::from_millis(1));
        }
        // How long the driver heard nothing from this engine.
        quiet = quiet.max(last.elapsed());
        last = Instant::now();
        slot.receive(&mut inputs, 0);
        if inputs.channel(0).iter().all(|s| *s == 0.0) {
            dry += 1; // nothing yet, or this program was too late: nothing may be missing after it
        } else {
            for f in 0..block {
                heard.extend((0..engine).map(|ch| from_float(inputs.channel(ch)[f])));
            }
        }
        for ch in 0..engine {
            for (f, s) in outputs.channel_mut(ch).iter_mut().enumerate() {
                *s = to_float(signal(sent + f, ch));
            }
        }
        slot.send(&outputs, 0);
        sent += block;
        k += 1;
        let done = rec.packets();
        assert!(done - packets <= 1, "{what}: this program stopped for half a second");
        if done > packets {
            for f in packets * SECOND / 2..done * SECOND / 2 {
                // SAFETY: a packet the driver has finished, half a second before it is written again.
                recorded.extend((0..apps).map(|ch| unsafe { rec.sample(f, ch).read_volatile() }));
            }
            packets = done;
        }
    }

    let left_out = slot.stats().overruns.load(Ordering::Relaxed);
    if left_out > 0 {
        let half = Shape::new(block, engine, engine).unwrap().record_capacity / 2;
        // 5 ms of it may wait in the ring anyway, and a block is written at once.
        let waited = Duration::from_secs_f64(f64::from(half) / 48_000.0).saturating_sub(Duration::from_millis(5));
        let waited = waited.saturating_sub(Duration::from_secs_f64(block as f64 / 48_000.0));
        println!("{what}: the driver left out audio {left_out} times, this program was {quiet:?} late: again");
        assert!(quiet > waited, "{what}: the driver left out audio, but this program was only {quiet:?} late");
        return false;
    }
    let first = heard.first().map(|v| *v as usize - 1).unwrap_or_else(|| panic!("{what}: nothing was heard"));
    for (i, f) in heard.chunks_exact(engine).enumerate() {
        for (ch, v) in f.iter().enumerate() {
            let want = if ch < apps { signal((first + i) % SECOND, ch) } else { 0 };
            assert_eq!(*v, want, "{what}: played frame {i}, channel {ch}");
        }
    }
    let frames: Vec<&[i32]> = recorded.chunks_exact(apps).collect();
    let lead = frames.iter().position(|f| f[0] != 0).unwrap_or_else(|| panic!("{what}: nothing was recorded"));
    let first = (frames[lead][0] >> 9) as usize - 1;
    // An engine that is quiet for 40 ms gives silence, and then goes on where it was.
    let (heard_all, silent): (Vec<&[i32]>, Vec<&[i32]>) = frames[lead..].iter().partition(|f| f[0] != 0);
    assert!(
        silent.is_empty() || quiet > Duration::from_millis(35),
        "{what}: silence, but the engine was quiet for {quiet:?} at most"
    );
    assert!(silent.iter().all(|f| f.iter().all(|v| *v == 0)), "{what}: silence on every channel");
    for (i, f) in heard_all.iter().enumerate() {
        for (ch, v) in f.iter().enumerate() {
            let want = if ch < engine { signal(first + i, ch) << 9 } else { 0 };
            assert_eq!(*v, want, "{what}: recorded frame {i} of {}, channel {ch}", frames.len() - lead);
        }
    }
    println!(
        "{what}: {} frames played and {} recorded exactly ({lead} silent first, {} later, {dry} blocks dry, engine quiet for {quiet:?} at most)",
        heard.len() / engine,
        heard_all.len(),
        silent.len()
    );
    assert!(heard.len() / engine > SECOND * 2 && heard_all.len() > SECOND * 3 / 2, "{what}");
    true
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn every_sample_goes_both_ways_with_any_block() {
    if enabled() {
        for block in [64, 256, 512, 2048] {
            both_ways(block, 2, 2);
        }
    }
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn every_channel_goes_both_ways() {
    if enabled() {
        for (apps, engine) in [(4, 4), (6, 6), (8, 8), (8, 2), (2, 8), (6, 4)] {
            both_ways(256, apps, engine);
        }
    }
}

/// The driver signals each 10 ms packet when it is done, and not later.
#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn packets_are_signalled_on_time() {
    if !enabled() {
        return;
    }
    let mut slot = VaioSlot::open(48_000.0, 256, 2, 2).unwrap();
    let rec = Raw::open("\\waverecord", 1, 2, 960);
    let stop = Arc::new(AtomicBool::new(false));
    let st = stop.clone();
    let engine = std::thread::spawn(move || {
        // SAFETY: the pseudo handle of this thread.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) }.unwrap();
        let (mut inputs, outputs) = (PlanarBuffer::new(2, 256), PlanarBuffer::new(2, 256));
        let (start, mut k, mut late) = (Instant::now(), 0u32, Duration::ZERO);
        while !st.load(Ordering::Relaxed) {
            let due = start + Duration::from_secs_f64(f64::from(k) * 256.0 / 48_000.0);
            while Instant::now() < due {
                std::hint::spin_loop();
            }
            late = late.max(due.elapsed());
            slot.receive(&mut inputs, 0);
            slot.send(&outputs, 0);
            k += 1;
        }
        late
    });
    // SAFETY: as above.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) }.unwrap();
    rec.run();
    let (mut gaps, mut last) = (Vec::new(), Instant::now());
    let start = last;
    while start.elapsed() < Duration::from_secs(6) {
        // SAFETY: an event this test owns.
        unsafe { WaitForSingleObject(rec.event.0, 500) };
        gaps.push(last.elapsed().as_micros() as u64);
        last = Instant::now();
    }
    stop.store(true, Ordering::Relaxed);
    let late = engine.join().unwrap();
    gaps.drain(..20.min(gaps.len()));
    let over = gaps.iter().filter(|g| **g > 14_000).count();
    println!(
        "{} packets, at most {} us apart, {over} over 14 ms; engine at most {late:?} late",
        gaps.len(),
        gaps.iter().max().unwrap()
    );
    let mean = gaps.iter().sum::<u64>() / gaps.len() as u64;
    assert!((9_900..=10_100).contains(&mean), "a packet every {mean} us");
}
