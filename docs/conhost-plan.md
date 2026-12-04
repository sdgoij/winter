# Winter console host — the path to a console you can type in

- **Status:** proposed plan, not started
- **Audience:** whoever continues the console-host port
- **Supersedes:** the ad-hoc sequencing in `docs/plan.md` for the host binary
- **Related:** ADR 097 (platform seam), ADR 098 (delegation)

## Goal

A Windows console host built from this port that a real console application
(`cmd.exe`, `dir`, `Ctrl+C`, `exit`) can run inside, in a window you can type in.

**Definition of done (M1):** from an ordinary window, `start cmd` opens *our*
window; the prompt appears; typing `dir <Enter>` lists the directory; `Ctrl+C`
interrupts; `exit` closes it. The stock `conhost.exe` is not involved.

**Non-goals for M1:** selection/copy/paste, scrollback beyond the screen, tabs,
theming, DPI changes, IME, screen readers, tab sharing, the WinUI shell.

## The two facts that fix the architecture

These are not preferences; they are constraints in the current code and in
Windows. Everything else follows from them.

**Fact A — there is no VT emitter.** The port parses VT (`vt`, `term`) and applies
it to a buffer (`adapter`). There is no `VtEngine` (buffer → VT byte stream). A
front end that consumes VT (a ConPTY bridge to Winter's terminal) would need that
serializer ported first. A front end that paints the `TextBuffer` directly does
not.

**Fact B — a custom host is only reachable through delegation.** The console
driver launches the stock `conhost.exe`; `CreatePseudoConsole` always starts the
stock host; the kernel will not start our binary for a new console. The one
supported extension point is `HKCU\Console\%%Startup`: when `DelegationConsole`
names a CLSID, the stock host calls
`CoCreateInstance(clsid, IConsoleHandoff)` and `EstablishHandoff`.
So a real `cmd.exe` runs in our host only after we implement the **receiving**
side — the COM local server for `IConsoleHandoff` (`ConsoleEstablishHandoff` in
`srvinit.cpp`). The ported `attemptHandoff` (`crates/server/src/console_handoff.rs`)
is the *sending* side; it does not receive a session.

## Decisions (record as ADR 099/100 before Phase 1)

| # | Decision | Rejected alternative | Why |
|---|---|---|---|
| D1 | The M1 front end is a **Win32 window inside `winter-conhost`**, painting `ScreenInformation` through the renderer's software backend and blitting the frame to the window. | VT bridge to Winter's terminal | Needs `VtEngine`, which is not ported (Fact A). |
| D2 | A real client is acquired by registering `winter-conhost` as the **delegation console** (`IConsoleHandoff` COM local server, `-Embedding` mode). Dev-only, per-user, reversible; never applied by the build or installer. | Replacing `conhost.exe`; a custom `CreatePseudoConsole` host | Neither is supported (Fact B). |
| D3 | M1 draws its own window and **skips the `DelegationTerminal` handoff**. | Hand the pty to Winter's WinUI shell | Winter is a terminal, not a console window; the handoff would need a second product surface. Deferred. |
| D4 | `IApiRoutines` is implemented in-process over `ConsoleInformation`, `ScreenInformation` and `InputBuffer`, one routine per test. | A separate host process/ABI | The port's server and host already share these types. |
| D5 | `winter-conhost` stops being labelled a scaffold. Until Phase 4 it is a **test harness** (`--self-test`), not a shippable host, and stays out of `dist`. | Shipping it early | It cannot serve a real client before Phase 4. |

## Blast radius — what Phase 4 registration does and does not do

Registration writes two values under `HKCU\Console\%%Startup`
(`DelegationConsole`, `DelegationTerminal`). It is the same mechanism as the
"Default terminal application" setting in Windows Terminal.

It changes:

- the **current user's** default for **new** console sessions started while the
  values are set;
- nothing else.

It does not:

- touch the kernel, `condrv.sys`, or any driver;
- replace `conhost.exe`/`OpenConsole.exe` on disk;
- affect other users, existing sessions, services, or non-console programs;
- need administrator rights (`HKEY_CURRENT_USER` is per-user);
- persist if the values are cleared or `DelegationConsole` is pointed back at
  `{B23D10C0-E52E-411E-9D5B-C09FDF709C7D}` (the stock host).

It must never be applied by the build, the installer or the app. It is a
developer script you run and unrun on a test machine (or a throwaway user/VM).

## The no-registration path

Everything except a real `cmd.exe` can be built and demonstrated without
changing `HKCU`:

| Want | Mechanism | Changes the machine? |
|---|---|---|
| Prove the API routines | `session_harness` scripted messages (Phases 0–1) | no |
| Type into our window | **loopback client**: a built-in echo shell that speaks the `CONSOLE_API_MSG` ABI to `ConsoleIo` over an in-process `IDeviceComm`; the window's keyboard feeds `WriteConsoleInput` and `WriteConsole` output is painted | no |
| Run a real `cmd.exe` | the delegation console (Phase 4) | per-user default for new consoles, reversible |

The loopback client is the honest "console you can type in" that needs no system
change: it exercises connect, create, read, write, modes and the wait queue end
to end, with a trivial client instead of `cmd.exe`. It is also the cheapest way
to find bugs before involving the driver.

## Inventory — what already exists

| Piece | Location | State |
|---|---|---|
| Driver message ABI + all dispatchers | `crates/server/src/api_dispatchers.rs`, `console_abi/` | done |
| `IApiRoutines` boundary | `crates/server/src/api_dispatchers.rs` | trait defined; **no implementation** |
| IO routing + `ConsoleIo` + loop | `crates/server/src/{io_sorter,console_io,console_loop}.rs` | done |
| `ConDrvDeviceComm` | `crates/server/src/condrv_device_comm.rs` | done |
| Console state | `crates/host/src/console_information.rs` | done (flags, title, CPs, history) |
| Screen buffer | `crates/host/src/screen_info.rs` | done (buffer, viewport, cursor, attributes, modes) |
| Input buffer | `crates/host/src/input_buffer.rs` | done (`write`, `read`, `peek`, modes) |
| Waits | `crates/server/src/{wait_queue,wait_block,wait_routine}.rs` | done; no completion thread |
| Delegation config + sending handoff | `crates/host/src/delegation_config.rs`, `crates/server/src/console_handoff.rs` | done |
| Accessibility aggregation | `crates/host/src/accessibility_notifier.rs` | done |
| Accessibility Win32 adapter | `crates/conhost/src/accessibility.rs` | done (needs a window/provider) |
| Registry delegation reader | `crates/conhost/src/registry.rs` | done |
| Renderer + software backend + fontdue | `crates/renderer/src/` | done; `RenderData` over a `TextBuffer` still needed |
| **Missing** | | `IApiRoutines`, `WriteCharsLegacy`, window-key→`InputRecord`, receiving `IConsoleHandoff`, COM local server, window, completion thread, signal relay |

## Gap analysis — what M1 needs beyond today

1. Every `IApiRoutines` method a console app calls on startup and while typing.
2. `WriteCharsLegacy` (the text writer behind `WriteConsoleW`) over `TextBuffer`.
3. A key-event → `InputRecord` path (type/paste → input buffer).
4. A completion path for pending reads and writes (wait queue ↔ input event).
5. A Win32 window: create, size, focus, paint, keyboard, resize, close.
6. A `RenderData` implementation over `ScreenInformation`.
7. The receiving `IConsoleHandoff` COM local server and its registration.
8. Process lifecycle: disconnect, `CancelIo`-style cleanup, `Ctrl+C` delivery.

## Phases

Each phase ends at a green `just gate` and a commit. Later phases do not start
until the earlier exit criteria hold.

### Phase 0 — Decisions and the test harness

- [ ] Write ADR 099 (front end = own window) and ADR 100 (client acquisition =
  delegation console).
- [ ] Move the scaffold framing: `winter-conhost` is a host; add a `--self-test`
  mode; keep it out of `dist` until Phase 4.
- [ ] Build `server/src/session_harness.rs` (test-only): a fake `IDeviceComm`
  that replays a scripted sequence of layer-1/2/3 messages and records replies,
  so routines can be tested without the driver.
- **Exit:** a scripted connect + one API round trip passes against `ConsoleIo`.

### Phase 1 — `IApiRoutines`, headless

Implement in a new `crates/server/src/host_routines.rs` (or split by group), one
method at a time, each with a harness test. Order is chosen so `cmd.exe` starts.

- **1a. Startup:** `get/set_console_input_mode`, `get/set_console_output_mode`,
  `get/set_console_input_code_page`, `get/set_console_output_code_page`,
  `get_console_lang_id`, `get_console_display_mode`.
- **1b. Output text:** port `WriteCharsLegacy` into `crates/host/src/write_chars.rs`
  (wrapping, tabs, backspace, `\r\n`, cursor advance, insert mode), then
  `write_console_w`/`write_console_a`.
- **1c. Buffer geometry:** `get/set_console_screen_buffer_info`,
  `set_console_screen_buffer_size`, `get/set_console_cursor_info`,
  `set_console_cursor_position`, `get_largest_console_window_size`,
  `set_console_window_info`, `set_console_text_attribute`.
- **1d. Scrolling and fill:** `scroll_console_screen_buffer_w/a`,
  `fill_console_output_character_w/a`, `fill_console_output_attribute`.
- **1e. Input read:** `get_console_input`, `read_console`,
  `number_of_console_input_events`, `flush_console_input_buffer`.
- **1f. Input write:** `write_console_input_w/a` (used by tests and by the
  window's keyboard path).
- **1g. Output rect/strings:** `read/write_console_output`,
  `read/write_console_output_string`, `read/write_console_output_attribute`,
  `read/write_console_output_character`.
- **1h. Metadata:** titles, process list, font size/current font, window,
  selection, mouse, ctrl event, history info, aliases, command history.
- **Exit:** a harness session runs a scripted `cmd.exe` startup sequence
  (mode, CP, screen-buffer info, write prompt, read input) and produces the
  expected buffer and reply bytes.

### Phase 2 — Input and waits

- [ ] A completion worker: when `InputBuffer` gains records, `notify_waiters`
  on the console/process queues and signal the driver's input event.
- [ ] Implement `read_console`'s pend/complete through `ConsoleWaitBlock`, and
  `write_console`'s output-wait path.
- [ ] `generate_console_ctrl_event` → `ConsoleProcessList` → `Ctrl+C`/`Ctrl+Break`
  records.
- **Exit:** a thread writes a key while `read_console` is pending; the read
  completes with the record; a pending write completes on flush.

### Phase 3 — The window

- [ ] `crates/conhost/src/render_data.rs`: `impl RenderData` over
  `ScreenInformation` (viewport, `TextBuffer`, font info, empty highlights/
  selection, console lock).
- [ ] `crates/conhost/src/window.rs`: `CreateWindowExW`, message loop, `WM_PAINT`
  blitting the software renderer's frame (`StretchDIBits`), `WM_SIZE` → resize
  the console, `WM_SETFOCUS`/`WM_KILLFOCUS`, `WM_CLOSE`.
- [ ] `crates/conhost/src/keyboard.rs`: `WM_KEYDOWN`/`WM_CHAR`/`WM_SYSKEYDOWN` →
  `KeyEventRecord` → `write_console_input_w`. Minimal map first (printable keys,
  Enter, Backspace, Tab, arrows, `Ctrl+C`), then the full table.
- [ ] Cursor paint and blink; a caret rectangle for the accessibility adapter.
- [ ] `--loopback`: a built-in echo client speaking the `CONSOLE_API_MSG` ABI to
  `ConsoleIo` over an in-process device, so the window accepts typing with **no**
  COM registration and no `HKCU` change.
- **Exit:** the `--loopback` window shows a prompt, echoes typed characters and
  runs `some` built-in commands; a scripted buffer also renders.

### Phase 4 — Receiving handoff and registration (the real `cmd.exe`)

- [ ] `crates/conhost/src/com_server.rs`: in `-Embedding` mode
  (`ConsoleArguments::should_run_as_com_server`), `CoRegisterClassObject` a
  class factory for the console CLSID; implement `IClassFactory` and
  `IConsoleHandoff` (port `ConsoleEstablishHandoff` from `srvinit.cpp`):
  - set `handoff_target = true`, read the delegation pair (`registry::delegation`),
  - duplicate/adopt the server handle, input event, signal pipe and inbox
    process, open the client process,
  - start `start_console_for_server_handle` → `ConsoleIo` → `console_loop` **and**
    the window front end, return the client process handle.
- [ ] `crates/conhost/src/handoff_relay.rs`: the `HostSignalInputThread`
  equivalent — read the signal pipe and relay `Ctrl+C`/resize to the OS.
- [ ] A dev script (`scripts/conhost-register.ps1`) that registers
  `LocalServer32 = …\winter-conhost.exe -Embedding`, sets
  `DelegationConsole` to the CLSID, and can unregister.
- **Exit:** `start cmd` opens our window; `dir`, `Ctrl+C`, `exit` behave.

### Phase 5 — Lifecycle and polish

- [ ] Disconnect reclaims the process record (move it into the loop, not the
  no-op `IoHostRoutines`).
- [ ] `NEW_OUTPUT`: a `ScreenBufferFactory` over `ScreenInformation`; active
  screen-buffer switching.
- [ ] Scrollback, selection, copy/paste, find; scrollbar and wheel.
- [ ] Wire the accessibility adapter to the window's `HWND` and a UIA provider;
  `ConsoleControl(ConsoleSetCaretInfo)`.
- [ ] Fonts, colours, DPI, title, resize policies, settings.
- [ ] Packaging: ship `winter-conhost.exe` only once Phase 4 is green.

## Test strategy

- **Unit:** each routine against `ScreenInformation`/`InputBuffer`.
- **Harness:** `session_harness` replays ConDrv messages; no driver, no window.
  This is the workhorse for Phases 1–2.
- **Self-test:** `winter-conhost --self-test` runs a synthetic session with the
  window and keyboard but no COM, for Phases 3.
- **End-to-end:** the registration script plus a manual `cmd.exe` session
  (Phase 4). Not in CI.
- **Regression:** `just gate` stays green at every commit; the harness tests are
  the durable record.

## Risks

| Risk | Impact | Mitigation |
|---|---|---|
| `WriteCharsLegacy` is large (wrapping, tabs, VT-ish behaviours) | Phase 1b slips | Port it as its own module with the upstream cases as tests; start ASCII + `\r\n` + backspace. |
| Driver read/write wait semantics are subtle | Clients hang | Harness-first; mirror upstream `_CreateWait` and the input-event signal exactly. |
| Key translation (`WM_KEYDOWN` → `KEY_EVENT_RECORD`) | Typing wrong | Minimal table first; port `input.cpp`'s `HandleKeyEvent` when it matters. |
| COM local-server registration/permissions | Phase 4 blocked | A dev script; test `-Embedding` with a tiny COM client before involving the driver. |
| No `VtEngine` | A terminal bridge is unavailable | Accepted (D1); revisit only if a VT front end is chosen. |
| DPI, focus, IME | M2 quality | Out of M1 scope. |

## Milestones

- **M0** — scripted session types "hello" through the harness (Phases 0–2).
- **M0.5** — type into our window with the loopback client (Phases 0–3); **no
  system change**.
- **M1** — `cmd.exe` in our window: prompt, `dir`, `Ctrl+C`, `exit` (Phase 4;
  needs the dev-only, reversible delegation switch).
- **M2** — selection, scrollback, copy/paste, accessibility, fonts, DPI, resize.

## Open questions (decide before they block)

1. Should `DelegationTerminal` eventually point at Winter's WinUI shell (so the
   console host hands the pty to it) instead of drawing its own window? Deferred
   by D3; revisit after M1.
2. Is a VT front end worth porting `VtEngine` for, to reuse the existing
   terminals? Deferred by D1; only if the window path proves too costly.
3. Where does the completion thread live — one thread per console, or the window
   message loop? Decide in Phase 2; upstream uses the IO thread plus a wait
   queue, which suggests the IO thread.
