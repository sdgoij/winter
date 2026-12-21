# ADR 119 — Fullscreen is a window state with a shared toggle action

- Status: Accepted
- Date: 2026-12-21
- Related: `crates/settings/src/actions.rs`, `crates/settings/src/keybindings.rs`,
  `crates/winter/src/palette.rs`, `crates/winui/src/app.rs`,
  `crates/gtk4/src/lib.rs`, `crates/cocoa/src/lib.rs`; upstream
  `TerminalSettingsModel/defaults.json`, `TerminalApp/TerminalPage.cpp`,
  `WindowsTerminal/IslandWindow.cpp`, `WindowsTerminal/NonClientIslandWindow.cpp`

## Context

Winter has one settings action vocabulary and three native shells. Upstream
Windows Terminal already provides `toggleFullscreen` and `setFullScreen`, binds
`f11` and `alt+enter`, and implements fullscreen as a monitor-sized window with
saved and restored geometry rather than as maximize. GTK and AppKit provide their
own asynchronous fullscreen transitions, while WinUI needs the Win32 window
transition used by upstream.

## Decision

- Add `Action::ToggleFullscreen`, serialized as `toggleFullscreen`, with a default
  `f11` binding and the command-palette label **Toggle fullscreen**.
- Keep platform window operations in the shell crates. WinUI ports upstream's
  `IslandWindow` style and geometry transition; GTK uses `fullscreen()` and
  `unfullscreen()` and follows the `fullscreened` notification; macOS uses an
  AppKit request hook and the existing fullscreen delegate notifications.
- Fullscreen hides the custom title/tab chrome and restores the previous windowed
  geometry on exit. The shells follow actual native state rather than assuming a
  requested transition succeeded.
- Do not add `setFullScreen` with boolean arguments in this change: the current
  flat action model cannot represent them. Do not add `alt+enter` unless a separate
  upstream-parity decision is made.

## Rationale

The action name and default chord match the oracle, while each toolkit keeps its
own window semantics. This avoids treating maximize as fullscreen and prevents a
shared module from depending on GTK, Win32 or AppKit.

## Consequences

- Settings users can bind `toggleFullscreen` to F11, and the palette offers the
  same action with its effective chord.
- WinUI, GTK and macOS each implement the action through their native window;
  macOS only adds the request hook and reuses AppKit's delegate path.
- Implementation order is shared settings/palette first, then WinUI, GTK and
  AppKit hooks, followed by unit tests and platform live checks.
- The WinUI fullscreen boundary needs a named `unsafe` exemption and SAFETY notes;
  no new dependency is required.

## Alternatives considered

- **Maximize only.** Rejected: it does not remove window chrome or provide the
  upstream monitor-sized fullscreen behavior.
- **Assume a WinUI/AppWindow fullscreen API.** Rejected: the current binding does
  not provide the upstream transition; port the Win32 implementation instead.
- **Add explicit setFullScreen arguments.** Deferred: it would require a new
  action-argument schema, while the requested toggle is sufficient.
- **Windows/Linux only and leave macOS unsupported.** Rejected for this change:
  a thin AppKit request hook gives consistent F11 and palette behavior without
  reimplementing AppKit fullscreen.
