# ADR 103 — The in-process host is the default, and a console serves several processes

- Status: Accepted
- Date: 2026-12-05
- Supersedes: ADR 102
- Related: `crates/server/src/conpty.rs`, `console_connection.rs`,
  `host_routines.rs`, `pseudo_window.rs`, ADR 097, ADR 099

## Context

ADR 102 made the inbox `CreatePseudoConsole` the default because MSYS clients
(Git's `sh`, which `just` runs recipes through) did not survive the in-process
host. That bought `just play` back but gave up kitty graphics: the inbox host
answers DA1 itself, so `tmplay`'s probe never sees the graphics reply first and
falls back to half-blocks.

The MSYS failure turned out not to be a flaw in serving ConDrv in-process. It
was three gaps in the port, each found by tracing a client's console API calls:

1. **A second process got a second console.** `create_console_connection`
   allocated a new `ConsoleInformation` state and new input/output objects for
   *every* connect. Upstream allocates the console once (`CONSOLE_INITIALIZED`),
   then gives every process handles on the same `pInputBuffer` and the active
   output buffer. The painter kept showing the first console while the later
   process wrote into a second one, so its output vanished. This alone broke
   `gdb.exe --version` and any Cygwin process, because Cygwin re-execs and
   `fork`s (`sh` attaches twice).
2. **`GetConsoleProcessList` reported nothing.** `attach_console` and
   `get_console_process_id` find the console's owner through that list before
   `CONIN$` is opened. With an empty list Cygwin's `open` failed with `EACCES`,
   its console handles stayed null, and its writes were silently discarded.
3. **`GetConsoleWindow` returned null.** Cygwin's `fhandler_console::set_unit`
   marks the console `FH_ERROR` when the handle is null, and its write buffer
   drops the bytes without an error. Upstream's `GetConsoleWindowImpl` says it
   plainly: *"Some applications will fail silently if this API returns 0
   (cygwin)"*, and returns a real hidden pseudo window in VT mode (GH#13066).

## Decision

- `create_console` serves the console in-process by default. The inbox
  `CreatePseudoConsole` stays as an escape hatch (`WINTER_INBOX_CONPTY`) and as
  the fallback when the ported host cannot start.
- A connecting process **attaches**: only the first connect allocates the
  console's state and screen objects and sets `INITIALIZED`; later connects get
  handles on the existing input object and active output object.
- The process list is shared (`Rc<RefCell<ConsoleProcessList>>`) between
  `ConsoleIo`, the connect routine and `HostRoutines`, so
  `GetConsoleProcessList` reports the attached processes.
- `GetConsoleWindow` creates the invisible `PseudoConsoleWindow` on a thread
  with a message pump, as upstream creates it on the console input thread, and
  returns its handle. The window is created on first use and destroyed when the
  session drops.
- Closing the console sends `CTRL_CLOSE_EVENT` to every attached process,
  which is what upstream's `ClosePseudoConsole` achieves through
  `VtIo::SendCloseEvent` and `CloseConsoleProcessState`. The host keeps the
  attached ids in a list the pty shares, and a client disconnect frees its
  process data (`RemoveConsole`), so the list does not accumulate stale ids.

## Consequences

- `just play <file>` negotiates kitty graphics with PNG frames by default;
  `tmplay --probe` reports `protocol: kitty`, `png=true`.
- MSYS clients run under the in-process host: `sh`, `bash`, `ls`, `gdb` and the
  `sh → just → cargo → tmplay` chain all produce their output.
- Quitting Winter ends the shell's whole tree. Without the close event the
  shells died with the pane but their children — a video player, a build — kept
  running against a console that no longer existed.
- The inbox host is still one environment variable away when a native client
  regresses, and it remains the compile-time host when `conhost` is off.

## Alternatives considered

- **Keep the inbox default.** Rejected: it cannot satisfy terminal queries, so
  kitty, and every capability probe that asks before DA1, is lost.
- **Patch Cygwin's expectations in the terminal.** Rejected: the fixes are
  conhost behaviours Cygwin already relies on; matching upstream is the port's
  job.
- **Return a fake non-null handle from `GetConsoleWindow`.** Rejected: Cygwin
  uses the handle for its shared-console key and for a window DC; a real hidden
  window is what upstream provides.
