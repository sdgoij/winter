# ADR 114 — The WinUI tab strip reorders by dragging

- Status: Accepted
- Date: 2026-12-13
- Related: `crates/winui/src/app.rs`, `crates/winter/src/tabs.rs`, ADR 064, ADR 072, ADR 075

## Context

ADR 064 replaced `TabView` with a hand-built `StackPanel` of `Border`s so a tab
could carry the terminal's fill, a hover state and an icon. `TabView` reordered
its items and reported the new order; the hand-built strip did not, so the
WinUI shell lost the drag Windows Terminal has. The macOS and GTK shells kept
it: both arm a drag on a tab-body press and apply `winter::tabs::move_to` once
the pointer crosses a neighbour's midpoint (ADRs 072, 075).

The binding makes this harder than the other toolkits. In
`windows-reactor-pre` 0.108 only `Border` generates pointer events; a
`StackPanel` has none. A move therefore has to be handled on a tab itself, and
the tab's local pointer position changes as the tab moves, so it cannot be the
coordinate a reorder is measured in.

## Decision

- A press on a tab **body** selects the tab and arms a drag. The close box, the
  `+`/`▾` buttons and the empty strip never arm one: a close press removes the
  tab before the bubbled tab press runs, so its arm message names an id that no
  longer exists.
- The tab `Border` captures the pointer on press, so moves keep arriving after
  the pointer leaves that tab and while it crosses the strip.
- The dragged tab is drawn as a lifted card: its fill moves towards an accent
  colour and it carries a 2-DIP accent outline whose left edge is thicker. The
  live reorder puts the tab in the slot it would drop into, and that left edge
  is the boundary it drops against. GTK and macOS wear the same lift, reading
  the index their own reorder already tracks (`Shell::tab_drag` on macOS).
- Adding or closing a tab resizes the header content but not the `TitleBar`
  control, and the control re-runs its non-client drag region only on its own
  `SizeChanged` or one of its own property changes. The shell therefore flips
  `IsBackButtonEnabled` (invisible while the back button is hidden) whenever the
  header's measured width changes, which makes the control re-run the region.
  Without it the tabs past the first sit in the caption-drag region and dragging
  one moves the window.
- A move maps the pointer's window x to the strip's own coordinates. The press
  knows the tab it began in and that tab's slot, so it recovers the strip's left
  edge (`window_x - local_x - slot_left`); every later move subtracts it. The
  binding exposes window coordinates but not a transform between elements.
- The tab boxes come from `strip_metrics`, the same helper the view lays the
  tabs out with, so a reorder's midpoints are the boxes the user sees.
  `winter::tabs::drag_target` names the slot and `Tabs::move_to` applies it,
  keeping the active tab active — the rule macOS and GTK already use.
- A release, or a move that reports the left button already up, ends the drag.
  A lost pointer capture is **not** treated as the end: keyed reconciliation
  reorders a tab by removing and re-inserting the same element, which can drop
  its capture mid-drag, and a drag that stopped there would only ever move one
  slot.

## Rationale

One reorder rule belongs in `winter`, not a fourth copy in WinUI (ADR 002).
Computing the boxes from the view's own width and spacing is what keeps the
drop point where the tab is drawn; a second layout rule would drift.

## Consequences

- The handlers live on each tab `Border`, not the strip, because the binding
  generates pointer events for `Border` only.
- The strip's left edge is recovered from the press rather than asked of the
  binding; a future binding with a coordinate transform could drop that step.
- The move handler is attached on every tab but stays silent until a press has
  armed a drag, so hovering the strip sends no message per pixel.
- The drag-region refresh depends on the header's width being observed (the same
  `observe_composition_host` the profile menu uses). If a future binding exposes
  `InputNonClientPointerSource` or a working auto-refresh, the hidden-property
  toggle can go.
- A synthetic drag is still unreliable in a live check, because synthetic
  presses do not report moves with the button held. The mapping is a unit test;
  the drag itself is checked by hand.
