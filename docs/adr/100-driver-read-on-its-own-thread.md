# ADR 100 — The driver read runs on its own thread

- Status: Accepted; amended by ADR 104 (the loop waits on events; the driver read
  stays on this thread)
- Date: 2026-12-04
- Related: `crates/server/src/driver_reader.rs`,
  `crates/server/src/console_loop.rs`, `crates/server/src/input_pump.rs`,
  ADR 097, ADR 099, ADR 104

## Context

The in-process host served the driver and the terminal on one thread. While a
`ReadConsole` was queued it polled the pty's input pipe and did not return to the
driver; the module note said so plainly: *"a second client thread writing at the
same time waits for the read to finish."*

That assumption is false for a real client. `tmplay` reads stdin on an
`InputReader` thread and paints frames on the main thread. The reader thread
blocks in `ReadConsole`, the host parks in its input pump, and the main thread's
`WriteConsole` never completes: the first frame hangs, the probe never prints,
and the player "does nothing". A Python client that starts a reader thread and
then writes reproduces it in a few lines.

Upstream never has this shape. Its IO loop blocks in `ReadIo` while
`VtInputThread` feeds the console from its own thread.

## Decision

- `DriverReader` owns a duplicate of the server handle and runs the blocking
  `ReadIo` (`condrv_device_comm::read_io_packet`) on a thread of its own, sending
  each request packet back on a channel.
- The reader waits for a permit after each packet. The loop releases it only
  after the request is served and completed, so no read is outstanding while the
  driver is asked to `CompleteIo` — the ordering the single-threaded loop had.
- `console_loop::run_with_driver` polls the source with a 1 ms timeout while a
  read is queued; on a timeout it pumps the pty input and repaints. With no read
  queued it waits indefinitely, which is the old blocking behaviour.
- Only `ApiMessagePacket` crosses the thread. It is plain old data copied out of
  the driver; its raw pointers are opaque handle values, not memory owned by the
  reader, so it carries a documented `unsafe impl Send`. All console state
  (`Rc<RefCell<…>>`) stays on the host thread.
- `console_loop::run` keeps the single-threaded source for tests and the spike.

## Consequences

- A client with one thread reading and another writing is served on both sides.
  `tmplay`'s real `probe.exe` reports `protocol: kitty` in 0.3 s, and a Python
  client's writes after a queued raw or cooked read now arrive.
- A reader thread blocked in the driver ends when the session's server breaks.
  A tab close detaches it, as the host thread was already detached.
- One thread switch per request, and a 1 ms poll while a read is queued —
  unchanged from the previous pump interval.

## Alternatives considered

- **Overlapped `ReadIo` plus `WaitForMultipleObjects` on the driver event and the
  pty.** One thread, but every driver ioctl must then use `OVERLAPPED`, and the
  pending request has to survive across loop iterations. More surface for the
  same result. ADR 104's amendment reaches the same wait without overlapped
  ioctls: this thread sets an auto-reset event when it queues a request, and the
  loop waits on that alongside the pty's pipe events.
- **Move the console state to `Arc<Mutex<…>>` and run `InputPump` on a thread.**
  That is upstream's shape, but it touches every host module for no gain over
  moving the read, which touches one.
- **Try a non-blocking `ReadIo` between pumps.** The driver call blocks; there is
  nothing to try without the overlapped rewrite above.
