//! Hostile user-mode clients against the real driver, in the VAIO test VM only
//! (tools/vaio-vm/Invoke-VaioVmTests.ps1). Nothing they send may crash the
//! machine, stall an app's recording, or outlive them.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use confluence_provider_vaio::abi::{IOCTL_ATTACH, MAGIC, USER_PATH};
use confluence_provider_vaio::{Region, Shape, VaioSlot};
use confluence_provider_wasapi::{endpoints, Direction, Handler, Target, WasapiStream};
use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW, CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CR_SUCCESS,
};
use windows::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, HANDLE};
use windows::Win32::Media::KernelStreaming::{KsCreatePin, KSPIN_CONNECT};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};

fn enabled() -> bool {
    std::env::var("CONFLUENCE_VM_VAIO").is_ok_and(|v| v == "1")
}

/// A small, repeatable random source.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Mostly values at the edges of something.
    fn edge(&mut self) -> u32 {
        const EDGES: [u32; 18] = [
            0,
            1,
            2,
            7,
            8,
            9,
            63,
            64,
            1000,
            1023,
            1024,
            2048,
            65_536,
            65_537,
            0x7FFF_FFFF,
            0x8000_0000,
            0xFFFF_FFFE,
            u32::MAX,
        ];
        match self.next() % 4 {
            0 => self.next() as u32,
            _ => EDGES[(self.next() % EDGES.len() as u64) as usize],
        }
    }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: opened by its owner, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn open(path: &str) -> Handle {
    // SAFETY: a valid path.
    let h = unsafe {
        CreateFileW(
            &HSTRING::from(path),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            None,
        )
    };
    Handle(h.unwrap_or_else(|e| panic!("{path}: {e}")))
}

/// Sends `code` and waits up to `wait` for the answer; then cancels it.
/// Returns whether the request was still pending (an attach that was taken).
fn ioctl(h: &Handle, code: u32, input: &[u8], out: *mut u8, out_len: u32, wait: Duration) -> bool {
    // SAFETY: plain event; the request is over before anything it uses goes.
    unsafe {
        let event = Handle(CreateEventW(None, true, false, None).unwrap());
        let mut ov = OVERLAPPED { hEvent: event.0, ..Default::default() };
        let inp = (!input.is_empty()).then_some(input.as_ptr().cast::<c_void>());
        let sent = DeviceIoControl(h.0, code, inp, input.len() as u32, Some(out.cast()), out_len, None, Some(&mut ov));
        match sent {
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                std::thread::sleep(wait);
                let mut n = 0;
                let pending = GetOverlappedResult(h.0, &ov, &mut n, false).is_err();
                let _ = CancelIoEx(h.0, Some(&ov));
                let _ = GetOverlappedResult(h.0, &ov, &mut n, true);
                pending
            }
            _ => false,
        }
    }
}

fn endpoint(direction: Direction) -> Target {
    let ep =
        endpoints(direction).unwrap().into_iter().find(|e| e.name.contains("Confluence VAIO")).expect("no endpoint");
    Target::Endpoint { id: ep.id, direction }
}

/// An app that plays and one that records; both count their frames.
fn apps() -> (WasapiStream, WasapiStream, Arc<AtomicU64>, Arc<AtomicU64>) {
    let (played, recorded) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let mut play = WasapiStream::open(endpoint(Direction::Render)).unwrap();
    let (p, ch) = (played.clone(), play.format().channels as u64);
    play.start(Handler::Render(Box::new(move |buf: &mut [f32], _| {
        buf.fill(0.25);
        p.fetch_add(buf.len() as u64 / ch, Ordering::Relaxed);
    })))
    .unwrap();
    let mut rec = WasapiStream::open(endpoint(Direction::Capture)).unwrap();
    let (r, ch) = (recorded.clone(), rec.format().channels as u64);
    rec.start(Handler::Capture(Box::new(move |buf: &[f32], _| {
        r.fetch_add(buf.len() as u64 / ch, Ordering::Relaxed);
    })))
    .unwrap();
    (play, rec, played, recorded)
}

/// Frames counted in the next second.
fn rate(count: &AtomicU64) -> u64 {
    let before = count.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_secs(1));
    count.load(Ordering::Relaxed) - before
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn bad_attach_requests_are_refused() {
    if !enabled() {
        return;
    }
    let (_play, _rec, played, recorded) = apps();
    let device = open(USER_PATH);
    let shape = Shape::new(256, 2, 2).unwrap();
    let good = Region::new(shape).unwrap();
    let len = good.len() as u32;
    let quick = Duration::from_millis(5);
    assert!(ioctl(&device, IOCTL_ATTACH, &[], good.as_mut_ptr(), len, quick), "the good region is taken");
    // Sizes that do not hold the rings it claims, and addresses that are not the region.
    for bad in [0, 1, 63, 64, 111, 112, 4095, 4096, 4097, len / 2, len - 1] {
        assert!(!ioctl(&device, IOCTL_ATTACH, &[], good.as_mut_ptr(), bad, quick), "{bad} bytes");
    }
    assert!(!ioctl(&device, IOCTL_ATTACH, &[], std::ptr::null_mut(), len, quick), "null");
    assert!(!ioctl(&device, IOCTL_ATTACH, &[], usize::MAX as *mut u8, len, quick), "a kernel address");
    assert!(!ioctl(&device, IOCTL_ATTACH, &[], good.as_mut_ptr(), u32::MAX, quick), "more than is mapped");
    assert!(!ioctl(&device, IOCTL_ATTACH, &[], good.as_mut_ptr().wrapping_add(4), len - 4, quick), "misaligned");
    // Other request codes, all transfer methods.
    for code in (0x001D_E400..0x001D_E440u32).filter(|c| *c != IOCTL_ATTACH) {
        assert!(!ioctl(&device, code, &[1; 64], good.as_mut_ptr(), len, quick), "code {code:#x}");
    }
    // Headers full of edge values. Whatever is taken must be a shape that fits.
    let mut rng = Rng(0x5EED);
    let mut taken = 0;
    for _ in 0..20_000 {
        let r = Region::new(shape).unwrap();
        let words = r.as_mut_ptr().cast::<u32>();
        for at in [1, 2, 3, 16, 17, 18] {
            if rng.next().is_multiple_of(3) {
                // SAFETY: inside the header; nothing else uses this region yet.
                unsafe { words.add(at).write_volatile(rng.edge()) };
            }
        }
        // SAFETY: as above.
        let f = |at: usize| u64::from(unsafe { words.add(at).read_volatile() });
        let need = match f(1) {
            1 => Some(4096 + f(2) * 8),
            2 => Some(4096 + (f(2) * f(16) + f(18) * f(17)) * 4),
            _ => None,
        };
        if ioctl(&device, IOCTL_ATTACH, &[], r.as_mut_ptr(), len, Duration::ZERO) {
            taken += 1;
            assert_eq!(f(0), u64::from(MAGIC));
            assert!(need.is_some_and(|n| n <= u64::from(len)), "took a region of {len} bytes that needs {need:?}");
        }
    }
    println!("{taken} of 20000 random headers were valid shapes and taken");
    assert!(rate(&played) > 40_000 && rate(&recorded) > 40_000, "the apps go on");
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn a_region_rewritten_while_in_use_harms_nobody() {
    if !enabled() {
        return;
    }
    let (_play, _rec, played, recorded) = apps();
    let region = Region::new(Shape::new(256, 8, 8).unwrap()).unwrap();
    let base = region.as_mut_ptr() as usize;
    let stop = Arc::new(AtomicBool::new(false));
    let vandals: Vec<_> = (1..=3u64)
        .map(|seed| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut rng = Rng(seed);
                while !stop.load(Ordering::Relaxed) {
                    let word = (rng.next() % 32) as usize; // the whole header, the driver's fields too
                    let v = if rng.next().is_multiple_of(2) { rng.next() } else { u64::from(rng.edge()) };
                    // SAFETY: inside the region, which outlives this thread.
                    unsafe { (base as *mut u64).add(word % 16).write_volatile(v) };
                }
            })
        })
        .collect();
    let device = open(USER_PATH);
    // SAFETY: the vandals run while the request is pending; that is the test.
    for round in 0..4 {
        // Attached with a good header, then spoiled at once by the threads above.
        let fresh = Region::new(Shape::new(256, 8, 8).unwrap()).unwrap();
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            // The header is only sometimes whole at the moment of the request.
            // SAFETY: both regions are this long; the threads race on purpose.
            unsafe { std::ptr::copy_nonoverlapping(fresh.as_mut_ptr(), region.as_mut_ptr(), 112) };
            let before = recorded.load(Ordering::Relaxed);
            if ioctl(&device, IOCTL_ATTACH, &[], region.as_mut_ptr(), region.len() as u32, Duration::from_secs(1)) {
                let frames = recorded.load(Ordering::Relaxed) - before;
                println!("round {round}: {frames} frames recorded in 1 s under attack");
                assert!(frames > 40_000, "round {round}: the recording stalled: {frames} frames in 1 s");
                break;
            }
        }
        assert!(started.elapsed() < Duration::from_secs(5), "round {round}: never attached");
    }
    stop.store(true, Ordering::Relaxed);
    for v in vandals {
        v.join().unwrap();
    }
    drop(device);
    assert!(rate(&played) > 40_000 && rate(&recorded) > 40_000, "the apps go on afterwards");
    VaioSlot::open(48_000.0, 256, 2, 2).expect("and a real engine can attach");
}

// Kernel streaming, below WASAPI: any program can open the filters' pins itself.

const KS_AUDIO: GUID = GUID::from_u128(0x6994AD04_93EF_11D0_A3CC_00A0C9223196);
const KS_CONNECTION: GUID = GUID::from_u128(0x1D58C920_AC9B_11CF_A5D6_28DB04C10000);
const KS_RTAUDIO: GUID = GUID::from_u128(0xA855A48C_2F78_4729_9051_1968746B9EEF);
const KS_AUDIO_PROPS: GUID = GUID::from_u128(0x45FFAAA0_6E1B_11D0_BCF2_444553540000);
const IOCTL_KS_PROPERTY: u32 = 0x002F_0003;

fn filter_path(name: &str) -> String {
    let mut len = 0u32;
    // SAFETY: valid pointers; the buffer has the size just asked for.
    let list = unsafe {
        let r = CM_Get_Device_Interface_List_SizeW(
            &mut len,
            &KS_AUDIO,
            PCWSTR::null(),
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        );
        assert_eq!(r, CR_SUCCESS);
        let mut buf = vec![0u16; len as usize];
        let r =
            CM_Get_Device_Interface_ListW(&KS_AUDIO, PCWSTR::null(), &mut buf, CM_GET_DEVICE_INTERFACE_LIST_PRESENT);
        assert_eq!(r, CR_SUCCESS);
        String::from_utf16_lossy(&buf)
    };
    list.split('\0')
        .find(|p| p.to_lowercase().ends_with(name))
        .unwrap_or_else(|| panic!("no {name} in {list}"))
        .to_string()
}

struct Format {
    size: u32,
    tag: u16,
    channels: u16,
    rate: u32,
    avg: u32,
    align: u16,
    bits: u16,
    cb: u16,
    valid: u16,
    mask: u32,
}

const STEREO: Format = Format {
    size: 104,
    tag: 0xFFFE,
    channels: 2,
    rate: 48_000,
    avg: 384_000,
    align: 8,
    bits: 32,
    cb: 22,
    valid: 32,
    mask: 3,
};

/// KSPIN_CONNECT followed by KSDATAFORMAT_WAVEFORMATEXTENSIBLE, 8-byte aligned.
fn connect(pin: u32, f: &Format) -> Vec<u64> {
    let mut b: Vec<u8> = Vec::new();
    let guid = |b: &mut Vec<u8>, g: u128| {
        let g = GUID::from_u128(g);
        b.extend(g.data1.to_le_bytes());
        b.extend(g.data2.to_le_bytes());
        b.extend(g.data3.to_le_bytes());
        b.extend(g.data4);
    };
    guid(&mut b, 0x1A8766A0_62CE_11CF_A5D6_28DB04C10000); // the standard interface: looped streaming
    b.extend([1u32, 0].iter().flat_map(|v| v.to_le_bytes()));
    guid(&mut b, 0x4747B320_62CE_11CF_A5D6_28DB04C10000); // the standard medium
    b.extend([0u32, 0, pin, 0, 0, 0, 0x4000_0000, 1].iter().flat_map(|v| v.to_le_bytes()));
    assert_eq!(b.len(), size_of::<KSPIN_CONNECT>());
    b.extend([f.size, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()));
    guid(&mut b, 0x73647561_0000_0010_8000_00AA00389B71); // audio
    guid(&mut b, 0x00000001_0000_0010_8000_00AA00389B71); // PCM
    guid(&mut b, 0x05589F81_C356_11CE_BF01_00AA0055595A); // WAVEFORMATEX
    b.extend(f.tag.to_le_bytes());
    b.extend(f.channels.to_le_bytes());
    b.extend(f.rate.to_le_bytes());
    b.extend(f.avg.to_le_bytes());
    b.extend(f.align.to_le_bytes());
    b.extend(f.bits.to_le_bytes());
    b.extend(f.cb.to_le_bytes());
    b.extend(f.valid.to_le_bytes());
    b.extend(f.mask.to_le_bytes());
    guid(&mut b, 0x00000001_0000_0010_8000_00AA00389B71);
    b.resize(b.len().next_multiple_of(8), 0);
    b.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect()
}

fn create_pin(filter: &Handle, pin: u32, f: &Format) -> Option<Handle> {
    let c = connect(pin, f);
    let mut h = HANDLE::default();
    // SAFETY: a whole KSPIN_CONNECT and format, aligned; `h` is written on success.
    let r = unsafe { KsCreatePin(filter.0, c.as_ptr().cast(), (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0, &mut h) };
    (r == 0).then(|| Handle(h))
}

fn property(set: GUID, id: u32, flags: u32, extra: &[u64]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(set.data1.to_le_bytes());
    b.extend(set.data2.to_le_bytes());
    b.extend(set.data3.to_le_bytes());
    b.extend(set.data4);
    b.extend(id.to_le_bytes());
    b.extend(flags.to_le_bytes());
    b.extend(extra.iter().flat_map(|v| v.to_le_bytes()));
    b
}

/// Sends a property request; true if the driver accepted it.
fn send(pin: &Handle, request: &[u8], value: &mut [u64], bytes: usize) -> bool {
    assert!(bytes <= value.len() * 8);
    // SAFETY: valid buffers, and the call is over (or cancelled) before they go.
    unsafe {
        let event = Handle(CreateEventW(None, true, false, None).unwrap());
        let mut ov = OVERLAPPED { hEvent: event.0, ..Default::default() };
        let mut n = 0;
        let sent = DeviceIoControl(
            pin.0,
            IOCTL_KS_PROPERTY,
            Some(request.as_ptr().cast()),
            request.len() as u32,
            Some(value.as_mut_ptr().cast()),
            bytes as u32,
            None,
            Some(&mut ov),
        );
        match sent {
            Err(e) if e.code() != ERROR_IO_PENDING.to_hresult() => false,
            _ => GetOverlappedResult(pin.0, &ov, &mut n, true).is_ok(),
        }
    }
}

fn set_state(pin: &Handle, state: u32) -> bool {
    send(pin, &property(KS_CONNECTION, 0, 2, &[]), &mut [u64::from(state)], 4)
}

/// Everything a client may ask of a pin about its position.
fn ask_positions(pin: &Handle) {
    let mut v = [0u64; 8];
    send(pin, &property(KS_AUDIO_PROPS, 5, 1, &[]), &mut v, 16);
    for (id, bytes) in [(2, 12), (3, 40), (4, 40), (8, 4), (9, 4), (10, 16), (11, 24)] {
        send(pin, &property(KS_RTAUDIO, id, 1, &[]), &mut v, bytes);
    }
    for packet in [0u64, 1, 2, u64::MAX] {
        send(pin, &property(KS_RTAUDIO, 12, 2, &[]), &mut [packet, 0], 12); // the next packet to play
    }
}

#[test]
#[ignore = "needs the VAIO driver (VM only)"]
fn raw_pins_with_bad_formats_and_buffers_are_survived() {
    if !enabled() {
        return;
    }
    for (name, pin_id) in [("\\waverecord", 1), ("\\wavespeaker", 0)] {
        let filter = open(&filter_path(name));
        assert!(create_pin(&filter, pin_id, &STEREO).is_some(), "{name}: the plain format opens");
        let bad = [
            Format { channels: 0, align: 0, ..STEREO },
            Format { channels: 3, align: 12, mask: 7, ..STEREO },
            Format { channels: 0xFFFF, ..STEREO },
            Format { align: 0, ..STEREO },
            Format { align: 7, ..STEREO },
            Format { rate: 0, ..STEREO },
            Format { rate: 44_100, ..STEREO },
            Format { bits: 16, ..STEREO },
            Format { bits: 0, ..STEREO },
            Format { valid: 24, ..STEREO },
            Format { mask: 0xFFFF_FFFF, ..STEREO },
            Format { cb: 0xFFFF, ..STEREO },
            Format { cb: 0, ..STEREO },
            Format { size: 64, ..STEREO },
            Format { size: 82, ..STEREO },
            Format { size: 0, ..STEREO },
            Format { size: u32::MAX, ..STEREO },
        ];
        for (i, f) in bad.iter().enumerate() {
            assert!(create_pin(&filter, pin_id, f).is_none(), "{name}: bad format {i} was taken");
        }
        // The average rate is the caller's own arithmetic; the driver must not divide by it.
        for avg in [0, 1, u32::MAX] {
            let Some(pin) = create_pin(&filter, pin_id, &Format { avg, ..STEREO }) else { continue };
            println!("{name}: opens with an average of {avg} bytes/s");
            let mut out = [0u64; 2];
            send(&pin, &property(KS_RTAUDIO, 5, 1, &[0, 7680 | 2 << 32]), &mut out, 16);
            for state in [1, 2, 3] {
                set_state(&pin, state);
            }
            std::thread::sleep(Duration::from_millis(30));
            ask_positions(&pin);
        }
        // Running with no buffer at all, then closed while running.
        let pin = create_pin(&filter, pin_id, &STEREO).unwrap();
        for state in [1, 2, 3] {
            set_state(&pin, state);
        }
        std::thread::sleep(Duration::from_millis(30));
        ask_positions(&pin);
        drop(pin);
        // Odd buffers, with and without notifications.
        let mut run = 0;
        for size in [0u32, 1, 7, 8, 9, 100, 4096, 7680, 7688, 1 << 20, 0x7FFF_FFF8, u32::MAX] {
            for count in [None, Some(0u32), Some(1), Some(2), Some(3), Some(size), Some(u32::MAX)] {
                let pin = create_pin(&filter, pin_id, &STEREO).unwrap();
                let mut out = [0u64; 2];
                let request = match count {
                    None => property(KS_RTAUDIO, 1, 1, &[0, u64::from(size)]),
                    Some(c) => property(KS_RTAUDIO, 5, 1, &[0, u64::from(size) | u64::from(c) << 32]),
                };
                let got = send(&pin, &request, &mut out, 16);
                if !got && size > 8 && size < 1 << 20 && count.is_none_or(|c| c == 2) && size.is_multiple_of(2) {
                    println!("{name}: {size} bytes, {count:?}: refused");
                }
                // SAFETY: a plain event.
                let event = Handle(unsafe { CreateEventW(None, false, false, None) }.unwrap());
                let ev = [event.0 .0 as u64];
                send(&pin, &property(KS_RTAUDIO, 6, 1, &ev), &mut out, 0);
                let ran = [1, 2, 3].iter().all(|s| set_state(&pin, *s));
                run += u32::from(got && ran);
                // Events come and go while the timer signals them.
                let until = Instant::now() + Duration::from_millis(20);
                while Instant::now() < until {
                    // SAFETY: as above.
                    let e = Handle(unsafe { CreateEventW(None, false, false, None) }.unwrap());
                    let ev = [e.0 .0 as u64];
                    send(&pin, &property(KS_RTAUDIO, 6, 1, &ev), &mut out, 0);
                    ask_positions(&pin);
                    send(&pin, &property(KS_RTAUDIO, 7, 1, &ev), &mut out, 0);
                }
                // SAFETY: still open.
                let _ = unsafe { SetEvent(event.0) };
                if count != Some(1) {
                    set_state(&pin, 2);
                    set_state(&pin, 3); // paused and resumed
                    set_state(&pin, 0); // and stopped without a pause
                }
            }
        }
        println!("{name}: {run} odd buffers ran");
        assert!(run > 10, "{name}: the buffers were mostly refused, so little was tested");
    }
    // And ordinary apps still work.
    let (_play, _rec, played, recorded) = apps();
    assert!(rate(&played) > 40_000 && rate(&recorded) > 40_000);
}
