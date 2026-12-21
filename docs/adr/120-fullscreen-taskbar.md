# ADR 120 — Windows fullscreen covers the taskbar

- Status: Accepted
- Date: 2026-12-21
- Related: `crates/winui/src/fullscreen.rs`, ADR 119; upstream
  `WindowsTerminal/IslandWindow.cpp` and `WindowsTerminal/NonClientIslandWindow.cpp`

## Context

Fullscreen is a window state, not a maximize operation. On Windows the terminal
window must also cover the taskbar while fullscreen, without changing the user's
taskbar auto-hide configuration or hiding the window's taskbar button.

## Decision

- Enter fullscreen with `WS_EX_TOPMOST` and an `HWND_TOPMOST` window transition.
- Save whether the window was already topmost before entering fullscreen.
- Restore the previous topmost state and z-order when leaving fullscreen, including
  the maximized-window restore path.
- Do not call taskbar auto-hide registration APIs; fullscreen coverage is a window
  transition, not a global desktop setting.

## Rationale

A topmost popup window covers the taskbar while preserving normal windowed
behavior. Saving the prior state avoids removing an existing always-on-top window
when fullscreen ends.

## Consequences

- The Windows taskbar is covered during fullscreen and restored on exit.
- The taskbar button remains a normal window affordance; this decision concerns
  the taskbar surface, not taskbar-button visibility.
- The Win32 boundary stays in `fullscreen.rs` with SAFETY notes.

## Alternatives considered

- **Change the taskbar's auto-hide setting.** Rejected: it mutates a global user
  preference and is not needed for fullscreen coverage.
- **Hide the window or its taskbar button.** Rejected: the window must remain
  visible and usable in fullscreen.
