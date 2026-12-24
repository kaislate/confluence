//! The gain plugin's editor: a fixed-size window embedded in the host's. A
//! click in it sets Gain to [`EDITOR_CLICK_GAIN`] dB, as if a knob was moved,
//! and the plugin reports the change like any edit made in its own editor.

use std::cell::Cell;
use std::sync::OnceLock;

use clack_extensions::gui::{GuiApiType, GuiConfiguration, GuiSize, PluginGuiImpl, Window};
use clack_plugin::prelude::*;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect, SelectObject, SetBkMode,
    SetTextColor, DT_CENTER, DT_SINGLELINE, DT_VCENTER, HDC, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW, MessageBoxW, PostMessageW,
    RegisterClassW, SetWindowLongPtrW, ShowWindow, GWLP_USERDATA, MB_OK, SW_HIDE, SW_SHOW, WINDOW_EX_STYLE,
    WM_LBUTTONDOWN, WM_PAINT, WM_RBUTTONDOWN, WM_USER, WNDCLASSW, WS_CHILD, WS_VISIBLE,
};

use crate::{GainMain, GainShared};

/// The editor's fixed size.
pub const EDITOR_SIZE: (u32, u32) = (320, 180);
/// What a click in the editor sets Gain to.
pub const EDITOR_CLICK_GAIN: f64 = -12.0;
/// The text the editor shows (tests look for its window by it).
pub const EDITOR_TEXT: &str = "Confluence Test Gain";

/// What the plugin that waits for an answer asks.
pub const QUESTION: &str = "Confluence Test Question";

/// The editor window while it exists.
#[derive(Default)]
pub struct Editor {
    hwnd: Cell<isize>,
}

fn class() -> PCWSTR {
    static REGISTERED: OnceLock<()> = OnceLock::new();
    let name = w!("ConfluenceTestGainEditor");
    REGISTERED.get_or_init(|| {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc_),
            // SAFETY: this module's handle.
            hInstance: unsafe { GetModuleHandleW(None) }.map(Into::into).unwrap_or_default(),
            lpszClassName: name,
            ..Default::default()
        };
        // SAFETY: the class struct is valid for the call.
        unsafe { RegisterClassW(&wc) };
    });
    name
}

/// A face that is not easily mistaken for another: teal to violet, and three
/// round knobs of different colours.
fn draw_face(dc: HDC, r: &RECT) {
    let color = |r: i32, g: i32, b: i32| COLORREF((r | g << 8 | b << 16) as u32);
    // SAFETY: drawing on the given device context with brushes of our own.
    unsafe {
        for y in (0..r.bottom).step_by(4) {
            let brush = CreateSolidBrush(color(20 + y / 2, 120 - y / 3, 130 + y / 3));
            FillRect(dc, &RECT { left: 0, top: y, right: r.right, bottom: y + 4 }, brush);
            let _ = DeleteObject(brush.into());
        }
        for (i, knob) in [color(250, 190, 40), color(240, 80, 90), color(90, 230, 150)].into_iter().enumerate() {
            let brush = CreateSolidBrush(knob);
            let old = SelectObject(dc, brush.into());
            let x = 40 + i as i32 * 90;
            let _ = Ellipse(dc, x, 20, x + 56, 76);
            SelectObject(dc, old);
            let _ = DeleteObject(brush.into());
        }
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, color(255, 255, 255));
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Test hook: a right click starts a message flood (each message posts
        // the next), like a badly behaved editor that never lets its queue empty.
        WM_RBUTTONDOWN | WM_USER => {
            // SAFETY: posting to our own window.
            let _ = unsafe { PostMessageW(Some(hwnd), WM_USER, WPARAM(0), LPARAM(0)) };
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            // SAFETY: set to the plugin's shared state, which outlives the window.
            let shared = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const GainShared;
            if let Some(shared) = unsafe { shared.as_ref() } {
                shared.edit_gain(EDITOR_CLICK_GAIN);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: standard paint sequence on our own window.
            unsafe {
                let dc = BeginPaint(hwnd, &mut ps);
                let mut rect = Default::default();
                let _ = GetClientRect(hwnd, &mut rect);
                draw_face(dc, &rect);
                let mut text: Vec<u16> = EDITOR_TEXT.encode_utf16().collect();
                DrawTextW(dc, &mut text, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        // SAFETY: default handling.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

impl PluginGuiImpl for GainMain<'_> {
    fn is_api_supported(&self, configuration: GuiConfiguration) -> bool {
        configuration.api_type == GuiApiType::WIN32 && !configuration.is_floating
    }

    fn get_preferred_api(&self) -> Option<GuiConfiguration<'_>> {
        Some(GuiConfiguration { api_type: GuiApiType::WIN32, is_floating: false })
    }

    fn create(&self, configuration: GuiConfiguration) -> Result<(), PluginError> {
        if self.is_api_supported(configuration) {
            Ok(())
        } else {
            Err(PluginError::Message("only an embedded Win32 editor"))
        }
    }

    fn destroy(&self) {
        let h = self.editor.hwnd.replace(0);
        if h != 0 {
            // SAFETY: our own child window.
            let _ = unsafe { DestroyWindow(HWND(h as *mut _)) };
        }
    }

    fn set_scale(&self, _scale: f64) -> Result<(), PluginError> {
        Ok(())
    }

    fn get_size(&self) -> Option<GuiSize> {
        Some(GuiSize { width: EDITOR_SIZE.0, height: EDITOR_SIZE.1 })
    }

    fn set_size(&self, _size: GuiSize) -> Result<(), PluginError> {
        Ok(())
    }

    fn set_parent(&self, window: Window) -> Result<(), PluginError> {
        if self.shared.asks {
            // SAFETY: a message box of its own, as a licence dialog is.
            unsafe { MessageBoxW(None, w!("Is there a licence?"), &HSTRING::from(QUESTION), MB_OK) };
        }
        let parent = window.as_win32_hwnd().ok_or(PluginError::Message("not a Win32 window"))?;
        // SAFETY: the host's window outlives this child (destroy comes first).
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class(),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                EDITOR_SIZE.0 as i32,
                EDITOR_SIZE.1 as i32,
                Some(HWND(parent)),
                None,
                GetModuleHandleW(None).ok().map(Into::into),
                None,
            )
        }
        .map_err(|_| PluginError::Message("could not create the editor"))?;
        // SAFETY: the shared state outlives the window (destroyed in `destroy`).
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, self.shared as *const GainShared as isize) };
        self.editor.hwnd.set(hwnd.0 as isize);
        Ok(())
    }

    fn set_transient(&self, _window: Window) -> Result<(), PluginError> {
        Ok(())
    }

    fn suggest_title(&self, _title: &str) {}

    fn show(&self) -> Result<(), PluginError> {
        let h = self.editor.hwnd.get();
        // SAFETY: our own child window, if any.
        if h != 0 {
            let _ = unsafe { ShowWindow(HWND(h as *mut _), SW_SHOW) };
        }
        Ok(())
    }

    fn hide(&self) -> Result<(), PluginError> {
        let h = self.editor.hwnd.get();
        if h != 0 {
            // SAFETY: as above.
            let _ = unsafe { ShowWindow(HWND(h as *mut _), SW_HIDE) };
        }
        Ok(())
    }
}
