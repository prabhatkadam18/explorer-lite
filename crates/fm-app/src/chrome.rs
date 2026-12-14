//! Tabs in the title bar (Windows). The native caption is removed but the
//! native frame is kept, so resizing, the shadow, rounded corners, Aero snap,
//! double-click-to-maximize and the Windows 11 snap layouts flyout still work.
//!
//! How: the window procedure is subclassed. WM_NCCALCSIZE drops the caption
//! from the non-client area; WM_NCHITTEST reports the empty parts of the tab
//! strip as the caption and our maximize button as the real maximize button.

use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// Rectangles in client pixels: [left, top, right, bottom].
pub type PxRect = [i32; 4];

/// Where things are in the tab strip, updated every frame by the UI.
#[derive(Default, Clone)]
pub struct Layout {
    pub strip: PxRect,
    /// Tabs and buttons inside the strip; clicks there go to the app.
    pub interactive: Vec<PxRect>,
    pub max_button: PxRect,
}

static LAYOUT: Mutex<Option<Layout>> = Mutex::new(None);
static MAX_HOVER: AtomicBool = AtomicBool::new(false);
static MAX_PRESSED: AtomicBool = AtomicBool::new(false);
static CTX: OnceLock<egui::Context> = OnceLock::new();
/// Windows said its settings changed (colours, transparency, accent).
static SETTINGS_CHANGED: AtomicBool = AtomicBool::new(false);

/// True once after Windows' colour or transparency settings changed.
pub fn take_settings_changed() -> bool {
    SETTINGS_CHANGED.swap(false, Ordering::Relaxed)
}

pub fn set_layout(layout: Layout) {
    if let Ok(mut l) = LAYOUT.lock() {
        *l = Some(layout);
    }
}

/// Hover/press state of the maximize button (Windows owns its mouse input).
pub fn max_button_state() -> (bool, bool) {
    (MAX_HOVER.load(Ordering::Relaxed), MAX_PRESSED.load(Ordering::Relaxed))
}

fn contains(r: &PxRect, x: i32, y: i32) -> bool {
    x >= r[0] && x < r[2] && y >= r[1] && y < r[3]
}

#[cfg(windows)]
pub use imp::{install, set_glass};

#[cfg(not(windows))]
pub fn install(_hwnd: isize, _ctx: &egui::Context) -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_glass(_hwnd: isize, _dark: bool) -> bool {
    false
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsZoomed, SetWindowPos, ShowWindow, HTCAPTION, HTCLIENT, HTMAXBUTTON, HTTOP, NCCALCSIZE_PARAMS, SM_CXPADDEDBORDER,
        SM_CYFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_MAXIMIZE, SW_RESTORE,
        WM_DWMCOLORIZATIONCOLORCHANGED, WM_MOUSEMOVE, WM_NCCALCSIZE, WM_SETTINGCHANGE, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP,
        WM_NCMOUSELEAVE, WM_NCMOUSEMOVE,
    };

    const SUBCLASS_ID: usize = 0x4558_4C54; // "EXLT"

    /// Subclass the window. Returns false if that failed (keep the native title bar then).
    pub fn install(hwnd: isize, ctx: &egui::Context) -> bool {
        if hwnd == 0 {
            return false;
        }
        let _ = CTX.set(ctx.clone());
        let hwnd = hwnd as HWND;
        // SAFETY: hwnd is our live top-level window; this runs on its thread.
        unsafe {
            if SetWindowSubclass(hwnd, Some(proc), SUBCLASS_ID, 0) == 0 {
                return false;
            }
            // Make Windows recompute the frame with our WM_NCCALCSIZE.
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        true
    }

    /// Windows 11's Acrylic behind the whole window: the desktop shows through,
    /// blurred, wherever the app draws see-through colours. Windows does the
    /// blur. `dark` also picks the dark or light frame and blur tint.
    /// Returns false where Windows has no such effect (Windows 10, early 11):
    /// the app then draws solid backgrounds.
    pub fn set_glass(hwnd: isize, dark: bool) -> bool {
        use windows_sys::Win32::Graphics::Dwm::{
            DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
        };
        use windows_sys::Win32::UI::Controls::MARGINS;
        if hwnd == 0 {
            return false;
        }
        let hwnd = hwnd as HWND;
        let size = std::mem::size_of::<i32>() as u32;
        // SAFETY: our live window; each attribute gets an i32 of the stated size.
        unsafe {
            let dark_mode: i32 = dark as i32;
            DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &dark_mode as *const i32 as *const _, size);
            // The blur fills the frame extended over the whole client area.
            let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
            if DwmExtendFrameIntoClientArea(hwnd, &margins) < 0 {
                return false;
            }
            let backdrop: i32 = DWMSBT_TRANSIENTWINDOW;
            DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE as u32, &backdrop as *const i32 as *const _, size) >= 0
        }
    }

    /// Height of the resize border at the top, in pixels for this window's DPI.
    unsafe fn frame_y(hwnd: HWND) -> i32 {
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CYFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }

    fn repaint() {
        if let Some(ctx) = CTX.get() {
            ctx.request_repaint();
        }
    }

    fn set_hover(v: bool) {
        if MAX_HOVER.swap(v, Ordering::Relaxed) != v {
            repaint();
        }
    }

    unsafe extern "system" fn proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        match msg {
            WM_NCCALCSIZE if wparam != 0 => {
                // Let Windows lay out the normal frame, then give the caption
                // (and top border) back to the client area.
                let params = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
                let top = params.rgrc[0].top;
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                if r != 0 {
                    return r;
                }
                params.rgrc[0].top = top;
                // A maximized window hangs over the screen edge by the frame size.
                if IsZoomed(hwnd) != 0 {
                    params.rgrc[0].top += frame_y(hwnd);
                }
                0
            }
            WM_NCHITTEST => {
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                if r != HTCLIENT as LRESULT {
                    return r; // side and bottom borders, corners
                }
                let mut pt = POINT {
                    x: (lparam & 0xFFFF) as i16 as i32,
                    y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
                };
                ScreenToClient(hwnd, &mut pt);
                if IsZoomed(hwnd) == 0 && pt.y < frame_y(hwnd) {
                    return HTTOP as LRESULT;
                }
                let Ok(guard) = LAYOUT.try_lock() else { return r };
                let Some(layout) = guard.as_ref() else { return r };
                if contains(&layout.max_button, pt.x, pt.y) {
                    return HTMAXBUTTON as LRESULT;
                }
                if contains(&layout.strip, pt.x, pt.y) && !layout.interactive.iter().any(|i| contains(i, pt.x, pt.y)) {
                    return HTCAPTION as LRESULT;
                }
                r
            }
            WM_NCMOUSEMOVE => {
                let over = wparam == HTMAXBUTTON as WPARAM;
                set_hover(over);
                if over {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE | TME_NONCLIENT,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                } else {
                    MAX_PRESSED.store(false, Ordering::Relaxed);
                }
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_NCMOUSELEAVE | WM_MOUSEMOVE => {
                set_hover(false);
                MAX_PRESSED.store(false, Ordering::Relaxed);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wparam == HTMAXBUTTON as WPARAM => {
                MAX_PRESSED.store(true, Ordering::Relaxed);
                repaint();
                0
            }
            WM_NCLBUTTONUP if wparam == HTMAXBUTTON as WPARAM => {
                if MAX_PRESSED.swap(false, Ordering::Relaxed) {
                    ShowWindow(hwnd, if IsZoomed(hwnd) != 0 { SW_RESTORE } else { SW_MAXIMIZE });
                }
                repaint();
                0
            }
            WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
                SETTINGS_CHANGED.store(true, Ordering::Relaxed);
                repaint();
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }
}
