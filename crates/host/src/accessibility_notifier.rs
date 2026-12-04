//! `AccessibilityNotifier` — batching console accessibility events.
//!
//! Ported from `host/AccessibilityNotifier.cpp` and `.h`. UIA and MSAA calls are
//! slow, so upstream batches them: each change primes a piece of state, and a
//! timer later raises the accumulated events. `flush` is that raise, returning
//! the events to emit so the caller (the window layer, which owns the `HWND`, the
//! UIA provider and the Win32 calls) performs them.
//!
//! What this port keeps is the aggregation: the union of changed regions, the
//! accumulated scroll deltas, the caret position adjusted by buffer scrolls, and
//! the enable and delay rules. The timer, `NotifyWinEvent`,
//! `ConsoleControl(ConsoleSetCaretInfo)` and `UiaRaiseAutomationEvent` are the
//! caller's; `delay` says whether it should batch and for how long.
//!
//! The probe for whether a WinEvent hook is installed
//! (`IsWinEventHookInstalled`) is passed in by the caller, because only the
//! window layer can ask.

/// An inclusive rectangle of buffer coordinates, `EVENT_CONSOLE_UPDATE_REGION`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// The leftmost column.
    pub begin_x: i64,
    /// The top row.
    pub begin_y: i64,
    /// The rightmost column.
    pub end_x: i64,
    /// The bottom row.
    pub end_y: i64,
}

/// The caret position, `EVENT_CONSOLE_CARET`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caret {
    /// The column.
    pub x: i64,
    /// The row.
    pub y: i64,
    /// Whether a selection is active (`CONSOLE_CARET_SELECTION`).
    pub selecting: bool,
}

/// The events the notifier has accumulated. Empty fields are `None` or `false`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AccessibilityEvents {
    /// `EVENT_CONSOLE_UPDATE_REGION`, the union of the changed cells.
    pub update_region: Option<Region>,
    /// `UIA_Text_TextChangedEventId`.
    pub text_changed: bool,
    /// `EVENT_CONSOLE_CARET`.
    pub caret: Option<Caret>,
    /// `UIA_Text_TextSelectionChangedEventId`.
    pub text_selection_changed: bool,
    /// `EVENT_CONSOLE_UPDATE_SCROLL`, the buffer and viewport deltas.
    pub scroll: Option<(i64, i64)>,
    /// `EVENT_CONSOLE_LAYOUT`.
    pub layout: bool,
}

impl AccessibilityEvents {
    /// Whether every field is empty.
    pub const fn is_empty(&self) -> bool {
        self.update_region.is_none()
            && !self.text_changed
            && self.caret.is_none()
            && !self.text_selection_changed
            && self.scroll.is_none()
            && !self.layout
    }
}

/// Which WinEvent hooks the caller has installed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hooks {
    /// `IsWinEventHookInstalled(EVENT_CONSOLE_UPDATE_REGION)`.
    pub region: bool,
    /// `IsWinEventHookInstalled(EVENT_CONSOLE_UPDATE_SCROLL)`.
    pub scroll: bool,
    /// `IsWinEventHookInstalled(EVENT_CONSOLE_LAYOUT)`.
    pub layout: bool,
}

/// `AccessibilityNotifier::State`, the primed changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct State {
    caret_x: i64,
    caret_y: i64,
    caret_selecting: bool,
    caret_primed: bool,

    region_begin_x: i64,
    region_begin_y: i64,
    region_end_x: i64,
    region_end_y: i64,
    region_primed: bool,

    scroll_delta_x: i64,
    scroll_delta_y: i64,
    scroll_primed: bool,

    layout_primed: bool,

    text_selection_changed: bool,
    text_changed: bool,
}

/// `AccessibilityNotifier`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessibilityNotifier {
    state: State,
    msaa_enabled: bool,
    uia_enabled: bool,
    uia_provider: bool,
    msaa_delay: u32,
    uia_delay: u32,
}

impl AccessibilityNotifier {
    /// Creates a disabled notifier.
    pub fn new() -> Self {
        Self::default()
    }

    /// `Initialize`. A delay of 10 seconds or more disables that channel; MSAA
    /// also needs a window to notify. A zero delay makes events synchronous.
    pub fn initialize(&mut self, msaa_delay: u32, uia_delay: u32, has_window: bool) {
        self.msaa_enabled = msaa_delay < 10_000 && has_window;
        self.msaa_delay = if self.msaa_enabled { msaa_delay } else { 0 };
        self.uia_enabled = uia_delay < 10_000;
        self.uia_delay = if self.uia_enabled { uia_delay } else { 0 };
        self.set_uia_provider(false);
    }

    /// `SetUIAProvider`. `present` is whether a provider is available; it is
    /// only honoured when UIA is enabled.
    pub fn set_uia_provider(&mut self, present: bool) {
        self.uia_provider = present && self.uia_enabled;
    }

    /// The debounce delay in milliseconds, or `None` when events are emitted
    /// immediately (a zero delay) or both channels are disabled.
    pub fn delay(&self) -> Option<u32> {
        let delay = if self.uia_provider {
            self.uia_delay
        } else {
            self.msaa_delay
        };
        (delay != 0).then_some(delay)
    }

    /// `CursorChanged`. `position` is in buffer coordinates.
    pub fn cursor_changed(&mut self, x: i64, y: i64, active_selection: bool) {
        if self.msaa_enabled || self.uia_provider {
            if self.msaa_enabled {
                self.state.caret_x = x;
                self.state.caret_y = y;
                self.state.caret_selecting = active_selection;
                self.state.caret_primed = true;
            }

            if self.uia_provider {
                self.state.text_selection_changed = true;
            }
        }
    }

    /// `SelectionChanged`.
    pub fn selection_changed(&mut self) {
        if self.uia_provider {
            self.state.text_selection_changed = true;
        }
    }

    /// `WantsRegionChangedEvents`.
    pub fn wants_region_changed_events(&self, hooks: Hooks) -> bool {
        (self.msaa_enabled && hooks.region) || self.uia_provider
    }

    /// `RegionChanged`. `end` is inclusive.
    pub fn region_changed(&mut self, begin: (i64, i64), end: (i64, i64), hooks: Hooks) {
        if (begin.1, begin.0) > (end.1, end.0) {
            return;
        }

        let msaa = self.msaa_enabled && hooks.region;
        if !msaa && !self.uia_provider {
            return;
        }

        if msaa {
            let primed = self.state.region_primed;

            if !primed
                || begin.1 < self.state.region_begin_y
                || (begin.1 == self.state.region_begin_y && begin.0 < self.state.region_begin_x)
            {
                self.state.region_begin_x = begin.0;
                self.state.region_begin_y = begin.1;
                self.state.region_primed = true;
            }
            if !primed
                || end.1 > self.state.region_end_y
                || (end.1 == self.state.region_end_y && end.0 > self.state.region_end_x)
            {
                self.state.region_end_x = end.0;
                self.state.region_end_y = end.1;
                self.state.region_primed = true;
            }
        }

        if self.uia_provider {
            self.state.text_changed = true;
        }
    }

    /// `ScrollBuffer`, a buffer scroll. The caret and the primed region move with
    /// it, so their cached coordinates stay correct.
    pub fn scroll_buffer(&mut self, delta: i64, hooks: Hooks) {
        if self.msaa_enabled && hooks.scroll {
            self.state.scroll_delta_y += delta;
            self.state.scroll_primed = true;

            if self.state.caret_primed {
                self.state.caret_y += delta;
            }
            if self.state.region_primed {
                self.state.region_begin_y += delta;
                self.state.region_end_y += delta;
            }
        }
    }

    /// `ScrollViewport`, a viewport scroll.
    pub fn scroll_viewport(&mut self, delta_x: i64, delta_y: i64, hooks: Hooks) {
        if self.msaa_enabled && hooks.scroll {
            self.state.scroll_delta_x += delta_x;
            self.state.scroll_delta_y += delta_y;
            self.state.scroll_primed = true;
        }
    }

    /// `Layout`.
    pub fn layout(&mut self, hooks: Hooks) {
        if self.msaa_enabled && hooks.layout {
            self.state.layout_primed = true;
        }
    }

    /// Whether `ApplicationStart`/`ApplicationEnd` should raise their WinEvent.
    pub const fn announces_application_events(&self) -> bool {
        self.msaa_enabled
    }

    /// Drains the primed state into the events to raise.
    pub fn flush(&mut self) -> AccessibilityEvents {
        let mut events = AccessibilityEvents::default();

        if self.state.region_primed {
            events.update_region = Some(Region {
                begin_x: self.state.region_begin_x,
                begin_y: self.state.region_begin_y,
                end_x: self.state.region_end_x,
                end_y: self.state.region_end_y,
            });
            self.state.region_begin_x = 0;
            self.state.region_begin_y = 0;
            self.state.region_end_x = 0;
            self.state.region_end_y = 0;
            self.state.region_primed = false;
        }

        if self.state.text_changed {
            events.text_changed = true;
            self.state.text_changed = false;
        }

        if self.state.caret_primed {
            events.caret = Some(Caret {
                x: self.state.caret_x,
                y: self.state.caret_y,
                selecting: self.state.caret_selecting,
            });
            self.state.caret_x = 0;
            self.state.caret_y = 0;
            self.state.caret_selecting = false;
            self.state.caret_primed = false;
        }

        if self.state.text_selection_changed {
            events.text_selection_changed = true;
            self.state.text_selection_changed = false;
        }

        if self.state.scroll_primed {
            events.scroll = Some((self.state.scroll_delta_x, self.state.scroll_delta_y));
            self.state.scroll_delta_x = 0;
            self.state.scroll_delta_y = 0;
            self.state.scroll_primed = false;
        }

        if self.state.layout_primed {
            events.layout = true;
            self.state.layout_primed = false;
        }

        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_HOOKS: Hooks = Hooks {
        region: true,
        scroll: true,
        layout: true,
    };

    fn enabled() -> AccessibilityNotifier {
        let mut notifier = AccessibilityNotifier::new();
        notifier.initialize(0, 0, true);
        notifier
    }

    #[test]
    fn a_long_delay_disables_a_channel() {
        let mut notifier = AccessibilityNotifier::new();
        notifier.initialize(10_000, 10_000, true);
        notifier.cursor_changed(1, 2, false);
        notifier.region_changed((0, 0), (3, 3), ALL_HOOKS);

        assert!(notifier.flush().is_empty());
    }

    #[test]
    fn msaa_needs_a_window() {
        let mut notifier = AccessibilityNotifier::new();
        notifier.initialize(0, 0, false);
        notifier.cursor_changed(1, 2, false);

        assert!(notifier.flush().is_empty());
    }

    #[test]
    fn a_zero_delay_is_immediate() {
        let notifier = enabled();

        assert_eq!(notifier.delay(), None);
    }

    #[test]
    fn a_positive_delay_is_reported() {
        let mut notifier = AccessibilityNotifier::new();
        notifier.initialize(250, 0, true);

        assert_eq!(notifier.delay(), Some(250));
    }

    #[test]
    fn a_caret_change_primes_the_caret() {
        let mut notifier = enabled();
        notifier.cursor_changed(4, 5, true);

        let events = notifier.flush();

        assert_eq!(
            events.caret,
            Some(Caret {
                x: 4,
                y: 5,
                selecting: true
            })
        );
        assert!(notifier.flush().is_empty(), "the state is drained");
    }

    #[test]
    fn regions_union_to_the_smallest_begin_and_largest_end() {
        let mut notifier = enabled();
        notifier.region_changed((5, 5), (8, 8), ALL_HOOKS);
        notifier.region_changed((2, 3), (10, 9), ALL_HOOKS);

        let region = notifier.flush().update_region.expect("a region is primed");

        assert_eq!(
            region,
            Region {
                begin_x: 2,
                begin_y: 3,
                end_x: 10,
                end_y: 9
            }
        );
    }

    #[test]
    fn a_reversed_region_is_ignored() {
        let mut notifier = enabled();
        notifier.region_changed((5, 5), (3, 3), ALL_HOOKS);

        assert!(notifier.flush().is_empty());
    }

    #[test]
    fn a_buffer_scroll_moves_the_primed_caret_and_region() {
        let mut notifier = enabled();
        notifier.region_changed((1, 2), (3, 4), ALL_HOOKS);
        notifier.cursor_changed(1, 2, false);

        notifier.scroll_buffer(-3, ALL_HOOKS);
        let events = notifier.flush();

        assert_eq!(events.scroll, Some((0, -3)));
        assert_eq!(
            events.update_region,
            Some(Region {
                begin_x: 1,
                begin_y: -1,
                end_x: 3,
                end_y: 1
            })
        );
        assert_eq!(
            events.caret,
            Some(Caret {
                x: 1,
                y: -1,
                selecting: false
            })
        );
    }

    #[test]
    fn viewport_scrolls_accumulate_on_both_axes() {
        let mut notifier = enabled();
        notifier.scroll_viewport(1, 2, ALL_HOOKS);
        notifier.scroll_viewport(3, 4, ALL_HOOKS);

        assert_eq!(notifier.flush().scroll, Some((4, 6)));
    }

    #[test]
    fn a_region_hook_is_required_for_region_events() {
        let mut notifier = enabled();
        let hooks = Hooks::default();

        assert!(!notifier.wants_region_changed_events(hooks));
        notifier.region_changed((0, 0), (1, 1), hooks);

        assert!(notifier.flush().is_empty());
    }

    #[test]
    fn uia_raises_text_events_without_a_region_hook() {
        let mut notifier = enabled();
        notifier.set_uia_provider(true);

        assert!(notifier.wants_region_changed_events(Hooks::default()));

        notifier.region_changed((0, 0), (1, 1), Hooks::default());
        notifier.selection_changed();
        let events = notifier.flush();

        assert!(events.text_changed);
        assert!(events.text_selection_changed);
        assert_eq!(events.update_region, None, "MSAA is off for this event");
    }

    #[test]
    fn layout_is_primed_only_with_its_hook() {
        let mut notifier = enabled();
        notifier.layout(Hooks::default());
        assert!(!notifier.flush().layout);

        notifier.layout(ALL_HOOKS);
        assert!(notifier.flush().layout);
    }
}
