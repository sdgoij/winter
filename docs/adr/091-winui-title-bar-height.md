# ADR 091 — The WinUI title bar is a fixed 32 DIP

- Status: Accepted
- Date: 2026-11-30
- Related: `crates/winui/src/app.rs`, ADR 051, ADR 067, ADR 069

## Context

The strip lives in the `TitleBar` control's left header (ADR 051). The WinUI
template sets its root to `TitleBarExpandedHeight` (48 DIP) whenever any of
`Content`, `LeftHeader` or `RightHeader` is set, and to 32 DIP only when all
three are empty. The binding exposes neither the expanded height nor its theme
resource, so the row was 40 DIP: 48 less the 8-DIP negative top margin that
covered the system caption strip. The new-tab group is 26 DIP; a bar 14 DIP
taller reads as two rows rather than one.

## Decision

- The wrapping `Border` and the `TitleBar` control are both given
  `TITLEBAR_HEIGHT` (32 DIP).
- The header `Grid` carries a
  `TITLEBAR_TEMPLATE_HEIGHT - TITLEBAR_HEIGHT` (16 DIP) bottom margin. The
  template centres its 48-DIP root in the shorter control; the margin moves the
  28-DIP strip from the root's centre back down to the pane, leaving 2 DIP above
  it and 2 below.
- The `-8` DIP top margin is removed: the explicit height replaced it.

## Rationale

32 DIP is the system's standard caption height, so the caption buttons stay
inside the row instead of reaching into the pane, and the 26-DIP button group
keeps 3 DIPs of clearance on each side. The header's passthrough rectangle still
covers the strip, so tabs and buttons stay interactive, and the empty title-bar
area to the right of the group still drags the window.

## Consequences

- `TITLEBAR_TEMPLATE_HEIGHT` is copied from the pinned WinUI template (ADR 042).
  A binding whose expanded height differs has to change it, and ADR 069's "the
  slot's height is the control's business" no longer holds.
- The header's passthrough rectangle extends about 14 DIP below the bar, over the
  pane. That region is outside the non-client area, so it changes nothing.
- Setting the height without the margin clips the bottom of the strip; setting
  the margin without the height leaves the 40-DIP bar.

## Alternatives considered

- **`preferred_height(Standard | Tall | Collapsed)`.** It sets
  `AppWindowTitleBar.PreferredHeightOption`, which sizes the caption area rather
  than the template's expanded root; `Collapsed` also removes the caption
  buttons.
- **A resource override for `TitleBarExpandedHeight`.** The binding exposes
  `ResourceOverrides` on `Button` and `Expander` only, and only for colours,
  thicknesses and radii. There is no shell-level resource dictionary.
- **A negative margin on the wrapping `Border`.** It moves the strip with the
  row: pulling the row up clips the strip's top, and pushing it down puts the
  row's bottom under the pane.
- **Leaving the control at 48 and clipping it to 32.** The strip sits at the
  root's centre, 10 DIP down, so the pane cuts the bottom of the strip and the
  button group, and the `TitleBar`'s bounds still make the pane's top non-client.
