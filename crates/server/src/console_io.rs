//! `ConsoleIo` — the production [`IoRoutines`] implementation.
//!
//! [`IoSorter`](crate::io_sorter::IoSorter) routes a driver IO by its function
//! code. This bundles the state the routines need — the attached processes, the
//! console, the driver, the settings providers, the launch arguments, the
//! delegation state, the current screen objects and the host routines a
//! disconnect calls — and dispatches each kind to its `IoDispatchers` routine.
//!
//! A delegation handoff is not a reply. `ConsoleHandleConnectionRequest` returns
//! `HandedOff`, and this implementation stores it for the application's IO loop
//! to take with [`ConsoleIo::take_handoff`]. The loop then relays the signal
//! pipe, waits for the client process and exits without answering the connect
//! (ADR 098).
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use core::ffi::c_void;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use host::console_arguments::ConsoleArguments;
use host::console_information::ConsoleInformation;
use host::console_setup::SettingsSource;
use host::delegation_config::DelegationPair;
use types::WaitTerminationReason;
use windows_sys::Win32::System::Threading::{ResetEvent, SetEvent};

use crate::api_message::ApiMessage;
use crate::api_sorter::ApiRoutines;
use crate::console_handoff::{ConnectionRequest, HandoffSuccess};
use crate::console_object::{ClientObject, ConsoleInputObject, ConsoleOutputObject, ScreenBufferFactory};
use crate::ctrl_event::{self, CtrlEvents};
use crate::device_comm::IDeviceComm;
use crate::io_dispatchers;
use crate::io_dispatchers::{ConnectionContext, IoDispatchers, IoHostRoutines};
use crate::io_sorter::{IoReply, IoRoutines};
use crate::process_list::ConsoleProcessList;

/// The console's IO state, implementing upstream's `IoDispatchers` table.
pub struct ConsoleIo<'a> {
    /// The console's attached processes. Shared with the API routines, which
    /// report them through `GetConsoleProcessList`.
    pub processes: Rc<RefCell<ConsoleProcessList<ClientObject>>>,
    /// The attached process ids, shared with the pty. Closing the console sends
    /// `CTRL_CLOSE_EVENT` to these, which is how a shell's descendants are
    /// reaped when the terminal goes away.
    pub attached: &'a std::sync::Mutex<Vec<u32>>,
    /// The driver endpoint the session is served over.
    pub device_comm: &'a dyn IDeviceComm,
    /// The registry and shortcut providers.
    pub settings_source: &'a mut dyn SettingsSource,
    /// The host's launch arguments.
    pub launch: &'a ConsoleArguments,
    /// Whether the host runs on a desktop.
    pub on_desktop: bool,
    /// The console's input-available event.
    pub input_event: *mut c_void,
    /// Whether the session is interactive (`_isInteractiveUserSession`).
    pub interactive: bool,
    /// `globals.handoffTarget`: this process is already another's target.
    pub handoff_target: bool,
    /// The console and terminal a session may delegate to.
    pub delegation_pair: DelegationPair,
    /// `globals.defaultTerminalMarkerCheckRequired`.
    pub default_terminal_marker_check_required: bool,
    /// The console the session serves.
    pub console: Rc<RefCell<ConsoleInformation>>,
    /// The console's current input object, once created.
    pub current_input: Option<Rc<ConsoleInputObject>>,
    /// The console's current output object, once created.
    pub current_output: Option<Rc<ConsoleOutputObject>>,
    /// The Ctrl events the input parser and the API queued, shared with the
    /// host routines and the input dispatch.
    pub ctrl: Rc<RefCell<CtrlEvents>>,
    /// Sequences the terminal must see (images, queries and the working-directory
    /// report) the host split out of the written output, waiting to be forwarded
    /// verbatim to the terminal (ADRs 055, 121).
    pub images: Rc<RefCell<Vec<u8>>>,
    /// Responses (DSR/DA/DECRQSS) the VT parser queued for the client's input stream.
    pub replies: Arc<Mutex<Vec<String>>>,
    /// The factory a `NEW_OUTPUT` create request goes through.
    pub screen_buffers: &'a mut dyn ScreenBufferFactory,
    /// The host routines a disconnect calls.
    pub io_host: &'a mut dyn IoHostRoutines,
    /// The handoff the last connect produced. Start it as `None` and take it
    /// with [`ConsoleIo::take_handoff`]; the connect routine sets it.
    pub handoff: Option<HandoffSuccess>,
}

impl ConsoleIo<'_> {
    /// Takes the delegation handoff the last connect produced, leaving none.
    ///
    /// The caller must not answer that connect: it relays [`HandoffSuccess`]'s
    /// signal pipe, waits for its client process and exits.
    pub fn take_handoff(&mut self) -> Option<HandoffSuccess> {
        self.handoff.take()
    }

    /// Whether a read is queued on the input object.
    pub fn has_pending_read(&self) -> bool {
        self.current_input
            .as_ref()
            .is_some_and(|input| !input.wait_queue().borrow().is_empty())
    }

    /// Drives the client-facing input event to the input buffer's state.
    ///
    /// A blocking read is completed by the input object's wait queue, but a
    /// client may instead wait on the handle and read only once input is
    /// reported (Win32-OpenSSH's stdin thread does this while its session winds
    /// down). The driver learns that input exists through the event the host
    /// registers with `SetServerInformation`.
    ///
    /// The event is manual-reset, as upstream's `hInputEvent` is: it stays
    /// signaled while a record is waiting, so every waiter sees it, and it is
    /// cleared once the buffer empties (upstream's `_wakeupReadersImpl`). An
    /// auto-reset event woke only one waiter per signal, so a second waiter —
    /// another stdin thread, or the driver's own wait — could miss a keystroke
    /// until the next one arrived.
    pub fn signal_input_available(&self) {
        if self.input_event.is_null() {
            return;
        }
        // No input object means no input: leave the event clear.
        let empty = self
            .current_input
            .as_ref()
            .is_none_or(|input| input.buffer().borrow().is_empty());
        // SAFETY: the event is created by the host and stays live for the
        // console's life; the driver is the only other user.
        unsafe {
            if empty {
                ResetEvent(self.input_event);
            } else {
                SetEvent(self.input_event);
            }
        }
    }

    /// Raises the Ctrl events the input parser and the API queued.
    ///
    /// `ProcessCtrlEvents`: each request is delivered to every process in its
    /// group through CSRSS, the queued read is woken with the matching reason,
    /// and a Ctrl+Break empties the input buffer first, as upstream does.
    pub fn process_ctrl_events(&mut self) {
        let requests = self.ctrl.borrow_mut().take();
        for request in requests {
            let ctrl_close = request.event == ctrl_event::CTRL_CLOSE_EVENT;
            let records = self
                .processes
                .borrow_mut()
                .get_termination_records_by_group_id(request.limiting_process_id, ctrl_close);
            let flags = ctrl_event::ctrl_flag(request.event);
            for record in &records {
                ctrl_event::end_task(record.process_id, request.event, flags);
            }

            let Some(input) = self.current_input.as_ref() else {
                continue;
            };
            if request.event == ctrl_event::CTRL_BREAK_EVENT {
                input.buffer().borrow_mut().flush();
            }
            let reason = match request.event {
                ctrl_event::CTRL_C_EVENT => WaitTerminationReason::CTRL_C,
                ctrl_event::CTRL_BREAK_EVENT => WaitTerminationReason::CTRL_BREAK,
                _ => WaitTerminationReason::empty(),
            };
            if !reason.is_empty() {
                input.wait_queue().borrow_mut().notify_waiters_with(true, reason);
            }
        }
    }

    /// Hands the VT parser's responses (DSR/DA) to the client's input stream.
    ///
    /// Upstream's `ReturnResponse` appends to the active input buffer; the
    /// client reads them like any other input.
    pub fn process_vt_replies(&mut self) {
        let replies: Vec<String> = {
            let mut queue = self.replies.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if queue.is_empty() {
                return;
            }
            queue.drain(..).collect()
        };
        let Some(input) = self.current_input.as_ref() else {
            return;
        };
        {
            let mut buffer = input.buffer().borrow_mut();
            for reply in &replies {
                buffer.write_text(reply);
            }
        }
        input.wait_queue().borrow_mut().notify_waiters(false);
    }
}

impl IoRoutines for ConsoleIo<'_> {
    fn console_dispatch_request<'message>(
        &mut self,
        api: &mut dyn ApiRoutines,
        message: &'message mut ApiMessage,
    ) -> IoReply<'message> {
        IoDispatchers::console_dispatch_request(api, message)
    }

    fn console_handle_connection_request<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message> {
        let mut console = self.console.borrow_mut();
        let mut context = ConnectionContext {
            processes: &self.processes,
            device_comm: self.device_comm,
            settings_source: &mut *self.settings_source,
            launch: self.launch,
            on_desktop: self.on_desktop,
            input_event: self.input_event,
            interactive: self.interactive,
            handoff_target: self.handoff_target,
            delegation_pair: self.delegation_pair,
            default_terminal_marker_check_required: self.default_terminal_marker_check_required,
            current_input: self.current_input.as_ref(),
            current_output: self.current_output.as_ref(),
            console: &mut console,
        };

        match io_dispatchers::console_handle_connection_request(&mut context, message) {
            ConnectionRequest::Served { message, input, output } => {
                // The connect created the console's current screen objects; keep
                // them so `ConsoleCreateObject` can hand out handles to them.
                if let Some(input) = input {
                    self.current_input = Some(input);
                }
                if let Some(output) = output {
                    self.current_output = Some(output);
                }
                // The pty's close path reports these ids when it tears the
                // console down (upstream's `SendCloseEvent`).
                *self.attached.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                    self.processes.borrow().process_ids();
                Some(message)
            }
            ConnectionRequest::HandedOff(success) => {
                // `attempt_handoff` may have fallen back to conhost; keep the
                // updated delegation state for the next connect.
                self.delegation_pair = context.delegation_pair;
                self.default_terminal_marker_check_required = context.default_terminal_marker_check_required;
                self.handoff = Some(success);
                None
            }
        }
    }

    fn console_client_disconnect_routine<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message> {
        // Upstream's `RemoveConsole` frees the process data; the UI routine sees
        // it first, because freeing drops the handle the message points at.
        let process_id = message
            .get_process_handle::<ClientObject>()
            // SAFETY: the driver keeps the process pointer alive until the client
            // disconnects, and this request is that disconnect.
            .map(|process| unsafe { process.as_ref() }.process_id);

        let reply = io_dispatchers::console_client_disconnect_routine(&mut *self.io_host, message);

        if let Some(process_id) = process_id {
            let freed = self.processes.borrow_mut().free_process_data(process_id);
            if freed {
                *self.attached.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                    self.processes.borrow().process_ids();
            }
        }
        Some(reply)
    }

    fn console_create_object<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message> {
        IoDispatchers::console_create_object(
            message,
            self.current_input.as_ref(),
            self.current_output.as_ref(),
            &mut *self.screen_buffers,
        )
    }

    fn console_close_object<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message> {
        Some(IoDispatchers::console_close_object(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use host::console_setup::LinkSettings;
    use host::registry::ConsoleSettings;
    use types::{HResult, NtStatus};

    use crate::console_abi::condrv::{CONSOLE_IO_CLOSE_OBJECT, CdCreateObjectInformation};
    use crate::console_abi::conmsgl2::ConsoleCreateScreenBufferMsg;
    use crate::process_handle::ConsoleProcessHandle;
    use crate::test_device::TestDevice;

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

    #[test]
    fn a_fresh_console_io_has_no_handoff_and_closes_a_null_object() {
        let device = Rc::new(TestDevice::default());
        let processes = Rc::new(RefCell::new(ConsoleProcessList::<ClientObject>::new()));
        let console = Rc::new(RefCell::new(ConsoleInformation::new()));
        let mut settings = NoSettings;
        let mut factory = NoFactory;
        let mut host = NoHost;
        let launch = ConsoleArguments::new("", 0, 0);
        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.function = CONSOLE_IO_CLOSE_OBJECT;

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

        assert!(io.take_handoff().is_none());

        let reply = io.console_close_object(&mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
    }

    #[test]
    fn the_input_event_is_level_triggered_and_clears_when_the_buffer_empties() {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

        use host::input_buffer::InputBuffer;
        use types::{InputRecord, KeyEventRecord};
        use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

        // SAFETY: a manual-reset event, initially unsignaled, owned here.
        let raw: HANDLE = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert!(!raw.is_null(), "the event is created");
        // SAFETY: the handle came from `CreateEventW` and is owned here.
        let event = unsafe { OwnedHandle::from_raw_handle(raw) };

        let buffer = Rc::new(RefCell::new(InputBuffer::new()));
        let input = ConsoleInputObject::create(Rc::clone(&buffer));

        let device = Rc::new(TestDevice::default());
        let processes = Rc::new(RefCell::new(ConsoleProcessList::<ClientObject>::new()));
        let console = Rc::new(RefCell::new(ConsoleInformation::new()));
        let mut settings = NoSettings;
        let mut factory = NoFactory;
        let mut host = NoHost;
        let launch = ConsoleArguments::new("", 0, 0);
        let attached = std::sync::Mutex::new(Vec::new());
        let io = ConsoleIo {
            processes: Rc::clone(&processes),
            attached: &attached,
            device_comm: device.as_ref(),
            settings_source: &mut settings,
            launch: &launch,
            on_desktop: false,
            input_event: event.as_raw_handle(),
            interactive: true,
            handoff_target: false,
            delegation_pair: DelegationPair::DEFAULT,
            default_terminal_marker_check_required: false,
            console: Rc::clone(&console),
            current_input: Some(input),
            current_output: None,
            ctrl: CtrlEvents::create(),
            images: Rc::new(RefCell::new(Vec::new())),
            replies: Arc::new(Mutex::new(Vec::new())),
            screen_buffers: &mut factory,
            io_host: &mut host,
            handoff: None,
        };

        // SAFETY: the event is live for the test.
        let signaled = |handle: HANDLE| unsafe { WaitForSingleObject(handle, 0) } == WAIT_OBJECT_0;

        // An empty buffer leaves it clear.
        io.signal_input_available();
        assert!(!signaled(event.as_raw_handle()));

        // A record sets it, and a manual-reset event stays set for every waiter.
        buffer
            .borrow_mut()
            .write_events([InputRecord::Key(KeyEventRecord::pressed('a'))]);
        io.signal_input_available();
        assert!(signaled(event.as_raw_handle()));
        assert!(
            signaled(event.as_raw_handle()),
            "a manual-reset event wakes every waiter"
        );

        // Draining the buffer clears it again.
        buffer.borrow_mut().flush();
        io.signal_input_available();
        assert!(!signaled(event.as_raw_handle()));
    }
}
