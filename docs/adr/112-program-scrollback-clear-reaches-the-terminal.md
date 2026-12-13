# ADR 112 — A program's scrollback clear reaches the terminal

- Status: Amended by ADR 113
- Date: 2026-12-13
- Related: `crates/host/src/console_vt.rs`,
  `crates/host/src/screen_info.rs`, `crates/server/src/paint_loop.rs`,
  ADR 103, ADR 111

## Context

A program clears its history with `ED 3` (`CSI 3 J`). Bash's `clear` sends
`ESC[H ESC[2J ESC[3J`; Windows Terminal honours the last sequence and the
scrollback becomes empty, so the user cannot scroll back past the clear.

The host's console has its own buffer, and `ED 3` cleared only that
(`TextBuffer::clear_scrollback`). The terminal's scrollback is a separate
buffer built from the painted VT stream, and nothing told it that the program
had cleared it. The visible screen cleared (the row diff painted blanks), but
scrolling up still showed every previous line.

PowerShell's `clear` (`Clear-Host`) is different: it calls `SetCursorPosition`
and `FillConsoleOutput` over the window, which Windows Terminal also treats as a
screen clear only, so its scrollback survives. That behaviour is unchanged.

## Decision

- `ScreenInformation` records that the program cleared the scrollback
  (`note_scrollback_cleared`), set by the console's VT parser at
  `EraseType::Scrollback`.
- `VtPaint::render` takes the flag once (`take_scrollback_cleared`) and emits
  `CSI 3 J` in that frame, before any rows it replays for a burst.
- The flag is per screen and is not cleared by a resize; the alternate buffer
  has its own.

## Rationale

The console's history and the terminal's are two objects. The console API's
`ED 3` is a statement about the program's history, so it must reach the terminal
as the same sequence; the painter is the only path from the console to the
terminal. Forwarding it once keeps the frame diff intact instead of repainting
or clearing the screen.

## Consequences

- `clear` in a bash or zsh WSL tab, and any program that sends `ED 3`, empties
  the terminal's scrollback as Windows Terminal does.
- The screen is untouched by `CSI 3 J`; the frame still paints only changed
  rows, and rows a burst scrolled *after* the clear are replayed normally.
- PowerShell's `Clear-Host` keeps its history, matching Windows Terminal, since
  it never sends `ED 3`.

## Alternatives considered

- **Clear the terminal's scrollback in the shell/tab layer.** Same effect, but
  it would miss a program's `ED 3` and only work per shell.
- **Treat any full-window `FillConsoleOutput` as a scrollback clear.** Changes
  PowerShell's `clear` away from Windows Terminal's behaviour.
- **Repaint the screen after `CSI 3 J`.** Unnecessary: the sequence only drops
  saved lines, and the row diff already covers the screen.
