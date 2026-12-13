# Winter is the console host

- **Status:** proposed plan
- **Audience:** whoever continues the console-host port
- **Related:** ADR 055 (the pty today launches a headless host), ADR 096 (cursor
  sync), ADR 097 (platform seam), ADR 098 (delegation)
- **Supersedes:** the previous drafts of this file. Those assumed Winter launches
  a host process (a window, or a `winter-conhost` child). Winter is the host.

## Goal

Winter's window already works. The console host must run **inside Winter's
process**. No `OpenConsole.exe`, no `winter-conhost.exe` child, no separate host
process, no systemwide change.

**Definition of done (M2):** Winter opens a shell, you type and see output,
resize works, images pass through — and the only process involved is Winter. The
host lookup, the copied `OpenConsole.exe` and `scripts/console-host.ps1` are gone.

## Why in-process is possible

The pty's `Packed` (a.k.a. `PseudoConsole`) ABI is in
`.design/refs/terminal/src/winconpty/winconpty.h`:

- `hPtyReference` — the `\Reference` handle console clients inherit. The comment
  states it plainly: *"While conhost is the sole owner and user of the 'server
  handle', the 'reference handle' is what console processes actually inherit."*
  **Whoever owns and serves the server handle is the host.**
- `hConPtyProcess` — *"a process handle to the conhost instance that we've
  spawned"* — is only used by the caller: `_ClosePseudoConsole` closes it. The
  kernel does not need a separate host process; it needs the reference handle.

`crates/server/src/conpty.rs` already opens `\Device\ConDrv\Server` and
`\Reference` in Winter's process. Today it hands the server handle to a child
(`start_host`). In-process, it keeps the server handle, serves it on a thread,
and passes `GetCurrentProcess()` as `Packed.host`.

**Confirmed (Phase 0).** `conpty::in_process_spike::an_in_process_host_serves_a_real_client`
serves the server handle on a thread, passes a real duplicate of this process as
`Packed.host`, launches `cmd /d /c chcp`, and gets 25 console API calls and exit
code 0. The kernel accepts the parent as the host; no separate process is needed.

Two prerequisites the spike found:

- The host must call `SetServerInformation` with the input event **before** the
  client attaches. Without it the client dies with `STATUS_DLL_INIT_FAILED`
  (`0xC0000142`) after a connect and a disconnect, with no API calls.
- The host must be ready before `CreateProcess`, or that race returns. The
  production backend needs a ready signal (the spike uses a channel).

A `GetCurrentProcess()` pseudo-handle is not enough for `Packed.host`; it means
"the current process" in whichever process reads it. Duplicate the process
handles into a real handle.

## What already exists in the port

| Piece | Location | State |
|---|---|---|
| `\Device\ConDrv\Server` + `\Reference` opening | `crates/server/src/conpty.rs`, `device_handle.rs` | done |
| ConDrv endpoint + message ABI + all dispatchers | `crates/server/src/{condrv_device_comm,console_abi,api_dispatchers}.rs` | done |
| `IApiRoutines` implementation | `crates/server/src/host_routines.rs`, `api_table.rs` | Phase 1a–1f done (1b is still the basic writer), plus the output character/attribute reads and writes; the rest answer `E_NOTIMPL` |
| IO routing, `ConsoleIo`, IO loop | `crates/server/src/{io_sorter,console_io,console_loop}.rs` | done |
| Console + screen + input state | `crates/host/src/{console_information,screen_info,input_buffer}.rs` | done |
| Wait machinery | `crates/server/src/{wait_queue,wait_block,wait_routine}.rs` | done; no completion thread |
| VT parser / terminal emulator | `crates/vt`, `crates/term` | done |
| VT input → records | `crates/host/src/input_state_machine_engine.rs` | done |
| Image parsing on the terminal side | `crates/adapter/src/{sixel_parser,kitty_graphics}.rs` | done |
| Launch arguments (headless, width, height, signal, server, VT handles) | `crates/host/src/console_arguments.rs` | done |
| **Missing** | | the unported `IApiRoutines` (attribute and rectangle reads, metadata); `VtIo`/`VtIo::Writer`; the VT output engine's own `VtIo` writer (the diff map and image pass-through are ported) |

## The one prerequisite not in the reference checkout

The VT **output engine** — the diff/paint that turns `ScreenInformation` into the
VT stream the terminal reads, including the pass-through that keeps image
sequences intact — is **not in `.design/refs/terminal`** (`src/renderer/vt/` is
absent; only `src/host/VtIo.cpp`, `VtInputThread.cpp`, `PtySignalInputThread.cpp`
are present). It lives in the OpenConsole source (`microsoft/openconsole`,
`src/renderer/vt/`, `VtEngine`/`VtRenderEngine`).

**Phase 0 adds that subtree to `.design/refs/`**, or the port has no oracle for
the piece that matters most.

## Architecture

```
Winter process
├─ WinUI/AppKit/GTK window  ── renders term::Terminal ──┐
│                                                        │ VT bytes
│  term_connection: Pty (input pipe write / output read) │
│        ▲                                               │
│        │                                               ▼
│  [host thread]  ── VtIo / VtEngine ──► output pipe
│                 ◄── VtInputThread ──── input pipe
│                 ── PtySignalInputThread ◄── signal pipe (resize)
│                 ── ConsoleIo / console_loop ◄── \Device\ConDrv\Server
└─ client (cmd.exe) ── \Reference (inherited via PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE)
```

- `server::conpty`'s `Console::InProcess` (implemented): it keeps the server
  handle, starts the host thread, registers the input event, and returns
  `Packed { signal, reference, host }` with a real duplicate of this process as
  `host`. The console itself is one `Rc<RefCell<ConsoleInformation>>` shared by
  `ConsoleIo` and `HostRoutines`, so a read's history is the console's history.
  It is the default (ADR 103); `WINTER_INBOX_CONPTY` selects the inbox
  `CreatePseudoConsole` instead, and the inbox host is still the fallback when
  the ported host cannot start. A build without the `conhost` feature has only
  the inbox host.
- The host thread runs `ConDrvDeviceComm(server)` → `ConsoleIo` → `console_loop`,
  plus `VtIo` writing to the output pipe, `VtInputThread` reading the input pipe,
  and `PtySignalInputThread` reading the signal pipe.
- The terminal side is unchanged: it still reads VT from the output pipe and
  writes VT to the input pipe, resizes via the signal pipe.
- On close, Winter drops `reference` and the signal; the host loop exits and the
  thread joins.

`crates/winter` must enable `server`'s `conhost` feature (a no-op off Windows) so
the in-process backend exists.

## Phases

### Phase 0 — Spike, reference, ADR, harness

- [x] **Spike:** in `server::conpty`, serve the `server` handle in-process on a
  thread, pass a real duplicate of this process as `Packed.host`, call
  `SetServerInformation`, and launch `cmd /d /c chcp`. Result: the client runs and
  exits 0 with 25 API calls through the in-process server. The test lives at
  `crates/server/src/conpty.rs::in_process_spike`.
- [x] Add the OpenConsole `src/renderer/vt` subtree to `.design/refs/`.
  It came from the terminal repository's `1.17` branch, because `main` no longer
  carries `src/renderer/vt`.
- [ ] ADR 102: "Winter is the console host" — in-process serving, no child, no
  delegation; record the spike result and the `hPtyReference` evidence.
- [ ] `server/src/session_harness.rs`: scripted ConDrv messages over a fake
  `IDeviceComm`; a VT golden helper (buffer state → expected bytes).
- **Exit:** the spike runs `cmd` in-process; a scripted connect round-trips.

### Phase 1 — `IApiRoutines`

In `crates/server/src/host_routines.rs`, one routine per test, in shell-startup
order:

- **1a. Startup:** input/output modes, code pages, lang id, display mode.
  - [x] modes, code pages and the input-event count; `GetConsoleLangId`
    answers `E_NOTIMPL` until the East-Asian locale rule is ported.
- **1b. Output text:** port `WriteCharsLegacy` (`crates/host/src/write_chars.rs`)
  and `write_console_w/a`.
  - [x] `write_console_w/a` with printable characters, `\r`, `\n`, `\b`, `\t`
    and wrapping.
  - [x] the VT path: with `ENABLE_VIRTUAL_TERMINAL_PROCESSING` set, output is
    fed through `host::console_vt` (`term::OutputStateMachineEngine` driving a
    `ConsoleVtDispatch` against the screen). Print, C0, cursor, erase,
    insert/delete, scrolling, SGR, the DECAWM/IRM/LNM/DECOM modes, DECSTBM scroll
    margins and the `?1049` alternate buffer are ported; the G0-G3 character
    sets and the GL/GR and single shifts are translated through
    `adapter::TerminalOutput`; DECSLRM horizontal margins follow DECLRMM;
    DECRQSS answers SGR/DECSTBM/DECSLRM/DECSCA; S8C1T/S7C1T select the C1 reply
    form; the remaining families record through `unhandled`.
  - [x] replies: DSR (CPR/DECXCPR and the status reports), DA1/DA2/DA3 and
    DECREQTPARM are queued and the IO loop writes them into the client's input
    buffer, as upstream's `ReturnResponse` does. The in-process host is a
    ConPTY, so its parser collects none of them (ADR 099): upstream's
    `ReturnResponse` is a no-op in VtIo mode and the terminal answers instead.
  - [x] `OutputMode`'s bits corrected: `ENABLE_WRAP_AT_EOL_OUTPUT` is `0x2` and
    `ENABLE_VIRTUAL_TERMINAL_PROCESSING` is `0x4`.
  - [x] `WriteCharsLegacy`'s classic rules: per-cell attributes, processed C0
    controls, tab stops, `WRAP_AT_EOL_OUTPUT`, `DISABLE_NEWLINE_AUTO_RETURN`,
    scrolling at the bottom, and a delayed wrap carried across writes.
    (Control characters other than CR/LF/BS/TAB/BEL become spaces rather than
    OEM glyphs, since the portable host has no code-page table.)
- **1c. Geometry:** screen-buffer info/size, cursor info/position, largest
  window, window info, text attribute.
  - [x] screen-buffer info, cursor info/position, largest window and text
    attribute; the setters for size and window info are still `E_NOTIMPL`.
- **1d. Scroll/fill:** scroll, fill character/attribute.
  - [x] both fill routines and both scroll routines.
- **1e. Input read:** `get_console_input`, `read_console`,
  `number_of_console_input_events`, `flush_console_input_buffer`.
  - [x] `number_of_console_input_events`, `flush_console_input_buffer`,
    `get_console_input` and `read_console`: a read that cannot finish queues a
    waiter holding the input buffer, and `WriteConsoleInput` completes it.
  - [ ] a queued read does not yet carry a multiline alias expansion's pending
    tail back into the read handle.
- **1f. Input write:** `write_console_input_w/a`.
  - [x] both.
- **1g. Output rect/strings.**
  - [x] `write_console_output_character_w/a`, `write_console_output_attribute`,
    `read_console_output_character_w/a`.
  - [ ] the attribute reads (need `TextAttribute`'s legacy-word encoder) and the
    whole-rectangle `CharInfo` reads and writes.
- **1h. Metadata:** titles, process list, font, window, selection, mouse, ctrl
  event, history, aliases.
  - [ ] not yet.
- **Exit:** a scripted `cmd.exe` startup produces the expected buffer and replies.
  - [x] a dispatched `WriteConsole` reaches the shared screen buffer
    (`host_routines::tests::a_dispatched_write_reaches_the_screen_buffer`).
  - [ ] a whole scripted `cmd.exe` startup.

### Phase 2 — VT output

- [ ] Port `VtIo`/`VtIo::Writer` (`src/host/VtIo.cpp`): CUP, SGR, attributes,
  `DECTCEM`, `DECAWM`, title, `WriteInfos`, `WriteScreenInfo`, DSR.
- [x] `crates/host/src/vt_sequences.rs` — `VtSequences`, every primitive from
  `src/renderer/vt/VtSequences.cpp`: cursor, erase, insert/delete line, resize,
  title, the SGR colours and renditions, alt buffer and hyperlinks.
- [x] `crates/host/src/vt_engine.rs` — the frame engine's state: tracked cursor
  and attributes, the `XtermEngine` cursor-move minimisation (home, CR, LF, BS,
  forward, CUP), deferred cursor, cursor visibility, alt buffer and viewport
  resize; golden byte tests per primitive.
  - [x] the row painter (`_PaintUtf8BufferLine`): trailing-space erasure with
    `ECH`, wrapped rows that suppress the newline, and the delayed EOL wrap.
  - [x] the invalid map (`src/renderer/vt/invalidate.cpp`): `InvalidMap` tracks a
    dirty row set and the cursor; `VtPaint` diffs the screen against its last
    frame and emits only changed rows, as per-cell attribute runs.
  - [x] image pass-through (DCS/APC verbatim): `host::passthrough`
    splits sixel DCS and kitty APC strings out of `WriteConsole` (across write
    boundaries), and `VtPaint` forwards them unchanged to the pty after the
    frame. It also forwards ConEmu's `OSC 9;9` working-directory report (ADR
    108).
- [x] Paint loop: `server::paint_loop::VtPaint` writes a frame after each served
  request, directly to the pty output pipe, covering only the dirty rows and the
  minimally moved cursor. A burst that scrolled rows before they were painted
  replays them from the buffer's drained queue, so the terminal's history keeps
  every line (ADR 111). A program's `ED 3` is forwarded once as `CSI 3 J`,
  which empties the terminal's scrollback (ADR 112).
- **Exit:** golden byte tests per primitive; a sixel/kitty sequence reaches the
  pipe intact (the ADR 055 requirement).

### Phase 3 — VT input, signal, in-process wiring

- [x] `crates/server/src/interact.rs` — `ConsoleInteractDispatch`, the
  production `IInteractDispatch`: it writes records into the shared input
  buffer, wakes the queued read, and applies a terminal cursor report. Per-cell
  input runs are key records.
- [x] `crates/server/src/ctrl_event.rs` — `CtrlEvents`, the Ctrl+C/Ctrl+Break
  queue ported from `HandleCtrlEvent`/`ProcessCtrlEvents`. In processed-input
  mode `write_ctrl_key` raises a request instead of writing a record; the IO
  loop delivers it to the matching process group through user32's
  `ConsoleControl(ConsoleEndTask)` and wakes the queued read. The API's
  `GenerateConsoleCtrlEvent` queues the same request.
- [x] `crates/server/src/input_pump.rs` — `InputPump`, the `VtInputThread`
  equivalent. On every pass of the IO loop it polls the pty's input pipe
  (`PeekNamedPipe`) and feeds each chunk to the input state machine; the loop
  then signals the input event, so a client waiting on its stdin handle wakes
  too. It runs on the host thread rather than a second thread, so the console's
  `Rc` state never has to cross a thread. The driver's blocking `ReadIo` is what
  moves to a thread (`driver_reader.rs`, ADR 100), so a client that reads on one
  thread and writes on another is still served on both sides. The loop polls
  rather than blocks; an event-driven wake is the deferred follow-up (ADR 104).
- [x] `PtySignalInputThread`: `[8, cols, rows]` resize; clear. Ported as
  `crates/server/src/signal_pump.rs`; the `SignalSource` seam on the IO loop runs
  it at the top of an iteration and on each poll timeout. Polled rather than a
  second thread, as `InputPump` is.
- [x] `Console::InProcess` in `server::conpty`: keep the server handle, start the
  host thread, register the input event, return the `Packed` struct with a real
  duplicate of this process; close detaches the thread after closing the
  reference. Now the default under the `conhost` feature.
- [x] Collapse the host lookup: no `OpenConsole.exe`, no `winter-conhost.exe`.
- **Exit:** Winter (with `conhost` enabled) runs `cmd.exe` through the in-process
  host; typing, output and resize work.

### Phase 4 — Remove the externals

- [x] Delete `scripts/console-host.ps1`, the `OpenConsole.exe` copying, and
  `WINTER_CONSOLE_HOST`.
- [x] Delete `crates/conhost`'s binary (the host is Winter now); keep the
  accessibility adapter as the window layer's helper, or move it into the shell.
- [x] `dist`/`package.sh`: nothing to copy beside `winter.exe` for the host.
- **Exit:** a machine without Windows Terminal runs Winter's shell with images.

### Phase 5 — Parity

- [x] Colours and attributes, wide/ambiguous cells and combining marks. The
  `[compatibility] ambiguous_width` setting selects the wide reading of East
  Asian Ambiguous characters.
- [x] Scrollback/resize reflow, alt buffer, cursor sync (ADR 096).
- [x] Modes: bracketed paste, mouse, focus, win32-input-mode, kitty protocol.
- [x] Image forwarding for sixel/kitty.
- [x] `IApiRoutines` tail: titles, aliases, command history and history
  settings, and the whole-cell and attribute output reads. Font metrics, the
  window handle and display mode stay `E_NOTIMPL`: a pty has no window or font.

## Test strategy

- **Spike / in-process session:** `cmd /c ...` served by a Winter-owned host.
- **Session harness:** scripted ConDrv messages, no driver (Phases 1–3).
- **VT golden tests:** buffer state → bytes; the core of Phase 2.
- **Winter end to end:** the existing `crates/winter/src/session.rs` spawn tests
  now exercise the in-process host.
- **Performance:** `scripts/bench` (`ascii`, `scrolling`, `alt`, `unicode`).
- **Regression:** `just gate` green at every commit.

## Risks

| Risk | Mitigation |
|---|---|
| Kernel rejects the parent's own handle as `hConPtyProcess` | Phase 0 spike; if it fails, record it and re-open the process-boundary question. |
| Host and terminal lifecycle in one process (close, detach, reentrancy) | Explicit thread join on close; test client detach and Winter exit. |
| `VtEngine` source not in the ref checkout | Phase 0 adds `src/renderer/vt`. |
| Diff bugs (flicker/stale cells) | Golden byte tests; compare against the oracle. |
| Image pass-through | Dedicated DCS/APC golden test; it is the point of ADR 055. |
| `IApiRoutines` breadth | One routine per commit/test; the tail stays `E_NOTIMPL` behind a tracked list. |

## Milestones

- **M0** — done: the spike proved in-process serving with a real `cmd /d /c chcp`
  (`STATUS_DLL_INIT_FAILED` without `SetServerInformation`; success with it).
- **M1** — `IApiRoutines` + VT output + input/signal threads give a headless
  in-process host under a scripted client.
- **M2** — Winter runs `cmd.exe` through it: typing, output, resize. The
  external host, the child, and the lookup are gone.
- **M3** — images and parity.

## What this is not

- **Not a separate host process.** No `OpenConsole.exe`, no `winter-conhost.exe`.
- **Not a new window.** Winter's window is the UI.
- **Not delegation / `HKCU`.** `IConsoleHandoff` stays for a different scenario.
- **Not `CreatePseudoConsole`.** Winter continues to open the ConDrv server, as
  `winconpty` does; it just serves it itself.
