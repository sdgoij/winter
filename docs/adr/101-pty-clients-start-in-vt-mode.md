# ADR 101 — A pty client starts with VT processing on

- Status: Accepted
- Date: 2026-12-04
- Related: `crates/host/src/screen_info.rs`,
  `crates/host/src/console_information.rs`, `crates/server/src/conpty.rs`,
  `crates/server/src/paint_loop.rs`, ADR 097, ADR 099

## Context

`tmplay` writes VT to stdout but never calls `SetConsoleMode`: it is a
cross-platform client and assumes the terminal interprets its escape sequences.
On Windows the host is what interprets them, and only when the screen buffer has
`ENABLE_VIRTUAL_TERMINAL_PROCESSING`.

Upstream conhost turns that bit on for every pty client. `srvinit.cpp` sets the
default virtual-terminal level to one when the console is created for a
ConPTY ("microsoft/terminal#1965 – Let's just always enable VT processing by
default for conpty clients"), and `SCREEN_INFORMATION`'s constructor ORs the bit
in when the level is non-zero.

The port had the setting but not the effect. `set_up_console_settings` already
sets `virt_term_level = 1` for a pty, but `ScreenInformation::from_initial_state`
never read it. Worse, the in-process host built its `ConsoleArguments` without
the pty stream handles, so `in_conpty_mode()` was false and the pty branch was
never taken. With VT off, `tmplay`'s `?1049h`, `2J` and cursor moves were
painted as literal cells; the kitty frames were still forwarded, but each was
placed wherever that text left the terminal's cursor — a single row at the
bottom, which reads as a black screen.

VT on is not quite enough on its own. Kitty and sixel draw at the cursor, and
the host's painted frame may leave the terminal cursor on the last cell it
touched (a frame with no changed text moves nothing), so the image must be
preceded by a cursor move to the console's position.

## Decision

- The in-process host passes its pty stream handles to `ConsoleArguments`, so
  `in_conpty_mode()` is true and the settings pipeline takes the pty branch.
- `ConsoleInitialState` carries `virt_term_level`, and
  `ScreenInformation::from_initial_state` sets
  `ENABLE_VIRTUAL_TERMINAL_PROCESSING` when it is non-zero — upstream's
  constructor rule.
- Before forwarding queued DCS/APC image sequences, `VtPaint` emits a CUP to the
  active screen's cursor, so `C=1` images land where the console's cursor is.

## Consequences

- `tmplay` plays: its frames fill the 79x22 cell band at (0,10); the same run
  through Winter's `Session` leaves 22 rows with image data and the console
  cursor unchanged at (0,10).
- Every pty client is parsed by `ConsoleVt` by default, as in upstream ConPTY.
  A client that never uses VT is unaffected because plain text and C0 controls
  parse identically.
- A client that wants the old behaviour can still clear the mode with
  `SetConsoleMode`; nothing forces VT after startup.

## Alternatives considered

- **Make clients enable VT themselves.** `tmplay` does not, and a cross-platform
  client has no reason to.
- **Set the mode directly in the host instead of through the settings.**
  That skips the branch upstream takes and leaves `in_conpty_mode()` lying
  about the console.
- **Only move the cursor when the frame is empty.** The frame's last painted
  cell is not a reliable proxy for the console's cursor; the explicit move is
  cheap and always right.

## Amendment — 2026-12-05: cursor visibility is part of the frame

The cursor move above lands the image where the console believes the cursor is,
but the frame never carried DECTCEM. A client that hides the cursor for a
full-screen picture (`CSI ? 25 l`, which `tmplay` writes on entry) changed only
the console buffer's cursor, so the terminal kept its blinking cursor and
`VtPaint` moved it to the console's position on every frame — a blinking block
sitting on top of the video.

`VtPaint::render` now calls `VtEngine::set_cursor_visible` with the console
buffer's `is_visible()`, beside the cursor move it already emits. The engine
writes `CSI ? 25 h/l` only when the state changes and starts from the
terminal's visible default, so a frame with no change stays empty. A case drives
`CSI ? 25 l`/`h` through `ConsoleVt` and asserts the bytes reach the frame.

Consequence: a hidden cursor stays hidden for the client's whole run, and the
show on every teardown path reaches the terminal with the frame that reports it.
