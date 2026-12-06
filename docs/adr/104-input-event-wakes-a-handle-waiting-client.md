# ADR 104 — Signal the input event, so a client waiting on its stdin handle wakes

- Status: Accepted
- Date: 2026-12-06
- Related: `crates/server/src/{console_io,console_loop,input_pump}.rs`,
  `crates/server/tests/input_handle.rs`, ADR 097, ADR 100

## Context

A no-PTY `ssh git@github.com` hung under the in-process host at
`PTY allocation request failed on channel 0`, and pressing Enter did nothing.
`ssh -T` exits, so the fault is in the session's wind-down, not in auth or the
network.

`ReadConsole` is not the only way a client waits for input. Win32-OpenSSH's stdin
thread calls `WaitForSingleObject` on `GetStdHandle(STD_INPUT_HANDLE)` and reads
only once the console reports input. A handle is signaled through the event the
host registers with `SetServerInformation`; a blocking read, by contrast, is
completed through the input object's wait queue.

The port had both halves missing. Nothing set the registered event, and
`run_with_driver` pumped the pty's input only while a read was queued
(`has_pending_read`), waiting indefinitely otherwise (ADR 100). A handle-waiting
client with no read queued therefore never saw a keystroke: the client waited on
a handle nobody signaled, and the loop waited on a driver with nothing to report.

A real-conhost control (`WINTER_INBOX_CONPTY=1`) paints only the opening of the
GitHub banner and finishes on a keystroke; the port must match that wind-down,
not invent its own.

## Decision

- `ConsoleIo::signal_input_available` sets the event the host registered, when
  the input buffer holds at least one record. The loop calls it after the pty
  pump and after each served request and VT reply.
- `run_with_driver` pumps the pty's input on **every** pass, before it waits, and
  polls the driver with the 1 ms `INPUT_POLL` timeout even when no read is
  queued. The pump turns a keystroke into an input record; the signal tells a
  handle-waiting client that the record exists.
- `InputPump::pump` no longer sleeps a millisecond when the pipe is empty (the
  loop's poll is the cadence) and answers `true` before a client connects.

## Consequences

- A client that waits on its stdin handle wakes on input with no read queued:
  `ssh git@github.com` reaches the GitHub banner and `Connection to
  github.com closed.`, matching the real-conhost control.
- **Tradeoff — the loop now polls the driver every millisecond while idle.** The
  pump has to run to notice a keystroke, and nothing on the driver wakes the
  loop for a client that is only waiting on its handle. This is the 1 ms cadence
  the pump already had while a read was queued, now paid continuously, so an
  idle session's CPU use is a little higher than before. It is bounded and small
  (a `PeekNamedPipe`, a buffer check and a driver poll that returns `Timeout`),
  but it is why an event-driven wake is the intended follow-up below.
- The signal is level-triggered on "buffer not empty": while records remain it is
  re-set each pass. A client that reads on notification drains the buffer, so the
  extra sets stop; a client that ignores them would be woken repeatedly.

## Alternatives considered

- **Event-driven wake (deferred; the intended follow-up for a future feature
  release).** Do not poll unconditionally. Have the pump wait on the pty input
  pipe (overlapped `ReadFile` with a completion event) and have the IO loop
  `WaitForMultipleObjects` over the driver-read event, the pty input event and
  the signal pipe. The loop then blocks until one is ready: a keystroke sets the
  pty event, the pump turns it into a record and sets the input event, and no
  timer runs while the session is idle. It removes the continuous 1 ms wake, at
  the cost of the overlapped-read rewrite ADR 100 already deferred (its
  "Overlapped `ReadIo` plus `WaitForMultipleObjects`" alternative). Deferred
  because the poll fixes the hang and the rewrite touches the driver read and
  the input pipe together.
- **Signal only when the buffer grows (edge-triggered).** Closer to upstream,
  which sets the event when input is added, and it removes the repeated sets. It
  needs the pump to report whether it added records (or a depth counter); the
  level-triggered form is harmless because readers drain. Kept simple now; the
  event-driven rewrite would make the signal edge-triggered naturally.
- **Run the pump on its own thread over `Arc<Mutex<…>>` console state (upstream's
  shape).** Touches every host module (ADR 100 rejected it once) and does not by
  itself remove the loop's wait; the event-driven option is the smaller step from
  here.
