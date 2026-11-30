# ADR 093 — Overlays own the wheel and their pointer events

- Status: Accepted
- Date: 2026-11-30
- Related: `crates/winui/src/app.rs`, `crates/winui/src/panels.rs`,
  `crates/cocoa/src/{shell,view,panels}.rs`, `crates/winter/src/palette.rs`,
  ADR 047, ADR 090, ADR 092

## Context

The WinUI shell reads the wheel from a low-level mouse hook because the binding
has no `PointerWheelChanged` (ADR 047). The hook sees every wheel over the
window, so the shell's `wheel` scrolled the terminal even while a palette card or
an extension panel was on top of it. The palette draws a window of rows (ADR
092), so its wheel has to move that window and nothing else.

Extension panels are either overlay cards inside the pane's `Grid` or side
columns beside it. A press on an overlay card bubbles through the pane, so its
non-control areas also started a selection and forwarded mouse reports. A side
column's events never reach the pane, but its wheel was still the terminal's.

## Decision

- While the palette is open, the wheel moves the palette's selection by its
  notches (`Palette::scroll`); the terminal does not scroll.
- A panel card reports every pointer event it sees, with its window position, to
  the shell. The pane's pointer handlers recognise the same event and leave it
  alone. The pane captures the pointer on press, so a press a panel owns keeps
  the hover and the pane swallows the matching release.
- The shell tracks the panel under the pointer (`panel_hover`). While it is set,
  the wheel belongs to the panel's own scroller — the side dock's
  `ScrollViewer`, which already got the event through the hook — and the
  terminal does not scroll. A pane pointer event ends the hover.
- A side column reports its whole area, not only the cards, because its scroller
  covers the gaps between them too.
- macOS gets the same ownership from AppKit's hit testing: a panel card swallows
  the wheel, the press, its drag and release, and the right and other buttons.
  The terminal's tracking area still fires over a card, so a pointer move is
  dropped when `hitTest` finds a subview. A wheel or press in a side column's
  gap (where a narrower card leaves part of the dock uncovered) is dropped by
  the shell, which knows the column's width.
- The palette's own view and the terminal both route the wheel to
  `Palette::scroll` while the palette is open, so the event's hit target cannot
  decide whether the list moves.
- The palette card is declared after every extension card, so a panel opened
  later paints under it. The palette owns the keyboard and has to stay readable.

## Rationale

The hook is the only wheel source, so each overlay has to say what the wheel
means before the terminal sees it. Comparing the event's window position is what
makes a panel's pointer event recognisable when it bubbles: the binding gives
pointer callbacks no way to mark a routed event handled.

## Consequences

- A wheel over a side column's gap or an overlay card with no scroller does
  nothing, but no longer scrolls the terminal behind it. A press there does not
  start a selection.
- On macOS the palette's card and the terminal are different hit targets, so a
  wheel over either one has to reach the same `Palette::scroll`; the card's
  selection is what moves, not its scroll offset.
- A click on a panel's own background no longer starts a terminal selection; the
  panel's controls keep their presses.
- An open palette covers the part of a card it overlaps; a press on that covered
  part is a press on the card's background, which dismisses the palette.
- The GTK shell reaches the same result with its own controllers: the palette
  card captures the wheel and the filter steps the selection, a wheel over a
  panel card is left to GTK, and the card is re-added to the overlay when it
  opens so it paints over cards added later.
- If the binding gains `PointerWheelChanged`, the hook and `panel_hover` can go;
  the pointer ownership is still needed for presses and moves.
- A synthetic pointer move does not reach WinUI, so the live check establishes
  the hover with a press. A real move sets it through the motion events.

## Alternatives considered

- **Mark the pointer event handled in the card.** The binding's pointer callbacks
  return nothing and do not set `Handled`.
- **Move overlay panels outside the pane.** The palette and the menu rely on the
  pane's handlers to close on an outside press; moving only the panels would
  split the overlay layout.
- **Hit-test the wheel position against panel rectangles.** The binding reports
  no bounds for these elements, and a card's height is content-sized.
- **Scroll the palette's window with its own offset.** The card has no scroller
  (ADR 092); the selection is the window.
