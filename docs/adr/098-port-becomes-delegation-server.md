# ADR 098: The console-host port becomes a delegation server

- **Status:** Accepted
- **Date:** 2026-12-04
- **Supersedes:** nothing. **Extends:** ADR 097.

## Context

ADR 097 brought the console host's source into `crates/server` and `crates/host`
as a faithful Rust port, behind the `conhost` feature. That port now covers the
message ABI, the handle and wait tables, every console API dispatcher and the IO
dispatchers (connect, disconnect, create, close, user IO), plus the host-side
pipeline that turns a client's connect message into a running console.

None of it is reachable from Windows in that form. A console session's host is
launched by the kernel console driver, which hands it the ConDrv server handle at
creation; no public API lets an application supply its own host for
`CreatePseudoConsole`. Winter's terminals therefore still use the OS console
host, and the ported code runs only in tests.

Windows does expose one supported extension point: **delegation**. An entry under
`HKCU\Console\%%Startup` names a console CLSID and a terminal CLSID; when such a
session starts, the stock host may hand the session to those COM objects
(`IConsoleHandoff`, `IDelegationConsole`, `IDelegationTerminal`). This is the
“default terminal application” mechanism.

## Decision

The port's purpose is extended from “mirror the source” to **being the console
host side of a delegation target**. Concretely:

1. `propslib/DelegationConfig.cpp` is ported into `crates/host` as data and
   parsing — the `DelegationPair`, its CLSIDs, and the `%%Startup` lookup.
2. `IoDispatchers.cpp`'s `_shouldAttemptHandoff` is ported into `crates/server`
   as a pure predicate over the launch arguments, the connect information and
   the session's interactivity.
3. The COM activation (`CoCreateInstance` of `IConsoleHandoff`, the
   `IDelegationConsole`/`IDelegationTerminal` handshake, pipe duplication) is
   the next slice, behind `cfg(windows)` and the `conhost` feature, using
   `windows-sys`/COM. It stays inside the Windows-only modules (ADR 016).

The service model is explicitly rejected: console hosts are per-session,
per-console processes launched by the OS; a session-0 service cannot receive a
ConDrv handle or attach to an interactive console.

## Consequences

- The port gains its first caller: a delegation-capable host path can be
  constructed from `start_console_for_server_handle` and the dispatchers.
- Being observable still requires the OS to select the target through the
  delegation mechanism; the port cannot install itself as the console host.
- The pieces that remain Windows-only grow (COM, registry reads); the portable
  parts (`DelegationPair`, the predicate) stay testable without a desktop.
- `StartConsoleForCmdLine` remains the pty layer's job (ADR 016); delegation
  replaces neither it nor `ConPTY`.
