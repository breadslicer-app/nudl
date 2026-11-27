//! The few Win32 calls the panel needs and winit does not give: the work
//! area of a monitor (the screen minus the taskbar), its DPI, the cursor,
//! Windows 11's rounded corners and border colour, the foreground, and dark
//! popup menus.

// Plain Win32 calls on values owned here; each `unsafe` block says why it
// is sound.
#![allow(unsafe_code)]

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetForegroundWindow};

/// A rectangle in physical pixels (virtual screen coordinates).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

/// A monitor: all of it, its work area and its scale (1.0 at 96 DPI).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Monitor {
    pub(crate) bounds: Rect,
    pub(crate) work: Rect,
    pub(crate) scale: f32,
}

/// Where the cursor is.
pub(crate) fn cursor() -> Option<(i32, i32)> {
    let mut p = POINT { x: 0, y: 0 };
    // Sound: `p` is a valid, writable POINT.
    (unsafe { GetCursorPos(&raw mut p) } != 0).then_some((p.x, p.y))
}

/// The monitor at (or nearest to) the point.
pub(crate) fn monitor_at(x: i32, y: i32) -> Option<Monitor> {
    // Sound: plain values in, a handle out (never null with NEAREST).
    let mon = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    if mon.is_null() {
        return None;
    }
    let zero = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut info = MONITORINFO {
        cbSize: u32::try_from(size_of::<MONITORINFO>()).ok()?,
        rcMonitor: zero,
        rcWork: zero,
        dwFlags: 0,
    };
    // Sound: `info` is a MONITORINFO with its size set, as the call asks.
    if unsafe { GetMonitorInfoW(mon, &raw mut info) } == 0 {
        return None;
    }
    let (mut dx, mut dy) = (96_u32, 96_u32);
    // Sound: two writable u32s; on failure they stay 96.
    let _ = unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &raw mut dx, &raw mut dy) };
    Some(Monitor {
        bounds: info.rcMonitor.into(),
        work: info.rcWork.into(),
        scale: dx as f32 / 96.0,
    })
}

/// The system's scale (the taskbar's icons follow it).
pub(crate) fn system_scale() -> f32 {
    // Sound: no arguments.
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

/// Windows 11's rounded corners and a border of `rgb`; false where the
/// system does not have them (Windows 10).
pub(crate) fn round_corners(hwnd: isize, rgb: (u8, u8, u8)) -> bool {
    let hwnd = hwnd as HWND;
    let corner = DWMWCP_ROUND;
    // Sound: a window of this process, a value of the attribute's type and size.
    let ok = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&raw const corner).cast(),
            size_of_val(&corner) as u32,
        )
    } == 0;
    if ok {
        // COLORREF: 0x00BBGGRR.
        let color = u32::from(rgb.0) | (u32::from(rgb.1) << 8) | (u32::from(rgb.2) << 16);
        // Sound: as above.
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR as u32,
                (&raw const color).cast(),
                size_of_val(&color) as u32,
            )
        };
    }
    ok
}

/// Brings the window to the front (allowed right after a click on the
/// icon: the shell lets the icon's process take the foreground).
pub(crate) fn foreground(hwnd: isize) {
    // Sound: a window of this process; the call fails harmlessly otherwise.
    let _ = unsafe { SetForegroundWindow(hwnd as HWND) };
}

/// The tray's menu follows the system's light or dark mode, as the
/// system's own tray menus. Win32 popup menus only do that through
/// uxtheme's `SetPreferredAppMode` (ordinal 135, Windows 10 1809 and
/// later; not documented, used by many apps); where it is missing nothing
/// changes.
pub(crate) fn menus_follow_system_theme() {
    let name: Vec<u16> = "uxtheme.dll\0".encode_utf16().collect();
    // Sound: a NUL-terminated wide string; uxtheme is a system DLL, kept
    // loaded for the process's life.
    let lib = unsafe { LoadLibraryW(name.as_ptr()) };
    if lib.is_null() {
        return;
    }
    // Sound: an ordinal in place of a name, as GetProcAddress allows.
    let Some(f) = (unsafe { GetProcAddress(lib, 135 as *const u8) }) else { return };
    // Sound: ordinal 135 is `PreferredAppMode SetPreferredAppMode(PreferredAppMode)`
    // (an int enum: 1 = AllowDark, follow the system).
    let set: unsafe extern "system" fn(i32) -> i32 = unsafe { std::mem::transmute(f) };
    let _ = unsafe { set(1) };
}
