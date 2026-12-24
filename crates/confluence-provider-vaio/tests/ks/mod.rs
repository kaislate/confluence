//! The driver's streams as any program can open them, below WASAPI and without
//! the Windows audio service.
#![allow(dead_code)] // each test program uses its own part

use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW, CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CR_SUCCESS,
};
use windows::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, HANDLE};
use windows::Win32::Media::KernelStreaming::{KsCreatePin, KSPIN_CONNECT};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING,
};
use windows::Win32::System::Threading::CreateEventW;
use windows::Win32::System::IO::{DeviceIoControl, GetOverlappedResult, OVERLAPPED};

pub struct Handle(pub HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: opened by its owner, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub fn open(path: &str) -> Handle {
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

pub const KS_AUDIO: GUID = GUID::from_u128(0x6994AD04_93EF_11D0_A3CC_00A0C9223196);
pub const KS_CONNECTION: GUID = GUID::from_u128(0x1D58C920_AC9B_11CF_A5D6_28DB04C10000);
pub const KS_RTAUDIO: GUID = GUID::from_u128(0xA855A48C_2F78_4729_9051_1968746B9EEF);
pub const KS_AUDIO_PROPS: GUID = GUID::from_u128(0x45FFAAA0_6E1B_11D0_BCF2_444553540000);
pub const KS_PIN: GUID = GUID::from_u128(0x8C134960_51AD_11CF_878A_94F801C10000);
pub const KS_AUDIO_TYPE: u128 = 0x73647561_0000_0010_8000_00AA00389B71;
pub const KS_PCM: u128 = 0x00000001_0000_0010_8000_00AA00389B71;
pub const KS_WAVEFORMATEX: u128 = 0x05589F81_C356_11CE_BF01_00AA0055595A;
pub const IOCTL_KS_PROPERTY: u32 = 0x002F_0003;

pub fn filter_path(name: &str) -> String {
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

pub struct Format {
    pub size: u32,
    pub tag: u16,
    pub channels: u16,
    pub rate: u32,
    pub avg: u32,
    pub align: u16,
    pub bits: u16,
    pub cb: u16,
    pub valid: u16,
    pub mask: u32,
}

pub const STEREO: Format = Format {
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
pub fn connect(pin: u32, f: &Format) -> Vec<u64> {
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
    guid(&mut b, KS_AUDIO_TYPE);
    guid(&mut b, KS_PCM);
    guid(&mut b, KS_WAVEFORMATEX);
    b.extend(f.tag.to_le_bytes());
    b.extend(f.channels.to_le_bytes());
    b.extend(f.rate.to_le_bytes());
    b.extend(f.avg.to_le_bytes());
    b.extend(f.align.to_le_bytes());
    b.extend(f.bits.to_le_bytes());
    b.extend(f.cb.to_le_bytes());
    b.extend(f.valid.to_le_bytes());
    b.extend(f.mask.to_le_bytes());
    guid(&mut b, KS_PCM);
    b.resize(b.len().next_multiple_of(8), 0);
    b.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect()
}

pub fn create_pin(filter: &Handle, pin: u32, f: &Format) -> Option<Handle> {
    let c = connect(pin, f);
    let mut h = HANDLE::default();
    // SAFETY: a whole KSPIN_CONNECT and format, aligned; `h` is written on success.
    let r = unsafe { KsCreatePin(filter.0, c.as_ptr().cast(), (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0, &mut h) };
    (r == 0).then(|| Handle(h))
}

pub fn property(set: GUID, id: u32, flags: u32, extra: &[u64]) -> Vec<u8> {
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
pub fn send(pin: &Handle, request: &[u8], value: &mut [u64], bytes: usize) -> bool {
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

pub fn set_state(pin: &Handle, state: u32) -> bool {
    send(pin, &property(KS_CONNECTION, 0, 2, &[]), &mut [u64::from(state)], 4)
}
