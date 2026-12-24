//! Photos of plugin editors: reading a window's picture, and opening one
//! plugin out of sight to take one.

use std::collections::HashMap;

/// A picture of one plugin's editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Photo {
    /// The plugin's file and its id there.
    pub path: String,
    pub id: String,
    pub picture: Picture,
}

/// Pixels as Windows gives them, top row first: blue, green, red, unused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub bgrx: Vec<u8>,
}

/// About as many pixels are looked at to judge a picture.
const SAMPLES: usize = 30_000;
/// A colour this near another, in each of its parts, is the same.
const NEAR: i32 = 8;
/// This share of one colour is no picture: an editor that has not drawn yet,
/// or one that cannot be read.
const FLAT: f32 = 0.993;
/// Smaller windows are not an editor.
const SMALLEST: u32 = 24;

impl Picture {
    fn samples(&self) -> impl Iterator<Item = [i32; 3]> + '_ {
        let count = self.bgrx.len() / 4;
        // Odd, so it does not walk down a column.
        let step = (count / SAMPLES).max(1) | 1;
        self.bgrx.chunks_exact(4).step_by(step).map(|p| [i32::from(p[0]), i32::from(p[1]), i32::from(p[2])])
    }

    /// Whether it is (nearly) all one colour.
    pub fn is_flat(&self) -> bool {
        let mut counts: HashMap<[i32; 3], usize> = HashMap::new();
        let mut all = 0usize;
        for p in self.samples() {
            *counts.entry(p.map(|v| v / 4)).or_default() += 1;
            all += 1;
        }
        // Of equals the brightest: the same picture must always get the same answer.
        let Some((most, _)) = counts.into_iter().max_by_key(|(c, n)| (*n, *c)) else { return true };
        let most = most.map(|v| v * 4 + 2);
        let same = self.samples().filter(|p| near(*p, most)).count();
        same as f32 >= all as f32 * FLAT
    }

    /// Whether hardly anything differs from `other`.
    fn still(&self, other: &Picture) -> bool {
        (self.width, self.height) == (other.width, other.height)
            && self.samples().zip(other.samples()).filter(|(a, b)| !near(*a, *b)).count()
                <= self.samples().count() / 500
    }

    pub fn into_rgba(mut self) -> Vec<u8> {
        for p in self.bgrx.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        self.bgrx
    }
}

fn near(a: [i32; 3], b: [i32; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= NEAR)
}

#[cfg(windows)]
pub use imp::photograph;
#[cfg(windows)]
pub(crate) use imp::shoot;

#[cfg(not(windows))]
pub(crate) fn shoot(_window: isize) -> Option<Picture> {
    None
}

#[cfg(not(windows))]
pub fn photograph(
    _path: &std::path::Path,
    _id: &str,
    _limit: std::time::Duration,
    _keep: impl FnOnce(Photo) -> Result<(), String>,
) -> Result<(), String> {
    Err("editors are photographed on Windows only".into())
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC, SelectObject,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, SRCCOPY,
    };
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS, PW_CLIENTONLY};
    use windows::Win32::System::Diagnostics::Debug::{
        SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX,
    };
    use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, EnumWindows, GetClientRect, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        SetWindowPos, SetWindowsHookExW, UnhookWindowsHookEx, CBT_CREATEWNDW, HCBT_ACTIVATE, HCBT_CREATEWND, HHOOK,
        SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, WH_CBT, WS_CHILD,
    };

    use super::{Photo, Picture, SMALLEST};
    use crate::editor;
    use crate::thread::{make_for_photo, pump_messages, wait, windows_setup, Com, Source};
    use crate::wake::Wake;

    /// Also what the graphics card drew.
    const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
    /// Larger windows are not read.
    const LARGEST: i32 = 8_192;

    /// The picture in window `window`; `None` if it is not shown or cannot be
    /// read.
    pub(crate) fn shoot(window: isize) -> Option<Picture> {
        let hwnd = HWND(window as *mut c_void);
        // SAFETY: read-only queries, harmless for a window that is gone.
        let r = unsafe {
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return None;
            }
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r).ok()?;
            r
        };
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w < SMALLEST as i32 || h < SMALLEST as i32 || w > LARGEST || h > LARGEST {
            return None;
        }
        let printed = draw(w, h, |to| {
            // SAFETY: a visible window, and a device context of ours.
            unsafe { PrintWindow(hwnd, to, PRINT_WINDOW_FLAGS(PW_CLIENTONLY.0 | PW_RENDERFULLCONTENT.0)) }.as_bool()
        });
        printed.filter(|p| !p.is_flat()).or_else(|| {
            let copied = draw(w, h, |to| {
                // SAFETY: the window's own device context, given back.
                unsafe {
                    let from = GetDC(Some(hwnd));
                    if from.is_invalid() {
                        return false;
                    }
                    let ok = BitBlt(to, 0, 0, w, h, Some(from), 0, 0, SRCCOPY).is_ok();
                    ReleaseDC(Some(hwnd), from);
                    ok
                }
            });
            copied.filter(|p| !p.is_flat())
        })
    }

    /// What `paint` draws on a bitmap of `w` × `h`.
    fn draw(w: i32, h: i32, paint: impl FnOnce(HDC) -> bool) -> Option<Picture> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // the top row first
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: a memory context and a bitmap of our own, both freed here;
        // `bits` points to `w * h * 4` bytes while the bitmap lives.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let out = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) => {
                    let old = SelectObject(dc, bitmap.into());
                    let drawn = paint(dc) && !bits.is_null();
                    let _ = GdiFlush();
                    let picture = drawn.then(|| Picture {
                        width: w as u32,
                        height: h as u32,
                        bgrx: std::slice::from_raw_parts(bits.cast::<u8>(), w as usize * h as usize * 4).to_vec(),
                    });
                    SelectObject(dc, old);
                    let _ = DeleteObject(bitmap.into());
                    picture
                }
                Err(_) => None,
            };
            let _ = DeleteDC(dc);
            out
        }
    }

    /// Keeps every window of this process off the monitors and out of the
    /// foreground: a plugin may open more than its editor.
    struct OutOfSight(Option<HHOOK>);

    impl OutOfSight {
        fn start() -> OutOfSight {
            editor::out_of_sight(true);
            // SAFETY: a hook on this thread only, removed on drop.
            let hook = unsafe { SetWindowsHookExW(WH_CBT, Some(on_window), None, GetCurrentThreadId()) };
            // Windows of other threads, and those that move themselves. It
            // ends with this process.
            let _ = std::thread::Builder::new().name("confluence-out-of-sight".into()).spawn(|| loop {
                own_windows(|hwnd, r| {
                    if editor::on_screen(&r) {
                        let (x, y) = editor::hidden_corner();
                        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
                        // SAFETY: a window of this process; harmless if it is gone.
                        let _ = unsafe { SetWindowPos(hwnd, None, x, y, 0, 0, flags) };
                    }
                });
                std::thread::sleep(Duration::from_millis(15));
            });
            OutOfSight(hook.ok())
        }
    }

    impl Drop for OutOfSight {
        fn drop(&mut self) {
            if let Some(h) = self.0.take() {
                // SAFETY: our own hook.
                let _ = unsafe { UnhookWindowsHookEx(h) };
            }
            editor::out_of_sight(false);
        }
    }

    unsafe extern "system" fn on_window(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code == HCBT_ACTIVATE as i32 {
            return LRESULT(1); // refused
        }
        if code == HCBT_CREATEWND as i32 {
            // SAFETY: Windows passes a CBT_CREATEWNDW for this code, whose
            // place on the screen may be changed.
            unsafe {
                if let Some(made) = (lp.0 as *const CBT_CREATEWNDW).as_ref().and_then(|c| c.lpcs.as_mut()) {
                    if made.style as u32 & WS_CHILD.0 == 0 {
                        (made.x, made.y) = editor::hidden_corner();
                    }
                }
            }
        }
        // SAFETY: passed on as it came.
        unsafe { CallNextHookEx(None, code, wp, lp) }
    }

    /// Calls `f` with each visible top-level window of this process.
    fn own_windows(mut f: impl FnMut(HWND, RECT)) {
        unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
            // SAFETY: `lp` is the closure below, alive during the call.
            let f = unsafe { &mut *(lp.0 as *mut &mut dyn FnMut(HWND, RECT)) };
            let (mut pid, mut r) = (0, RECT::default());
            // SAFETY: read-only queries.
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == GetCurrentProcessId()
                    && IsWindowVisible(hwnd).as_bool()
                    && GetWindowRect(hwnd, &mut r).is_ok()
                {
                    f(hwnd, r);
                }
            }
            true.into()
        }
        let mut f: &mut dyn FnMut(HWND, RECT) = &mut f;
        // SAFETY: the callback only runs during this call.
        let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut f as *mut _ as isize)) };
    }

    /// The largest window of this process: an editor that is not in ours.
    fn largest_window() -> Option<isize> {
        let mut best = (0i64, None);
        own_windows(|hwnd, r| {
            let area = i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
            if area > best.0 {
                best = (area, Some(hwnd.0 as isize));
            }
        });
        best.1
    }

    /// Opens plugin `id` of the file `path` out of sight, waits up to `limit`
    /// for its editor to stop changing and gives its photo to `keep`; then
    /// closes it. Only for a process of its own: the plugin may crash it, hang
    /// it, or ask the user something no one will see.
    pub fn photograph(
        path: &Path,
        id: &str,
        limit: Duration,
        keep: impl FnOnce(Photo) -> Result<(), String>,
    ) -> Result<(), String> {
        // No "has stopped working" window either.
        // SAFETY: a setting of this process.
        unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX) };
        let _com = Com::init();
        windows_setup();
        let _hidden = OutOfSight::start();
        let wake = Wake::new().map_err(|e| e.to_string())?;
        let mut hosted = make_for_photo(&Source::File(path.to_path_buf()), id)?;
        hosted.open_editor(1, "Confluence photo")?;
        let opened = Instant::now();
        let (mut last, mut calm, mut next) = (None::<Picture>, 0, opened + Duration::from_millis(500));
        while opened.elapsed() < limit {
            wait(&wake);
            pump_messages();
            hosted.idle();
            // Sizes the plugin asked for: no user is resizing it.
            editor::take_events();
            if Instant::now() < next {
                continue;
            }
            next = Instant::now() + Duration::from_millis(200);
            let Some(now) = hosted.window().or_else(largest_window).and_then(shoot) else { continue };
            calm = if last.as_ref().is_some_and(|l| l.still(&now)) { calm + 1 } else { 0 };
            last = Some(now);
            if calm >= 3 {
                break;
            }
        }
        let picture = last.ok_or("its editor showed nothing that could be photographed")?;
        let kept = keep(Photo { path: path.display().to_string(), id: id.to_string(), picture });
        hosted.close_editor();
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: u32, h: u32, at: impl Fn(u32, u32) -> [u8; 3]) -> Picture {
        let bgrx = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| {
            let [b, g, r] = at(x, y);
            [b, g, r, 0]
        });
        Picture { width: w, height: h, bgrx: bgrx.collect() }
    }

    #[test]
    fn a_window_of_one_colour_is_no_picture() {
        assert!(picture(600, 400, |_, _| [0, 0, 0]).is_flat());
        assert!(picture(600, 400, |_, _| [255, 255, 255]).is_flat());
        let noise = picture(600, 400, |x, y| [(30 + (x * 7 + y * 3) % 5) as u8; 3]);
        assert!(noise.is_flat(), "noise no one sees");
        let caret = picture(600, 400, |x, y| if x == 40 && (20..60).contains(&y) { [255; 3] } else { [240; 3] });
        assert!(caret.is_flat(), "a text cursor alone");
        assert!(Picture { width: 0, height: 0, bgrx: Vec::new() }.is_flat());
    }

    #[test]
    fn a_plain_editor_with_a_few_controls_is_a_picture() {
        let knob =
            picture(600, 400, |x, y| if x.abs_diff(300) + y.abs_diff(200) < 60 { [40, 90, 220] } else { [28; 3] });
        assert!(!knob.is_flat());
        let fade = picture(600, 400, |x, _| [(x / 3) as u8, 20, 40]);
        assert!(!fade.is_flat());
        assert_eq!(knob.into_rgba()[..4], [28, 28, 28, 255]);
        assert_eq!(picture(1, 1, |_, _| [1, 2, 3]).into_rgba(), [3, 2, 1, 255]);
    }

    #[test]
    fn a_moving_meter_is_told_from_a_picture_at_rest() {
        let meter =
            |k: u32| picture(400, 300, move |x, y| if x < 40 && y < k { [0, 255, 0] } else { [(x / 2) as u8; 3] });
        assert!(meter(100).still(&meter(100)));
        assert!(!meter(100).still(&meter(200)));
        assert!(!meter(100).still(&picture(300, 400, |_, _| [0; 3])));
    }
}
