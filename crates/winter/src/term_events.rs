//! What a terminal reports to the window.
//!
//! Upstream raises these from `ControlCore` (`src/cascadia/TerminalControl/
//! ControlCore.idl`) — `WarningBell`, `DesktopNotification`, the connection's
//! state — and their handlers update XAML. Here they are data the window drains
//! once a frame, so nothing crosses a thread and the window decides what a bell
//! or an exit means (ADR 036).
//!
//! A shell that paints its own title or scrollbar can still read the control
//! directly; the event is for a host that paints its own chrome and cannot see
//! the control's fields. An event with no consumer is dead weight, so a shell
//! is free to ignore the variants it reads another way.

/// Something the terminal did that the window reacts to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    /// The program rang BEL.
    ///
    /// One per flash, not per bell: the pane's bell light ignores a second bell
    /// while it is fading, so a program that repeats BEL reports one event and
    /// gets one beep.
    Bell,
    /// The program asked for a desktop notification (OSC 777).
    Notification {
        /// The notification's title.
        title: String,
        /// Its body.
        body: String,
    },
    /// The program set the window title (OSC 0/2).
    TitleChanged(String),
    /// The program reported its working directory (OSC 7 or OSC 9;9).
    ///
    /// `None` means the program cleared it, which a host may treat as "unknown"
    /// rather than keeping the last path.
    WorkingDirectoryChanged(Option<String>),
    /// The program changed whether the cursor blinks (DECSET 12 / DECRST 12).
    CursorBlinkingChanged(bool),
    /// The program asked the host to store clipboard text (OSC 52).
    ClipboardStore(String),
    /// The application's selection changed, as a host-set or pointer selection
    /// does. The terminal itself never changes it.
    SelectionsChanged,
    /// The output stream ended, so the shell is gone.
    ///
    /// The code is the child's exit status when the backend knows it; a stream
    /// that ended without a process reports `None`.
    Exited { code: Option<i32> },
}
