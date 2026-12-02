# ADR 096 — A ConPTY cursor sync inside an APC is out-of-band

- Status: Accepted
- Date: 2026-12-02
- Related: `crates/vt/src/state_machine.rs`,
  `crates/term/tests/conformance/kitty_graphics.rs`,
  `docs/kitty-frame-headroom.md`, ADR 054, ADR 055, ADR 095

## Context

The packed `OpenConsole.exe` (ADR 055) re-emits the client's output in chunks.
When a long APC string is in flight, its VT engine flushes in the middle of the
string and inserts a cursor sync so the console's own cursor state survives the
split. A capture of tmplay's PNG frames (`f=100`) at 1326x746 shows the shape:

```
…base64… ESC [ 6 n ESC [ 1 ; 3 H …base64… ESC \
```

`CSI 6 n` asks the terminal for the cursor position and `CSI 1;3 H` puts it
back. In the VT grammar an ESC inside an APC that is not followed by `\` abandons
the string, so the parser ended the APC at the first injected ESC, dropped the
half-assembled image, and printed the rest of the base64 as text. The split hits
long payloads: 80 of 13,907 APCs in a three-second capture, roughly one every
other frame.

Swallowing the injected sequences is not enough. The console host waits for the
`CSI 6 n` reply before it continues flushing; with the reply suppressed the
player showed four frames in ten seconds and blocked for 9.1 s in `write_all`.

## Decision

- `StateMachine` marks an APC that is inside an injected CSI
  (`apc_csi_return`). An `ESC [` seen after `ApcTermination` enters the normal
  CSI parser instead of abandoning the string.
- `enter_ground` returns to `ApcString` (and clears the mark) when the injected
  CSI ends, so parameter collection, dispatch and the dispatch's own
  `enter_ground` are the ordinary ones. `CSI 6 n` is answered through the normal
  device-status path and `CSI … H` moves the cursor, both of which the console
  host expects.
- Any other byte after the ESC keeps the old behaviour: the string is abandoned
  and the ESC starts a fresh sequence. The mark is also cleared by a reset and by
  a new APC string.

## Consequences

- A kitty frame survives the console host's mid-string flush. Through Winter's
  real `Session` and parser, the same headless tmplay run now plays 233 frames
  with zero drops, and `write_all` waits 32 ms in total instead of 9.1 s.
- A program that deliberately puts `ESC [` inside an APC has it executed rather
  than ending the string. This is a deliberate divergence; APC payloads are
  protocol data (kitty's is base64), so no known program depends on the old
  behaviour.
- The injected cursor move is applied. It is where the console host already
  believes the cursor is, so an image placement (`C=1`) that does not move the
  cursor is unaffected.
- The parser now answers a query that the *program* did not write. It is the
  terminal talking to its console host, not to the client; the reply travels to
  the pty input, where only the host reads it.

## Alternatives considered

- **Strip the injections in the pty transport.** The transport cannot tell an
  injected CSI from payload bytes without the parser's string state; the byte
  before it is the only context, and that is exactly what the state machine has.
- **Ignore the injected sequences.** This fixes the text leak but deadlocks the
  console host's flush: it waits for the `CSI 6 n` report.
- **Have the client write smaller pieces.** The host flushes where its own
  buffers fill, not at the client's writes; the split can land anywhere in 4096-
  byte chunks, and it did with tmplay's chunking already.
- **ConPTY passthrough mode.** The packed host has no passthrough argument, and
  the inbox `CreatePseudoConsole` flag (ADR 055) is not implemented on this
  system. A console host of our own would sidestep the injection entirely.
