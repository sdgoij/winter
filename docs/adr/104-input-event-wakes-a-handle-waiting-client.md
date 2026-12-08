# ADR 104 — Signal the input event, so a client waiting on its stdin handle wakes

- Status: Accepted; amended 2026-12-07 (the poll is replaced by an event-driven wait)
- Date: 2026-12-06
- Related: `crates/server/src/{console_io,console_loop,input_pump,signal_pump,pipe_reader}.rs`,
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
- **The loop polled the driver every millisecond while idle, at first.** The
  pump had to run to notice a keystroke, and nothing on the driver woke the loop
  for a client that is only waiting on its handle. The amendment below removes
  that: the loop now blocks on events and runs only when a pipe or the driver has
  something.
- The signal is a **manual-reset** event tracking "buffer not empty", as
  upstream's `hInputEvent` does (`InputBuffer::_wakeupReadersImpl`): set while a
  record waits, cleared when the buffer empties. It stays signaled for every
  waiter, so a client with more than one wait — ssh's stdin thread and the
  driver's own — cannot lose a keystroke to another. The first cut used an
  auto-reset event, which woke one waiter per set and left the others until the
  next key: the "press Enter twice" symptom.

## Alternatives considered

- **Event-driven wake (implemented 2026-12-07 by the amendment below, with
  reader threads rather than the overlapped reads suggested here).** Do not poll
  unconditionally. Have the pump wait on the pty input pipe (overlapped
  `ReadFile` with a completion event) and have the IO loop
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

## Amendment — event-driven wake (2026-12-07)

The deferred follow-up is implemented: the loop no longer polls. It blocks in
`WaitForMultipleObjects` over the events its sources expose and runs only when
one is signaled, so no timer runs while the session is idle.

The mechanism is not the overlapped `ReadFile` suggested above. The pty's input
and signal pipes come from `CreatePipe`, whose handles are synchronous and not
overlapped-capable, and the input handle is the one the inbox
`CreatePseudoConsole` fallback also consumes. Making it overlapped would touch
the fallback and force named-pipe plumbing. Instead:

- `pipe_reader::PipeReader` reads one pipe on a thread of its own, blocks in
  `ReadFile`, queues the raw bytes and sets an auto-reset event. Only bytes cross
  the thread boundary; the queue holds them until the host thread drains them,
  and all console state stays on the host thread.
- `InputPump` and `SignalPump` drain the queue and expose the reader's event;
  `DriverReader` sets its own auto-reset event when it queues a request.
- `run_with_driver` builds the handle array from the three sources, waits on it,
  then drains signal, then input, fronts the driver with a non-blocking poll and
  paints when the wake was not a request (the cooked-read echo or a resize). A
  source with no event — the single-threaded `run` path and the test doubles —
  keeps its blocking `receive(None)`, so its behaviour is unchanged.

Consequences:

- An idle session runs no timer. It uses three reader threads — the driver's, the
  input pipe's and the signal pipe's — which matches the shape upstream gets from
  `VtInputThread`, `PtySignalInputThread` and the driver read.
- Console state stays on the host thread, so ADR 100's rejected `Arc<Mutex<…>>`
  reshape is still avoided.
- The input-available signal is manual-reset and tracks the buffer: set after
  each wake, served request and VT reply while a record waits, cleared once it
  empties. A source that reports its pipe closed ends the loop, as before.
