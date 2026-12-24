//! Against the real driver, in the VAIO test VM only: set CONFLUENCE_VM_VAIO=1
//! and run with --ignored --test-threads=1 (tools/vaio-vm/Invoke-VaioVmTests.ps1).
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::f64::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use confluence_core::buffer::PlanarBuffer;
use confluence_provider_vaio::{VaioError, VaioSlot};
use confluence_provider_wasapi::{endpoints, Direction, Handler, Target, WasapiStream};
use windows::core::{GUID, HSTRING};
use windows::Win32::Media::Audio::{
    IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_SHAREMODE_EXCLUSIVE, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_NORMAL, THREAD_PRIORITY_TIME_CRITICAL,
};

fn enabled() -> bool {
    std::env::var("CONFLUENCE_VM_VAIO").is_ok_and(|v| v == "1")
}

/// Plays a 997 Hz sine to the VAIO endpoint until dropped.
fn play_tone() -> (WasapiStream, Arc<AtomicU64>) {
    let ep = endpoints(Direction::Render)
        .unwrap()
        .into_iter()
        .find(|e| e.name.contains("Confluence VAIO"))
        .expect("no Confluence VAIO endpoint: is the driver installed?");
    let mut stream = WasapiStream::open(Target::Endpoint { id: ep.id.clone(), direction: Direction::Render }).unwrap();
    let f = stream.format();
    let played = Arc::new(AtomicU64::new(0));
    let p = played.clone();
    let mut n = 0u64;
    stream
        .start(Handler::Render(Box::new(move |buf: &mut [f32], _now| {
            for frame in buf.chunks_mut(f.channels) {
                let s = (0.5 * (TAU * 997.0 * n as f64 / f.sample_rate).sin()) as f32;
                frame.fill(s);
                n += 1;
            }
            p.fetch_add((buf.len() / f.channels) as u64, Ordering::Relaxed);
        })))
        .unwrap();
    (stream, played)
}

/// The priority of an engine's audio thread, while it plays one: without it,
/// anything else the VM does makes blocks late.
struct AudioPriority;

impl AudioPriority {
    fn enter() -> Self {
        // SAFETY: the pseudo handle of this thread.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) }.unwrap();
        Self
    }
}

impl Drop for AudioPriority {
    fn drop(&mut self) {
        // SAFETY: as above.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL) };
    }
}

/// The worst delays of a test, in microseconds: an engine block started late,
/// and the time between two calls of a recording app.
static LATE: AtomicU64 = AtomicU64::new(0);
static GAP: AtomicU64 = AtomicU64::new(0);

fn delays() -> String {
    let (late, gap) = (LATE.load(Ordering::Relaxed), GAP.load(Ordering::Relaxed));
    format!("engine at most {late} us late, app called after at most {gap} us")
}

/// Runs a test that needs every block on time. A busy host stops the VM's
/// processors for milliseconds, more than the queues hold: a failure in which the
/// test's own engine was late does not count, and the test runs again. Any other
/// failure counts at once.
fn on_time(what: &str, test: impl Fn()) {
    for _ in 0..12 {
        LATE.store(0, Ordering::Relaxed);
        GAP.store(0, Ordering::Relaxed);
        let Err(failure) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&test)) else {
            println!("{what}: passed; {}", delays());
            return;
        };
        if LATE.load(Ordering::Relaxed) < 1_000 {
            println!("{what}: FAILED ON TIME; {}", delays());
            std::panic::resume_unwind(failure);
        }
        println!("{what}: the engine was late, again; {}", delays());
    }
    panic!("{what}: the engine was late every time, so this was not tested");
}

/// Runs a fake engine clock: a block every `block / rate` seconds for `secs`,
/// handing each block's left channel to `each`.
fn run_engine(slot: &mut VaioSlot, block: usize, rate: f64, secs: f64, mut each: impl FnMut(&[f32])) {
    let _priority = AudioPriority::enter();
    let mut buf = PlanarBuffer::new(2, block);
    let start = Instant::now();
    let period = block as f64 / rate;
    let mut k = 0u64;
    while start.elapsed().as_secs_f64() < secs {
        let due = start + Duration::from_secs_f64(k as f64 * period);
        while Instant::now() < due {
            std::hint::spin_loop();
        }
        LATE.fetch_max((Instant::now() - due).as_micros() as u64, Ordering::Relaxed);
        slot.receive(&mut buf, 0);
        each(buf.channel(0));
        k += 1;
    }
}

/// The engine's test signal for recordings: 1/2^22 steps, so every sample says
/// which frame it is and passes through float unchanged. Never zero.
const SIGNAL_LEN: u64 = 1 << 20;

fn signal(n: u64, channel: usize) -> f32 {
    let v = ((n + channel as u64 * 4099) % SIGNAL_LEN + 1) as f32 / 4_194_304.0;
    if channel.is_multiple_of(2) {
        v
    } else {
        -v
    }
}

/// The frame a left-channel sample came from, modulo SIGNAL_LEN.
fn frame_of(s: f32) -> u64 {
    ((s * 4_194_304.0).round() as u64).wrapping_sub(1)
}

/// An engine clock like [`run_engine`], which also sends the test signal to
/// whoever records. `n` counts the frames sent.
fn run_sender(
    slot: &mut VaioSlot,
    block: usize,
    rate: f64,
    n: &mut u64,
    mut go: impl FnMut(&PlanarBuffer, u64) -> bool,
) {
    let mut inputs = PlanarBuffer::new(slot.playback_channels(), block);
    let mut outputs = PlanarBuffer::new(slot.recording_channels(), block);
    let _priority = AudioPriority::enter();
    let start = Instant::now();
    let mut k = 0u64;
    loop {
        let due = start + Duration::from_secs_f64(k as f64 * block as f64 / rate);
        while Instant::now() < due {
            std::hint::spin_loop();
        }
        LATE.fetch_max((Instant::now() - due).as_micros() as u64, Ordering::Relaxed);
        slot.receive(&mut inputs, 0);
        for ch in 0..outputs.channels() {
            for (f, s) in outputs.channel_mut(ch).iter_mut().enumerate() {
                *s = signal(*n + f as u64, ch);
            }
        }
        slot.send(&outputs, 0);
        *n += block as u64;
        k += 1;
        if !go(&inputs, *n) {
            return;
        }
    }
}

/// Records from the VAIO endpoint, as an app does, until dropped. Stereo frames.
fn record() -> (WasapiStream, Arc<Mutex<Vec<[f32; 2]>>>) {
    let ep = endpoints(Direction::Capture)
        .unwrap()
        .into_iter()
        .find(|e| e.name.contains("Confluence VAIO"))
        .expect("no Confluence VAIO recording endpoint");
    let mut stream = WasapiStream::open(Target::Endpoint { id: ep.id.clone(), direction: Direction::Capture }).unwrap();
    let f = stream.format();
    assert_eq!((f.channels, f.sample_rate), (2, 48_000.0), "the default format");
    let got = Arc::new(Mutex::new(Vec::with_capacity(48_000 * 20)));
    let g = got.clone();
    let (mut last, mut calls) = (Instant::now(), 0);
    stream
        .start(Handler::Capture(Box::new(move |buf: &[f32], _now| {
            // Not the first calls: a stream takes a while to start.
            if calls > 3 {
                GAP.fetch_max(last.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
            calls += 1;
            last = Instant::now();
            g.lock().unwrap().extend(buf.chunks_exact(2).map(|f| [f[0], f[1]]));
        })))
        .unwrap();
    (stream, got)
}

/// What Windows' audio engine moves at a time; its buffer in the driver has two.
const PERIOD: i64 = 480;

/// Checks a recording of the test signal: silence, then every frame in order.
/// Windows' audio engine is at times a period or more late in the VM, and then
/// loses whole periods, or finds a packet that already holds the audio of one
/// buffer later. Such jumps are counted. A jump back without that jump ahead
/// before it is old audio, and fails, as does any other gap (vm_raw.rs tests
/// the driver without Windows in between, sample by sample).
/// Returns (silent frames before it, frames of signal).
fn exact(rec: &[[f32; 2]], what: &str) -> (usize, usize) {
    let lead = rec.iter().position(|f| f[0] != 0.0).unwrap_or(rec.len());
    assert!(lead < rec.len(), "{what}: nothing was recorded in {} frames", rec.len());
    let mut next = frame_of(rec[lead][0]) as i64;
    let frames = rec.len() - lead;
    // `ahead`: the last jump was a buffer ahead or more (the recording may begin in one).
    let (mut jumps, mut ahead) = (0, true);
    for (i, f) in rec[lead..].iter().enumerate() {
        let jump = frame_of(f[0].abs()) as i64 - next.rem_euclid(SIGNAL_LEN as i64);
        let forward = jump > 0 && jump % PERIOD == 0 && jump <= 10 * PERIOD;
        let back = jump == -2 * PERIOD && ahead;
        if f[0] > 0.0 && (forward || back) {
            jumps += 1;
            next += jump;
            ahead = jump >= 2 * PERIOD;
        }
        let at = next.rem_euclid(SIGNAL_LEN as i64) as u64;
        let want = [signal(at, 0), signal(at, 1)];
        assert_eq!(*f, want, "{what}: frame {i} of {frames} after the lead, a jump of {jump}; {}", delays());
        next += 1;
    }
    // About one a second is what the VM does; the driver must not add to it.
    assert!(jumps <= 4 + 4 * frames / 48_000, "{what}: {jumps} jumps in {frames} frames");
    if jumps > 0 {
        println!("{what}: Windows was late, {jumps} jumps of whole periods in {frames} frames");
    }
    (lead, frames)
}

/// Plays a 997 Hz tone to VAIO and checks what an engine with `block`-frame
/// blocks receives: level, pitch, no clicks (stale or skipped audio), no underruns.
fn tone_arrives_cleanly(block: usize) {
    let mut slot = VaioSlot::open(48_000.0, block, 2, 2).unwrap();
    let (_stream, _) = play_tone();
    let mut samples = Vec::new();
    run_engine(&mut slot, block, 48_000.0, 3.0, |b| samples.extend_from_slice(b));
    let tail = &samples[samples.len() / 2..]; // after start-up
    let rms = (tail.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / tail.len() as f64).sqrt();
    assert!((rms - 0.5 / 2f64.sqrt()).abs() < 0.05, "block {block}: rms {rms}");
    let crossings = tail.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f64;
    let hz = crossings / (tail.len() as f64 / 48_000.0);
    assert!((hz - 997.0).abs() < 10.0, "block {block}: frequency {hz}");
    let jump = tail.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0f32, f32::max);
    assert!(jump < 0.02, "block {block}: a click in the audio (second difference {jump})");
    assert_eq!(slot.stats().underruns.load(Ordering::Relaxed), 0, "block {block}");
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn a_tone_played_to_vaio_arrives_in_the_engine() {
    if !enabled() {
        return;
    }
    on_time("block 256", || tone_arrives_cleanly(256));
}

/// 512 is a common ASIO block: one block plus margin is more than a 10 ms
/// WaveRT packet (480 frames).
#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn a_tone_arrives_cleanly_with_512_frame_blocks() {
    if !enabled() {
        return;
    }
    on_time("block 512", || tone_arrives_cleanly(512));
}

/// A 2048-frame block lasts 42.7 ms, longer than the driver's base 40 ms
/// engine timeout.
#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn a_tone_arrives_cleanly_with_2048_frame_blocks() {
    if !enabled() {
        return;
    }
    on_time("block 2048", || tone_arrives_cleanly(2048));
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn the_endpoint_follows_the_engine_clock() {
    if !enabled() {
        return;
    }
    // An engine running 2% slow: the app must be paced by it, not by the system clock.
    let mut slot = VaioSlot::open(48_000.0, 256, 2, 2).unwrap();
    let (_stream, played) = play_tone();
    std::thread::sleep(Duration::from_millis(500));
    let mut taken = 0u64;
    let before = played.load(Ordering::Relaxed);
    run_engine(&mut slot, 256, 48_000.0 * 0.98, 5.0, |b| taken += b.len() as u64);
    let app = played.load(Ordering::Relaxed) - before;
    let drift = app as f64 - taken as f64;
    assert!(drift.abs() < 4096.0, "the app played {app} frames while the engine took {taken}");
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn the_endpoint_keeps_playing_without_the_engine() {
    if !enabled() {
        return;
    }
    let (_stream, played) = play_tone();
    std::thread::sleep(Duration::from_millis(500));
    let before = played.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_secs(2));
    let frames = played.load(Ordering::Relaxed) - before;
    assert!((frames as f64 - 96_000.0).abs() < 9_600.0, "{frames} frames in 2 s without an engine");
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn a_second_engine_cannot_attach() {
    if !enabled() {
        return;
    }
    let _first = VaioSlot::open(48_000.0, 256, 2, 2).unwrap();
    assert_eq!(VaioSlot::open(48_000.0, 256, 2, 2).err(), Some(VaioError::InUse));
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn a_crashed_engine_releases_the_driver() {
    if !enabled() {
        return;
    }
    if std::env::var("CONFLUENCE_VAIO_CRASH_CHILD").is_ok() {
        // The child: attach, then die without cleaning up.
        let _slot = VaioSlot::open(48_000.0, 256, 2, 2).unwrap();
        std::process::abort();
    }
    let (_stream, played) = play_tone();
    let exe = std::env::current_exe().unwrap();
    let status = std::process::Command::new(exe)
        .args(["a_crashed_engine_releases_the_driver", "--ignored", "--exact", "--test-threads=1"])
        .env("CONFLUENCE_VAIO_CRASH_CHILD", "1")
        .status()
        .unwrap();
    assert!(!status.success(), "the child aborts");
    // Windows cancelled its request; a new engine can attach at once, and the app kept playing.
    let before = played.load(Ordering::Relaxed);
    let _slot = VaioSlot::open(48_000.0, 256, 2, 2).expect("the driver let go of the dead engine");
    std::thread::sleep(Duration::from_millis(500));
    assert!(played.load(Ordering::Relaxed) > before, "the app kept playing");
}

/// Disables or re-enables the Confluence VAIO device (needs admin, as in the VM).
fn set_device_enabled(enabled: bool) {
    let verb = if enabled { "Enable-PnpDevice" } else { "Disable-PnpDevice" };
    let script = format!("Get-PnpDevice -Class MEDIA -FriendlyName 'Confluence VAIO' | {verb} -Confirm:$false");
    let status = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &script]).status().unwrap();
    assert!(status.success(), "{verb} failed");
}

/// Re-enables the device even if the test fails half way.
struct EnableOnDrop;

impl Drop for EnableOnDrop {
    fn drop(&mut self) {
        set_device_enabled(true);
        // Back to normal before the next test: control device and endpoint.
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            let endpoint = endpoints(Direction::Render)
                .map(|e| e.iter().any(|e| e.name.contains("Confluence VAIO")))
                .unwrap_or(false);
            if endpoint && confluence_provider_vaio::installed() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn wait_for(what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn removing_the_device_while_attached_is_survived() {
    if !enabled() {
        return;
    }
    let _restore = EnableOnDrop;
    let mut slot = VaioSlot::open(48_000.0, 256, 2, 2).unwrap();
    let stats = slot.stats();
    {
        let (_stream, _) = play_tone();
        run_engine(&mut slot, 256, 48_000.0, 0.5, |_| {});
    }
    // Device Manager "Disable" (or a driver update) while the engine is attached.
    set_device_enabled(false);
    wait_for("the driver to let go", Duration::from_secs(10), || !stats.attached.load(Ordering::Relaxed));
    // The engine closes its handle to the now-deleted control device.
    drop(slot);
    set_device_enabled(true);
    wait_for("the control device to come back", Duration::from_secs(20), confluence_provider_vaio::installed);
    let _again = VaioSlot::open(48_000.0, 256, 2, 2).expect("the engine can attach again");
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn a_stale_handle_after_removal_is_refused_cleanly() {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    if !enabled() {
        return;
    }
    let _restore = EnableOnDrop;
    // SAFETY: plain open of the control device; closed below.
    let handle = unsafe {
        CreateFileW(
            &HSTRING::from(confluence_provider_vaio::abi::USER_PATH),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .unwrap();
    set_device_enabled(false);
    // The control device is gone, but this handle still points at it.
    let mut buf = vec![0u8; 4096 + 1024 * 8];
    // SAFETY: valid handle and buffer; synchronous call.
    let sent = unsafe {
        DeviceIoControl(
            handle,
            confluence_provider_vaio::abi::IOCTL_ATTACH,
            None,
            0,
            Some(buf.as_mut_ptr().cast()),
            buf.len() as u32,
            None,
            None,
        )
    };
    assert!(sent.is_err(), "a request to a removed device is refused");
    // SAFETY: opened above.
    unsafe { CloseHandle(handle) }.unwrap();
}

/// What the engine sends is what an app records, sample for sample, while
/// another app plays to VAIO at the same time.
fn both_ways_at_once(block: usize) {
    let mut slot = VaioSlot::open(48_000.0, block, 2, 2).unwrap();
    assert_eq!((slot.playback_channels(), slot.recording_channels()), (2, 2));
    let (_play, _) = play_tone();
    let (rec, got) = record();
    let (mut n, mut heard) = (0, Vec::new());
    run_sender(&mut slot, block, 48_000.0, &mut n, |input, n| {
        heard.extend_from_slice(input.channel(0));
        n < 48_000 * 4
    });
    drop(rec);
    let (lead, frames) = exact(&got.lock().unwrap(), &format!("block {block}"));
    println!("block {block}: {frames} frames exact after {lead} of silence; {}", delays());
    assert!(frames > 48_000 * 3, "block {block}: only {frames} frames");
    let stats = slot.stats();
    assert_eq!(stats.overruns.load(Ordering::Relaxed), 0, "block {block}");
    assert_eq!(stats.underruns.load(Ordering::Relaxed), 0, "block {block}");
    let tail = &heard[heard.len() / 2..];
    let jump = tail.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0f32, f32::max);
    assert!(jump < 0.02, "block {block}: a click in the playback (second difference {jump})");
    let peak = tail.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!((peak - 0.5).abs() < 0.05, "block {block}: playback peak {peak}");
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn an_app_records_exactly_what_the_engine_sends() {
    if !enabled() {
        return;
    }
    for block in [64, 256, 512, 2048] {
        on_time("both ways", || both_ways_at_once(block));
    }
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn a_recording_follows_the_engine_clock() {
    if !enabled() {
        return;
    }
    // 2% slow and 2% fast: the app gets what the engine made, no more and no less.
    for speed in [0.98, 1.02] {
        on_time("speed", || {
            let mut slot = VaioSlot::open(48_000.0, 256, 2, 2).unwrap();
            let (rec, got) = record();
            let mut n = 0;
            run_sender(&mut slot, 256, 48_000.0 * speed, &mut n, |_, n| n < 48_000 * 4);
            drop(rec);
            let (_, frames) = exact(&got.lock().unwrap(), &format!("speed {speed}"));
            assert!(n as usize - frames < 9_600, "speed {speed}: {frames} of {n} frames");
            assert_eq!(slot.stats().overruns.load(Ordering::Relaxed), 0);
        });
    }
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn a_recording_without_an_engine_is_silence_in_real_time() {
    if !enabled() {
        return;
    }
    let (_rec, got) = record();
    std::thread::sleep(Duration::from_millis(500));
    let before = got.lock().unwrap().len();
    std::thread::sleep(Duration::from_secs(2));
    let rec = got.lock().unwrap();
    let frames = rec.len() - before;
    assert!((frames as f64 - 96_000.0).abs() < 4_800.0, "{frames} frames in 2 s without an engine");
    assert!(rec.iter().all(|f| *f == [0.0, 0.0]), "silence");
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn a_killed_engine_leaves_silence_and_a_new_one_is_heard() {
    if !enabled() {
        return;
    }
    if std::env::var("CONFLUENCE_VAIO_CRASH_CHILD").is_ok() {
        let mut slot = VaioSlot::open(48_000.0, 256, 2, 2).unwrap();
        let mut n = 0;
        run_sender(&mut slot, 256, 48_000.0, &mut n, |_, n| n < 48_000);
        std::fs::write(child_delay(), LATE.load(Ordering::Relaxed).to_string()).unwrap();
        std::process::abort(); // in the middle of both streams
    }
    on_time("a killed engine", kill_engines);
}

/// Where a child says how late its blocks were.
fn child_delay() -> std::path::PathBuf {
    std::env::temp_dir().join("confluence-vaio-child-delay")
}

fn kill_engines() {
    let (_play, played) = play_tone();
    let (rec, got) = record();
    for round in 0..3 {
        let exe = std::env::current_exe().unwrap();
        let status = std::process::Command::new(exe)
            .args(["a_killed_engine_leaves_silence_and_a_new_one_is_heard", "--ignored", "--exact", "--test-threads=1"])
            .env("CONFLUENCE_VAIO_CRASH_CHILD", "1")
            .status()
            .unwrap();
        assert!(!status.success(), "the child aborts");
        LATE.fetch_max(std::fs::read_to_string(child_delay()).unwrap().parse().unwrap(), Ordering::Relaxed);
        let (p, r) = (played.load(Ordering::Relaxed), got.lock().unwrap().len());
        std::thread::sleep(Duration::from_millis(500));
        let quiet = got.lock().unwrap()[r..].to_vec();
        assert!(quiet.len() > 19_200, "round {round}: the recording went on ({} frames)", quiet.len());
        let end = &quiet[quiet.len() / 2..];
        assert!(end.iter().all(|f| *f == [0.0, 0.0]), "round {round}: silence, not old audio");
        assert!(played.load(Ordering::Relaxed) - p > 19_200, "round {round}: the playback went on");
    }
    let at = got.lock().unwrap().len();
    let mut slot = VaioSlot::open(48_000.0, 256, 2, 2).expect("the driver let go of the dead engines");
    let mut n = 0;
    run_sender(&mut slot, 256, 48_000.0, &mut n, |_, n| n < 48_000 * 2);
    drop(rec);
    let rec = got.lock().unwrap();
    // Each dead engine was heard exactly, then silence; then the new one.
    let mut spans = 0;
    let mut i = 0;
    while i < at {
        if rec[i] == [0.0, 0.0] {
            i += 1;
            continue;
        }
        let end = rec[i..at].iter().position(|f| *f == [0.0, 0.0]).map_or(at, |e| i + e);
        assert!(exact(&rec[i..end], "a dead engine").1 > 24_000);
        (spans, i) = (spans + 1, end);
    }
    assert_eq!(spans, 3);
    assert!(exact(&rec[at..], "the new engine").1 > 72_000);
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn recordings_opened_and_closed_repeatedly_never_hear_old_audio() {
    if enabled() {
        on_time("40 recordings", open_and_close);
    }
}

fn open_and_close() {
    let mut slot = VaioSlot::open(48_000.0, 256, 2, 2).unwrap();
    let sent = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicU64::new(0));
    let (s, st) = (sent.clone(), stop.clone());
    let engine = std::thread::spawn(move || {
        let mut n = 0;
        run_sender(&mut slot, 256, 48_000.0, &mut n, |_, n| {
            s.store(n, Ordering::Relaxed);
            st.load(Ordering::Relaxed) == 0
        });
    });
    // Ends the engine when a check fails, too: the next test needs the driver.
    struct Stop(Arc<AtomicU64>, Option<std::thread::JoinHandle<()>>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(1, Ordering::Relaxed);
            let _ = self.1.take().map(std::thread::JoinHandle::join);
        }
    }
    let _stop = Stop(stop, Some(engine));
    for round in 0..40 {
        let before = sent.load(Ordering::Relaxed);
        let (rec, got) = record();
        std::thread::sleep(Duration::from_millis(100 + round % 5 * 20));
        drop(rec);
        let rec = got.lock().unwrap();
        let (lead, _) = exact(&rec, &format!("round {round}"));
        let first = frame_of(rec[lead][0]);
        let age = first as i64 - (before % SIGNAL_LEN) as i64;
        assert!(age >= 0 || age < -(SIGNAL_LEN as i64) / 2, "round {round}: started on audio {} frames old", -age);
        if round % 4 == 0 {
            drop(play_tone());
        }
    }
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn a_playback_only_engine_works_and_recordings_get_silence() {
    if !enabled() {
        return;
    }
    // Two channels and no recording is version 1 of the layout: what an older engine sends.
    let mut slot = VaioSlot::open(48_000.0, 256, 2, 0).unwrap();
    assert_eq!(slot.recording_channels(), 0);
    let (_play, _) = play_tone();
    let (_rec, got) = record();
    let mut peak = 0.0f32;
    run_engine(&mut slot, 256, 48_000.0, 2.0, |b| peak = b.iter().fold(peak, |m, s| m.max(s.abs())));
    assert!((peak - 0.5).abs() < 0.05, "playback peak {peak}");
    let rec = got.lock().unwrap();
    assert!(rec.len() > 72_000 && rec.iter().all(|f| *f == [0.0, 0.0]), "{} frames", rec.len());
}

/// Windows mixes in stereo, and apps that open the devices for themselves
/// (exclusive mode) may use every channel count. What then arrives is tested in
/// vm_raw.rs.
#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn stereo_is_the_default_and_apps_may_use_up_to_eight_channels() {
    if !enabled() {
        return;
    }
    for direction in [Direction::Render, Direction::Capture] {
        let ep = endpoints(direction).unwrap().into_iter().find(|e| e.name.contains("Confluence VAIO")).unwrap();
        // SAFETY: plain COM calls; the format is a whole WAVEFORMATEXTENSIBLE.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let client: IAudioClient =
                all.GetDevice(&HSTRING::from(ep.id.as_str())).unwrap().Activate(CLSCTX_ALL, None).unwrap();
            let mix = client.GetMixFormat().unwrap();
            let channels = (*mix).nChannels;
            assert_eq!(channels, 2, "{direction:?}: the default");
            for (channels, mask, taken) in [
                (2u16, 0x3, true),
                (4, 0x33, true),
                (6, 0x60F, true),
                (6, 0x3F, true),
                (8, 0x63F, true),
                (3, 0x7, false),
            ] {
                let format = WAVEFORMATEXTENSIBLE {
                    Format: WAVEFORMATEX {
                        wFormatTag: 0xFFFE,
                        nChannels: channels,
                        nSamplesPerSec: 48_000,
                        nAvgBytesPerSec: 192_000 * u32::from(channels),
                        nBlockAlign: channels * 4,
                        wBitsPerSample: 32,
                        cbSize: 22,
                    },
                    Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
                    dwChannelMask: mask,
                    SubFormat: GUID::from_u128(0x00000001_0000_0010_8000_00AA00389B71),
                };
                let r = client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &format.Format, None);
                assert_eq!(r.is_ok(), taken, "{direction:?}: {channels} channels, mask {mask:#x}: {r:?}");
            }
        }
    }
}
