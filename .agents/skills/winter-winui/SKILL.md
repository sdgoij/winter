---
name: winter-winui
description: Build, run and live-check the WinUI 3 shell in crates/winui/src. Use when changing the Windows window, tabs, pointer or keyboard input, the Direct2D swap-chain surface, or the mouse-wheel hook, or when a Windows build or synthetic input behaves differently from the egui shell.
---

# The WinUI 3 shell

`crates/winui/src/` is the Windows shell; `main.rs` chooses it under
`cfg(windows)`, the AppKit shell under `cfg(target_os = "macos")` (ADR 072),
and the GTK 4 shell on Linux (ADR 075). The decisions are ADRs 040–052. This is how to
change it without rediscovering the traps.

## Shape

| File | Owns |
|---|---|
| `app.rs` | `Shell` component, one pane tree per tab, the timer, chords, pointer and wheel dispatch |
| `surface.rs` | D3D11 device, composition swap chain, Direct2D blit (permitted `unsafe`) |
| `font.rs` | DirectWrite faces, system fallback (`MapCharacters`), shaping and the software rasteriser (permitted `unsafe`, ADR 063) |
| `wheel.rs` | `WH_MOUSE_LL` hook and Shift state (permitted `unsafe`) |
| `settings.rs` | The settings `ContentDialog` over `config::Draft` |
| `extension.rs` | The extensions `Host`, the event pump and what the extensions dialog lists (ADR 086) |
| `menu.rs` | The profile drop-down's rows: profiles from the file, then `Settings`, `Extensions` and `About` |
| `command_palette.rs` | The command palette's overlay card over `winter::palette` |
| `../find.rs` | The query, matches and screen spans, shared with the other shells |
| `wsl.rs` | The distro profiles, from `wsl.exe -l -q` (ADR 065) |
| `lib.rs` | Module boundary and `run()` |

`app.rs` owns the only `Surface` and swap chain. A tab is `winter::layout`'s
tree plus a `Vec<Pane>`; the one swap chain composites a viewport per pane
(ADR 087). Both shells share `input.rs`, `tabs.rs`, `view.rs`, `term_control.rs`
and `term_connection.rs`; a rule that is not Windows-specific belongs there,
never in `winui`.

## Panes

Each `Pane` owns its `Control`, `ViewState`, `FindBar`, title, program, renderer,
software pixels and grid. `paint_panes` calls `Surface::begin_composite`, lets
each pane's backend draw at its device-pixel offset (or blits the software
pixels), and ends the composite once, so one `Present` covers the window. The
scrollbars, dividers and focused border are XAML elements placed by the layout
fractions; the find bar is wrapped at the focused pane's rectangle.

- Pointer positions are pane-relative after subtracting `PANE_PADDING_LEFT`;
  `cell_in`, `pane_at` and the scrollbar use the pane's own grid.
- A divider within the shared grab band (`winter::layout::DIVIDER_GRAB`) is
  grabbed before a pane; it thickens and brightens under the pointer, the only
  resize cue WinUI lets a shell show. Dragging updates the tree's ratio and
  resizes the tab; a second press on the same divider within `DOUBLE_CLICK`
  (400 ms) returns it to an even split.
- Split, focus and resize are performed from the settings actions; the focused
  pane supplies the tab title and icon. `WINTER_SPLIT=1` splits the first tab.
- Ctrl+Shift+W, or the palette's **Close pane** row, closes the focused pane;
  closing the last pane closes the tab. The strip's close button closes the
  whole tab. The settings name is still `closeTab`, but its rule is the focused
  pane.
- The surface is a `RefCell`: borrow it only around `begin_composite`,
  `end_composite` and a software `blit_at`. Holding the borrow across a pane's
  `paint_frame` makes `GpuBackend` borrow the same cell again and aborts —
  release builds exit with `0xc0000409`.

## The software path

`WINTER_SOFTWARE_RENDERER=1` switches a pane to `SoftwareBackend`: it paints an
`0xAARRGGBB` buffer on the CPU and blits it. `DwriteRasterizer` supplies
coverage masks from `CreateGlyphRunAnalysis`, so glyphs are antialiased the same
way the D2D path draws them with grayscale AA.

Colour glyphs take a second path. Segoe UI Emoji is a COLR/COLRv1 font
(`GetGlyphImageFormats2` reports `0x105`); DirectWrite exposes its COLR layers
through `IDWriteFactory2::TranslateColorGlyphRun`, and
`DwriteFonts::rasterize_color` rasterises each solid layer glyph and composites
it into straight-alpha pixels. The software backend blends those over the cell
background instead of tinting a coverage mask, so emoji keep their palette on
the CPU path. A monochrome glyph has no colour layers and stays on the coverage
path.

## The ingest loop

A pane reads through `winter::session`: one thread blocks in `read` and forwards
128 KiB chunks into a channel; the UI thread drains the channel in `tick`.

- The tick interval adapts: 1 ms after a tick that parsed bytes, 16 ms when the
  pty was quiet. The fast poll lets the drain keep up with the parse rate instead
  of idling a frame between bursts.
- `timing::TimerResolution` in `run` calls `timeBeginPeriod(1)`. The reactor's
  `DispatcherQueueTimer` otherwise floors at 15.6 ms, which turns the 1 ms poll
  back into a 15.6 ms one; the period is lowered on drop.
- A busy tick paints at most once per 16 ms (`last_paint`), so a fast drain does
  not repaint the screen several times inside one display refresh. An idle tick
  always paints, so the final frame and the blinking cursor land.
- The console host is the throughput ceiling. Under a 4 MiB burst the reader
  thread is blocked in `read` ~99% of the time, so once the host is saturated no
  parse or paint change moves the number; the benchmark's `ascii` reaches the
  engine's rate, `alt` is limited by the host redrawing the alt screen.

## Before a build or a live check

- Kill a running session first. `cargo build -p winter` fails with
  `Access is denied` while `winter.exe` is alive:
  `taskkill //F //IM winter.exe`.
- `WINTER_TRACE=<path>` (or `WINTER_TRACE=1` for `%TEMP%\winter-trace.log`)
  makes the shell write what crossed the pty — `in` and `out` lines with escapes
  and line ends visible — plus a `tick` heartbeat and any `frame error`. This is
  the first thing to reach for on "it hangs": a log that stops means the timer
  did too, `in` lines with nothing on screen means the pane stopped painting,
  and no `in` lines after a key means the far side never answered.
- Image sequences (sixel, kitty) need a console host that forwards them. Put an
  `OpenConsole.exe` beside the built binary — `just console-host` copies the one
  Windows Terminal ships — or set `WINTER_CONSOLE_HOST`. Without one the
  session runs on the inbox ConPTY and silently drops images (ADR 055).
  `just dist` assembles the release folder with the host, its `NOTICE.html` and
  the Windows Terminal MIT licence beside `winter.exe`. `just package` builds
  the same folder for any platform and wraps it in
  `dist/winter-<version>-<target>.zip` (Windows) or `.tar.gz`; that is what a
  `v*` tag publishes.
- The app's `%TEMP%` is not bash's. MSYS `$TEMP` is `/tmp`; the app and
  PowerShell use `%LOCALAPPDATA%\Temp`. A probe file written by the app is not
  in `$TEMP`.
- The binding is `windows-reactor-pre` 0.108 (ADR 042). 0.100 has no input
  events; do not "upgrade" to it.

## Live-check procedure

1. Build and run; the window opens on the settings file's profile.
2. `SetForegroundWindow`, then click the pane. Focus arrives on pointer release,
   not on activation.
3. Re-click after long output. Focus drifts and chords then silently miss.
4. `SendKeys` cannot type `{` or `}` ("repeat count is not valid"). Keep the
   command simple.
5. A synthetic wheel is `mouse_event(0x0800, 0, 0, +/-120, ...)`; a
   `WH_MOUSE_LL` hook sees it. `SendInput` with a hand-built C# `INPUT` did not
   produce one, and `WH_GETMESSAGE` never sees `WM_MOUSEWHEEL`.
6. Synthetic drags never report `PointerMoved` with the left button held. A
   double-click (presses only) is the reliable selection check.

A tracking-program check, in the pane:

```powershell
[Console]::Write("`e[?1000h`e[?1006h")
while ($true) { $c = [Console]::In.Read(); [Console]::Write("[$c]") }
```

The wheel must print a report instead of scrolling; Shift+wheel must still
scroll.

## Rules the shell depends on

- Chords before the terminal. `on_preview_key_down` matches the settings file; a
  bound chord runs its action and returns handled so the toolkit does not also
  type the letter. AltGr arrives as Control+Alt; do not suppress it. Copy is the
  exception: with nothing selected `perform` returns false, so the key falls
  through and `ctrl+c` still interrupts the program (ADR 053).
- Key-ups are a separate subscription. `on_preview_key_down` never sees a
  release; `on_key_up` does, and without it a console client can never be told
  a key came up (ADR 056).
- Every key path passes `input::key_character`. In Win32 input mode the console
  host sends `\x1b[?9001h` (the packed `OpenConsole.exe` always does) and every
  key becomes `CSI Vk;Sc;Uc;Kd;Cs;Rc _`; the `Uc` field is the **only** thing a
  client reading characters is told. Leave it out and Enter types nothing for
  `ssh`, `python`, anything in raw mode — while a cooked PowerShell still submits
  on the virtual key, so the bug hides (ADR 072).
- A handled key raises no `CharacterReceived`. Printable keys must stay
  unhandled so their character arrives, then the press is held until it does
  and sent as one Win32 record with `Vk`, `Sc` and `Uc` (ADR 056).
- Space is the exception: XAML treats an unhandled space as an invocation and
  moves focus off the pane, so Space is handled, carries its own character
  (it is layout-independent), and the pane asks for focus back if XAML still
  takes it. The pane's key-up handler marks the release handled for the same
  reason.
- ConPTY asks for Win32 input mode as its first act: a new pty's output begins
  `ESC[?9001h`. Text-only input makes conhost answer with a key-down and a
  key-up together, which is what cuts a held jump to a few pixels.
- One mouse rule. `input::forwards_to_application(tracking, shift)` decides who
  owns a press, move, release and wheel. Shift means the user, not the program.
- The pane captures the pointer on press (`.capture_pointer_on_press(true)`), or
  the swap chain swallows moves and a drag never starts. A press itself selects
  nothing: it clears the selection and stores the anchor, and the first move
  away from that cell starts the drag (ADR 053). Double- and triple-click select
  the word and the line; a double-click on a link selects the whole link first.
- A link under the pointer shows a `Ctrl+click to follow the link` card. It is a
  window-level overlay placed with the pointer's window coordinates, because
  `ToolTipService` does not surface over the swap chain. WinUI 3 does not honor
  `SetCursor` (the input stack owns the displayed cursor), and the binding does
  not project `UIElement.ProtectedCursor`, so the pointer stays an arrow on
  WinUI; GTK shows the hand. `PointerExited` clears the hover, and `Ctrl+click`
  opens the link before a tracking program or a selection sees the press
  (ADR 089).
- `client_size` is the constant `initial_client` (120x30 cells at 16 pt).
  Declaring it from a value that changes snaps the window back on every
  re-render.

## Surface and renderer coupling

- A flip-model swap chain rotates its buffers: re-acquire the Direct2D target
  from buffer 0 every present. Drawing into the retained target leaves a frame on
  screen that was never painted.
- `set_scale` applies the inverse composition scale; the panel multiplies the
  content back.
- The atlas payload carries `Settings`; the shell hands the pane's colour table
  to the renderer every frame; `ShapedRow::clear` runs for every row at the
  start of a paint. These were real bugs; do not undo them.
- An image band is part of a row, not of its cells. `TerminalData::refresh`
  copies rows through `copy_visible_into`, so that copy has to carry the band
  (`Row::copy_from` is text only). A missing image after a correct sixel is
  almost always there (ADR 055).
- A GPU painter keeps **one bitmap per `ImageSlice` revision**, so a band must
  never be written without a bump: `mutable_pixels` and `erase_cells` do it, and
  writing through a raw `&mut` is how a full-screen kitty frame becomes row 0
  repeated down the pane. Upstream bumps in `ROW::GetMutableImageSlice`; the GTK
  and Metal painters cache by the same number.
- A kitty image is painted when the batch ends, not when its APC completes:
  `Terminal::process_bytes` flushes the deferred images, and a retransmission of
  the same id replaces the one waiting (ADR 057). A test that drives
  `StateMachine` directly must call `flush_graphics()` before reading the
  buffer.
- The debug build decodes images roughly ten times slower than release. A
  full-screen program that redraws every frame is a debug-build stress test; if
  the pane stops repainting, check the release build before blaming the code.
- The grid is the whole cells that fit the panel; the face is rasterised at the
  composition scale so a high-DPI monitor gets physical pixels.

## Title bar

The strip is hand-built — a `StackPanel` of keyed `Border`s — and lives in the
`TitleBar` control's `left_header`; the pane is the second root row (ADR 064).
`TabView` is not used: its item exposes no fill, no icon and no pointer events,
and its `+` cannot be grouped with the drop-down.

- The strip is `TAB_ROW_HEIGHT` (28 DIP) and bottom-aligned in the header slot,
  and a tab fills it (ADRs 067, 068). Do not go back to letting the slot stretch
  the tab: it does not, and the tab then leaves a band of title-bar colour above
  the pane.
- The title bar is `TITLEBAR_HEIGHT` (32 DIP), set on the wrapping `Border` and
  on the `TitleBar` control itself (ADR 091): the template gives its root a fixed
  48-DIP expanded height as soon as a header is set, and an explicit height on
  the control is the only thing that shortens the row. Because the template
  centres its root in that height, the header `Grid` carries a
  `TITLEBAR_TEMPLATE_HEIGHT - TITLEBAR_HEIGHT` bottom margin to bring the strip
  back to the pane. Remove the height and the strip floats 10 DIP above the
  pane; set only the height and the strip is clipped by the pane.
- The 32 DIP is the system's standard caption height, so the caption buttons
  stay inside the row instead of reaching into the pane.
- Tabs are **equal width**, and each has an explicit `width` (ADR 068).
  `tab_room` is the pane less the new-tab group and the caption buttons;
  `MAX_TAB_WIDTH` is upstream's 240 cap and `MIN_TAB_WIDTH` is a tab's icon,
  close button, padding and gaps. The title ellipsises into `title_room`, so a
  squeezed tab loses characters instead of overlapping itself.
- A tab's body is a **Grid** `[Auto, STAR, Auto]` — icon, title, close — not a
  horizontal `StackPanel`, which measures its children unbounded and would leave
  the close button beside a short title instead of at the tab's right edge
  (ADR 069). `title_room` still caps the title as a belt.
- The close button has its own hover (`Shell::hovered_close`, a tab id, from
  `Message::HoverClose`) that tints its 20-DIP square towards the label colour.
- The new-tab group is `BUTTON_GROUP_HEIGHT` (26 DIP), centred in the row; the
  header `Grid` itself is bottom-aligned in the title bar's slot (ADR 069).
- The strip also carries `max_width(tab_room)`. That is what keeps the new-tab
  group out from under the window's caption buttons when the tabs overflow:
  they overflow their slot, and the group, declared later, paints over them.
- The pane's `Border` is padded `PANE_PADDING_LEFT` (8 DIP) on the left, and the
  grid reserves the scrollbar's width — `grid_width`, not the panel's width
  (ADR 068). Pointer positions must go through `Shell::cell_at`, which removes
  the inset, and `bar::contains` takes `pane_width`, not the panel's.
- A tab paints `TAB_OVERHANG` (12 DIP) past its slot — a negative bottom margin
  with matching bottom padding, so only the fill grows. Upstream pads its strip
  by -1 for the same 1px gap; anything past the row is behind the pane, so the
  overhang cannot overshoot visibly.
- A tab's close button is a `Border`, not a `Button`: the stock button style's
  padding leaves no room for a glyph, and a `Border` needs an **explicit
  transparent background** or it is not hit-testable and the press falls through
  to the tab.
- The strip selects a tab **by id**. A press on the close button bubbles to the
  tab after the close has run; an index would name whatever slid into its place.
- Glyphs come from `SYMBOL_FONT` — `Segoe Fluent Icons,Segoe MDL2 Assets`,
  upstream's `SymbolThemeFontFamily` — at upstream's codepoints: `U+E710` plus,
  `U+E70D` chevron, `U+E711` close. They are Private Use characters, so a wrong
  or missing family draws nothing at all, not a box.
- The selected tab's fill is `Shell::active_background`, refreshed in `tick`
  from `Control::default_colors()` in the same call that paints the frame, so a
  scheme or an OSC 11 reply moves the tab and the pane together. The pane's own
  `Border` uses the same colour. A theme's `tab` and `tab_row` fills in the
  settings file win over that; a fill the theme leaves out falls back to it.
- `+` and `▾` are one split control (ADR 067): a 24-DIP `Border` pill with a
  hairline between two flat buttons, since the binding has no `SplitButton`.
- Tab elements are keyed `tab-<id>`: the handlers capture an id, and a
  positional reconcile would leave them pointing at a shifted one after a close.
- A tab shows the icon of the program it started (ADR 066). `Tab::program` is
  kept for that; the strip sets a 16-DIP `Image` from `profile_icon::png_for`,
  which caches per program and runs `view` on every frame — never extract
  without going through the cache.
- Drag-reorder is implemented (ADR 114). A press on a tab **body** selects it
  and arms a drag; the tab `Border` captures the pointer, a move maps the
  pointer's window x back to strip coordinates using the strip's left edge the
  press recovered, and the boxes come from `strip_metrics`, the same helper the
  view lays the tabs out with. `winter::tabs::drag_target` names the slot and
  `Tabs::move_to` applies it. The close box, the buttons and the empty strip
  never arm a drag. Only `Border` has pointer events in the 0.108 binding, so
  the handlers live on each tab, not on the `StackPanel`.
- The dragged tab wears an accent outline with a thicker left edge (its drop
  boundary) and a fill lifted towards the accent; the live reorder moves it into
  the slot it will drop into.
- The `TitleBar` control re-runs its non-client drag region only on its own
  `SizeChanged` or a property change, and adding a tab grows the header, not the
  control. So `Message::HeaderWidth` flips `is_back_button_enabled` (invisible
  while the back button is hidden) whenever the width changes: without it the
  tabs after the first are in the caption-drag region and dragging one moves the
  window. Keep that toggle.

The row carries a solid background and is `TITLEBAR_HEIGHT` tall (there is no
negative top margin: the explicit height replaced it). Tabs and the button
group stay interactive; the rest of the row drags the window. The window title
remains the active tab's title for the taskbar.

## Drag and drop

The window's root `Border` takes a dropped file or folder (ADR 115). Its
`DropPolicy` accepts storage items as a copy, which is also what sets
`AllowDrop` on the border — the 0.108 binding generates no separate
`allow_drop` for `Border`, and the policy setter casts it to `IUIElement` and
calls `SetAllowDrop(true)`. `on_drop` opens a tab through `add_tab_in`, the same
path the new-tab chord uses, in the dropped folder (a file's parent, named by
`winter::term_settings::dropped_directory`). Only storage items are accepted: a
text drop is unsupported and opens nothing, and several items use the first.

## Profiles and the drop-down

`Shell::profiles` is what the window offers: the settings file's profiles, then
one per installed WSL distribution (ADR 065). Both the menu and
`open_profile_tab` read that list, **not** `settings.profiles` — a distro
profile exists only there, and it must never reach `settings`, because the
settings window and the writer work from the parsed file.

- `wsl.rs` runs `wsl.exe -l -q` with `CREATE_NO_WINDOW` (without it a console
  window flashes) once in `new` and once per `reload_settings`.
- Its output is UTF-16LE or UTF-8 depending on the release; `decode` decides by
  the bytes, so do not "fix" it to one encoding.
- A distribution named like a profile in the file is dropped from the merge; the
  file wins.
- A row's icon is the program's, from `profile_icon` (ADR 066). A program with
  no icon of its own falls back to the shell's own executable, so neither a row
  nor a tab is ever blank (ADR 070). `lookup` takes the fallback as an argument
  so that rule is testable; the test binary carries no icon resource.
- `Settings` and `About` carry the symbol font's gear (`U+E713`) and question
  mark (`U+E897`) in a square the size of an icon, and a `menu_separator`
  hairline divides the profiles from them (ADR 070).
- The settings dialog's `ScrollViewer` is capped with `max_height`, never given a
  fixed `height`: a `ContentDialog` decides how tall its content may be, and a
  fixed 480 DIP pushed the Apply row under its Close button (ADR 070).
- Save and Revert are the dialog's **primary and secondary buttons** (ADR 071).
  The binding has no per-button click event, so `on_closed` reads the
  `ContentDialogResult`: `command_for` maps Primary to Save and Secondary to
  Revert, and sends the command *before* `SettingsMessage::Close` — Save reads
  the draft Close discards. Enablement comes from `dirty`/`valid` computed in
  `view`.

## Scrollbar

The bar is a XAML `Canvas` overlay in the pane's `Grid`, between the swap
chain and the find bar, so it paints over the last cells the way the GTK shell
does. `winui::scrollbar` builds it from `scrollbar` (the shared fractions) and
`TerminalData`, which now carries the snapshot's document height and prompt
marks.

- The overlay takes no pointer events of its own. The pane's handlers own the
  strip: `bar::contains(panel_size.0, info.x)` decides, then `scrollbar::press`,
  `drag` and `release` move the viewport, and `scrollbar::tick_at` turns a press
  near a mark into `scroll_to_row`. `scrollbar_press` keeps the same press out
  of selection and mouse forwarding.
- The bar's geometry is DIPs: `panel_size` and `PointerEventInfo` are DIPs
  while the grid is physical pixels at the composition scale. Do not mix them.
- A press is owned until release; a move without the left button is treated as
  the release when the pane never saw one.
- `scrollbar::thumb_pixels` is shared with the GTK and macOS strips, so the bars
  cannot drift.
  `bar::mark_top` centres a tick on its row and keeps it inside the track.
- Ticks come after the thumb in the overlay's children, because a later child
  paints on top (ADR 059). Upstream's mark image is declared after its
  `ScrollBar` for the same reason; painting ticks first hides the newest ones,
  which sit under the thumb while the view is at the bottom.
- Ticks come from shell-integration marks, and Windows' default PowerShell
  emits none. A pressed Enter in the main buffer therefore marks the line it
  submitted (`Marks::mark_prompt_row`, ADR 059), so a plain profile shows ticks
  with no shell integration installed. Marks are stored in **document** rows
  (`scrollback_len + cursor row`); a screen row puts the tick near the top of
  the document. The automatic mark has no exit code, so it is never red.

### Shell integration

Red ticks need an exit code, and only the shell has one. The shells start a
PowerShell profile through `shell_integration::attach`, which appends
`-NoExit -File <script>` (ADR 060).

- The scripts are `crates/winter/shell-integration/winter.ps1`,
  `winter.sh` and the `zsh/` startup wrappers, embedded with `include_str!` and
  written to `%LOCALAPPDATA%\winter\`. Edit the file in the tree, never the copy
  in the cache: the copy is rewritten when it differs.
- `-File` runs after the user's profile, so the hook wraps that prompt; it
  captures the original once, so sourcing it twice does not nest.
- It is attached only to `powershell`/`pwsh` whose arguments name nothing else
  (`-Command`, `-File`, `-EncodedCommand`, `-NonInteractive` or a bare script
  all decline). `-File` takes the rest of the command line, so appending after
  one would steal the user's arguments.
- A plain `wsl.exe` profile gets the WSL hooks: `attach_wsl` appends
  `-e sh -c <launcher>`, the launcher execs the login shell from `getent` so
  `/etc/profile` and `~/.bash_profile` still run, then bash execs an interactive
  non-login shell with `--init-file winter.sh`, or zsh reads the `zsh/` wrappers
  through `ZDOTDIR`. Either hook reports `$PWD` with `OSC 9;9`, and
  `starting_in` turns the next tab's report into `wsl.exe --cd` (ADRs 109, 110).
  A fish distribution is exec'd unchanged and gets no hook.
- `WINTER_SHELL_INTEGRATION=0` turns it off for a shell.
- `start_prompt` and `start_command` make one mark per row and never merge into
  an adjacent one (ADR 060). Merged marks were a real bug: every tick reported
  the last command's status. `D` must reach exactly one command mark.

## Command palette

Ctrl+Shift+P toggles it (`WINTER_OPEN_PALETTE=1` opens it for the live check,
and `WINTER_OPEN_SHARE=1` starts a share on the first pane and draws its notice).
The state is shared `winter::palette::Palette`; `command_palette.rs` draws the
card, its filter field and the surviving rows. The rows are `Border`s with a
press handler, not `Button`s, so the selected fill and the chord column stay
together.

- The card is an overlay in the pane's `Grid`, declared after the find bar, the
  menu and every extension card, so it paints above the terminal and no panel
  opened later can cover the field. It is centred horizontally with a 40-DIP top
  margin.
- The rows are a window of `VISIBLE_ROWS` (11), not a `ScrollViewer`: the
  binding has no `ChangeView`, and the scroller cannot be moved from code. The
  window follows the selection with the same stateless `first_visible` rule the
  macOS card uses, so an arrow past the fold moves the list (ADR 092). There is
  no scrollbar; the wheel moves the selection instead (below).
- While the palette is open the wheel moves the selection instead of scrolling
  the terminal: the hook's notches go to `Palette::scroll` (ADR 093). One notch
  is one row, and each notch past the fold moves the window.
- While it is open the pane's preview handler consumes Escape and returns false
  for every other key, so the field types normally; the card's own preview
  handles Enter and the arrows. The pane sends no key or character to the
  terminal.
- The field is an `ElementRef<TextBox>`; `Palette::focus` is retried in `tick`
  because the card mounts a frame after it opens. Clicking outside the card
  closes it.
- `palette_rows` uses the merged profile list (file plus WSL), unlike
  `palette::entries` on the file alone, so the palette matches the drop-down.

## Find bar

Ctrl+Shift+F toggles the active tab's bar (`find::FindBar`). It is an overlay in
the pane's `Grid`: a `TextBox`, previous/next and a count. While it is open the
pane forwards no key or character to the terminal; a bound chord still reaches
the window, Enter and Shift+Enter step, and Escape closes. Highlights come from
`TerminalData`'s `search_highlights` and the renderer's selection-brush pass; do
not paint them in the shell.

## Profile menu

The `▾` after the tab strip's `+` toggles a list built by `menu::entries`: every
profile in file order, then `Settings` and `About Winter`. The binding has no
flyout, so the list is an overlay in the pane's `Grid` that hangs under the
button (ADR 052).

- The button is 32x24 and carries a 13-DIP top offset, matching the tab strip's
  own add button; if you change one, measure the other from UI Automation.
- The list's left edge comes from the width of the `Grid` that wraps the strip
  and the button (`observe_composition_host`), not from a constant. The pane is
  a different ancestor, so no layout relationship exists without it.

- A profile row opens a tab through `TerminalSettings::for_profile` and the
  shell's `add_tab`; `open_tab` is the same path with the default template.
- While the menu is open the pane forwards no key or character, and a pane press
  dismisses it. Escape is handled by the pane and, when focus is in the title
  bar, by the root `Border`'s preview handler; that handler is the only reason
  the root is a Border.
- Keep the list in `menu.rs`. Its ordering rule is a unit test; do not build rows
  inline in `view`.

## Settings dialog

`settings.rs` draws the editor with a `ContentDialog` and sends
`SettingsMessage`s; the draft, validation and preview are `config::Draft`, shared
with the GTK and macOS editors (ADR 049). Save and Revert are in-content buttons so a save
that fails keeps the dialog open and shows the error; the dialog's own Close
button discards unsaved edits. A dirty draft is not overwritten by the poll —
the dialog says the file changed and Save or Revert resolves it.

While the dialog is open the wheel hook's copy is dropped: the dialog's
`ScrollViewer` scrolls, not the terminal behind it.

## Extensions

`extension.rs` owns `Found`, `installed`, the engine holder and the five `Shell`
methods; `Host for Shell` is there too.

- Loading is off unless the settings file's `[extensions] enabled` is true or
  `WINTER_EXT` is set (`0` forces it off, anything else forces it on), and
  `WINTER_EXTENSIONS` adds discovery roots. A broken extension is logged, never
  fatal.
- The engine is not `Send`: handlers run on the UI thread in `tick`. **Take the
  holder out of `self.extensions` and `mem::take` the engine before
  `engine.emit(self, …)`**; calling it while the engine is still in the field
  double-borrows `Shell`.
- `tick` reports the pty events it saw (`bell`, `notification`, `paneExited`),
  the focused pane's new prompt marks (`commandFinished`), the focused pane and
  title, and a settings reload. `add_tab`, `split_pane` and `close_tab` report
  `tabOpened`, `paneSplit` and `tabClosed` directly.
- Extension commands are palette rows (`palette::extension_entries`) and chords
  from `[extensions.commands]`; check the chord **after** the window's own
  bindings, via `input::extension_chord`.
- The dialog is opened from the profile menu (or `WINTER_OPEN_EXTENSIONS=1`): a
  master `ToggleSwitch` plus one per row. Save writes the same `[extensions]`
  table the other shells write; loading changes on the next start.
- `Host::open_url` calls `shell_exec::open`, the shell's one `ShellExecuteW`. A
  URL from a handler has no `HyperlinkButton` to navigate it (ADR 070), and the
  call carries a `SAFETY` note like the other four (ADR 086).
- A panel owns the pointer events over its card and leaves them to its
  controls: `panels::owns_pointer` reports each event's window position, and
  `Shell::panel_owns` compares it when the same event bubbles to the pane, so a
  click on the card does not start a terminal selection. The pane captures the
  pointer on press, so `panel_press` makes it swallow the matching release and
  keep the hover. `panel_hover` is what keeps the wheel off the terminal: over a
  panel the hook's notches are dropped, and a side dock's `ScrollViewer` scrolls
  from the event the hook passed on. An overlay card is declared before the
  palette, so an open palette paints over it (ADR 093).

## Tab sharing

Tab sharing is the `share` feature and is off by default; a desktop build turns
it on (`cargo build -p app --features share`), the gate builds it with
`-p winter-winui --features share`, and `winter_share::bridge` holds the part the
shells share (GTK uses it too).

- `ctrl+shift+s` (or the palette's "Share this tab" row) starts a host on the
  focused pane and draws a translucent notice at the pane's bottom-right. It
  shows the share status, a copy icon and a close button that ends the session;
  the ticket is copied rather than displayed, and the copy icon pulses into a
  check for a moment so the click has feedback. Invoking the action again on the
  shared pane opens a `ContentDialog` with the roster and the role buttons.
  `ctrl+shift+a` opens the attach dialog, prefilled from the clipboard. Sharing
  is never started without the notice on screen.
- The pane keeps its `TeeHandle`, so the keyframe the shell takes after draining
  the pty and the tee's publishes travel on one ordered channel. Take it only at
  `Control::is_at_boundary`; retry on a later tick otherwise.
- A remote tab is a `Control` over `RemoteConnection` sized to the welcome, with
  `set_answer_queries(false)`; both resize paths skip it, because the host owns
  the size. Its exit is a detach: the last screen stays, and a window whose only
  tab was remote opens a local one instead of ending.
- The sharing runtime is a background tokio runtime; nothing async touches the
  UI thread. `pump_share` drains its channel in `tick`.
- Stopping closes the current host; the tee keeps its command channel, so the
  Share action starts a new session on the same pane. The host's size is fixed
  at start because `Tee::resize` never reaches it.

## Do not

- Add a second renderer, swap chain or pty pump thread. The connection is not
  `Send`; the timer polls every pty on the UI thread.
- Put `unsafe` outside `surface.rs`, `gpu.rs`, `font.rs`, `wheel.rs`, `cursor.rs`,
  `icon.rs`, `profile_icon.rs` and `shell_exec.rs`; each call needs a `SAFETY:`
  note.
- Put Windows-only logic in `input`, `view`, `tabs` or `term_control`.
