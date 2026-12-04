//! `IoDispatchers` — the routines that serve a driver IO.
//!
//! Ported from `src/server/IoDispatchers.h` and `IoDispatchers.cpp`, in this
//! slice:
//!
//! - `ConsoleDispatchRequest`, which hands a user-defined IO to
//!   [`ApiSorter`];
//! - `ConsoleCloseObject`, which reclaims the object handle the driver carried;
//! - `ConsoleCreateObject`, which resolves the requested object and hands its
//!   handle to the driver;
//! - `ConsoleHandleConnectionRequest`, which reads the connect message, builds
//!   the console and replies with its handles;
//! - `_shouldAttemptHandoff`, the pure predicate that decides whether a
//!   connection may be delegated before the console is built.
//!
//! The COM handoff itself and the accessibility notifier are not ported: the
//! first needs `IConsoleHandoff` and pipe duplication, the second
//! `NotifyWinEvent`.

use types::{HResult, NtStatus};

#[cfg(all(windows, feature = "conhost"))]
use core::ffi::c_void;

use crate::api_message::ApiMessage;
use crate::api_sorter::{ApiRoutines, ApiSorter};
#[cfg(all(windows, feature = "conhost"))]
use crate::console_abi::condrv::CdConnectionInformation;
use crate::console_abi::condrv::{
    CD_IO_OBJECT_TYPE_CURRENT_INPUT, CD_IO_OBJECT_TYPE_CURRENT_OUTPUT, CD_IO_OBJECT_TYPE_GENERIC,
    CD_IO_OBJECT_TYPE_NEW_OUTPUT,
};
use crate::console_connection::ConsoleApiConnectInfo;
#[cfg(all(windows, feature = "conhost"))]
use crate::console_connection::{console_initialize_connect_info, create_console_connection};
#[cfg(all(windows, feature = "conhost"))]
use crate::console_handoff::{ConnectionRequest, attempt_handoff};
use crate::console_object::{ClientObject, ConsoleInputObject, ConsoleOutputObject, ScreenBufferFactory};
#[cfg(all(windows, feature = "conhost"))]
use crate::device_comm::IDeviceComm;
use crate::io_sorter::IoReply;
use crate::object_handle::{ConsoleHandleData, GENERIC_READ, GENERIC_WRITE};
#[cfg(all(windows, feature = "conhost"))]
use crate::process_handle::ConsoleProcessHandle;
#[cfg(all(windows, feature = "conhost"))]
use crate::process_list::ConsoleProcessList;
use host::console_arguments::ConsoleArguments;
use host::console_information::{ConsoleFlags, ConsoleInformation};
#[cfg(all(windows, feature = "conhost"))]
use host::console_setup::{SettingsSource, set_up_console_settings};
#[cfg(all(windows, feature = "conhost"))]
use host::delegation_config::DelegationPair;
use host::settings::STARTF_USESHOWWINDOW;
#[cfg(all(windows, feature = "conhost"))]
use host::settings::Settings;

/// `IoDispatchers`.
pub struct IoDispatchers;

impl IoDispatchers {
    /// `ConsoleDispatchRequest`. A user-defined IO carries a console API
    /// request, so it goes to the sorter unchanged.
    pub fn console_dispatch_request<'message>(
        api: &mut dyn ApiRoutines,
        message: &'message mut ApiMessage,
    ) -> IoReply<'message> {
        ApiSorter::console_dispatch_request(api, message)
    }

    /// `ConsoleCloseObject`. Drops the object the message names.
    ///
    /// A null handle is not an error: upstream's `delete nullptr` does nothing,
    /// and the reply is the same either way.
    pub fn console_close_object(message: &mut ApiMessage) -> &mut ApiMessage {
        if let Some(handle) = message.get_object_handle::<ClientObject>() {
            // SAFETY: the driver carries the pointer this process created and
            // hands it back exactly once, here; `from_raw` takes that ownership
            // again.
            let handle = unsafe { ConsoleHandleData::from_raw(handle.as_ptr()) };
            handle.release_object_count();
            drop(handle);
        }

        message.set_reply_status(NtStatus::SUCCESS);
        message
    }

    /// `ConsoleCreateObject`. Resolves the requested object, allocates a handle
    /// on it and hands the handle to the driver.
    ///
    /// Returns `None` when the handle was transferred, and the message when the
    /// request failed, so the caller completes it with the status set.
    pub fn console_create_object<'message>(
        message: &'message mut ApiMessage,
        current_input: Option<&std::rc::Rc<ConsoleInputObject>>,
        current_output: Option<&std::rc::Rc<ConsoleOutputObject>>,
        screen_buffers: &mut dyn ScreenBufferFactory,
    ) -> IoReply<'message> {
        let create = message.create_object();
        let object_type = resolve_object_type(create.object_type, create.desired_access);
        message.create_object_mut().object_type = object_type;

        let allocated: Result<ConsoleHandleData<ClientObject>, NtStatus> = match object_type {
            CD_IO_OBJECT_TYPE_CURRENT_INPUT => {
                current_input.map_or(Err(NtStatus::from_hresult(HResult::E_HANDLE)), |object| {
                    object
                        .allocate_io_handle(create.desired_access, create.share_mode)
                        .map_err(NtStatus::from_hresult)
                })
            }
            CD_IO_OBJECT_TYPE_CURRENT_OUTPUT => {
                current_output.map_or(Err(NtStatus::from_hresult(HResult::E_HANDLE)), |object| {
                    object
                        .allocate_io_handle(create.desired_access, create.share_mode)
                        .map_err(NtStatus::from_hresult)
                })
            }
            CD_IO_OBJECT_TYPE_NEW_OUTPUT => {
                let screen_buffer = message.create_screen_buffer();
                screen_buffers
                    .create_screen_buffer(message, &create, &screen_buffer)
                    .and_then(|object| {
                        object
                            .allocate_io_handle(create.desired_access, create.share_mode)
                            .map_err(NtStatus::from_hresult)
                    })
            }
            _ => Err(NtStatus::INVALID_PARAMETER),
        };

        let handle = match allocated {
            Ok(handle) => handle,
            Err(status) => {
                message.set_reply_status(status);
                return Some(message);
            }
        };

        let raw = handle.into_raw();
        let id = message.put_handle(raw.cast());
        message.set_reply_status(NtStatus::SUCCESS);
        message.set_reply_information(id);

        if message.complete_io().is_success() {
            // The driver owns the handle; the close routine reclaims it.
        } else {
            // SAFETY: the completion failed, so the driver never received the
            // pointer; reclaim it exactly once.
            let handle = unsafe { ConsoleHandleData::from_raw(raw) };
            handle.release_object_count();
            drop(handle);
        }

        None
    }
}

/// The global state `_shouldAttemptHandoff` reads: the host's launch arguments,
/// whether this process already received a handoff, and whether the session is
/// interactive.
#[derive(Debug, Clone, Copy)]
pub struct HandoffContext<'a> {
    /// The host's launch arguments.
    pub launch: &'a ConsoleArguments,
    /// `globals.handoffTarget`: this process is already another's handoff target.
    pub handoff_target: bool,
    /// `_isInteractiveUserSession()`: the session has an interactive desktop.
    pub interactive: bool,
}

// `SW_*` from `winuser.h`: the show-window values that hide or minimize a window.
const SW_HIDE: u32 = 0;
const SW_SHOWMINIMIZED: u32 = 2;
const SW_MINIMIZE: u32 = 6;
const SW_SHOWMINNOACTIVE: u32 = 7;
const SW_FORCEMINIMIZE: u32 = 11;

/// `_shouldAttemptHandoff`. Decides, before the console is built, whether this
/// connection may be handed to a delegation target.
///
/// A process already acting as a handoff target never chains to another; an
/// initialized console, an attach rather than a create, `-ForceNoHandoff`, a
/// self-hosted server handle or a headless (ConPTY) launch all decline, as do
/// non-interactive sessions and connections that do not deserve a visible
/// window. An explicit show-window value that hides or minimizes also declines.
///
/// Upstream guards this with `TIL_FEATURE_ATTEMPTHANDOFF_ENABLED` and returns
/// `false` when it is off; the flag's Windows-only nature belongs at the call
/// site, so this predicate is the enabled logic and stays testable everywhere.
pub fn should_attempt_handoff(
    context: &HandoffContext<'_>,
    console: &ConsoleInformation,
    connect: &ConsoleApiConnectInfo,
) -> bool {
    // If we are already a target for another handoff, do not chain.
    if context.handoff_target {
        return false;
    }

    // This console is already initialized; do not hand off to another one.
    if console.flags().contains(ConsoleFlags::INITIALIZED) {
        return false;
    }

    // An `AttachConsole`, not a console this client started: `ConsoleApp` is
    // false for attach.
    if !connect.console_app {
        return false;
    }

    // The host was started with an argument that blocks handoff.
    if context.launch.force_no_handoff() {
        return false;
    }

    // Someone double-clicked the host or launched a child through it; host the
    // console here and do not hand off.
    if context.launch.should_create_server_handle() {
        return false;
    }

    // A pty session never hands off.
    if context.launch.is_headless() {
        return false;
    }

    // Service desktops and non-interactive sessions have no terminal installed
    // and must not be broken by one.
    if !context.interactive {
        return false;
    }

    // `ConsoleConnectionDeservesVisibleWindow` is `WindowVisible && (onDesktop ||
    // !headless)`. A headless launch has already returned above, so the
    // parenthesized term is always true here and only `WindowVisible` remains.
    if !connect.window_visible {
        return false;
    }

    // An explicit show-window value that hides or minimizes declines; every
    // other value (show, maximize, restore, ...) falls through to `true`.
    if connect.console_info.startup_flags() & STARTF_USESHOWWINDOW != 0
        && is_hidden_show_window(connect.console_info.show_window())
    {
        return false;
    }

    true
}

/// Whether a `SW_*` show-window value hides or minimizes the window.
fn is_hidden_show_window(value: u32) -> bool {
    matches!(
        value,
        SW_HIDE | SW_SHOWMINIMIZED | SW_MINIMIZE | SW_SHOWMINNOACTIVE | SW_FORCEMINIMIZE
    )
}

/// The host routines the IO dispatchers call: the console state an attached
/// process leaves behind.
#[cfg(all(windows, feature = "conhost"))]
pub trait IoHostRoutines {
    /// `RemoveConsole`: frees the process's command history and its process-data
    /// record, and recomputes the window's owner when the root process leaves.
    fn remove_console(&mut self, process: &ConsoleProcessHandle<ClientObject>) -> HResult;
}

/// `ConsoleClientDisconnectRoutine`. Upstream also tells the accessibility
/// notifier and the ETW trace; neither exists in this port, and a failed
/// removal is logged there, not reported.
#[cfg(all(windows, feature = "conhost"))]
pub fn console_client_disconnect_routine<'message>(
    routines: &mut dyn IoHostRoutines,
    message: &'message mut ApiMessage,
) -> &'message mut ApiMessage {
    let Some(process) = message.get_process_handle::<ClientObject>() else {
        message.set_reply_status(NtStatus::from_hresult(HResult::E_HANDLE));
        return message;
    };
    // SAFETY: the driver holds the process pointer until the client disconnects.
    let process = unsafe { &*process.as_ptr() };

    let _ = routines.remove_console(process);

    message.set_reply_status(NtStatus::SUCCESS);
    message
}

/// The console state `ConsoleHandleConnectionRequest` reaches upstream through
/// the globals: the attached processes, the driver, the settings providers and
/// the console itself.
#[cfg(all(windows, feature = "conhost"))]
pub struct ConnectionContext<'a> {
    /// The console's attached processes.
    pub processes: &'a std::rc::Rc<std::cell::RefCell<ConsoleProcessList<ClientObject>>>,
    /// The driver endpoint the connection information is exchanged through.
    pub device_comm: &'a dyn IDeviceComm,
    /// The registry and shortcut providers.
    pub settings_source: &'a mut dyn SettingsSource,
    /// The host's launch arguments.
    pub launch: &'a ConsoleArguments,
    /// Whether the host runs on a desktop.
    pub on_desktop: bool,
    /// The console's input-available event, passed to a delegation target.
    pub input_event: *mut c_void,
    /// Whether the session is interactive (`_isInteractiveUserSession`).
    pub interactive: bool,
    /// `globals.handoffTarget`: this process is already another's target.
    pub handoff_target: bool,
    /// The console and terminal a session may delegate to.
    pub delegation_pair: DelegationPair,
    /// `globals.defaultTerminalMarkerCheckRequired`.
    pub default_terminal_marker_check_required: bool,
    /// The console's current input object, once a client has connected. A later
    /// client attaches to these, as upstream reuses `gci.pInputBuffer` and the
    /// active output buffer instead of creating a second console.
    pub current_input: Option<&'a std::rc::Rc<ConsoleInputObject>>,
    /// The console's current output object, once a client has connected.
    pub current_output: Option<&'a std::rc::Rc<ConsoleOutputObject>>,
    /// The console being created.
    pub console: &'a mut ConsoleInformation,
}

/// `ConsoleHandleConnectionRequest`. Hands the session to its delegation target
/// when one applies, otherwise reads the connect message, runs the settings
/// pipeline, creates the console and writes the connection information into the
/// reply.
#[cfg(all(windows, feature = "conhost"))]
pub fn console_handle_connection_request<'message>(
    context: &mut ConnectionContext<'_>,
    message: &'message mut ApiMessage,
) -> ConnectionRequest<'message> {
    let info = match console_initialize_connect_info(message) {
        Ok(info) => info,
        Err(status) => {
            message.set_reply_status(status);
            return ConnectionRequest::Served {
                message,
                input: None,
                output: None,
            };
        }
    };

    let handoff_context = HandoffContext {
        launch: context.launch,
        handoff_target: context.handoff_target,
        interactive: context.interactive,
    };
    if let Some(success) = attempt_handoff(
        &handoff_context,
        context.console,
        &info,
        context.input_event,
        context.device_comm,
        &mut context.delegation_pair,
        &mut context.default_terminal_marker_check_required,
        message,
    ) {
        return ConnectionRequest::HandedOff(success);
    }

    let mut title = decode_title(&info);
    let mut settings = Settings::new();
    set_up_console_settings(
        &mut settings,
        &info.console_info,
        context.launch,
        context.on_desktop,
        context.launch.in_conpty_mode(),
        context.settings_source,
        &mut title,
    );

    let process_id = u32::try_from(message.packet.descriptor.process).unwrap_or(u32::MAX);
    let thread_id = u32::try_from(message.packet.descriptor.object).unwrap_or(u32::MAX);

    let connection = match create_console_connection(
        context.processes,
        context.device_comm,
        &info,
        process_id,
        thread_id,
        &title,
        &settings,
        context.current_input,
        context.current_output,
        context.console,
    ) {
        Ok(connection) => connection,
        Err(status) => {
            message.set_reply_status(status);
            return ConnectionRequest::Served {
                message,
                input: None,
                output: None,
            };
        }
    };

    let message = write_connection_information(message, &connection.information);
    ConnectionRequest::Served {
        message,
        input: Some(connection.input),
        output: Some(connection.output),
    }
}

/// The title the connect message carries, as a string.
#[cfg(all(windows, feature = "conhost"))]
fn decode_title(info: &ConsoleApiConnectInfo) -> String {
    let units = (usize::try_from(info.title_length).unwrap_or(usize::MAX) / 2).min(info.title.len());
    String::from_utf16_lossy(&info.title[..units])
}

/// Writes the connection information into the reply. Upstream hands the same
/// bytes to `CompleteIo` from the stack; the port's completion carries the
/// message's output buffer.
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
fn write_connection_information<'message>(
    message: &'message mut ApiMessage,
    information: &CdConnectionInformation,
) -> &'message mut ApiMessage {
    let size = core::mem::size_of::<CdConnectionInformation>();
    let buffer = match message.get_output_buffer() {
        Ok(buffer) => buffer,
        Err(status) => {
            message.set_reply_status(NtStatus::from_hresult(status));
            return message;
        }
    };
    if buffer.len() < size {
        message.set_reply_status(NtStatus::BUFFER_TOO_SMALL);
        return message;
    }

    // SAFETY: `CdConnectionInformation` is `repr(C)` and holds only pointer-sized
    // integers, so every byte of it is initialized.
    let bytes =
        unsafe { core::slice::from_raw_parts((information as *const CdConnectionInformation).cast::<u8>(), size) };
    buffer[..size].copy_from_slice(bytes);

    message.set_reply_information(size);
    message.set_reply_status(NtStatus::SUCCESS);
    message
}

/// `CD_IO_OBJECT_TYPE_GENERIC` resolved through the requested access, as
/// upstream does before it switches on the type.
const fn resolve_object_type(object_type: u32, desired_access: u32) -> u32 {
    if object_type != CD_IO_OBJECT_TYPE_GENERIC {
        return object_type;
    }

    let access = desired_access & (GENERIC_READ | GENERIC_WRITE);
    if access == GENERIC_READ {
        CD_IO_OBJECT_TYPE_CURRENT_INPUT
    } else if access == GENERIC_WRITE {
        CD_IO_OBJECT_TYPE_CURRENT_OUTPUT
    } else {
        object_type
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use core::cell::Cell;
    use std::rc::Rc;

    use crate::console_abi::condrv::{CdCreateObjectInformation, CdIoDescriptor};
    use crate::console_abi::conmsgl2::ConsoleCreateScreenBufferMsg;
    use crate::device_comm::IDeviceComm;
    use crate::test_device::TestDevice;

    #[test]
    fn closing_a_null_handle_succeeds() {
        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.object = 0;

        let _ = IoDispatchers::console_close_object(&mut message);

        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
    }

    #[test]
    fn a_user_io_is_dispatched_by_the_api_sorter() {
        use crate::api_sorter::ConsoleApiRoutine;
        use types::HResult;

        struct NoRoutines;
        impl ApiRoutines for NoRoutines {
            fn call(&mut self, _: ConsoleApiRoutine, _: &mut ApiMessage) -> (HResult, bool) {
                (HResult::S_OK, false)
            }
        }

        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor = CdIoDescriptor::default();
        message.header_mut().api_number = 0;

        let reply = IoDispatchers::console_dispatch_request(&mut NoRoutines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::ILLEGAL_FUNCTION);
    }

    use crate::console_abi::condrv::CD_IO_OBJECT_TYPE_NEW_OUTPUT;
    use crate::console_object::{ClientObject, ConsoleInputObject, ConsoleOutputObject, ScreenBufferFactory};
    use crate::object_handle::{FILE_SHARE_READ, FILE_SHARE_WRITE, GENERIC_READ, GENERIC_WRITE};
    use host::input_buffer::InputBuffer;
    use host::screen_info::ScreenInformation;
    use std::cell::RefCell;

    fn input() -> Rc<ConsoleInputObject> {
        ConsoleInputObject::create(Rc::new(RefCell::new(InputBuffer::new())))
    }

    fn output() -> Rc<ConsoleOutputObject> {
        ConsoleOutputObject::create(Rc::new(RefCell::new(ScreenInformation::new(
            80,
            25,
            0,
            types::TextAttribute::default(),
            types::TextAttribute::default(),
        ))))
    }

    struct NoFactory;

    impl ScreenBufferFactory for NoFactory {
        fn create_screen_buffer(
            &mut self,
            _: &mut ApiMessage,
            _: &CdCreateObjectInformation,
            _: &ConsoleCreateScreenBufferMsg,
        ) -> Result<Rc<ConsoleOutputObject>, NtStatus> {
            panic!("the request does not create a screen buffer");
        }
    }

    struct ReturningFactory {
        object: Rc<ConsoleOutputObject>,
        called: Rc<Cell<bool>>,
    }

    impl ScreenBufferFactory for ReturningFactory {
        fn create_screen_buffer(
            &mut self,
            _: &mut ApiMessage,
            _: &CdCreateObjectInformation,
            _: &ConsoleCreateScreenBufferMsg,
        ) -> Result<Rc<ConsoleOutputObject>, NtStatus> {
            self.called.set(true);
            Ok(Rc::clone(&self.object))
        }
    }

    fn create_message(device: &Rc<TestDevice>, object_type: u32, access: u32, share: u32) -> ApiMessage {
        let mut message = ApiMessage::new(device.clone());
        let create = message.create_object_mut();
        create.object_type = object_type;
        create.desired_access = access;
        create.share_mode = share;
        message
    }

    fn reclaim(device: &TestDevice, id: usize) {
        let pointer = device.get_handle(id) as *mut ConsoleHandleData<ClientObject>;
        // SAFETY: the driver's handle is reclaimed exactly once, as the close
        // routine would.
        let handle = unsafe { ConsoleHandleData::from_raw(pointer) };
        handle.release_object_count();
        drop(handle);
    }

    #[test]
    fn a_generic_read_create_allocates_an_input_handle() {
        let device = Rc::new(TestDevice::default());
        let input = input();
        let mut message = create_message(&device, CD_IO_OBJECT_TYPE_GENERIC, GENERIC_READ, FILE_SHARE_READ);
        let mut factory = NoFactory;

        let reply = IoDispatchers::console_create_object(&mut message, Some(&input), None, &mut factory);

        assert!(reply.is_none());
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
        assert_eq!(input.header().borrow().open_count(), 1);

        let id = message.complete.io_status.information;
        assert_ne!(id, 0);
        reclaim(&device, id);
        assert_eq!(input.header().borrow().open_count(), 0);
    }

    #[test]
    fn a_generic_write_create_allocates_an_output_handle() {
        let device = Rc::new(TestDevice::default());
        let output = output();
        let mut message = create_message(&device, CD_IO_OBJECT_TYPE_GENERIC, GENERIC_WRITE, FILE_SHARE_WRITE);
        let mut factory = NoFactory;

        let reply = IoDispatchers::console_create_object(&mut message, None, Some(&output), &mut factory);

        assert!(reply.is_none());
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
        assert_eq!(output.header().borrow().open_count(), 1);
        reclaim(&device, message.complete.io_status.information);
        assert_eq!(output.header().borrow().open_count(), 0);
    }

    #[test]
    fn a_new_output_create_asks_the_factory() {
        let device = Rc::new(TestDevice::default());
        let new_output = output();
        let called = Rc::new(Cell::new(false));
        let mut factory = ReturningFactory {
            object: Rc::clone(&new_output),
            called: Rc::clone(&called),
        };
        let mut message = create_message(&device, CD_IO_OBJECT_TYPE_NEW_OUTPUT, GENERIC_WRITE, FILE_SHARE_WRITE);

        let reply = IoDispatchers::console_create_object(&mut message, None, None, &mut factory);

        assert!(reply.is_none());
        assert!(called.get());
        assert_eq!(new_output.header().borrow().open_count(), 1);
        reclaim(&device, message.complete.io_status.information);
        assert_eq!(new_output.header().borrow().open_count(), 0);
    }

    #[test]
    fn an_unknown_object_type_is_invalid() {
        let device = Rc::new(TestDevice::default());
        let mut message = create_message(&device, 9, GENERIC_READ, FILE_SHARE_READ);
        let mut factory = NoFactory;

        let reply = IoDispatchers::console_create_object(&mut message, None, None, &mut factory);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::INVALID_PARAMETER);
    }

    #[test]
    fn a_missing_object_is_a_handle_error() {
        let device = Rc::new(TestDevice::default());
        let mut message = create_message(&device, CD_IO_OBJECT_TYPE_GENERIC, GENERIC_READ, FILE_SHARE_READ);
        let mut factory = NoFactory;

        let reply = IoDispatchers::console_create_object(&mut message, None, None, &mut factory);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::from_hresult(HResult::E_HANDLE));
    }

    #[test]
    fn a_sharing_violation_fails_the_create() {
        let device = Rc::new(TestDevice::default());
        let input = input();
        let mut factory = NoFactory;
        let mut first = create_message(&device, CD_IO_OBJECT_TYPE_GENERIC, GENERIC_READ, 0);
        let reply = IoDispatchers::console_create_object(&mut first, Some(&input), None, &mut factory);
        assert!(reply.is_none());

        let mut second = create_message(&device, CD_IO_OBJECT_TYPE_GENERIC, GENERIC_READ, 0);
        let reply = IoDispatchers::console_create_object(&mut second, Some(&input), None, &mut factory);

        assert!(reply.is_some());
        assert_eq!(second.reply_status(), NtStatus::from_hresult(HResult::from_win32(32)));

        reclaim(&device, first.complete.io_status.information);
    }

    #[test]
    fn closing_an_object_handle_releases_its_count() {
        let device = Rc::new(TestDevice::default());
        let input = input();
        let Ok(handle) = input.allocate_io_handle(GENERIC_READ, FILE_SHARE_READ) else {
            panic!("the object has no other handles");
        };
        let raw = handle.into_raw();
        let id = device.put_handle(raw.cast());
        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.object = id;

        let _ = IoDispatchers::console_close_object(&mut message);

        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
        assert_eq!(input.header().borrow().open_count(), 0);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[derive(Default)]
    struct RecordingHost {
        removed: Option<u32>,
        status: HResult,
    }

    #[cfg(all(windows, feature = "conhost"))]
    impl IoHostRoutines for RecordingHost {
        fn remove_console(&mut self, process: &ConsoleProcessHandle<ClientObject>) -> HResult {
            self.removed = Some(process.process_id);
            self.status
        }
    }

    #[cfg(all(windows, feature = "conhost"))]
    fn process_message(
        process_id: Option<u32>,
    ) -> (Rc<TestDevice>, ApiMessage, *mut ConsoleProcessHandle<ClientObject>) {
        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device.clone());

        let pointer = match process_id {
            Some(process_id) => {
                let process: ConsoleProcessHandle<ClientObject> = ConsoleProcessHandle::new(process_id, 1, 1);
                let pointer = Box::into_raw(Box::new(process));
                message.packet.descriptor.process = device.put_handle(pointer.cast());
                pointer
            }
            None => core::ptr::null_mut(),
        };

        (device, message, pointer)
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_disconnect_removes_the_process() {
        let (_device, mut message, pointer) = process_message(Some(44));
        let mut host = RecordingHost::default();

        let _ = console_client_disconnect_routine(&mut host, &mut message);

        assert_eq!(host.removed, Some(44));
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);

        // SAFETY: leaked into the device above and reclaimed once here.
        drop(unsafe { Box::from_raw(pointer) });
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_failed_removal_still_reports_success() {
        let (_device, mut message, pointer) = process_message(Some(44));
        let mut host = RecordingHost {
            status: HResult::E_FAIL,
            ..RecordingHost::default()
        };

        let _ = console_client_disconnect_routine(&mut host, &mut message);

        assert_eq!(host.removed, Some(44));
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);

        // SAFETY: leaked into the device above and reclaimed once here.
        drop(unsafe { Box::from_raw(pointer) });
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_disconnect_without_a_process_is_a_handle_error() {
        let (_device, mut message, _) = process_message(None);
        let mut host = RecordingHost::default();

        let _ = console_client_disconnect_routine(&mut host, &mut message);

        assert_eq!(host.removed, None);
        assert_eq!(message.reply_status(), NtStatus::from_hresult(HResult::E_HANDLE));
    }

    #[cfg(all(windows, feature = "conhost"))]
    use crate::console_abi::conmsgl1::{ConsoleServerMsg, Coord, MAX_PATH};

    #[cfg(all(windows, feature = "conhost"))]
    use core::mem::size_of;

    #[cfg(all(windows, feature = "conhost"))]
    struct NoSettings;

    #[cfg(all(windows, feature = "conhost"))]
    impl SettingsSource for NoSettings {
        fn globals(&mut self) -> host::registry::ConsoleSettings {
            host::registry::ConsoleSettings::default()
        }

        fn defaults(&mut self) -> host::registry::ConsoleSettings {
            host::registry::ConsoleSettings::default()
        }

        fn link(&mut self, _: &str, _: u32) -> Option<host::console_setup::LinkSettings> {
            None
        }

        fn for_title(&mut self, _: &str) -> host::registry::ConsoleSettings {
            host::registry::ConsoleSettings::default()
        }
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[allow(unsafe_code)]
    fn connection_payload() -> Vec<u8> {
        let mut title = [0u16; MAX_PATH + 1];
        for (slot, unit) in title.iter_mut().zip("Title".encode_utf16()) {
            *slot = unit;
        }
        let mut application_name = [0u16; 128];
        for (slot, unit) in application_name.iter_mut().zip("cmd".encode_utf16()) {
            *slot = unit;
        }

        let data = ConsoleServerMsg {
            icon_id: 0,
            hot_key: 0,
            startup_flags: 0,
            fill_attribute: 0x0007,
            show_window: 1,
            screen_buffer_size: Coord { x: 80, y: 25 },
            window_size: Coord { x: 80, y: 25 },
            window_origin: Coord { x: 0, y: 0 },
            process_group_id: 7,
            console_app: 1,
            window_visible: 1,
            title_length: 10,
            title,
            application_name_length: 6,
            application_name,
            current_directory_length: 0,
            current_directory: [0u16; MAX_PATH + 1],
        };

        // SAFETY: `ConsoleServerMsg` is plain old data, fully initialized above.
        unsafe {
            core::slice::from_raw_parts(
                (&data as *const ConsoleServerMsg).cast::<u8>(),
                size_of::<ConsoleServerMsg>(),
            )
            .to_vec()
        }
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_connect_request_creates_the_console_and_replies_with_the_handles() {
        let device = Rc::new(TestDevice {
            payload: connection_payload(),
            ..TestDevice::default()
        });
        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.input_size = size_of::<ConsoleServerMsg>() as u32;
        message.packet.descriptor.output_size = size_of::<CdConnectionInformation>() as u32;
        message.packet.descriptor.process = 44;
        message.packet.descriptor.object = 1;

        let processes = Rc::new(std::cell::RefCell::new(ConsoleProcessList::<ClientObject>::new()));
        let mut console = ConsoleInformation::new();
        let mut source = NoSettings;
        let launch = ConsoleArguments::new("", 0, 0);
        let mut context = ConnectionContext {
            processes: &processes,
            device_comm: device.as_ref(),
            settings_source: &mut source,
            launch: &launch,
            on_desktop: false,
            input_event: core::ptr::null_mut(),
            interactive: true,
            handoff_target: false,
            delegation_pair: DelegationPair::DEFAULT,
            default_terminal_marker_check_required: false,
            current_input: None,
            current_output: None,
            console: &mut console,
        };

        let (message, input, output) = match console_handle_connection_request(&mut context, &mut message) {
            ConnectionRequest::Served { message, input, output } => (message, input, output),
            ConnectionRequest::HandedOff(_) => panic!("no delegation target is configured"),
        };

        assert!(input.is_some(), "the current input object is handed back");
        assert!(output.is_some(), "the current output object is handed back");
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
        assert_eq!(
            message.complete.io_status.information,
            size_of::<CdConnectionInformation>()
        );
        let bytes = message.output_buffer().expect("the reply is written");
        let handle = |offset: usize| usize::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        assert_ne!(handle(0), 0, "the process handle");
        assert_ne!(handle(8), 0, "the input handle");
        assert_ne!(handle(16), 0, "the output handle");

        assert!(processes.borrow().find_process_in_list(44).is_some());
        assert_eq!(console.title(), "Title");
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_reply_that_cannot_hold_the_connection_information_is_too_small() {
        let device = Rc::new(TestDevice {
            payload: connection_payload(),
            ..TestDevice::default()
        });
        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.input_size = size_of::<ConsoleServerMsg>() as u32;
        message.packet.descriptor.output_size = 8;
        message.packet.descriptor.process = 44;
        message.packet.descriptor.object = 1;

        let processes = Rc::new(std::cell::RefCell::new(ConsoleProcessList::<ClientObject>::new()));
        let mut console = ConsoleInformation::new();
        let mut source = NoSettings;
        let launch = ConsoleArguments::new("", 0, 0);
        let mut context = ConnectionContext {
            processes: &processes,
            device_comm: device.as_ref(),
            settings_source: &mut source,
            launch: &launch,
            on_desktop: false,
            input_event: core::ptr::null_mut(),
            interactive: true,
            handoff_target: false,
            delegation_pair: DelegationPair::DEFAULT,
            default_terminal_marker_check_required: false,
            current_input: None,
            current_output: None,
            console: &mut console,
        };

        let message = match console_handle_connection_request(&mut context, &mut message) {
            ConnectionRequest::Served { message, .. } => message,
            ConnectionRequest::HandedOff(_) => panic!("no delegation target is configured"),
        };

        assert_eq!(message.reply_status(), NtStatus::BUFFER_TOO_SMALL);
    }
}

#[cfg(test)]
mod handoff_tests {
    use super::*;

    use crate::console_abi::conmsgl1::MAX_PATH;
    use host::settings::Settings;

    // A launch the console driver hands a server handle to, which is the only
    // shape where a handoff is considered at all.
    const SERVER_LAUNCH: &str = "conhost.exe --server 0x4";

    fn launch(commandline: &str) -> ConsoleArguments {
        let mut arguments = ConsoleArguments::new(commandline, 0, 0);
        let _ = arguments.parse_commandline();
        arguments
    }

    fn connect() -> ConsoleApiConnectInfo {
        ConsoleApiConnectInfo {
            console_info: Settings::new(),
            console_app: true,
            window_visible: true,
            process_group_id: 0,
            title_length: 0,
            title: [0u16; MAX_PATH + 1],
            app_name_length: 0,
            app_name: [0u16; 128],
            cur_dir_length: 0,
            cur_dir: [0u16; MAX_PATH + 1],
        }
    }

    fn globals<'a>(launch: &'a ConsoleArguments) -> HandoffContext<'a> {
        HandoffContext {
            launch,
            handoff_target: false,
            interactive: true,
        }
    }

    #[test]
    fn an_interactive_session_with_a_server_handle_hands_off() {
        let launch = launch(SERVER_LAUNCH);
        let console = ConsoleInformation::new();

        assert!(should_attempt_handoff(&globals(&launch), &console, &connect()));
    }

    #[test]
    fn an_already_handed_off_process_does_not_chain() {
        let launch = launch(SERVER_LAUNCH);
        let console = ConsoleInformation::new();
        let context = HandoffContext {
            handoff_target: true,
            ..globals(&launch)
        };

        assert!(!should_attempt_handoff(&context, &console, &connect()));
    }

    #[test]
    fn an_initialized_console_does_not_hand_off() {
        let launch = launch(SERVER_LAUNCH);
        let mut console = ConsoleInformation::new();
        console.flags_mut().insert(ConsoleFlags::INITIALIZED);

        assert!(!should_attempt_handoff(&globals(&launch), &console, &connect()));
    }

    #[test]
    fn an_attach_does_not_hand_off() {
        let launch = launch(SERVER_LAUNCH);
        let console = ConsoleInformation::new();
        let connect = ConsoleApiConnectInfo {
            console_app: false,
            ..connect()
        };

        assert!(!should_attempt_handoff(&globals(&launch), &console, &connect));
    }

    #[test]
    fn a_forced_no_handoff_launch_declines() {
        let launch = launch("conhost.exe --server 0x4 -ForceNoHandoff");
        let console = ConsoleInformation::new();

        assert!(!should_attempt_handoff(&globals(&launch), &console, &connect()));
    }

    #[test]
    fn a_self_hosted_launch_declines() {
        let launch = launch("conhost.exe");
        let console = ConsoleInformation::new();

        assert!(launch.should_create_server_handle());
        assert!(!should_attempt_handoff(&globals(&launch), &console, &connect()));
    }

    #[test]
    fn a_headless_launch_declines() {
        let launch = launch("conhost.exe --server 0x4 --headless");
        let console = ConsoleInformation::new();

        assert!(launch.is_headless());
        assert!(!should_attempt_handoff(&globals(&launch), &console, &connect()));
    }

    #[test]
    fn a_non_interactive_session_declines() {
        let launch = launch(SERVER_LAUNCH);
        let console = ConsoleInformation::new();
        let context = HandoffContext {
            interactive: false,
            ..globals(&launch)
        };

        assert!(!should_attempt_handoff(&context, &console, &connect()));
    }

    #[test]
    fn a_connection_without_a_visible_window_declines() {
        let launch = launch(SERVER_LAUNCH);
        let console = ConsoleInformation::new();
        let connect = ConsoleApiConnectInfo {
            window_visible: false,
            ..connect()
        };

        assert!(!should_attempt_handoff(&globals(&launch), &console, &connect));
    }

    #[test]
    fn an_explicit_hidden_or_minimized_window_declines() {
        for show_window in [
            SW_HIDE,
            SW_SHOWMINIMIZED,
            SW_MINIMIZE,
            SW_SHOWMINNOACTIVE,
            SW_FORCEMINIMIZE,
        ] {
            let launch = launch(SERVER_LAUNCH);
            let console = ConsoleInformation::new();
            let mut info = connect();
            info.console_info.set_startup_flags(STARTF_USESHOWWINDOW);
            info.console_info.set_show_window(show_window);

            assert!(
                !should_attempt_handoff(&globals(&launch), &console, &info),
                "show window {show_window} should decline"
            );
        }
    }

    #[test]
    fn an_explicit_show_or_maximize_window_still_hands_off() {
        // SW_SHOWNORMAL, SW_SHOWMAXIMIZED and SW_RESTORE.
        for show_window in [1, 3, 9] {
            let launch = launch(SERVER_LAUNCH);
            let console = ConsoleInformation::new();
            let mut info = connect();
            info.console_info.set_startup_flags(STARTF_USESHOWWINDOW);
            info.console_info.set_show_window(show_window);

            assert!(
                should_attempt_handoff(&globals(&launch), &console, &info),
                "show window {show_window} should still hand off"
            );
        }
    }

    #[test]
    fn a_show_window_without_its_flag_is_ignored() {
        let launch = launch(SERVER_LAUNCH);
        let console = ConsoleInformation::new();
        let mut info = connect();
        info.console_info.set_show_window(SW_HIDE);

        // `startup_flags` is zero, so `STARTF_USESHOWWINDOW` is unset and the
        // hidden value is not consulted.
        assert!(should_attempt_handoff(&globals(&launch), &console, &info));
    }
}
