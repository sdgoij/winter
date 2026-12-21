//! True fullscreen for the WinUI window.
//!
//! This ports the style and position transitions in upstream
//! `IslandWindow.cpp` and the title-bar visibility rule in
//! `NonClientIslandWindow.cpp`. Upstream hides tabs in fullscreen unless
//! fullscreen tabs are enabled; this shell has no such setting, so it collapses
//! its custom title bar while fullscreen and restores it on exit.

use std::mem::size_of;

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, GetWindowRect, HWND_NOTOPMOST, HWND_TOPMOST, IsZoomed, SW_SHOWMAXIMIZED,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowLongW, SetWindowPos, ShowWindow,
    WS_BORDER, WS_EX_TOPMOST, WS_EX_WINDOWEDGE, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_SIZEBOX,
};

const DEFAULT_DPI: u32 = 96;

#[derive(Clone, Copy)]
struct Saved {
    rect: RECT,
    work: RECT,
    dpi: u32,
    maximized: bool,
    topmost: bool,
}

/// The native window handle and the state saved before fullscreen.
#[derive(Default)]
pub struct Fullscreen {
    window: Option<isize>,
    enabled: bool,
    saved: Option<Saved>,
}

impl Fullscreen {
    /// Retains the HWND reported by the reactor's window message.
    pub fn attach(&mut self, window: isize) {
        self.window = Some(window);
    }

    /// Whether the window is currently fullscreen.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Toggles true fullscreen, preserving the previous window state.
    pub fn toggle(&mut self) -> bool {
        let Some(window) = self.window else {
            return false;
        };
        let enabled = !self.enabled;
        if !apply(window, enabled, &mut self.saved) {
            return false;
        }
        self.enabled = enabled;
        true
    }
}

fn apply(window: isize, enabled: bool, saved: &mut Option<Saved>) -> bool {
    let hwnd = window as HWND;
    let Some(info) = monitor_info(hwnd) else {
        return false;
    };

    if enabled {
        let Some(rect) = window_rect(hwnd) else {
            return false;
        };
        let dpi = dpi(hwnd);
        let maximized = is_maximized(hwnd);
        let topmost = is_topmost(hwnd);
        set_styles(hwnd, true, true);
        if !position(hwnd, info.rcMonitor, HWND_TOPMOST, SWP_FRAMECHANGED) {
            return false;
        }
        *saved = Some(Saved {
            rect,
            work: info.rcWork,
            dpi,
            maximized,
            topmost,
        });
        return true;
    }

    let Some(before) = saved.as_ref().copied() else {
        return false;
    };
    set_styles(hwnd, false, before.topmost);

    if before.maximized {
        // SAFETY: `hwnd` is the live shell window; ShowWindow only changes its
        // maximized state and does not take ownership of the handle.
        unsafe { ShowWindow(hwnd, SW_SHOWMAXIMIZED) };
        if !position_unchanged(
            hwnd,
            z_order(before.topmost),
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) {
            return false;
        }
        *saved = None;
        return true;
    }

    let current_dpi = dpi(hwnd);
    let nonclient = nonclient_size(hwnd, current_dpi);
    let rect = restore_rect(before, info.rcWork, current_dpi, nonclient);
    if !position(
        hwnd,
        rect,
        z_order(before.topmost),
        SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_FRAMECHANGED,
    ) {
        return false;
    }
    *saved = None;
    true
}

fn set_styles(hwnd: HWND, fullscreen: bool, topmost: bool) {
    // SAFETY: `hwnd` is the live shell window and GWL_STYLE is the style index.
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    let style = desired_style(style, fullscreen);
    // SAFETY: the style value came from the live window and the desired style
    // is the Win32 transition ported from IslandWindow.cpp.
    unsafe { SetWindowLongW(hwnd, GWL_STYLE, style as i32) };

    // SAFETY: `hwnd` is the live shell window and GWL_EXSTYLE is the extended
    // style index.
    let extended = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    let extended = desired_extended_style(extended, fullscreen, topmost);
    // SAFETY: the extended style value came from the live window and the
    // desired value toggles WS_EX_WINDOWEDGE and WS_EX_TOPMOST.
    unsafe { SetWindowLongW(hwnd, GWL_EXSTYLE, extended as i32) };
}

fn desired_style(style: u32, fullscreen: bool) -> u32 {
    if fullscreen {
        (style & !(WS_BORDER | WS_SIZEBOX | WS_OVERLAPPEDWINDOW)) | WS_POPUP
    } else {
        (style & !(WS_POPUP | WS_BORDER | WS_SIZEBOX)) | WS_OVERLAPPEDWINDOW
    }
}

fn desired_extended_style(style: u32, fullscreen: bool, topmost: bool) -> u32 {
    let style = if fullscreen {
        style & !WS_EX_WINDOWEDGE
    } else {
        style | WS_EX_WINDOWEDGE
    };
    if fullscreen || topmost {
        style | WS_EX_TOPMOST
    } else {
        style & !WS_EX_TOPMOST
    }
}

fn monitor_info(hwnd: HWND) -> Option<MONITORINFO> {
    // SAFETY: `MonitorFromWindow` only queries the monitor containing the live
    // shell HWND; MONITOR_DEFAULTTONEAREST supplies the nearest monitor.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return None;
    }

    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..MONITORINFO::default()
    };
    // SAFETY: `info` is a live local with its required cbSize, and `monitor`
    // came from MonitorFromWindow.
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    Some(info)
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: `rect` is a live out-parameter and `hwnd` is the live shell window.
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return None;
    }
    Some(rect)
}

fn dpi(hwnd: HWND) -> u32 {
    // SAFETY: `GetDpiForWindow` only queries the live shell HWND.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { DEFAULT_DPI } else { dpi }
}

fn is_maximized(hwnd: HWND) -> bool {
    // SAFETY: `IsZoomed` only queries the live shell HWND.
    (unsafe { IsZoomed(hwnd) }) != 0
}

fn is_topmost(hwnd: HWND) -> bool {
    // SAFETY: `GetWindowLongW` queries the live shell window's extended style.
    (unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32) & WS_EX_TOPMOST != 0
}

/// Restore the saved z-order: `HWND_NOTOPMOST` clears topmost, while
/// `HWND_TOP` would leave the window in the topmost group.
fn z_order(topmost: bool) -> HWND {
    if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST }
}

fn position(hwnd: HWND, rect: RECT, after: HWND, flags: u32) -> bool {
    // SAFETY: `SetWindowPos` uses the live shell HWND and the rectangle's
    // scalar coordinates; no pointers are retained by the call.
    (unsafe {
        SetWindowPos(
            hwnd,
            after,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            flags,
        )
    }) != 0
}

fn position_unchanged(hwnd: HWND, after: HWND, flags: u32) -> bool {
    // SAFETY: `SetWindowPos` uses the live shell HWND; NOMOVE/NOSIZE make the
    // zero coordinates unused, as in the upstream maximized restore path.
    (unsafe { SetWindowPos(hwnd, after, 0, 0, 0, 0, flags) }) != 0
}

fn nonclient_size(hwnd: HWND, dpi: u32) -> (i32, i32) {
    // SAFETY: `GetWindowLongW` queries the live shell window's current style.
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    let mut frame = RECT::default();
    // SAFETY: `frame` is a live out-parameter, `style` is the current window
    // style, and `dpi` is the current window DPI.
    if unsafe { AdjustWindowRectExForDpi(&mut frame, style, 0, 0, dpi) } == 0 {
        return (0, 0);
    }
    (frame.right - frame.left, frame.bottom - frame.top)
}

fn restore_rect(before: Saved, work: RECT, current_dpi: u32, nonclient: (i32, i32)) -> RECT {
    let mut rect = before.rect;
    rect.right = rect.left + mul_div(rect.right - rect.left, current_dpi, before.dpi);
    rect.bottom = rect.top + mul_div(rect.bottom - rect.top, current_dpi, before.dpi);

    offset(&mut rect, work.left - before.work.left, work.top - before.work.top);

    let half_width = nonclient.0 / 2;
    let half_height = nonclient.1 / 2;
    let adjusted = RECT {
        left: work.left - half_width,
        right: work.right + half_width,
        top: work.top - half_height,
        bottom: work.bottom + half_height,
    };

    if rect.right > adjusted.right {
        let dx = adjusted.right - rect.right;
        offset(&mut rect, dx, 0);
    }
    if rect.left < adjusted.left {
        let dx = adjusted.left - rect.left;
        offset(&mut rect, dx, 0);
    }
    if rect.bottom > adjusted.bottom {
        let dy = adjusted.bottom - rect.bottom;
        offset(&mut rect, 0, dy);
    }
    if rect.top < adjusted.top {
        let dy = adjusted.top - rect.top;
        offset(&mut rect, 0, dy);
    }
    rect
}

fn mul_div(value: i32, numerator: u32, denominator: u32) -> i32 {
    let denominator = denominator.max(1) as i64;
    let product = value as i64 * numerator as i64;
    let rounded = if product >= 0 {
        (product + denominator / 2) / denominator
    } else {
        (product - denominator / 2) / denominator
    };
    rounded.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

fn offset(rect: &mut RECT, dx: i32, dy: i32) {
    rect.left += dx;
    rect.right += dx;
    rect.top += dy;
    rect.bottom += dy;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn z_order_restores_the_saved_topmost_state() {
        assert_eq!(z_order(true), HWND_TOPMOST);
        assert_eq!(z_order(false), HWND_NOTOPMOST);
    }

    #[test]
    fn window_styles_switch_between_popup_and_overlapped() {
        let windowed = WS_OVERLAPPEDWINDOW | WS_BORDER | WS_SIZEBOX;
        let fullscreen = desired_style(windowed, true);
        assert_eq!(fullscreen, WS_POPUP);

        let restored = desired_style(fullscreen, false);
        assert_eq!(restored, WS_OVERLAPPEDWINDOW);
    }

    #[test]
    fn extended_style_keeps_the_window_edge_only_when_windowed() {
        assert!(desired_extended_style(0, false, false) & WS_EX_WINDOWEDGE != 0);

        let fullscreen = desired_extended_style(WS_EX_WINDOWEDGE | WS_EX_TOPMOST, true, false);
        assert_eq!(fullscreen & WS_EX_WINDOWEDGE, 0);
        assert_ne!(fullscreen & WS_EX_TOPMOST, 0);

        let restored = desired_extended_style(WS_EX_WINDOWEDGE | WS_EX_TOPMOST, false, true);
        assert_ne!(restored & WS_EX_WINDOWEDGE, 0);
        assert_ne!(restored & WS_EX_TOPMOST, 0);

        let restored = desired_extended_style(WS_EX_WINDOWEDGE | WS_EX_TOPMOST, false, false);
        assert_ne!(restored & WS_EX_WINDOWEDGE, 0);
        assert_eq!(restored & WS_EX_TOPMOST, 0);
    }

    #[test]
    fn restore_rect_scales_dpi_and_follows_the_current_work_area() {
        let before = Saved {
            rect: RECT {
                left: 10,
                top: 20,
                right: 50,
                bottom: 70,
            },
            work: RECT {
                left: 0,
                top: 0,
                right: 100,
                bottom: 100,
            },
            dpi: 96,
            maximized: false,
            topmost: false,
        };
        let work = RECT {
            left: 100,
            top: 50,
            right: 400,
            bottom: 400,
        };
        let restored = restore_rect(before, work, 192, (8, 8));
        assert_eq!(
            (restored.left, restored.top, restored.right, restored.bottom),
            (110, 70, 190, 170)
        );
    }

    #[test]
    fn restore_rect_keeps_the_saved_position_inside_the_work_area() {
        let before = Saved {
            rect: RECT {
                left: 10,
                top: 20,
                right: 50,
                bottom: 70,
            },
            work: RECT::default(),
            dpi: 96,
            maximized: false,
            topmost: false,
        };
        let work = RECT {
            left: 100,
            top: 50,
            right: 200,
            bottom: 150,
        };
        let restored = restore_rect(before, work, 96, (8, 8));
        assert!(restored.left >= work.left - 4);
        assert!(restored.right <= work.right + 4);
        assert!(restored.top >= work.top - 4);
        assert!(restored.bottom <= work.bottom + 4);
    }
}
