# A native macOS shell — scope and state

Status: shipping (ADR 072). The shell runs a real pty per pane, paints the
terminal through `renderer` — on Metal by default (ADR 073) — and owns a native
window, menu bar, find field, settings window, input-method client and an
accessibility element. Tabs hold a split tree of panes (ADR 085).
Related: ADRs 072, 073 and 085 (the decisions), ADR 062 (macOS is the next native
shell), ADR 040 (the WinUI shell this mirrors), ADR 061 (the host/chrome split),
ADRs 064, 068, 069 (the strip), `crates/cocoa/src/`.

## What ships

- A native `NSWindow`: full-size content view, transparent title bar, the
  system's traffic lights and resize edges, the tab strip in the title bar.
- One pty per pane through the shared `Session`/`Control`, every tab and pane
  pumped from one timer on the main thread (the connection is not `Send`).
- The tab strip: equal-width tabs, a title, a close box with hover, a `+` button
  and a `▾` profile dropdown, painted from `crate::tabs`'s geometry and the
  pane's palette. A theme's four fills are honoured.
- The grid, cursor, selection, find highlights and prompt ticks from the shared
  renderer: cell quads, glyphs from a coverage atlas, images, grid lines and the
  cursor are drawn by Metal into a `CAMetalLayer` drawable per pane, so the
  window shows the GPU's frames without a copy (ADRs 073, 085). The offscreen
  readback runs only when a layer has no drawable, or for the one frame
  `WINTER_SCREENSHOT` forces before it captures the view; it is also the
  fallback. The software backend paints each pane's frame when no device is
  available or `WINTER_SOFTWARE=1` is set.
- A real menu bar: About, Settings… (⌘,), Quit (⌘Q), New Tab (⌘T), Close Tab
  (⌘W), Close Pane (⇧⌘W), Split Right (⌘D), Split Down (⇧⌘D),
  Next/Previous Tab (⌘⇧] / ⌘⇧[), Find… (⌘F), Command Palette… (⌘⇧P), and the
  standard Edit menu whose `copy:`/`paste:` go to the terminal or the focused
  text field.
- An About alert with the version this build was compiled as, the two-line
  description and the repository as a link that opens the browser. Its text is
  `winter::about`'s, the same copy the GTK window and the WinUI dialog show.
- A command palette: a card centred below the strip with a search field, a new
  tab per profile and a row per action the shell performs, each carrying the
  chord the file binds to it. Typing narrows the rows, the arrows move the
  selection and scroll it into view, Enter runs it, Escape closes it and a
  click runs the row under the pointer. The rows, filter and selection are
  `crate::palette`'s, shared with the GTK shell; only the card's paint and the
  field live here.
- Settings from the TOML file at startup, one profile per row, a saved file
  noticed by the same one-second stamp poll as the other shells (ADR 025).
- Pointer selection with click/drag, double-click word, triple-click line, the
  scrollbar with its prompt ticks, the wheel into history (or to a tracking
  program unless Shift is held), copy/paste, right-click paste.
- Splittable panes (ADR 085): a tab is `winter::layout`'s tree with one terminal
  per leaf, and every pane has its own grid, scrollbar, find bar and renderer.
  The `splitHorizontal`/`splitVertical` actions split the focused pane, the
  focus and resize actions move between and grow them, ⌘⌥arrows and ⌘⌃arrows do
  the same from the menu, a press on a divider drags it, and the server exit of a
  pane closes that pane (or its tab when it was the last). The focused pane
  drives the tab's title and icon and wears a border; the wheel, selection,
  scrollbar, find bar and input method address the pane under the pointer or the
  focused pane.
- Drag-reorder of tabs: a press on a tab body arms a drag, a move past a
  neighbour's midpoint swaps the two, and the close box and the buttons never
  start a drag.
- Input-method composition: `TerminalView` is an `NSTextInputClient`, marked
  text is drawn as the renderer's underlined preview at the cursor, a commit
  reaches the pty through the shared text path, and the candidate window is
  anchored at the caret.
- Program icons on tabs: Launch Services' icon for the profile's program, with
  the shell's drawn mark when the program is a script or does not resolve.
- An accessibility element: VoiceOver reads the active tab's title and the
  focused pane's visible screen text, with the pane's frame and an empty child
  list.
- DECPS notes through the host's sound thread: the sequence is rendered to a
  temporary WAV and played by `afplay`; the bell stays the system's `NSBeep`.
- DECANM, schemes, OSC titles, cursor shapes, the visual bell and `NSBeep`, and
  OSC 777 notifications through `notify-rust`.
- The shell's drawn icon (ADR 058) as the application icon.
- A native settings form over `winter::config::Draft` — the model WinUI edits
  — with the defaults, profiles, keybindings, schemes and themes, Save/Revert,
  conflict reporting and a live TOML preview. Save goes through the same
  reader and writer as startup (ADR 116).
- A `Winter.app` bundle with the drawn icon (ADR 074): `just app` builds
  `dist/Winter.app`, and `just package` puts it in a compressed disk image with
  an `Applications` shortcut, so it starts from Finder or the Dock instead of
  under Terminal.app. `just package` builds both `x86_64` and `aarch64` on the
  Intel runner, so no arm64 macOS runner is needed. Launch Services starts it at
  `/`, and the shell moves to `$HOME` before the first pty.
- `WINTER_SCREENSHOT=<path>` writes the content view as a PNG and quits;
  when the settings window is open it also writes `<stem>-settings.png`.
  `WINTER_OPEN_SETTINGS=1` opens the settings window at startup,
  `WINTER_OPEN_FIND=1` opens the find bar, `WINTER_OPEN_PALETTE=1` opens the
  command palette and `WINTER_SPLIT=1` splits the first tab, for a live check on
  a machine whose display cannot be photographed.

## What does not ship yet

- A per-cell accessibility text interface. The view exposes the visible screen
  as one value; character- and line-level navigation through the
  `NSAccessibility` text protocol is the next step for VoiceOver, and the same
  gap the WinUI shell has with UIA.
- A signed, notarized release: the bundle is ad-hoc signed, so a downloaded copy
  still needs a Developer ID and notarization to pass Gatekeeper. ADR 074 records
  the boundary.

## Architecture

| File | Owns |
|---|---|
| `lib.rs` | `run()`, the `Controller` object (timer, menus, find field, the one content layer per pane, window delegate), and the application menu |
| `view.rs` | `TerminalView`, the flipped content view: key, mouse, wheel, tracking area, `drawRect:` and the `NSTextInputClient` methods, and `PaletteView`, the card's paint and click |
| `shell.rs` | Tabs and their pane trees, the renderers, chords, pointer rules, the settings load/reload, the find state, the palette state, the IME composition. No AppKit except the `Frame` each pane owns |
| `chrome.rs` | Strip layout and hit-testing, the strip paint, each pane's fill/scrollbar/bell and its focused border, the dividers, the palette card's layout and paint, the pane grid geometry |
| `frame.rs` | The software backend's pixels as an `NSBitmapImageRep`, and the byte order |
| `metal.rs` | The Metal content backend: pipelines, glyph atlas, image textures, drawable presentation and the offscreen readback (ADR 073) |
| `icon.rs` | A tab's program icon from Launch Services, the drawn application mark (ADR 058) and the bundle's iconset (ADR 074), all cached |
| `settings.rs` | The native settings form over `config::Draft`, its control tags and action methods |
| `keys.rs` | Virtual-key codes and layout-character selection |

`main.rs` chooses this shell under `cfg(target_os = "macos")`; `lib.rs` keeps the
module out of the other builds. The workspace-ring rule is unchanged: nothing
below `winter` sees AppKit.

## Traps that cost time

- **The source tree carries two `objc2` versions.** `winit` 0.30 uses
  `objc2` 0.5/`objc2-app-kit` 0.2; `eframe` and this shell use 0.6/0.3. A class
  defined with the wrong one fails with "the trait `NSObjectProtocol` is not
  satisfied", and the diagnostic lists both versions. The fix is to import the
  protocols from the direct `objc2-foundation` 0.3 dependency and to implement
  `NSObjectProtocol` on every `define_class!` class that conforms to an AppKit
  protocol.
- **`NSBitmapFormat::AlphaFirst` is big-endian `A, R, G, B`.** A `COLORREF`
  (`0x00BBGGRR`) has no alpha. `to_ne_bytes` produces `B, G, R, A`, which the
  rep reads as a nearly transparent image whose alpha is the colour's low byte;
  the pane then looks white. The bytes are `(pixel | 0xFF00_0000).to_be_bytes()`
  and the compositing operation is `SourceOver`.
- **The window reports the minimum size without a WindowServer.** On a headless
  session AppKit logs `Connection invalid` and clamps the window; the content
  view still paints, so `WINTER_SCREENSHOT` is the verification path there.
- **A menu item's `copy:` with a nil target is the right design.** Pointing a
  Copy item at the controller would steal ⌘C from the find field's editor. The
  `TerminalView` implements `copy:`/`paste:` so the responder chain selects the
  right receiver.
- **The find field needs `NSSearchFieldDelegate`, not just
  `NSControlTextEditingDelegate`.** Escape is caught in
  `control:textView:doCommandBySelector:` with `cancelOperation:`.
- **The timer belongs to the common run-loop modes.** A timer only in the
  default mode stops while a window is dragged or a menu is tracking; the pty
  and the strip then freeze until the gesture ends.
- **`method_id` is for a retained return.** `#[unsafe(method(...))]` in
  `define_class!` requires a type that implements `ConvertReturn<()>`; a
  `Retained<T>` return is only accepted under `#[unsafe(method_id(...))]`. The
  symptom is "`Retained<NSAttributedString>: Encode` is not satisfied" with a
  note listing both `objc2` versions.
- **Metal's vertex buffers are unretained.** A buffer bound with
  `setVertexBuffer:offset:atIndex:` must outlive the command buffer; keep it
  alive until `waitUntilCompleted` or the draw silently reads freed memory.
- **MSL vertex structs need the Rust layout's padding.** The shader uses plain
  `float2`/`float4`, whose alignment differs from a bare `#[repr(C)]` struct
  with two `f32`s before a colour; the Rust `SolidVertex` carries
  `_padding: [f32; 2]` so `color` lands at offset 16. `packed_float` was tried
  and the shader compiler rejected it here.
- **A layer never appears in `cacheDisplayInRect`.** The screenshot path is a
  cached display of the content view, which draws the view and not its
  sublayers. Hide the content and overlay layers, force one offscreen frame so
  the view has the readback pixels to paint, and restore the layers after the
  capture.
- **A BGRA8 readback is already `0xAARRGGBB`.** The bytes are `B, G, R, A`;
  read little-endian and hand the `u32` to `Frame::copy`, which applies the
  `AlphaFirst` byte order (ADR 072's bitmap trap).
- **A layer-backed view's own drawing is a sublayer.** After `setWantsLayer(true)`
  AppKit inserts a layer for the view's `drawRect:` content at index 0 and adds
  each control's layer after it. The content and its two overlay layers are
  inserted at the bottom too, so the find field, its buttons and the count stay
  above the find backdrop instead of being covered by it.
- **A layer animates its properties by default.** Setting a frame or a
  background colour starts a 0.25-second action; a window resize would slide
  the content instead of fitting it. The controller wraps every change in a
  `CATransaction` with actions disabled.
- **A readback target is `Managed`, not `Shared`.** A `Shared` `BGRA8Unorm`
  render target works on Apple GPUs and reads back zeros on Intel ones. The
  offscreen target is `Managed`, and the rendering command buffer ends with a
  blit `synchronizeResource` so `getBytes` sees the GPU's writes. A `Shared`
  sampled texture (the atlas, an image) is fine.
- **The content layer's drawable is top-down.** The view is flipped and its
  drawable's first row is the grid's first row, so the `CAMetalLayer` is
  `geometryFlipped`; without it the pane is upside down.
- **Launch Services starts a bundle at `/`.** A double-clicked app's working
  directory is the filesystem root, so the first tab would open there. The shell
  moves to `$HOME` when its executable is inside `.app/Contents/MacOS/` and the
  cwd is `/`; the raw binary keeps its cwd, which the live check relies on.
- **The iconset needs every size.** `iconutil` rejects a set missing one of the
  ten files; `WINTER_APPICON` writes them from the window icon's own drawing, and
  the packaging script compiles them (ADR 074).
- **A pane owns its renderer and content layer.** Pane identities are global
  so a layer outlives a tab switch; the controller creates one `CAMetalLayer`
  per visible pane, hides the inactive tabs' layers and drops a closed pane's.
  A rebuilt backend re-attaches to the layer (`layer_attached` is the flag); a
  layer shared by two panes would show the wrong grid.
- **A split spawns the new pane at the width it will keep.** Starting it at the
  tab's old grid and resizing afterwards leaves zsh's end-of-line mark on the
  first row. `split_pane` computes the half's rectangle before it spawns.
- **The tick syncs the panes' layers and the find controls.** A divider drag or
  a split changes the fractions inside the shell; the layers and the find
  controls follow on the next 16 ms tick, so the drag moves the chrome at once
  and the content one frame later.
- **The strip starts after the traffic lights.** `FullSizeContentView` puts the
  content under them; `chrome::LEFT_INSET` is the gap. A full-screen window
  hides the buttons, so the shell drops the inset and the tabs start at the
  window's edge.

## Verification

The gate is the first check:

```sh
just gate
```

On this host there is no interactive WindowServer session, so the live check is
the shell's own capture:

```sh
cargo build -p app
WINTER_SCREENSHOT=winter-shot.png ./target/debug/winter
just app
WINTER_SCREENSHOT=winter-shot.png dist/Winter.app/Contents/MacOS/winter
just package
hdiutil verify dist/winter-<version>-<target>.dmg
```

A first frame shows the active tab in the pane's colour, the strip, the prompt
and the cursor. `WINTER_OPEN_SETTINGS=1` puts the settings form on screen on the
same run, `WINTER_OPEN_PALETTE=1` puts the card over the
pane with its rows and chords, and `WINTER_SPLIT=1` splits the first tab into
side-by-side panes with their own prompts, a divider and the focused pane's
border. A crash in any of them happens before the capture.

A machine with a display should also check: a click focuses the pane, typing
reaches `zsh`, ⌘T opens a tab, ⌘W closes it, ⌘D splits it right, ⇧⌘D splits it
down, ⇧⌘W closes the focused pane, ⌘⌥arrows move focus and a divider drags,
⌘F opens the find field and Escape closes it, Shift+wheel scrolls history while
a tracking program still receives the wheel, ⌘C copies a selection and a plain
⌃C interrupts, and a saved `settings.toml` reaches the scheme and the font.
