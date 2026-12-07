//! # winter-server
//!
//! The console server: the API surface a client process talks to, and the
//! handles and wait queues behind it. Ported from `src/server`.
//!
//! Upstream's server is built around the console driver: `ConDrvDeviceComm`
//! talks to it, `Entrypoints` receives its messages, `WinNTControl` wraps the
//! NT object manager, and the API dispatchers are the routine table the driver
//! indexes. None of that exists for a portable terminal, which speaks to a
//! pty instead (ADRs 015 and 016). What this crate keeps is the portable
//! policy, bookkeeping, and the pty layer the application runs a shell on.
//!
//! ## Modules
//!
//! - [`console_shim_policy`] — `ConsoleShimPolicy`, the cmd and PowerShell
//!   compatibility shims
//! - [`api_message_state`] — `ApiMessageState`, where one console API message is
//!   in reading its request and writing its reply
//! - [`api_message`] — `ApiMessage`, one console API request and the buffers
//!   that serve it
//! - [`api_dispatchers`] — the console API routines ported so far and the
//!   `IApiRoutines` host boundary
//! - [`api_sorter`] — `ApiSorter`, the request table, size validation and
//!   dispatch
//! - [`api_table`] — the sorter's table bound to the ported routines
//! - [`io_sorter`] — `IoSorter`, the routing from a driver IO to its routine
//! - [`io_dispatchers`] — the served IO routines ported so far: API dispatch and
//!   object close
//! - [`input_record_wire`] — the console API's `INPUT_RECORD` bytes, encoded from
//!   and decoded into `types::InputRecord`
//! - [`object_handle`] — `ConsoleHandleData`, one client handle on a console
//!   object
//! - [`object_header`] — `ConsoleObjectHeader`, the handle count and sharing
//!   rules of one object
//! - [`wait_routine`] — `IWaitRoutine`, what a queued request calls back
//! - [`wait_block`] — `ConsoleWaitBlock`, one queued console request
//! - [`wait_queue`] — `ConsoleWaitQueue`, the blocks waiting on a process or an
//!   object
//! - [`console_abi`] — the driver's message ABI, from the vendored DDK headers:
//!   `condrv` (IO structures and control codes), `conmsgl1`, `conmsgl2` and
//!   `conmsgl3` (the request layers) and `wincon` (the Win32 structures)
//! - [`console_object`] — the input and output objects a handle names: the host
//!   buffer, its handle header and its wait queue
//! - [`console_connection`] — the client's connect message read into the startup
//!   settings a new console begins with
//! - [`console_handoff`] — `attemptHandoff`, which hands an interactive session
//!   to its delegation target (Windows, `conhost`)
//! - [`console_io`] — `ConsoleIo`, the production `IoRoutines` implementation a
//!   console host's IO loop drives (Windows, `conhost`)
//! - [`console_loop`] — the IO loop itself: read a driver request, serve it and
//!   complete it until a handoff or a disconnect (Windows, `conhost`)
//! - [`ctrl_event`] — `CtrlEvents`, the Ctrl+C/Ctrl+Break requests the input
//!   parser and the API raise, and their delivery through CSRSS (Windows,
//!   `conhost`)
//! - [`paint_loop`] — `VtPaint`, which writes the console's screen to the pty
//!   output after each served request (Windows, `conhost`)
//! - [`interact`] — `ConsoleInteractDispatch`, the input parser's host side
//! - [`input_pump`] — `InputPump`, which feeds the pty's input pipe to the input
//!   state machine while a read is queued
//! - [`pipe_reader`] — `PipeReader`, a pty pipe read on a thread of its own, so
//!   the loop can wait on an event instead of polling it (Windows, `conhost`)
//! - [`signal_pump`] — `SignalPump`, which applies the pty's out-of-band signal
//!   messages (resize and clear) (Windows, `conhost`)
//! - [`console_defaults`] — the default settings, factory and IO providers the
//!   in-process host runs with until the real pipeline is ported (Windows,
//!   `conhost`)
//! - [`host_routines`] — `HostRoutines`, the `IApiRoutines` implementation
//!   (modes, cursor and buffer queries, `WriteConsole`, fills, scrolling, the
//!   output reads and writes, and the queued input reads) (Windows, `conhost`)
//! - [`pty`] — the pty façade: `PtySize`, `PtyCommand` and the platform `Pty`
//! - [`device_comm`] — `DeviceComm`, the byte stream to the client, and
//!   `IDeviceComm`, the console driver endpoint
//! - [`driver_reader`] — `DriverReader`, the driver's `ReadIo` on a thread of
//!   its own, so the loop can pump the terminal's input while a read is queued
//!   (Windows, `conhost`)
//! - [`pseudo_window`] — the invisible window a headless console returns from
//!   `GetConsoleWindow`, which Cygwin needs to see a console at all (Windows,
//!   `conhost`)
//!
//! With the `conhost` feature, a Windows build adds the driver seam:
//! `ConDrvDeviceComm`, `WinNTControl`, `DeviceHandle`, `ConsoleProcessPolicy`,
//! `ConsoleProcessHandle` and `ConsoleProcessList` (ADR 097).
//!
//! The two pty backends are the only modules allowed to use `unsafe` today
//! (ADR 016). ADR 097 brings the console host's own modules in behind a
//! `conhost` feature; each of those carries its own `#[allow(unsafe_code)]`.

#[cfg_attr(not(all(windows, feature = "conhost")), allow(dead_code))]
mod codepage;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod condrv_device_comm;
#[cfg(windows)]
#[allow(unsafe_code)]
mod conpty;
#[cfg(all(windows, feature = "conhost"))]
pub mod console_defaults;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod console_handoff;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod console_io;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod console_loop;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod ctrl_event;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod device_handle;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod driver_reader;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod entrypoints;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod host_routines;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod input_pump;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod interact;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod paint_loop;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod pipe_reader;
#[cfg(unix)]
#[allow(unsafe_code)]
mod posix_pty;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod process_handle;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod process_list;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod process_policy;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod signal_pump;
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
pub mod win_nt_control;

#[allow(unsafe_code)]
pub mod api_dispatchers;
#[allow(unsafe_code)]
pub mod api_message;
pub mod api_message_state;
#[allow(unsafe_code)]
pub mod api_sorter;
#[allow(unsafe_code)]
pub mod api_table;
pub mod console_abi;
pub mod console_connection;
pub mod console_object;
pub mod console_shim_policy;
pub mod device_comm;
pub mod input_record_wire;
#[allow(unsafe_code)]
pub mod io_dispatchers;
pub mod io_sorter;
#[allow(unsafe_code)]
pub mod object_handle;
pub mod object_header;
#[cfg(all(windows, feature = "conhost"))]
pub mod pseudo_window;
pub mod pty;
#[allow(unsafe_code)]
pub mod wait_block;
pub mod wait_queue;
pub mod wait_routine;

#[cfg(test)]
#[allow(unsafe_code)]
mod test_device;
