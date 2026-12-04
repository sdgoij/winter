//! `winter-conhost` — the console host process.
//!
//! Started by the console driver (or a delegation handoff) with `--server
//! <handle>`. It builds the ported console server from that handle, wraps it in
//! `ConsoleIo`, and runs `server::console_loop` until the driver disconnects or a
//! connect hands the session to a delegation target.
//!
//! What this binary does not yet do: serve console API calls (its `ApiRoutines`
//! answers `E_NOTIMPL` until the host boundary is ported), create a `NEW_OUTPUT`
//! screen buffer, reclaim a disconnected process, or relay a handoff's signal
//! pipe. It is the wiring around the ported loop, not a complete host.
#![allow(unsafe_code)]

#[cfg(windows)]
fn main() {
    std::process::exit(windows_main());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("winter-conhost is a Windows console host and has nothing to do here");
}

#[cfg(windows)]
fn windows_main() -> i32 {
    use core::ffi::c_void;
    use std::cell::RefCell;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use host::console_arguments::ConsoleArguments;
    use host::console_information::ConsoleInformation;
    use server::console_abi::condrv::CdIoServerInformation;
    use server::console_io::ConsoleIo;
    use server::console_loop::{IoLoopExit, NoInput, NoPaint, NoSignal, run};
    use server::console_object::ClientObject;
    use server::ctrl_event::CtrlEvents;
    use server::device_comm::IDeviceComm;
    use server::entrypoints::start_console_for_server_handle;
    use server::process_list::ConsoleProcessList;
    use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

    // The registry's delegation pair, or the default when absent.
    let delegation_pair = winter_conhost::registry::delegation();

    let mut args = ConsoleArguments::new(command_line(), 0, 0);
    if !args.parse_commandline().is_success() {
        eprintln!("winter-conhost: the command line did not parse");
        return 1;
    }

    if args.should_create_server_handle() || args.server_handle() == 0 {
        eprintln!("winter-conhost: expected --server <handle>; it is launched by the console driver");
        return 1;
    }

    // SAFETY: the driver passed this server handle on the command line, and this
    // process owns it.
    let server = unsafe { OwnedHandle::from_raw_handle(args.server_handle() as *mut c_void) };

    let (device, launch) = match start_console_for_server_handle(server, args) {
        Ok(server) => server.into_parts(),
        Err(status) => {
            eprintln!("winter-conhost: the server handle was rejected ({status})");
            return 1;
        }
    };

    // SAFETY: `CreateEventW` with no attributes, no name and initially unsignaled
    // yields a fresh handle this process owns.
    let input_event = unsafe { CreateEventW(core::ptr::null(), 0, 0, core::ptr::null()) };
    if input_event.is_null() {
        eprintln!("winter-conhost: the input event could not be created");
        return 1;
    }
    // SAFETY: `input_event` is a handle this process just created.
    let input_event = unsafe { OwnedHandle::from_raw_handle(input_event) };

    let device: Rc<dyn IDeviceComm> = Rc::new(device);
    let _ = device.set_server_information(&CdIoServerInformation {
        input_available_event: input_event.as_raw_handle(),
    });

    let mut processes = ConsoleProcessList::<ClientObject>::new();
    let console = Rc::new(RefCell::new(ConsoleInformation::new()));
    let mut settings = DefaultSettings;
    let mut factory = NoScreenBuffers;
    let mut host = NoIoHost;
    let mut api = NotImplementedApi;

    let mut io = ConsoleIo {
        processes: &mut processes,
        device_comm: device.as_ref(),
        settings_source: &mut settings,
        launch: &launch,
        on_desktop: true,
        input_event: input_event.as_raw_handle(),
        interactive: true,
        handoff_target: false,
        delegation_pair,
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

    match run(&device, &mut api, &mut io, &mut NoPaint, &mut NoInput, &mut NoSignal) {
        IoLoopExit::Disconnected => 0,
        IoLoopExit::Failed(status) => status.0,
        IoLoopExit::HandedOff(success) => {
            // The signal relay is not ported. The target now owns the session;
            // keep this process (and the client pid) alive until the client
            // process exits, as upstream does.
            // SAFETY: the target handed back a live process handle.
            unsafe { WaitForSingleObject(success.client_process.as_raw_handle(), INFINITE) };
            0
        }
    }
}

/// The process's raw command line, as the console driver wrote it.
#[cfg(windows)]
fn command_line() -> String {
    use windows_sys::Win32::System::Environment::GetCommandLineW;

    // SAFETY: `GetCommandLineW` returns a process-lifetime NUL-terminated string.
    unsafe {
        let mut length = 0usize;
        let pointer = GetCommandLineW();
        while *pointer.add(length) != 0 {
            length += 1;
        }
        String::from_utf16_lossy(core::slice::from_raw_parts(pointer, length))
    }
}

/// The settings providers a real host would read the registry and shortcut
/// through; this one starts every console from the defaults.
#[cfg(windows)]
struct DefaultSettings;

#[cfg(windows)]
impl host::console_setup::SettingsSource for DefaultSettings {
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

/// `NEW_OUTPUT` has no portable factory yet.
#[cfg(windows)]
struct NoScreenBuffers;

#[cfg(windows)]
impl server::console_object::ScreenBufferFactory for NoScreenBuffers {
    fn create_screen_buffer(
        &mut self,
        _: &mut server::api_message::ApiMessage,
        _: &server::console_abi::condrv::CdCreateObjectInformation,
        _: &server::console_abi::conmsgl2::ConsoleCreateScreenBufferMsg,
    ) -> Result<std::rc::Rc<server::console_object::ConsoleOutputObject>, types::NtStatus> {
        Err(types::NtStatus::UNSUCCESSFUL)
    }
}

/// A disconnect leaves the process record in place; reclaiming it needs the
/// process list, which `ConsoleIo` already borrows.
#[cfg(windows)]
struct NoIoHost;

#[cfg(windows)]
impl server::io_dispatchers::IoHostRoutines for NoIoHost {
    fn remove_console(
        &mut self,
        _: &server::process_handle::ConsoleProcessHandle<server::console_object::ClientObject>,
    ) -> types::HResult {
        types::HResult::S_OK
    }
}

/// Console API calls answer `E_NOTIMPL` until the host boundary is ported.
#[cfg(windows)]
struct NotImplementedApi;

#[cfg(windows)]
impl server::api_sorter::ApiRoutines for NotImplementedApi {
    fn call(
        &mut self,
        _: server::api_sorter::ConsoleApiRoutine,
        _: &mut server::api_message::ApiMessage,
    ) -> (types::HResult, bool) {
        (types::HResult::E_NOTIMPL, false)
    }
}
