# ADR 106 — A VT-input client reads its keys through the console's own mode bits

- Status: Accepted
- Date: 2026-12-13
- Related: `crates/host/src/input_buffer.rs`,
  `crates/host/src/input_state_machine_engine.rs`,
  `crates/server/src/host_routines.rs`, `crates/server/src/interact.rs`,
  `crates/vt/src/state_machine.rs`, `crates/server/tests/vt_input.rs`,
  ADR 010, ADR 101, ADR 103

## Context

A program that wants raw terminal input — `ssh.exe`, `wsl.exe`, and every client
that calls `SetConsoleMode(ENABLE_VIRTUAL_TERMINAL_INPUT)` — asks the console to
translate key input into the VT sequences a terminal sends. In the in-process
host (ADR 103) the console is Winter's, so a keypress travels:

1. the terminal encodes the key (`\x1b[A`) and writes it into the pty input pipe;
2. `InputPump` parses the bytes with `InputStateMachineEngine`;
3. with VT input enabled the engine declines every dispatch: the sequence
   belongs to the client, not to the console;
4. the raw bytes are written into the input buffer, and the client's read
   returns them.

Two of those steps were not true, and a pty-level probe found both:

- **The mode bits were not the console API's bits.** `InputMode` assigned
  `1 << n` in its own order, so `ENABLE_LINE_INPUT` and
  `ENABLE_PROCESSED_INPUT` were swapped, `ENABLE_MOUSE_INPUT` and
  `ENABLE_WINDOW_INPUT` were swapped, and `ENABLE_VIRTUAL_TERMINAL_INPUT` was
  bit 5 (`0x20`, the SDK's `ENABLE_INSERT_MODE`) instead of `0x200`. A client
  that set `0x200` was therefore never seen as having VT input on. The console
  translated the arrow into a key record whose character is NUL; a client that
  reads bytes saw nothing. `ReadConsole` also chose the cooked path by the wrong
  flag — its `PROCESSED` check had been reading the SDK's `ENABLE_LINE_INPUT` by
  accident.
- **A declined sequence went nowhere.** The parser dropped what the engine
  returned `false` for. Upstream's `FlushToTerminal` forwards the whole
  sequence to `ActionPassThroughString`, and the input engine writes it to the
  input buffer with `WriteStringRaw`. The port had omitted that as
  ConPTY-only, which was harmless while the inbox `CreatePseudoConsole` host
  forwarded input itself.

Typing worked in both cases because a printable key takes the character path;
arrows, Home/End, function keys and Alt chords take the sequence path.

## Decision

- **An `InputMode` is the raw `CONSOLE_MODE` a client passes to
  `SetConsoleMode`.** Its named flags carry the SDK's values (`0x0001`
  processed, `0x0002` line, `0x0004` echo, `0x0008` window, `0x0010` mouse,
  `0x0020` insert, `0x0040` quick edit, `0x0080` extended flags, `0x0200` VT
  input), and `new_console()` is the SDK's default `0x0017`. A unit test pins
  every value.
- **`ReadConsole` takes the cooked path by `ENABLE_LINE_INPUT`**, as upstream's
  `ReadConsoleImpl` does; `ENABLE_PROCESSED_INPUT` decides only how characters
  are handled inside that path.
- **The parser forwards a sequence the engine declines.** It keeps the raw
  bytes of the sequence in flight and hands them to
  `IStateMachineEngine::action_pass_through_string`, whose input-engine
  implementation writes them with `write_string_raw`. APC and SOS/PM payloads
  stay out of that buffer: the APC-end callback rebuilds its string, and
  upstream excludes the same states.

## Rationale

The mode flags cross the process boundary as numbers, so assigning them in a
local order is an ABI bug even when every internal check agrees with every other
internal check. The pty probe is the test that would have caught it: it is a
real client, it sets the real flag, and it reads with the real API.

The engine already said which sequences it declined; only the destination was
missing. `InputStateMachineEngine`'s OSC handler had returned `false` with the
comment that VT reports are delivered regardless of VT input mode — a promised
behaviour the code could not reach. Keeping the bytes rather than reconstructing
them from the identifier and parameters preserves leading zeros, empty
parameters, intermediates and sub-parameters, and joins a sequence split across
two pipe reads.

## Consequences

- Arrows, Home/End, F-keys and Alt chords reach a VT-input client, so `ssh`, WSL
  and any shell behind them navigate and walk history.
- `GetConsoleMode` reports the bits a client set, and a client that sets
  `0x200` is recognised; an OSC reply reaches it whether or not VT input is on.
- A read is raw exactly when `ENABLE_LINE_INPUT` is clear, matching upstream for
  clients such as PSReadline that set the flag combinations the API considers
  invalid.
- The terminal's own parsing is unchanged: `OutputStateMachineEngine` uses the
  default pass-through method, which discards the string, and the parser only
  keeps sequence bytes for an input engine.

## Alternatives considered

- **Map the mode flags through a translation table instead of matching them.**
  The API hands the raw number to the client; a table would need an inverse and
  would still lose flags the port does not name.
- **Reconstruct a declined sequence from `VTID` and `VTParameters`.** It drops
  leading zeros, empty parameters and the exact intermediate order; an input
  client can depend on the bytes it sent.
- **Forward only when VT input is enabled.** OSC replies are documented to be
  delivered regardless, and upstream dispatches the pass-through without gating
  it on the mode.
- **Do the pass-through in `server` instead of the parser.** The decision is
  `false` from an engine callback; only the parser knows the bytes that produced
  it, and a second copy of the DFA state would exist to reconstruct them.
