# ADR 121 — The console host forwards terminal queries, and passes answers back

- Status: Accepted
- Date: 2026-12-21
- Related: `crates/host/src/passthrough.rs`,
  `crates/host/src/input_state_machine_engine.rs`,
  `crates/server/src/interact.rs`, `crates/adapter/src/adapt_dispatch.rs`,
  `crates/term/src/output_engine.rs`, ADR 099, ADR 106, ADR 117

## Context

ADR 099 removed the in-process host's own query replies so the connected
terminal is the only answerer, but left forwarding the client's requests to
that terminal as a follow-up. Without it, `ConsoleVt` parses a client's
`CSI c`, `CSI ? 1;1;0 S` and size queries with replies disabled and drops them:
a capability probe such as `tmplay`'s never receives DA1, so sixel support is
never confirmed even though the sixel parser and image bands already exist.

Two more gaps sat on the return path. `InputStateMachineEngine` consumed the
first DA1 reply for its own attribute set instead of forwarding it to the
program that asked, and a declined CSI reply went through `write_string_raw`,
which woke a shell's queued line read as well as the program's raw reader.

## Decision

- `Passthrough` scans CSI sequences too. A query the connected terminal owns is
  split out of `WriteConsole` text into the forwarded sequence queue, in stream
  order with images and the working-directory report: DA1/DA2/DA3 (`c`),
  DSR/DECXCPR (`n`), the window reports (`t` 14/16/18), XTSMGRAPHICS (`?S`),
  DECREQTPARM (`x`), the kitty keyboard query (`?u`) and DECRQM (`$p`).
  Every other CSI stays with `ConsoleVt`, so console state is unchanged.
- The DA1 reply is still recorded once by `InputStateMachineEngine` but is no
  longer consumed: the parser declines it, and the input engine's existing
  pass-through hands the whole sequence to the program.
- `ConsoleInteractDispatch::write_string_raw` appends the records and wakes
  only a raw reader, matching `write_reply`; a terminal answer can no longer
  be taken by a pending line read (ADR 117).
- `AdaptDispatch` answers XTSMGRAPHICS item 1 read with
  `CSI ? 1 ; 0 ; 256 S`, the sixel colour register count the parser supports.
- `OutputStateMachineEngine` routes the private `S` final byte to the new
  `request_graphics_attributes` dispatch callback.

## Consequences

- A probe for sixel writes its queries through the host, the terminal answers
  DA1 with parameter `4`, and the program reads the answers verbatim from its
  raw input path. `tmplay --probe` sees a full DA1 and confirms sixel when
  kitty is not confirmed; kitty still keeps its precedence when both are
  answered (ADR 095).
- The in-process and packed hosts now behave the same way for queries: only
  the connected terminal answers, and answers travel back through the pty
  input as input for the asking client.
- A query the terminal ignores produces no reply, leaving the client's own
  timeout in charge; the host does not invent one.

## Alternatives considered

- **Let the host answer DA1 again.** Rejected by ADR 099: an immediate host
  reply reorders ahead of the terminal's kitty reply and breaks the probe.
- **Forward every CSI to the terminal.** Rejected: screen operations belong
  to the console buffer, and forwarding them would duplicate state and let
  the terminal's own buffer diverge from the host's.
