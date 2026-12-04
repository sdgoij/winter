# ADR 102 — The inbox pseudoconsole is the default again

- Status: Superseded by ADR 103
- Date: 2026-12-04
- Related: `crates/server/src/conpty.rs`, ADR 097, ADR 099, ADR 100, ADR 101

## Context

The port's goal is for Winter to serve its own console host in-process. The
host code is in place and native clients (cmd, PowerShell, Python) run on it.

An MSYS client does not. `just` runs recipes through Git's `sh.exe`, and that
process **crashes during console startup** under the in-process pseudoconsole:

- `sh -c "test -t 1"` exits 1; `sh`, `bash` and `ls` write nothing at all.
- Cygwin's own strace shows `sh` faulting with `c0000005` at address 0 just
  after loading `imm32.dll`, after `GetConsoleMode`/`SetConsoleMode` and its
  `GetConsoleLangId` calls.
- The client's handles are real consoles by every native measure:
  `GetFileType` = 2, `GetConsoleMode` succeeds, modes 0xf/0x7.
- Native clients on the same host are unaffected.

So `tmplay` inherits dead stdio from `sh`, prints "needs a terminal", and the
pane stays black. This is not a protocol or rendering bug; it is MSYS failing
to survive the in-process console.

## Decision

- `create_console` uses the inbox `CreatePseudoConsole` by default.
- `WINTER_IN_PROCESS_HOST=1` selects the ported in-process host, and falls back
  to the inbox host if it cannot start.
- Both `Console` variants stay compiled and tested; the host code and its fixes
  (ADR 099, 100, 101) are unchanged.

## Consequences

- `just play <file>` works again in the WinUI shell: `sh`, `cargo`, `xtask` and
  `tmplay` all run, and tmplay plays video through its colored half-block
  renderer.
- Kitty is not negotiated on this path: the inbox host answers DA1 itself, so
  tmplay's probe sees device attributes before the graphics reply and falls back
  to half-blocks. That is the pre-regression behaviour.
- The in-process host is one environment variable away, so work on it continues
  without being on the app's critical path.

## Alternatives considered

- **Debug the MSYS crash first.** It needs a debugger and the MSYS sources; the
  crash is a fault in the client's startup, not in an API the host returns
  wrong, and it blocks the user's workflow meanwhile.
- **Change `just`'s shell.** The tmplay justfile sets `sh -cu` for POSIX
  recipes; that is another repository's decision, and other MSYS clients would
  still crash.
- **Keep the in-process host and accept `just play` failing.** Rejected: it is
  the user-visible workflow.
