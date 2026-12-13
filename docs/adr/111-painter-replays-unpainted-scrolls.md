# ADR 111 — The painter replays the rows that scrolled between frames

- Status: Accepted
- Date: 2026-12-13
- Related: `crates/server/src/paint_loop.rs`, `crates/buffer/src/text_buffer.rs`,
  ADR 055, ADR 103

## Context

`VtPaint` diffs the console's screen against its last frame and sends
`CSI n S` for the rows a scroll moved off the top, so the terminal keeps them as
its scrollback. That assumes the terminal's screen still shows the rows that
left — true only when every row was painted before it scrolled.

A ConPTY client's screen buffer is viewport-sized: the connect message reports a
buffer height equal to the window height, so `ScreenInformation` has no
scrollback (`scrollback_height == 0`) and the buffer drops each row as it
scrolls. A burst that writes more lines than the screen holds between two paints
therefore scrolled rows that were never painted. The next frame sent
`CSI n S`, which moved the previous frame's rows into the terminal's history;
the rows below the old cursor were blank, so the scrollback received blanks in
place of the first lines of the output. The visible screen was correct, which
made it look like a scrollback-only bug: `rustup --help` left the tab's history
with the banner and prompt followed by blank rows.

## Decision

- `TextBuffer` records every row the screen scrolls away in `pending_scroll`,
  whether or not the console keeps a scrollback, capped at 4096 rows (a burst
  bound, not the console's history). `take_scrolled_rows` drains it for the
  painter; the rows are not part of the document and no read API returns them.
- `VtPaint::render` drains that queue each frame:
  - if the evicted rows match the top rows of the last frame, it sends the
    scroll as before and leaves the row diff alone;
  - otherwise it paints the evicted rows into the terminal's top rows and
    scrolls them into its history in screen-height chunks, then repaints the
    whole screen, because the terminal no longer shows the last frame.
- A size change keeps only the count (the rows are wrapped at the old width and
  the terminal is already the new one), and a buffer swap discards the queue:
  the alternate buffer's scrolls are not the main buffer's history.
- `scroll_rect_vertically` takes the full-page scroll path for every screen,
  not only one with a scrollback, so `ScrollConsoleScreenBuffer` records the row
  it scrolls away too.
- The old `TextBuffer::scrolled_rows` counter and `VtPaint`'s
  `last_scrolled_rows` are removed; the queue is the painter's input.

## Rationale

The terminal's history is built from the VT stream, so a frame-based painter
must hand it every line, in order. The buffer is the only place that sees each
eviction, including when the console keeps no history of its own. The queue is
drained per frame, so it costs memory only during a burst, unlike a hidden
scrollback sized to the terminal's.

## Consequences

- A burst's scrollback is complete up to the queue cap and the terminal's own
  scrollback limit; a one-line scroll still takes the cheap path and paints only
  changed rows.
- A frame that replays repaints the whole screen, which is correct because the
  terminal's screen no longer matches the last frame.
- Rows scrolled just before a resize are counted but not replayed: they were
  wrapped at the old width.
- The console's buffer stays viewport-sized, so `GetConsoleScreenBufferInfo`
  still reports the size the client asked for.

## Alternatives considered

- **Give the host's buffer a scrollback sized to the terminal's.** Changes the
  console API's buffer height and the client's coordinates; the client asked for
  a viewport.
- **Paint after every line.** Needs a second thread or a paint call inside the
  write path, and paints far more often than a display needs.
- **Keep a permanent hidden history for the painter.** A per-pane copy of the
  terminal's scrollback; the drained queue is the same correctness without the
  memory.
