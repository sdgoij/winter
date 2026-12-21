# ADR 099 — The ConPTY host leaves requests to the terminal

- Status: Amended by ADR 121
- Date: 2026-12-04
- Related: `crates/host/src/console_vt.rs`, `crates/server/src/host_routines.rs`,
  `docs/adr/095-kitty-query-replies.md`, ADR 055, ADR 121

## Context

ADR 095 depends on ordering: tmplay treats a graphics reply before the
device-attributes reply as confirmation, and `AdaptDispatch` queues both in
stream order. In the packed `OpenConsole.exe` path only the terminal answers, so
the order holds.

The in-process host also parses the client's output into a screen buffer
(`ConsoleVt`). It queued its own DSR, DA1/DA2/DA3 and DECRQSS answers into the
client's input stream. Those answers are immediate, while a kitty reply must
travel out through the paint loop and back through the pty input — so the client
received DA1 first and tmplay fell back to no protocol. The host was answering
the same request the terminal was about to answer.

Upstream does not do this. `ConhostInternalGetSet::ReturnResponse` returns
before writing anything when `gci.IsInVtIoMode()`:

> ConPTY should not respond to requests. That's the job of the terminal.

## Decision

- `ConsoleVt::with_replies_in_pty` builds a parser whose dispatch collects no
  responses. `push`, `respond_dcs` and the DECRQSS handler all check the flag.
- `HostRoutines` creates its parser with `with_replies_in_pty`, so the reply
  queue shared with `ConsoleIo` stays empty and `process_vt_replies` has nothing
  to deliver. The routine stays: it is the port of `ReturnResponse`'s write, and
  a non-ConPTY host still uses `ConsoleVt::with_replies`.
- The terminal remains the only answerer. Its kitty reply reaches the client
  through the host's input parser (ADR 095, `WriteStringRaw`).

## Consequences

- tmplay's probe receives `ESC _ G i=32;OK ESC \` and no device-attributes reply
  within its 250 ms window, so it selects the kitty protocol and plays. This
  restores the behaviour the host had before it learned to interpret VT output.
- A client that writes DA1, DSR or DECRQSS while virtual-terminal-processing is
  enabled gets no host answer. That matches `ReturnResponse` in VtIo mode; the
  host's buffer is reached through the console API instead. Forwarding those
  requests to Winter's terminal so it can answer them is a follow-up: it needs
  the host's output path to carry a query as well as an image, and it must not
  perturb the paint frames.
- `ConsoleVt::with_replies` keeps the answering behaviour, which its unit tests
  and any future non-ConPTY host use.

## Alternatives considered

- **Delay the host's answers until the paint loop has run.** Reordering by time
  is not ordering by stream position, and a slow terminal would still race.
- **Forward every request through the pty and drop the host's copy.** That is a
  passthrough mode for the host's output, a much larger change; ConPTY keeps
  host-owned state (the screen buffer) and answers none of it either way.

