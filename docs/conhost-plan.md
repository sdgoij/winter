# Winter console host — replacing the external OpenConsole

- **Status:** proposed plan
- **Audience:** whoever continues the console-host port
- **Related:** ADR 055 (the pty launches a headless host), ADR 096 (cursor sync
  in an APC), ADR 097 (platform seam), ADR 098 (delegation)
- **Supersedes:** the earlier draft of this file (own window + delegation). That
  draft solved the wrong problem; see "What this is not".

## Goal

Winter's window is already the console UI. What it does *not* do is host the
console itself: because the inbox conhost consumes image sequences,
`server::conpty`'s `Packed` backend launches a **headless external host** —
Windows Terminal's `OpenConsole.exe` — as the pty server (ADR 055).

Make `winter-conhost` that host, so Winter ships and launches its own port and
needs no `OpenConsole.exe`.

**Definition of done (M1):** with `WINTER_CONSOLE_HOST` pointing at
`winter-conhost.exe` (or the host lookup preferring it), Winter opens a shell,
you type and see output, resize works, and `OpenConsole.exe` is gone from the
lookup and from `dist`.

**Non-goals:** no new window, no WinUI/Gtk/Cocoa changes beyond the host lookup
and packaging, no delegation/`HKCU` change, no `CreatePseudoConsole` change, no
systemwide change.

## The contract is already fixed — there is nothing to decide

The `Packed` backend in `crates/server/src/conpty.rs` and ADR 055 pin the whole
interface. `winter-conhost` must be a drop-in for `OpenConsole.exe`:

- **Launch:** `winter-conhost.exe --headless --width W --height H --signal 0xS --server 0xSRV`
- **Inherited handles** (`STARTF_USESTDHANDLES`, and the
  `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` is limited to them): `hStdIn` and `hStdOut`
  are the pty pipes, plus `server` and `signal`.
- **Attach:** `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` points at the `Packed
  { signal, reference, host }` structure; the OS reads `reference` to attach the
  client. The host opens its **own** `\Reference` client handle from `server`.
- **Channel:** the host writes VT to `hStdOut` and reads VT from `hStdIn`; the
  client's console API calls arrive over `server` (ConDrv).
- **Resize:** three `u16`s `[8, cols, rows]` on the signal pipe
  (`PTY_SIGNAL_RESIZE_WINDOW = 8`).

This is exactly the OpenConsole command line and behaviour, so the port is
filling a fixed hole, not choosing an architecture. Those are the decisions the
earlier draft tried to make; they are already made by ADR 055.

## What already exists in the port

| Piece | Location | State |
|---|---|---|
| Launch arguments (`--headless`, `--width`, `--height`, `--signal`, `--server`, VT handles) | `crates/host/src/console_arguments.rs` | done |
| `\Reference` client handle from the server | `crates/server/src/device_handle.rs` (`create_client_handle`) | done |
| ConDrv endpoint + message ABI + all dispatchers | `crates/server/src/{condrv_device_comm,console_abi,api_dispatchers}.rs` | done |
| `IApiRoutines` boundary | `crates/server/src/api_dispatchers.rs` | trait defined; **no implementation** |
| IO routing, `ConsoleIo`, IO loop | `crates/server/src/{io_sorter,console_io,console_loop}.rs` | done |
| Console + screen + input state | `crates/host/src/{console_information,screen_info,input_buffer}.rs` | done |
| Wait queue machinery | `crates/server/src/{wait_queue,wait_block,wait_routine}.rs` | done; no completion thread |
| VT parser + terminal emulator | `crates/vt`, `crates/term` | done |
| VT input → records | `crates/host/src/input_state_machine_engine.rs` | done |
| Image parsing (sixel/kitty) on the terminal side | `crates/adapter/src/{sixel_parser,kitty_graphics}.rs` | done |
| **Missing** | | `IApiRoutines`; `VtIo`/`VtIo::Writer`; `VtInputThread`; `PtySignalInputThread`; the VT **output engine** (`VtEngine`); an `IInteractDispatch` implementation; headless wiring; the host lookup/packaging |

## The one prerequisite that is not in the reference checkout

The VT **output engine** — the diff/paint that turns `ScreenInformation` into the
VT byte stream on `hStdOut`, including the pass-through that keeps image
sequences intact — is **not in `.design/refs/terminal`** (`src/renderer/vt/` is
absent; only `src/host/VtIo.cpp`, `VtInputThread.cpp` and
`PtySignalInputThread.cpp` are present). It lives in the OpenConsole source
(`microsoft/openconsole`, `src/renderer/vt/`, class `VtEngine`/`VtRenderEngine`).

**Phase 0 must add that subtree to `.design/refs/` before Phase 2**, or the port
has no oracle for the piece that matters most.

## Phases

### Phase 0 — Reference, ADRs, harness

- [ ] Add the OpenConsole `src/renderer/vt` subtree to `.design/refs/` (the VT
  engine oracle).
- [ ] ADR 101: "The console host is the pty server" — records that the port
  fills the `Packed` contract, that there is no window and no delegation, and
  that the external `OpenConsole.exe` is the thing being replaced.
- [ ] `server/src/session_harness.rs` (test-only): a fake `IDeviceComm` that
  scripts ConDrv messages and records replies.
- [ ] A VT byte-stream test helper: run the host against an in-memory pipe and
  assert the emitted VT.
- **Exit:** a scripted connect + one API round trip passes; an empty screen emits
  a valid initial VT frame.

### Phase 1 — `IApiRoutines`

Implement in `crates/server/src/host_routines.rs`, one routine per test, in the
order a shell startup needs them:

- **1a. Startup:** input/output modes, code pages, lang id, display mode.
- **1b. Output text:** port `WriteCharsLegacy` (`crates/host/src/write_chars.rs`)
  and `write_console_w/a`.
- **1c. Geometry:** screen-buffer info/size, cursor info/position, largest
  window, window info, text attribute.
- **1d. Scroll/fill:** `scroll_console_screen_buffer_w/a`,
  `fill_console_output_character_w/a`, `fill_console_output_attribute`.
- **1e. Input read:** `get_console_input`, `read_console`,
  `number_of_console_input_events`, `flush_console_input_buffer`.
- **1f. Input write:** `write_console_input_w/a`.
- **1g. Output rect/strings:** read/write output, output string, output
  attribute/character.
- **1h. Metadata:** titles, process list, font, window, selection, mouse, ctrl
  event, history, aliases.
- **Exit:** a scripted `cmd.exe` startup (modes, CPs, buffer info, prompt write,
  read) produces the expected buffer and reply bytes.

### Phase 2 — VT output (the missing engine)

Port `VtIo`/`VtIo::Writer` (`src/host/VtIo.cpp`) and `VtEngine`
(`src/renderer/vt/`), then wire them to `hStdOut`:

- [ ] `VtIo::Writer`: CUP, SGR, attributes, `DECTCEM`, `DECAWM`, title,
  `WriteInfos`, `WriteScreenInfo`, DSR reply.
- [ ] `VtEngine`: cursor moves, text diffs, erase, scroll, resize, alt buffer,
  cursor visibility, and the **image pass-through** (DCS/APC kept verbatim).
- [ ] A paint loop: on a buffer change, produce the minimal VT frame and write
  it to `hStdOut`.
- **Exit:** known buffer states produce golden VT byte streams; a sixel/kitty
  sequence the console does not render reaches `hStdOut` intact (the ADR 055
  requirement).

### Phase 3 — VT input, signal thread, headless wiring

- [ ] `VtInputThread`: read `hStdIn`, feed the ported parser with an
  `IInteractDispatch` implementation (writes `InputRecord`s, answers DSR/mode
  queries). The trait is `crates/adapter/src/interact_dispatch.rs`; **no
  production implementation exists yet.**
- [ ] `PtySignalInputThread`: read `[8, cols, rows]`, resize the console; handle
  the close/shutdown signals.
- [ ] Headless wiring in `crates/conhost/src/main.rs`: put `GetStdHandle(STD_INPUT_HANDLE)`
  and `STD_OUTPUT_HANDLE` into `ConsoleArguments::new`, open `\Reference` from
  the server handle, start `VtIo`, run the loop.
- **Exit:** a scripted client's output appears as VT on the pipe; typed VT input
  becomes records; a resize packet resizes the console.

### Phase 4 — Point Winter at the port

- [ ] `server::conpty::console_host_in`: prefer `winter-conhost.exe` beside the
  executable (keep `WINTER_CONSOLE_HOST` as the override; keep the inbox
  fallback).
- [ ] `dist`/`package.sh`: ship `winter-conhost.exe` beside `winter.exe`; drop
  the `OpenConsole.exe` copy and its notice.
- [ ] Delete/retire `scripts/console-host.ps1` once the lookup no longer needs
  it.
- **Exit:** Winter on a machine without Windows Terminal runs a shell through
  `winter-conhost`, with images.

### Phase 5 — Parity and polish

- [ ] Colours and attributes, wide/ambiguous cells, combining marks.
- [ ] Scrollback and resize reflow; alt buffer; cursor sync (ADR 096).
- [ ] Modes: bracketed paste, mouse, focus, win32-input-mode, kitty protocol.
- [ ] Image forwarding for sixel and kitty (the benchmark `unicode`/`alt`
  workloads are the yardstick).
- [ ] `IApiRoutines` completeness (the tail: aliases, history, fonts,
  selection, window queries).

## Test strategy

- **VT golden tests:** buffer state → expected bytes. This is the core of Phases
  2–3 and the only way to catch a wrong diff before Winter shows it.
- **Session harness:** scripted ConDrv messages, no driver (Phases 1–3).
- **Winter end to end:** `WINTER_CONSOLE_HOST=…\winter-conhost.exe` and the
  existing `crates/winter/src/session.rs` spawn tests, which already run a shell
  through `Pty::spawn`; they become the integration check.
- **Performance:** `scripts/bench` against the same workloads (`ascii`,
  `scrolling`, `alt`, `unicode`) once the host is in the path.
- **Regression:** `just gate` green at every commit.

## Risks

| Risk | Mitigation |
|---|---|
| `VtEngine` source not in the ref checkout | Phase 0 adds the OpenConsole `src/renderer/vt` subtree; do not start Phase 2 without it. |
| Diff bugs (flicker, stale cells) | Golden byte tests for every primitive; compare against the oracle. |
| Image pass-through | A dedicated golden test for DCS/APC; it is the reason for the whole exercise (ADR 055). |
| `IApiRoutines` breadth | One routine per commit/test; the tail can stay `E_NOTIMPL` behind a tracked list. |
| ConPTY quirks (cursor sync in APC, ADR 096) | Port the quirk tests from `ut_host/VtIoTests.cpp`. |
| Performance regression | The benchmark harness already exists; measure each paint primitive. |

## Milestones

- **M0** — `winter-conhost` accepts the `Packed` launch, runs a **scripted**
  client, and emits correct VT to a pipe (no Winter yet). Phases 0–3.
- **M1** — Winter with `WINTER_CONSOLE_HOST=winter-conhost.exe` runs `cmd.exe`:
  prompt, typing, output, resize. Phase 4.
- **M2** — images (sixel/kitty) and parity; `OpenConsole.exe` removed from
  `dist`. Phase 5.

## What this is not

- **Not a new console window.** Winter is the window; the pty contract is fixed.
- **Not a systemwide console change.** No `HKCU\Console\%%Startup`, no
  delegation, no `CreatePseudoConsole` change; Winter launches the host itself,
  exactly as it launches `OpenConsole.exe` today.
- **Not the delegation path.** `attemptHandoff`/`IConsoleHandoff` remain for a
  different scenario (becoming the default console for other applications); they
  are unused here.

The previous draft of this file proposed an own window and delegation. That was
the wrong target: it would have changed how consoles open for the whole user,
which is exactly what this plan avoids.
