# Architecture decision records

Each record is one decision that the code cannot explain by itself. The format is
fixed:

```markdown
# ADR NNN — Title

- Status: Proposed | Accepted | Amended by ADR NNN | Superseded by ADR NNN
- Date: YYYY-MM-DD
- Related: files, ADRs

## Context
## Decision
## Rationale
## Consequences
## Alternatives considered
```

Rules:

- An ADR is written when a decision constrains code that does not exist yet. If
  a test already enforces the decision, the test is the record and no ADR is
  needed.
- A decision is changed by superseding its ADR, never by editing it in place.
  Edit for typos and links only.
- "Why not X" belongs in the ADR. A future contributor who proposes X should
  find the answer without asking.
- A record's paths are kept current: when a module moves, its link is edited in
  place, because a stale path helps nobody and the commit that moved it records
  the old one. ADR 080 moved the shells to `crates/winui`, `crates/gtk4` and
  `crates/cocoa`. The egui shell's `ui`, `app`, `terminal_widget`, `window`,
  `blink` and `layout`, and Win32's `win32`, were deleted (ADRs 040, 079), so a
  record that names one describes code which no longer exists.

| ADR | Decision | Status |
|-----|----------|--------|
| [001](001-workspace-layering.md) | The crate dependency ring | Accepted |
| [002](002-one-type-universe.md) | One home per type; `adapter` consumes `buffer` and `vt` | Accepted |
| [003](003-porting-method.md) | Port method: upstream as oracle, one module per C++ file, no stubs | Accepted |
| [004](004-incremental-dispatch.md) | Port the dispatcher family by family, with explicit `unhandled` defaults | Accepted |
| [005](005-images-in-the-buffer.md) | Images are buffer content: per-row bands, carried by cell operations | Accepted |
| [006](006-render-loop-model.md) | The renderer is host-driven; no thread, timers are data | Accepted |
| [007](007-gpu-backend-and-surface.md) | The GPU backend is created by the UI layer with a surface | Amended by 063 (the WinUI pane uses a sprite batch) |
| [008](008-font-discovery.md) | Fonts are found by scanning host-supplied directories, read with a small SFNT reader | Accepted |
| [009](009-platform-neutral-input.md) | Input translation takes portable events and a mode snapshot | Accepted |
| [010](010-input-parser-in-the-host.md) | The input parser is ported with the host layer | Accepted |
| [011](011-input-keyboard-layout.md) | The input engine synthesizes keys from a fixed US layout | Accepted |
| [012](012-screen-information-scope.md) | `SCREEN_INFORMATION` is a buffer, viewport and console modes | Accepted |
| [013](013-no-terminal-api-seam.md) | There is no `ITerminalApi` seam; the host drains queues | Accepted |
| [014](014-selection-is-host-state.md) | Selection is host state; the buffer keeps no selection | Accepted |
| [015](015-server-portable-scope.md) | The server layer keeps the console API's portable halves | Superseded by 097 (the driver surface is in scope) |
| [016](016-pty-ffi.md) | The pty layer is hand-written FFI, confined to two modules | Amended by 097 (the console-host modules may carry `unsafe`) |
| [017](017-input-encoders-stay-in-term.md) | The input encoders stay in `term`; there is no `input` crate | Accepted |
| [018](018-egui-first-shell.md) | egui is the first shell; native backends come later | Superseded by ADR 079 |
| [019](019-terminal-selection-is-app-state.md) | The terminal's viewport and selection are application state | Accepted |
| [020](020-selection-adds-document-rows.md) | Selection addresses document rows (history first) | Accepted |
| [021](021-tabs-own-terminals.md) | A tab owns one terminal; the window owns the chords | Amended by 107 (the tab's fallback title) |
| [022](022-settings-json-profiles.md) | Settings are a JSON file of named profiles | Superseded in part by 026 (format and file name) |
| [023](023-keybindings-are-settings.md) | Keybindings are settings data: typed chords, flat action names, merged over the defaults | Accepted |
| [024](024-colour-schemes.md) | Colour schemes are settings; `settings` may depend on `types` for the colour vocabulary | Accepted |
| [025](025-settings-are-reloaded-by-polling.md) | A saved settings file is reloaded by polling its stamp; a bad save keeps the session | Accepted |
| [026](026-settings-are-toml.md) | Settings are TOML with a schema `version`; a newer version is refused | Accepted |
| [027](027-normalization-warns.md) | Normalization returns typed warnings; the window lists what it adjusted | Accepted |
| [028](028-settings-window-edits.md) | The window edits font size and the default profile and scheme, saving atomically | Amended by 030 and 031 |
| [029](029-host-font-family.md) | The shell renders with the host's monospace family; italic is a real face when installed | Accepted |
| [030](030-settings-window-edits-profiles.md) | The window edits the profile list; schemes and chords stay file-only | Amended by 031 (keybindings) |
| [031](031-settings-window-edits-keybindings.md) | The window edits keybindings; the list shown is the effective one; an invalid chord blocks Save | Amended by 032 (schemes) |
| [032](032-settings-window-edits-schemes.md) | The window edits schemes as text fields with swatches; an empty field means the built-in colour | Accepted |
| [033](033-audio-tone-model.md) | Audio is a portable tone model in `audio`; the host sinks are `Beep` on Windows and `afplay` on macOS | Accepted |
| [034](034-settings-file-and-migration.md) | A fresh install is given the default file; an earlier `settings.json` is migrated once and kept | Accepted |
| [035](035-themes.md) | A theme is the four fills the tab strip paints; the rest of upstream's `Theme` is WinUI-only | Accepted |
| [036](036-control-connection-events.md) | The connection is a trait, the control owns the terminal, the widget owns the viewport; an exit closes the tab | Accepted |
| [037](037-registry-settings.md) | The console's registry settings are a portable schema; the Win32 reads belong to the server layer | Accepted |
| [038](038-shell-modules.md) | The egui shell is `app`, `config`, `terminal_widget`, `window` and `icon`; settings, themes and a wgpu pass have no counterpart | Superseded by ADR 079 |
| [039](039-native-windows-ui.md) | Native UI means a Windows-looking window: a drawn caption on the existing winit window, one `win32` module for what the toolkit cannot express | Superseded by 040 |
| [040](040-winui-windows-shell.md) | The Windows shell is WinUI 3 through `windows-reactor`; egui keeps Linux and macOS; the terminal content stays `renderer`'s | Amended by 041 |
| [041](041-swap-chain-surface.md) | The pane's surface is a `SwapChainPanel`; Direct2D blits the software backend's pixels, in one `unsafe` module | Accepted |
| [042](042-winui-binding-version.md) | The WinUI binding is the `windows-reactor-pre` 0.108 snapshot, because 0.100 has no input events | Accepted |
| [043](043-pane-fits-panel-and-dpi.md) | The WinUI pane fits the panel's cells and DPI; the atlas payload carries the engine's settings | Accepted |
| [044](044-winui-reads-settings.md) | The WinUI shell reads the settings file at startup; the pane's palette is handed to the renderer each frame | Accepted |
| [045](045-winui-draws-the-active-tab.md) | The WinUI shell keeps one renderer and one swap chain and paints the active tab | Accepted |
| [046](046-winui-chords-and-selection.md) | The WinUI shell matches bound chords before the terminal and selects with the pointer | Accepted |
| [047](047-scrolling-and-the-wheel.md) | Scrolling is six actions; the WinUI wheel is read by a low-level mouse hook | Amended by 048 |
| [048](048-wheel-reaches-a-tracking-program.md) | The wheel is forwarded to a mouse-tracking program; Shift keeps it for the viewport | Accepted |
| [049](049-winui-settings-dialog.md) | The WinUI settings window is a modal dialog over the shared `config::Draft` | Accepted |
| [050](050-winui-find-bar.md) | The WinUI find bar is an overlay over the shared `find::FindBar`; the renderer paints the matches | Accepted |
| [051](051-tabs-in-the-title-bar.md) | The WinUI tab strip is the title bar: a `TitleBar` with the `TabView` in its left header | Amended by 064 (the strip is hand-built) |
| [052](052-profile-menu-overlay.md) | The WinUI profile menu is a custom overlay: the binding has no flyout; rows come from `winui::menu` | Accepted |
| [053](053-ctrl-c-declines-without-selection.md) | `ctrl+c` is bound to copy; copy declines when nothing is selected, so `^C` still reaches the program | Accepted |
| [054](054-kitty-graphics-over-apc.md) | Kitty graphics ride APC; the parser delivers them and the adapter paints the subset; the Windows pty host must forward them | Accepted; amended by 095 |
| [055](055-headless-openconsole.md) | The Windows pty launches a headless `OpenConsole.exe` when one is found, so image sequences reach the terminal; the inbox pseudoconsole is the fallback | Accepted |
| [056](056-win32-input-records.md) | The WinUI shell sends Win32 input records so a key-down and its key-up are separate events; Space is handled and carries its own character | Accepted |
| [057](057-batched-kitty-images.md) | A completed kitty image is deferred and painted at the end of the batch; a retransmission of the same id replaces it | Accepted |
| [058](058-drawn-icon.md) | The icon drawing is the single source: the egui window wraps it, the Windows build embeds it, and the WinUI window is given it from the resource | Accepted |
| [059](059-auto-mark-prompts-on-enter.md) | Enter marks the submitted command line as a prompt when the shell sends no shell-integration mark; ticks paint over the thumb | Accepted |
| [060](060-powershell-shell-integration-hook.md) | A PowerShell profile is started with an embedded hook that sends `OSC 133` A/B/C/D, so ticks carry the exit code; marks are one per prompt row | Accepted |
| [061](061-linux-gtk-host-own-chrome.md) | The Linux shell's host is GTK 4; the tab strip, scrollbar and grid stay our renderer's pixels | Amended by 062 (parked); resumed by 074 |
| [062](062-linux-shell-stays-egui.md) | The GTK shell is parked at a working state; Linux ships egui, and the next native shell is macOS | Superseded by 074 |
| [063](063-winui-gpu-direct2d.md) | The WinUI pane paints on the GPU: Direct2D fills for the grid and DirectWrite glyph runs for the text | Accepted |
| [064](064-our-own-tab-strip.md) | The WinUI tab strip is hand-built: fills that follow the terminal, a hover state, and a tab that meets the pane | Amended by 067 (the tab's height, the overhang and the button group), 114 (drag-reorder) |
| [065](065-wsl-distros-as-profiles.md) | WSL distributions are profiles the shell generates from `wsl.exe -l -q`, merged at load and never written to the settings file | Accepted |
| [066](066-program-icons-from-the-executable.md) | A profile's icon is the icon its executable carries, extracted with GDI and carried as PNG bytes | Accepted |
| [067](067-tab-row-height-and-split-button.md) | The tab row is a fixed 32 DIP, a tab paints past it to reach the pane, and `+`/`▾` are one split control | Amended by 068, 069 |
| [068](068-tab-widths-and-pane-inset.md) | Tabs share the row equally and ellipsise; the pane is inset on the left and the grid stops short of the scrollbar | Amended by 069 (grid columns, hover, group size) |
| [069](069-tab-grid-and-header-alignment.md) | A tab's icon, title and close are grid columns; the close button hovers; the header sits at the slot's bottom | Amended by 091 (the bar is pinned to 32 DIP) |
| [070](070-profile-icons-and-menu-groups.md) | A profile with no icon wears the shell's own; the drop-down groups its commands behind a hairline with gear and help glyphs; the About dialog links the repository | Accepted |
| [071](071-settings-dialog-buttons.md) | The settings dialog's Save and Revert are its primary and secondary buttons, not the last two rows of its content | Accepted |
| [072](072-macos-appkit-shell.md) | The macOS shell is AppKit for the host and `renderer`'s pixels for the strip and grid; `unsafe` is confined to `macos` | Amended by 116 (the settings form) |
| [072](072-win32-record-character.md) | A Win32 input record carries the character a key types, so Enter, Tab, Backspace and Escape reach a character-reading client | Accepted |
| [073](073-macos-metal-content.md) | The macOS content path is Metal, presented through a `CAMetalLayer` drawable and read back only for screenshots and the fallback; the software backend is the fallback | Accepted |
| [074](074-macos-app-bundle.md) | macOS ships as a `Winter.app` bundle in a disk image: the plist and drawn `.icns` come from the binary, the bundle is ad-hoc signed, both architectures are cross-built, and a Finder launch starts in `$HOME` | Accepted |
| [075](075-linux-gtk-shell-ships.md) | The Linux shell is GTK 4; the feature is on by default, the gate installs the headers and builds it, and the named gaps are primary selection, an accessible text tree, tab icons and sound | Accepted |
| [076](076-linux-opengl-content.md) | The Linux content path is OpenGL over GTK's GL area, with the software backend as the fallback; `linux::gl` carries the loader's unsafe exemption | Accepted |
| [077](077-linux-package-is-an-app.md) | The Linux archive is an app tree — desktop entry named after the GTK application id, a generated icon and a rootless installer — with AppImage, Flatpak and deb left in the plan | Accepted |
| [078](078-linux-appimage.md) | The Linux release also builds an AppImage, from the same tree, when `appimagetool` is available; the tag job downloads one and runs it extracted | Accepted |
| [079](079-native-shells-only.md) | The native shells are the only shells: egui and `eframe` are deleted, the `gtk` feature goes, and the settings draft and font directories become toolkit-free public modules | Accepted |
| [080](080-shells-are-crates.md) | Each shell is its own crate — `winter` is the shell-independent core, `gtk4`/`cocoa`/`winui` the shells, `app` the binary — and a package cycle is why they cannot stay together | Accepted |
| [081](081-windows-gui-subsystem.md) | The Windows binary is linked as a GUI-subsystem executable, so a double-click opens the window and not a console; the trace file carries diagnostics | Accepted |
| [082](082-embedding-surface.md) | `winter::embed::Surface` composes the terminal and its frame for a host with no window; the connection trait takes cells rather than a `PtySize`, the pty-less double is a production `Queue`, and the pty, notification and settings parts are features | Accepted |
| [083](083-frame-server.md) | A frame server — `winter-demo`'s `winter-frame` and the VS Code webview beside it — lets an editor host the terminal, because an extension can receive pixels and nothing else | Accepted; the editor uses 084 instead |
| [084](084-node-addon.md) | The editor's own process hosts the terminal through a Node addon (`crates/napi`, `winter.node`): no second process and no protocol, at the cost of a build per platform and one named `unsafe` exemption | Accepted |
| [085](085-macos-panes.md) | A tab is `winter::layout`'s tree of panes; each pane owns its terminal, viewport, find bar, renderer and content backend, Metal presents one layer per pane, and the focused pane drives the tab's title and the chrome | Accepted |
| [086](086-extensions.md) | Extensions are Slag JavaScript and WebAssembly, one context per extension, a namespaced `winter` global, an ES module entry with file-relative specifiers, observation-only events and queued writes, and the shell implements `Host` and offers commands as palette rows | Accepted |
| [087](087-winui-gtk-panes.md) | WinUI and GTK tabs are the same pane tree; the one swap chain composites a viewport per pane, and the chrome above it draws the dividers, scrollbars and focused border | Accepted |
| [088](088-extension-registry.md) | A registry is a strict static TOML document at an HTTPS URL, listing semver releases and tagged sources; the first adapter is a checksummed `.zip` installed into `<settings>/extensions/<id>/`, verified before it is renamed into place, with lazy network and live engine reloads | Accepted |
| [089](089-links-open-on-ctrl-click.md) | URLs printed as text and OSC 8 hyperlinks are found by `winter::links` and `Control::link_at`; a shell opens one on ctrl+click (Command on macOS) before a tracking program or a selection sees the press | Accepted |
| [090](090-extension-capabilities.md) | Extensions grow capability modules, not internals: actions reuse the settings vocabulary, terminal and workspace reads come from the snapshot, UI is a declarative tree each shell renders natively, and the contract is proven by a headless shell (`crates/harness`) | Proposed |
| [091](091-winui-title-bar-height.md) | The WinUI title bar is a fixed 32 DIP: the `TitleBar` control and its wrapping `Border` carry the height, and the header's bottom margin brings the strip to the pane | Accepted |
| [092](092-winui-palette-window.md) | The WinUI command palette draws a window of rows that follows the selection, because the binding cannot move a `ScrollViewer`; the rule matches the macOS card | Accepted |
| [093](093-overlays-own-the-wheel-and-pointer.md) | While the palette is open the wheel moves its selection; an extension panel owns the pointer events over it and the wheel, so neither reaches the terminal behind | Accepted |
| [094](094-tab-sharing.md) | Sharing a tab replicates the pty's ordered byte stream through the `Connection` seam; a late joiner gets a `term::rehydrate` keyframe at a parser boundary plus the live tail; the host owns the size and answers queries; roles and rotatable token tickets; `crates/share` sits above `winter` | Accepted |
| [095](095-kitty-query-replies.md) | The kitty support and feature queries are answered, and the Windows pty spells an APC reply as Win32 input records because ConPTY discards input APCs | Accepted |
| [096](096-conpty-cursor-sync-in-apc.md) | ConPTY inserts a cursor sync inside a long APC; the parser dispatches it and returns to the string, so the payload survives and the host's flush unblocks | Accepted |
| [097](097-conhost-platform-seam.md) | The console host's Win32 seam is ported behind named platform modules (`cfg(windows)`, a `conhost` feature): the `src/server` driver endpoint, `directio`/`handle`/`tracing`, and the `unsafe` exemptions they need | Accepted |
| [098](098-port-becomes-delegation-server.md) | The port's purpose is extended from mirroring the source to being the console side of a delegation target: `DelegationConfig` in `host`, then `_shouldAttemptHandoff` and the COM handoff; the session-0 service model is rejected | Accepted |
| [099](099-conpty-host-does-not-answer.md) | The in-process ConPTY host collects no query replies: upstream's `ReturnResponse` is a no-op in VtIo mode, so the terminal answers and the kitty reply keeps its place ahead of DA1 | Amended by 121 |
| [100](100-driver-read-on-its-own-thread.md) | `ReadIo` runs on a thread of its own so the host loop can pump the terminal's input while a read is queued; a client that reads on one thread and writes on another no longer deadlocks itself | Amended by 104 (the loop now polls every pass) |
| [101](101-pty-clients-start-in-vt-mode.md) | A pty client starts with `ENABLE_VIRTUAL_TERMINAL_PROCESSING`, as upstream conhost does for ConPTY (#1965), and image sequences are preceded by a cursor move so `C=1` places them at the console's cursor | Accepted |
| [102](102-inbox-conpty-is-the-default.md) | The inbox `CreatePseudoConsole` is the default host again: MSYS's `sh` (which `just` runs recipes through) crashes under the in-process host, so `WINTER_IN_PROCESS_HOST=1` opts into the ported host instead | Superseded by 103 |
| [103](103-in-process-host-is-the-default.md) | The in-process host is the default again. A connecting process attaches to one console rather than allocating a second; the process list is shared so `GetConsoleProcessList` answers; and `GetConsoleWindow` returns a real hidden pseudo window, which is what Cygwin needs to see a console | Accepted |
| [104](104-input-event-wakes-a-handle-waiting-client.md) | A client that waits on its stdin handle (Win32-OpenSSH's stdin thread) is woken by setting the input event, so the IO loop polls the driver every pass, even idle; an event-driven wake is the deferred follow-up | Accepted |
| [105](105-renderer-free-engine.md) | `winter::embed::Engine` is the composition without a renderer — `Control` + `View` + a screen snapshot — and `Surface` is `Engine` + the renderer; a host that paints cells uses the engine, and the renderer stays the separate concern | Accepted |
| [106](106-vt-input-mode-and-passthrough.md) | An `InputMode` carries the console API's own `ENABLE_*` bits, so a client's `ENABLE_VIRTUAL_TERMINAL_INPUT` is recognised, and the parser forwards a declined sequence to that client, so Win32-OpenSSH and WSL read the arrows and function keys they asked for | Accepted |
| [107](107-tab-title-comes-from-the-profile.md) | A tab is named by its profile's `title`, then its `name` (a WSL distribution for a nameless WSL profile), and the host never forwards the console's launch title, so a fresh tab is not labelled with the shell's path | Accepted |
| [108](108-new-tab-starts-in-the-active-directory.md) | The host forwards a program's ConEmu `OSC 9;9` report to the terminal, which keeps it apart from the OSC 7 URI, and a new tab starts in the active tab's native directory when it still exists | Amended by 109 (the WSL hook) |
| [109](109-wsl-tab-reports-its-directory.md) | A plain `wsl.exe` profile is started through a bash hook that reports `OSC 9;9` with `$PWD`, and the next tab passes that path to `wsl.exe --cd`, so a WSL tab inherits its predecessor's directory without touching the user's dotfiles | Amended by 110 (the login shell and zsh) |
| [110](110-wsl-hooks-keep-the-login-shell.md) | The WSL launcher keeps the login shell for its environment, bash re-execs an interactive non-login shell with `--init-file`, and zsh reads a `ZDOTDIR` wrapper directory that sources the user's files, so both report `OSC 9;9` without losing `/etc/profile` or `~/.bash_profile` | Accepted |
| [111](111-painter-replays-unpainted-scrolls.md) | The console's buffer keeps the rows a scroll evicted until the painter drains them, and a frame that scrolled rows it never painted replays them into the terminal's history instead of moving its previous screen's blanks there | Accepted |
| [112](112-program-scrollback-clear-reaches-the-terminal.md) | A program's `ED 3` clears the console's history and the painter forwards one `CSI 3 J`, so the terminal's scrollback empties as Windows Terminal's does; PowerShell's `Clear-Host`, which never sends `ED 3`, keeps its history | Amended by 113 (the Clear-Host and cls shims) |
| [113](113-clear-host-and-cls-shims.md) | The PowerShell `Clear-Host` whole-buffer space fill and cmd's `cls` whole-buffer scroll are recognised by client and arguments and answered with a full clear, so both empty the terminal's scrollback as Windows Terminal does | Accepted |
| [114](114-winui-drag-reorder.md) | The WinUI tab strip reorders by dragging: a tab-body press arms a drag, a move is mapped to a slot by the neighbours' midpoints, and `Tabs::move_to` applies it | Accepted |
| [115](115-dropped-item-opens-a-tab.md) | The WinUI root `Border`, the GTK window and the macOS content view accept a dropped file or folder and open a tab in that folder (a file's parent), on the current template | Accepted |
| [116](116-macos-settings-form.md) | The macOS settings window is a native AppKit form over `winter::config::Draft`, with WinUI's sections, one document writer and a live preview | Accepted |
| [117](117-raw-readers-own-terminal-replies.md) | A raw character read is served before a shell's pending line read, and an in-process terminal reply wakes only a raw reader through the input APC path, so `tmplay`'s kitty probe is not split with PowerShell's PSReadLine read | Accepted |
| [118](118-gtk-settings-panel.md) | The GTK settings window is a native panel over `winter::config::Draft` — defaults, registries, profiles, keybindings, schemes, themes and a live TOML preview — with Save, Revert and Close, matching WinUI's structured editor | Accepted |
| [119](119-fullscreen-window-state.md) | Fullscreen is a window state with a shared `toggleFullscreen` action, F11 default binding, native shell transitions and a macOS AppKit request hook | Accepted |
| [120](120-fullscreen-taskbar.md) | Windows fullscreen covers the taskbar with a topmost window and restores the prior z-order on exit | Accepted |
| [121](121-host-forwards-terminal-queries.md) | The in-process host forwards terminal-directed CSI queries to the connected terminal in stream order; DA1 is passed back to the program and XTSMGRAPHICS reports the sixel palette size | Accepted |
| [122](122-share-roster-moderation.md) | Shared sessions use canonical participant names, endpoint-based kick/ban moderation, a pane-bound users panel, per-user palette commands and the existing single-driver write permission | Accepted |
| [123](123-mobile-terminal-host.md) | Mobile uses Kotlin Multiplatform/Compose Multiplatform with a platform-neutral FFI boundary around renderer-free Engine snapshots; Android PTY and graphics remain device/follow-up milestones | Accepted |
