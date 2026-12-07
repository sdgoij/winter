//! The console host's IO loop.
//!
//! Ported from `srvinit.cpp`'s `ConsoleIoThread`: read a driver IO, route it
//! through `IoSorter`, complete the reply, and repeat until the driver
//! disconnects. A delegation handoff ends the loop — the session now belongs to
//! the target, and the caller relays the signal pipe, waits for the client
//! process and exits without answering the connect (ADR 098).
//!
//! Upstream hands the previous reply to the next `ReadIo`, so the driver
//! completes it while blocking for the next request. The port writes the reply's
//! buffers and completes it through `CompleteIo` before reading again: an extra
//! ioctl, but the same result through the interface the port exposes.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use std::rc::Rc;
use std::time::Duration;

use types::HResult;
use windows_sys::Win32::Foundation::ERROR_PIPE_NOT_CONNECTED;

use crate::api_message::{ApiMessage, ApiMessagePacket};
use crate::api_sorter::ApiRoutines;
use crate::console_handoff::HandoffSuccess;
use crate::console_io::ConsoleIo;
use crate::device_comm::IDeviceComm;
use crate::io_sorter::IoSorter;

/// Why the IO loop stopped.
pub enum IoLoopExit {
    /// The driver disconnected.
    Disconnected,
    /// A delegation handoff took over. The caller must relay the signal pipe,
    /// wait for the client process and exit.
    HandedOff(HandoffSuccess),
    /// A read failed with an error.
    Failed(HResult),
}

/// What the IO loop calls after each request, so the session's screen can be
/// painted to the terminal.
pub trait PaintSink {
    /// Paints the session's current screen, if it changed.
    fn paint(&mut self, io: &ConsoleIo<'_>);
}

/// A sink for a session with no terminal output of its own.
pub struct NoPaint;

impl PaintSink for NoPaint {
    fn paint(&mut self, _io: &ConsoleIo<'_>) {}
}

/// How long the loop waits for a driver request before pumping the terminal's
/// input again.
const INPUT_POLL: Duration = Duration::from_millis(1);

/// What a [`DriverSource`] reports.
pub enum DriverEvent {
    /// A request to serve.
    Packet(ApiMessagePacket),
    /// The wait passed without a request.
    Timeout,
    /// The driver went away.
    Disconnected,
    /// The driver read failed.
    Failed(HResult),
}

/// Where the IO loop gets its next request.
///
/// A source that blocks in `ReadIo` cannot also poll the terminal. A source
/// with a thread of its own (the in-process host's [`DriverReader`]) honours
/// the timeout so the loop can pump input between requests.
///
/// [`DriverReader`]: crate::driver_reader::DriverReader
pub trait DriverSource {
    /// Waits up to `timeout` for a request; `None` waits indefinitely.
    fn receive(&mut self, timeout: Option<Duration>) -> DriverEvent;

    /// The previous request is fully served, so the source may read the next.
    fn release(&mut self) {}
}

/// A driver source for the single-threaded loop, which blocks in the driver.
struct BlockingDriver {
    device: Rc<dyn IDeviceComm>,
}

impl DriverSource for BlockingDriver {
    fn receive(&mut self, _timeout: Option<Duration>) -> DriverEvent {
        let mut message = ApiMessage::new(Rc::clone(&self.device));
        let status = self.device.read_io(None, &mut message);
        if status.is_success() {
            DriverEvent::Packet(message.packet)
        } else if status == HResult::from_win32(ERROR_PIPE_NOT_CONNECTED) {
            DriverEvent::Disconnected
        } else {
            DriverEvent::Failed(status)
        }
    }
}

/// What the IO loop calls on every pass, so the terminal's input can reach the
/// console.
pub trait InputSource {
    /// Points the source at the console objects the client currently owns, so a
    /// read queued later can reach the active screen.
    fn sync(&mut self, io: &ConsoleIo<'_>) {
        let _ = io;
    }

    /// Pumps one chunk of input. `false` ends the wait and returns to the
    /// driver, which reports a closed pipe or disconnection.
    fn pump(&mut self, io: &mut ConsoleIo<'_>) -> bool;
}

/// An input source for a session with no terminal of its own.
pub struct NoInput;

impl InputSource for NoInput {
    fn pump(&mut self, _io: &mut ConsoleIo<'_>) -> bool {
        true
    }
}

/// What the IO loop calls for the terminal's out-of-band messages — resize and
/// clear. Upstream reads these on a thread of its own
/// (`PtySignalInputThread`); here they are polled, because a resize is always
/// followed by output the loop is about to serve.
pub trait SignalSource {
    /// Applies whatever the signal pipe holds. `false` ends the session.
    fn pump(&mut self, io: &mut ConsoleIo<'_>) -> bool;
}

/// A signal source for a session with no terminal of its own.
pub struct NoSignal;

impl SignalSource for NoSignal {
    fn pump(&mut self, _io: &mut ConsoleIo<'_>) -> bool {
        true
    }
}

/// `ConsoleIoThread`. Serves driver requests until one hands the session off or
/// the driver goes away.
pub fn run(
    device_comm: &Rc<dyn IDeviceComm>,
    api: &mut dyn ApiRoutines,
    io: &mut ConsoleIo<'_>,
    paint: &mut dyn PaintSink,
    input: &mut dyn InputSource,
    signal: &mut dyn SignalSource,
) -> IoLoopExit {
    let mut driver = BlockingDriver {
        device: Rc::clone(device_comm),
    };
    run_with_driver(device_comm, &mut driver, api, io, paint, input, signal)
}

/// The loop over a request source.
///
/// The terminal's input is pumped before every wait, not only while a read is
/// queued: a client that waits on its input handle (Win32-OpenSSH's stdin
/// thread does) has nothing on the driver to wake the loop, so the poll must run
/// regardless. A client that reads on one thread and writes on another keeps
/// making progress too; upstream gets the same property from `VtInputThread`.
pub fn run_with_driver(
    device_comm: &Rc<dyn IDeviceComm>,
    driver: &mut dyn DriverSource,
    api: &mut dyn ApiRoutines,
    io: &mut ConsoleIo<'_>,
    paint: &mut dyn PaintSink,
    input: &mut dyn InputSource,
    signal: &mut dyn SignalSource,
) -> IoLoopExit {
    loop {
        // A resize can arrive at any time; apply it before serving the driver.
        if !signal.pump(io) {
            return IoLoopExit::Disconnected;
        }
        // The terminal's input arrives independently of any request, and a
        // client may wait on its input handle rather than block in a read, so
        // every pass drains the pty and wakes a waiting client before the loop
        // blocks again.
        if !input.pump(io) {
            return IoLoopExit::Disconnected;
        }
        io.signal_input_available();
        // The API routine or the input parser may have raised a Ctrl event.
        io.process_ctrl_events();

        // Keep the input source pointed at the current objects; a cooked read
        // queued below echoes to the screen it names.
        input.sync(io);

        // The pump above only runs while the loop is awake, so poll even with
        // no read queued: a client waiting on its input handle has nothing on
        // the driver to wake the loop.
        match driver.receive(Some(INPUT_POLL)) {
            DriverEvent::Timeout => {
                // A resize may have arrived while the loop waited: apply it
                // before painting, or the frame is painted at the old size into
                // a terminal that has already resized and wraps its rows.
                if !signal.pump(io) {
                    return IoLoopExit::Disconnected;
                }
                // A cooked read echoes what the user types, so the edit line
                // must reach the terminal while the read is still queued.
                paint.paint(io);
                // Ctrl+C decoded while the read waits must reach the process
                // now, or the read would never return.
                io.process_ctrl_events();
            }
            DriverEvent::Disconnected => return IoLoopExit::Disconnected,
            DriverEvent::Failed(status) => return IoLoopExit::Failed(status),
            DriverEvent::Packet(packet) => {
                // A resize that arrived while the loop waited is applied before
                // the request is served, so the paint below uses the new size.
                if !signal.pump(io) {
                    return IoLoopExit::Disconnected;
                }
                let mut receive = ApiMessage::from_packet(Rc::clone(device_comm), packet);
                if let Some(reply) = IoSorter::service_io_operation(api, io, &mut receive) {
                    // `ReleaseMessageBuffers` writes the reply payload first;
                    // the completion follows.
                    reply.release_message_buffers();
                    let _ = reply.complete_io();
                }

                // The request may have changed the screen; give the terminal
                // the result before blocking on the next read.
                paint.paint(io);
                // `GenerateConsoleCtrlEvent` from a client is delivered here,
                // before the loop blocks for the next request.
                io.process_ctrl_events();
                // A DSR/DA the parser answered goes into the client's input
                // stream.
                io.process_vt_replies();
                io.signal_input_available();

                if let Some(success) = io.take_handoff() {
                    return IoLoopExit::HandedOff(success);
                }
                driver.release();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use core::cell::Cell;
    use core::ffi::c_void;
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};

    use host::console_arguments::ConsoleArguments;
    use host::console_information::ConsoleInformation;
    use host::console_setup::{LinkSettings, SettingsSource};
    use host::delegation_config::DelegationPair;
    use host::registry::ConsoleSettings;
    use types::NtStatus;

    use crate::api_sorter::ConsoleApiRoutine;
    use crate::console_abi::condrv::{CdCreateObjectInformation, CdIoComplete, CdIoOperation, CdIoServerInformation};
    use crate::console_abi::conmsgl2::ConsoleCreateScreenBufferMsg;
    use crate::console_object::{ClientObject, ConsoleOutputObject, ScreenBufferFactory};
    use crate::ctrl_event::CtrlEvents;
    use crate::io_dispatchers::IoHostRoutines;
    use crate::process_handle::ConsoleProcessHandle;
    use crate::process_list::ConsoleProcessList;
    use crate::test_device::TestDevice;

    /// A device that serves one malformed request, then disconnects.
    struct ScriptedDevice {
        inner: TestDevice,
        calls: Cell<usize>,
    }

    impl IDeviceComm for ScriptedDevice {
        fn set_server_information(&self, info: &CdIoServerInformation) -> HResult {
            self.inner.set_server_information(info)
        }

        fn read_io(&self, _: Option<&ApiMessage>, message: &mut ApiMessage) -> HResult {
            let call = self.calls.get();
            self.calls.set(call + 1);

            if call == 0 {
                message.packet.descriptor.function = 0xffff_ffff;
                HResult::S_OK
            } else {
                HResult::from_win32(ERROR_PIPE_NOT_CONNECTED)
            }
        }

        fn complete_io(&self, completion: &CdIoComplete) -> HResult {
            self.inner.complete_io(completion)
        }

        fn read_input(&self, operation: &CdIoOperation) -> HResult {
            self.inner.read_input(operation)
        }

        fn write_output(&self, operation: &CdIoOperation) -> HResult {
            self.inner.write_output(operation)
        }

        fn allow_ui_access(&self) -> HResult {
            self.inner.allow_ui_access()
        }

        fn put_handle(&self, handle: *const c_void) -> usize {
            self.inner.put_handle(handle)
        }

        fn get_handle(&self, id: usize) -> *mut c_void {
            self.inner.get_handle(id)
        }

        fn get_server_handle(&self) -> Result<*mut c_void, HResult> {
            self.inner.get_server_handle()
        }
    }

    struct NoSettings;
    impl SettingsSource for NoSettings {
        fn globals(&mut self) -> ConsoleSettings {
            ConsoleSettings::default()
        }
        fn defaults(&mut self) -> ConsoleSettings {
            ConsoleSettings::default()
        }
        fn link(&mut self, _: &str, _: u32) -> Option<LinkSettings> {
            None
        }
        fn for_title(&mut self, _: &str) -> ConsoleSettings {
            ConsoleSettings::default()
        }
    }

    struct NoFactory;
    impl ScreenBufferFactory for NoFactory {
        fn create_screen_buffer(
            &mut self,
            _: &mut ApiMessage,
            _: &CdCreateObjectInformation,
            _: &ConsoleCreateScreenBufferMsg,
        ) -> Result<Rc<ConsoleOutputObject>, NtStatus> {
            Err(NtStatus::UNSUCCESSFUL)
        }
    }

    struct NoHost;
    impl IoHostRoutines for NoHost {
        fn remove_console(&mut self, _: &ConsoleProcessHandle<ClientObject>) -> HResult {
            HResult::S_OK
        }
    }

    struct NoApi;
    impl ApiRoutines for NoApi {
        fn call(&mut self, _: ConsoleApiRoutine, _: &mut ApiMessage) -> (HResult, bool) {
            (HResult::S_OK, false)
        }
    }

    #[test]
    fn the_loop_serves_a_request_then_stops_on_disconnect() {
        let device = Rc::new(ScriptedDevice {
            inner: TestDevice::default(),
            calls: Cell::new(0),
        });
        let dyn_device: Rc<dyn IDeviceComm> = device.clone();

        let processes = Rc::new(RefCell::new(ConsoleProcessList::<ClientObject>::new()));
        let console = Rc::new(RefCell::new(ConsoleInformation::new()));
        let mut settings = NoSettings;
        let mut factory = NoFactory;
        let mut host = NoHost;
        let launch = ConsoleArguments::new("", 0, 0);
        let mut api = NoApi;

        let attached = std::sync::Mutex::new(Vec::new());
        let mut io = ConsoleIo {
            processes: Rc::clone(&processes),
            attached: &attached,
            device_comm: dyn_device.as_ref(),
            settings_source: &mut settings,
            launch: &launch,
            on_desktop: false,
            input_event: core::ptr::null_mut(),
            interactive: true,
            handoff_target: false,
            delegation_pair: DelegationPair::DEFAULT,
            default_terminal_marker_check_required: false,
            console: Rc::clone(&console),
            current_input: None,
            current_output: None,
            ctrl: CtrlEvents::create(),
            images: Rc::new(RefCell::new(Vec::new())),
            replies: Arc::new(Mutex::new(Vec::new())),
            screen_buffers: &mut factory,
            io_host: &mut host,
            handoff: None,
        };

        let exit = run(
            &dyn_device,
            &mut api,
            &mut io,
            &mut NoPaint,
            &mut NoInput,
            &mut NoSignal,
        );

        assert!(matches!(exit, IoLoopExit::Disconnected));
        assert_eq!(device.calls.get(), 2, "one request, then the disconnect");
    }

    /// A source that hands back a fixed sequence of events.
    struct PollingSource {
        events: Vec<DriverEvent>,
        receives: Rc<Cell<usize>>,
    }

    impl DriverSource for PollingSource {
        fn receive(&mut self, _timeout: Option<Duration>) -> DriverEvent {
            self.receives.set(self.receives.get() + 1);
            if self.events.is_empty() {
                DriverEvent::Disconnected
            } else {
                self.events.remove(0)
            }
        }
    }

    /// An input source that counts how many times it was pumped.
    struct CountingInput {
        pumps: Rc<Cell<usize>>,
    }

    impl InputSource for CountingInput {
        fn pump(&mut self, _io: &mut ConsoleIo<'_>) -> bool {
            self.pumps.set(self.pumps.get() + 1);
            true
        }
    }

    #[test]
    fn every_wait_for_the_driver_pumps_the_terminal_first() {
        let device: Rc<dyn IDeviceComm> = Rc::new(TestDevice::default());
        let mut packet = ApiMessagePacket::default();
        packet.descriptor.function = 0xffff_ffff;
        let receives = Rc::new(Cell::new(0));
        let mut driver = PollingSource {
            events: vec![DriverEvent::Timeout, DriverEvent::Timeout, DriverEvent::Packet(packet)],
            receives: Rc::clone(&receives),
        };
        let pumps = Rc::new(Cell::new(0));
        let mut input = CountingInput {
            pumps: Rc::clone(&pumps),
        };

        let processes = Rc::new(RefCell::new(ConsoleProcessList::<ClientObject>::new()));
        let console = Rc::new(RefCell::new(ConsoleInformation::new()));
        let mut settings = NoSettings;
        let mut factory = NoFactory;
        let mut host = NoHost;
        let launch = ConsoleArguments::new("", 0, 0);
        let mut api = NoApi;

        let attached = std::sync::Mutex::new(Vec::new());
        let mut io = ConsoleIo {
            processes: Rc::clone(&processes),
            attached: &attached,
            device_comm: device.as_ref(),
            settings_source: &mut settings,
            launch: &launch,
            on_desktop: false,
            input_event: core::ptr::null_mut(),
            interactive: true,
            handoff_target: false,
            delegation_pair: DelegationPair::DEFAULT,
            default_terminal_marker_check_required: false,
            console: Rc::clone(&console),
            current_input: None,
            current_output: None,
            ctrl: CtrlEvents::create(),
            images: Rc::new(RefCell::new(Vec::new())),
            replies: Arc::new(Mutex::new(Vec::new())),
            screen_buffers: &mut factory,
            io_host: &mut host,
            handoff: None,
        };

        let exit = run_with_driver(
            &device,
            &mut driver,
            &mut api,
            &mut io,
            &mut NoPaint,
            &mut input,
            &mut NoSignal,
        );

        assert!(matches!(exit, IoLoopExit::Disconnected));
        // The events drain, then the source reports the disconnect itself: the
        // loop waits four times (two timeouts, the request, the disconnect).
        assert_eq!(receives.get(), 4, "the driver is polled until it disconnects");
        assert_eq!(
            pumps.get(),
            receives.get(),
            "every wait pumps the terminal's input first, so a client waiting on its input \
             handle sees a keystroke with no read queued"
        );
    }
}
