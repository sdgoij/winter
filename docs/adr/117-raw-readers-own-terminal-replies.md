# ADR 117 — A raw reader owns terminal replies and input

- Status: Accepted
- Date: 2026-12-17
- Related: `crates/server/src/wait_queue.rs`, `crates/server/src/interact.rs`,
  `crates/server/src/conpty.rs`, `crates/host/src/input_state_machine_engine.rs`,
  ADR 095, ADR 099

## Context

`../tmplay` is a GUI-subsystem Windows program that attaches to its parent
console. PowerShell does not wait for it, so the prompt returns immediately and
PSReadLine queues its next input read on the console while tmplay is still
probing the terminal.

The in-process host forwards tmplay's kitty queries to Winter's terminal, and
the terminal's replies come back through the pty input into the console's input
buffer. The console wait queue is FIFO, as upstream's is, so PSReadLine's older
read was served first: it took the first record of a reply, then tmplay's next
read received the rest out of order. The broken first reply plus the stray
`ESC` in the leftover bytes made tmplay treat its probe as a quit key and exit
with code 0 before playing.

## Decision

- The wait queue serves a raw character read (`ENABLE_LINE_INPUT` cleared)
  before a line-input or `ReadConsoleInput` read when `NotifyWaiters(false)`
  runs. A full-screen program that took the console out of line input owns the
  falling input while its read is pending.
- A terminal query reply is written through the input parser's APC path on the
  in-process host. `IInteractDispatch::write_reply` appends its records and
  wakes only a raw reader (`ConsoleWaitQueue::notify_raw_readers`), never a
  shell's line reader; when no raw reader waits yet, the records stay for its
  next read.
- `Pty::write_reply` keeps the Win32 input-mode record encoding only for the
  inbox `CreatePseudoConsole` host, whose input parser discards input APCs; the
  in-process host's parser reads the APC itself and receives it raw.
- `NotifyWaiters(fNotifyAll = false)` stops after the first block whether it
  completed or not, matching upstream; the port previously continued to later
  blocks after a completion.

## Consequences

- `tmplay` launched from an interactive PowerShell prompt in Winter probes as
  `protocol: kitty`, plays the video with the kitty protocol, and quits on `q`.
- A shell's pending prompt read no longer steals keystrokes or query replies
  from a raw reader on the same console.
- The inbox ConPTY path still goes through the Win32 record encoding and has
  the older queue order; `WINTER_INBOX_CONPTY` is the escape hatch, not the
  default.

## Alternatives considered

- **Reorder the wait queue newest-first.** Any old waiter left in the queue
  still interleaves one record at a time with the reply stream.
- **Make tmplay a console-subsystem binary.** That changes the player's
  double-click behaviour and does not fix other GUI-subsystem clients that ask
  the terminal a query.
- **Answer only the kitty queries in the host.** The host's replies travel the
  same input buffer and were stolen the same way by the shell's older read.
