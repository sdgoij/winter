# ADR 097 — The console host's Win32 seam is ported behind named platform modules

- Status: Accepted
- Date: 2026-12-04
- Related: `.design/refs/terminal/src/server/`, `src/host/directio.cpp`,
  `src/host/handle.cpp`, `src/host/tracing.cpp`; ADR 001, ADR 002, ADR 003,
  ADR 013, ADR 015, ADR 016, ADR 055, ADR 096

## Context

The port's contract is a Rust rendering of `microsoft/terminal` with upstream as
the oracle (ADR 003). Phases 3–6 ported the terminal half — parser, adapter,
buffer, renderer — and the console host's portable state machine: history, the
input buffer and parser, the cooked, raw and direct reads, the screen record,
the selection and the settings. Three ADRs stopped at the platform edge:

- ADR 013 kept the adapter's host operations as queues the host drains, instead
  of porting `ITerminalApi` and `outputStream.cpp`.
- ADR 015 kept only `server`'s portable halves and left the driver endpoint —
  `ConDrvDeviceComm`, `Entrypoints`, `WinNTControl`, the API and I/O dispatchers,
  `ApiMessage`, and the object, process and wait tables — out of scope.
- ADR 016 confined `unsafe` to the two pty backends, and said a third module
  with `unsafe` is a new decision rather than a copy of that one.

That leaves the console host a black box: Winter launches a headless
`OpenConsole.exe` (ADR 055) or the inbox `conhost.exe` and reads VT from a pipe.
Completing the port means owning that host — the `condrv.sys` endpoint, the
server-side console API, and the host's Win32 modules — instead of treating the
console as a foreign process.

## Decision

The console host's platform seam is ported, `cfg(windows)`, behind a `conhost`
feature so the cross-platform build is unchanged.

1. `crates/server` gains the driver endpoint, one module per upstream file:
   `ConDrvDeviceComm`, `Entrypoints`, `WinNTControl`, `ApiDispatcher`,
   `ApiMessage`/`ApiMessageState`, `ApiSorter`, `IoDispatcher`, `ObjectHeader`,
   the handle tables (`DeviceHandle`, `ObjectHandle`, `ProcessHandle`), and the
   wait queue, wait block and process list. This supersedes ADR 015's "not
   ported" list.
2. `crates/host` gains the Win32-bound modules `directio` (the `ApiRoutines`
   entry points), `handle` (with the ctrl-event queue that gives it its work)
   and `tracing` (ETW behind a provider seam), each `cfg(windows)`.
3. The adapter keeps ADR 013's queue model. The console host drains the same
   queues `term::Terminal` drains; `ITerminalApi` and `outputStream.cpp` stay
   unported, so the adapter keeps one home for its state (ADR 002). A
   synchronous query stays a request the host fulfils after the dispatch, which
   ADR 013 already accepts.
4. `unsafe` extends to the named backend modules — the `condrv` module, the API
   dispatcher modules and `directio` — each carrying `#[allow(unsafe_code)]` on
   its declaration and a `SAFETY:` note per call. This amends ADR 016; a module
   not on this list is still a new decision.
5. The pty layer is unchanged: `openpty` on Unix, ConPTY on Windows unless the
   ported host is selected. Both speak the same `DeviceComm` seam, and the
   feature chooses between them.
6. The port is incremental, one module per upstream file with its tests, no
   stubs (ADR 003). A module that cannot be finished is deleted rather than left
   beside the working ones.

## Rationale

- **The client ADR 015 lacked now exists.** The driver protocol is there to
  serve the console API; porting the API is what removes the "no client" reason
  to leave it out.
- **The oracle is nearest at the seam.** The `condrv.sys` protocol is
  undocumented. Upstream's source is the specification for it; a
  reimplementation without the source would be guesswork.
- **One process can answer from the buffers the terminal already holds.** A
  ported host can serve the API without a pipe and without ConPTY's re-encoding,
  which is also the ground ConPTY passthrough would stand on (ADR 096).
- **Unsafe stays a review event.** Each new exemption is a named module with a
  reason, exactly as ADR 016 asks for a third one.

## Consequences

Positive:

- The console host — not only the terminal — is ported, which completes the
  port's contract.
- The API is served from Winter's own buffers and input, with no intervening
  console process.

Negative:

- The `condrv.sys` interface is undocumented and versioned with Windows. The
  port must track it, and a Windows update may break it.
- It is Windows-only code with a large `unsafe` surface, and CI must build and
  run it on Windows.
- The host duplicates work the pty path already does; both are kept working.

## Alternatives considered

| Alternative | Why not |
|---|---|
| Keep launching `OpenConsole.exe` (ADR 015) | Leaves the console host unported; a black box is not a port |
| Fork `OpenConsole` in C++ | Ships a C++ fork to maintain and is not a Rust port |
| Port only the console API over a new transport | The client's console calls reach the host through `condrv.sys`; there is no side door |
| Use ConPTY passthrough mode | The packed host has no passthrough argument and the inbox flag is not implemented here (ADR 096); a host of our own is how the re-render is skipped |
| Port `ITerminalApi`/`outputStream.cpp` too | The adapter's queues already serve both hosts; a second seam would duplicate the state ADR 002 forbids |
