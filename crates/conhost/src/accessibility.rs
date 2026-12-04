//! Raising the accessibility events the notifier accumulated.
//!
//! `host::accessibility_notifier` batches the changes; this is the Windows side,
//! which owns the window and the UIA provider and performs the calls upstream
//! makes from `AccessibilityNotifier::_emitEvents`:
//! `NotifyWinEvent`, `ConsoleControl(ConsoleSetCaretInfo)` (the caret rectangle,
//! which the caller supplies) and `UiaRaiseAutomationEvent`.
//!
//! The debounce is the caller's: [`AccessibilityAdapter::delay`] says whether to
//! batch and for how long; the caller schedules [`AccessibilityAdapter::flush`].

use core::ffi::c_void;

use host::accessibility_notifier::{AccessibilityEvents, AccessibilityNotifier, Hooks};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Accessibility::{IsWinEventHookInstalled, NotifyWinEvent, UiaRaiseAutomationEvent};

// `winuser.h`'s console WinEvents.
const EVENT_CONSOLE_CARET: u32 = 0x4001;
const EVENT_CONSOLE_UPDATE_REGION: u32 = 0x4002;
const EVENT_CONSOLE_UPDATE_SCROLL: u32 = 0x4004;
const EVENT_CONSOLE_LAYOUT: u32 = 0x4005;
const EVENT_CONSOLE_START_APPLICATION: u32 = 0x4006;
const EVENT_CONSOLE_END_APPLICATION: u32 = 0x4007;

// `consoleapi.h`'s caret flags. They are bitflags, but upstream passes one.
const CONSOLE_CARET_SELECTION: i32 = 0x0001;
const CONSOLE_CARET_VISIBLE: i32 = 0x0002;

// `UIAutomationClient.h`'s event ids.
const UIA_TEXT_TEXTSELECTIONCHANGED_EVENT_ID: i32 = 20014;
const UIA_TEXT_TEXTCHANGED_EVENT_ID: i32 = 20015;

/// The window-layer side of the accessibility notifier.
pub struct AccessibilityAdapter {
    notifier: AccessibilityNotifier,
    hwnd: HWND,
    provider: *mut c_void,
}

impl AccessibilityAdapter {
    /// A disabled adapter with no window and no provider.
    pub fn new() -> Self {
        Self {
            notifier: AccessibilityNotifier::new(),
            hwnd: core::ptr::null_mut(),
            provider: core::ptr::null_mut(),
        }
    }

    /// `Initialize`. MSAA needs a window; a delay of 10 seconds or more disables
    /// that channel, and a zero delay makes events synchronous.
    pub fn configure(&mut self, hwnd: HWND, msaa_delay: u32, uia_delay: u32) {
        self.hwnd = hwnd;
        self.notifier.initialize(msaa_delay, uia_delay, !hwnd.is_null());
    }

    /// `SetUIAProvider`.
    pub fn set_provider(&mut self, provider: *mut c_void) {
        self.provider = provider;
        self.notifier.set_uia_provider(!provider.is_null());
    }

    /// The WinEvent hooks the desktop currently has installed.
    pub fn hooks(&self) -> Hooks {
        // SAFETY: each query takes only an event id.
        Hooks {
            region: unsafe { IsWinEventHookInstalled(EVENT_CONSOLE_UPDATE_REGION) } != 0,
            scroll: unsafe { IsWinEventHookInstalled(EVENT_CONSOLE_UPDATE_SCROLL) } != 0,
            layout: unsafe { IsWinEventHookInstalled(EVENT_CONSOLE_LAYOUT) } != 0,
        }
    }

    /// The debounce delay in milliseconds, or `None` for immediate emission.
    pub fn delay(&self) -> Option<u32> {
        self.notifier.delay()
    }

    /// `CursorChanged`, in buffer coordinates.
    pub fn cursor_changed(&mut self, x: i64, y: i64, active_selection: bool) {
        self.notifier.cursor_changed(x, y, active_selection);
    }

    /// `SelectionChanged`.
    pub fn selection_changed(&mut self) {
        self.notifier.selection_changed();
    }

    /// `WantsRegionChangedEvents`.
    pub fn wants_region_changed_events(&self) -> bool {
        self.notifier.wants_region_changed_events(self.hooks())
    }

    /// `RegionChanged`, inclusive.
    pub fn region_changed(&mut self, begin: (i64, i64), end: (i64, i64)) {
        let hooks = self.hooks();
        self.notifier.region_changed(begin, end, hooks);
    }

    /// `ScrollBuffer`.
    pub fn scroll_buffer(&mut self, delta: i64) {
        let hooks = self.hooks();
        self.notifier.scroll_buffer(delta, hooks);
    }

    /// `ScrollViewport`.
    pub fn scroll_viewport(&mut self, delta_x: i64, delta_y: i64) {
        let hooks = self.hooks();
        self.notifier.scroll_viewport(delta_x, delta_y, hooks);
    }

    /// `Layout`.
    pub fn layout(&mut self) {
        let hooks = self.hooks();
        self.notifier.layout(hooks);
    }

    /// `ApplicationStart`.
    pub fn application_start(&self, pid: u32) {
        if self.notifier.announces_application_events() {
            // SAFETY: `NotifyWinEvent` takes plain values.
            unsafe { NotifyWinEvent(EVENT_CONSOLE_START_APPLICATION, self.hwnd, pid as i32, 0) };
        }
    }

    /// `ApplicationEnd`.
    pub fn application_end(&self, pid: u32) {
        if self.notifier.announces_application_events() {
            // SAFETY: `NotifyWinEvent` takes plain values.
            unsafe { NotifyWinEvent(EVENT_CONSOLE_END_APPLICATION, self.hwnd, pid as i32, 0) };
        }
    }

    /// Drains the accumulated events and raises them.
    pub fn flush(&mut self) {
        let events = self.notifier.flush();
        self.emit(events);
    }

    fn emit(&mut self, events: AccessibilityEvents) {
        if let Some(region) = events.update_region {
            // The simple single-cell `EVENT_CONSOLE_UPDATE_SIMPLE` needs the
            // buffer's glyph and attribute, which the caller has; this adapter
            // raises the region event.
            // SAFETY: `NotifyWinEvent` takes plain values.
            unsafe {
                NotifyWinEvent(
                    EVENT_CONSOLE_UPDATE_REGION,
                    self.hwnd,
                    make_long(region.begin_x, region.begin_y),
                    make_long(region.end_x, region.end_y),
                );
            }
        }

        if events.text_changed {
            self.raise_uia(UIA_TEXT_TEXTCHANGED_EVENT_ID);
        }

        if let Some(caret) = events.caret {
            let flags = if caret.selecting {
                CONSOLE_CARET_SELECTION
            } else {
                CONSOLE_CARET_VISIBLE
            };
            // SAFETY: `NotifyWinEvent` takes plain values.
            unsafe { NotifyWinEvent(EVENT_CONSOLE_CARET, self.hwnd, flags, make_long(caret.x, caret.y)) };
        }

        if events.text_selection_changed {
            self.raise_uia(UIA_TEXT_TEXTSELECTIONCHANGED_EVENT_ID);
        }

        if let Some((delta_x, delta_y)) = events.scroll {
            // SAFETY: `NotifyWinEvent` takes plain values.
            unsafe {
                NotifyWinEvent(
                    EVENT_CONSOLE_UPDATE_SCROLL,
                    self.hwnd,
                    saturate_i32(delta_x),
                    saturate_i32(delta_y),
                );
            }
        }

        if events.layout {
            // SAFETY: `NotifyWinEvent` takes plain values.
            unsafe { NotifyWinEvent(EVENT_CONSOLE_LAYOUT, self.hwnd, 0, 0) };
        }
    }

    fn raise_uia(&self, id: i32) {
        if !self.provider.is_null() {
            // SAFETY: the provider is a live `IRawElementProviderSimple`.
            unsafe { UiaRaiseAutomationEvent(self.provider, id) };
        }
    }
}

impl Default for AccessibilityAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// `MAKELONG(x, y)`: two saturated `SHORT`s packed into a `LONG`.
fn make_long(x: i64, y: i64) -> i32 {
    let x = x.clamp(i16::MIN as i64, i16::MAX as i64) as i16 as u16 as u32;
    let y = y.clamp(i16::MIN as i64, i16::MAX as i64) as i16 as u16 as u32;
    (x | (y << 16)) as i32
}

/// `castSaturated<LONG>`.
fn saturate_i32(value: i64) -> i32 {
    value.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_adapter_without_a_window_or_provider_raises_nothing() {
        let mut adapter = AccessibilityAdapter::new();
        adapter.configure(core::ptr::null_mut(), 0, 0);

        adapter.cursor_changed(1, 2, false);
        adapter.region_changed((0, 0), (4, 4));
        adapter.scroll_buffer(-1);
        adapter.layout();
        adapter.flush();

        // MSAA needs a window, and UIA needs a provider, so nothing is primed.
        assert!(adapter.delay().is_none());
    }

    #[test]
    fn make_long_packs_saturated_shorts() {
        assert_eq!(make_long(1, 2), 1 | (2 << 16));
        assert_eq!(
            make_long(i64::MAX, i64::MIN),
            (i16::MAX as i32) | ((i16::MIN as i32) << 16)
        );
    }
}
