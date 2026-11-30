# ADR 092 — The WinUI command palette draws a window of rows

- Status: Accepted
- Date: 2026-11-30
- Related: `crates/winui/src/command_palette.rs`, `crates/winui/src/app.rs`, ADR 052

## Context

The card put every matching row in a `ScrollViewer` capped at 320 DIP. The
binding has no `ChangeView`, `ScrollToVerticalOffset` or `ScrollIntoView`, and
`ScrollViewer` is not a `ReferenceElement`, so the shell cannot move that
scroller from code. The selection is the shell's own state: pressing Down walked
the highlight past the bottom of the visible rows and left the list where it was.

The macOS card already draws only a fixed window of rows and computes the first
one from the selection (`palette_first_visible` in `chrome.rs`). Its card keeps
a constant height for a long list and needs no scroller at all.

## Decision

- The WinUI card draws at most `VISIBLE_ROWS` (11) rows — what the 320-DIP
  `ScrollViewer` showed — and no `ScrollViewer`.
- `first_visible(rows, selected)` is the same stateless rule the macOS card
  uses: a list that fits starts at row 0; otherwise `selected` sits on the last
  visible row, so the window moves with it.
- The window's absolute row indices still feed the press handler, so clicking a
  scrolled row runs the right command.

## Rationale

A scroller cannot be driven, but which rows are in the tree can be. Drawing the
window keeps the card's height and the one-row-per-arrow behaviour, and it
matches the macOS shell, so the two fixed-size palettes do not drift.

## Consequences

- The card has no scrollbar while the list is longer than the window, and a
  wheel over it no longer scrolls the rows. The wheel hook still forwards its
  notches to the terminal behind the card, as it did before.
- A list shorter than the window has exactly its rows, as the scroller did.
- If the binding later exposes `ChangeView`, the window can be replaced by a
  real scroller without changing `winter::palette`.

## Alternatives considered

- **Keep the `ScrollViewer` and call `ChangeView`.** The binding does not expose
  it, and reaching the WinRT interface directly would put `unsafe` and WinUI
  interop in the shell, outside the binding (ADR 042).
- **Use a `ListView` and set `SelectedIndex`.** The binding's list items are
  `DataItem`s with one text field, so a row loses its chord column and its
  press handler, and a programmatic selection does not scroll the list either.
- **Focus the selected row so the scroller brings it into view.** The filter
  field owns the keyboard while the palette is open; moving focus to a row would
  stop the user typing.
- **A top spacer sized by the first row.** The scroller's offset starts at zero
  and cannot be set, so the window would show the spacer.
