//! `Entrypoints` — how a console server session starts.
//!
//! Ported from `server/Entrypoints.cpp` and the two host functions it reaches:
//! `ConsoleServerInitialization` and `ConsoleCreateIoThreadLegacy` (the latter
//! is `ConsoleCreateIoThread` with no inherited event and no connect message).
//!
//! What this port keeps is the initialization the session needs: the driver
//! endpoint over the server handle and the launch arguments. The pieces the
//! Win32 host creates next have no counterpart here — the IO thread and its
//! events are the application's event loop, the VT I/O object belongs to the
//! terminal side, and `StartConsoleForCmdLine`'s child process with three client
//! handles is the pty layer's job (ADR 016). The caller runs the loop.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use std::os::windows::io::OwnedHandle;

use host::console_arguments::ConsoleArguments;
use types::HResult;

use crate::condrv_device_comm::ConDrvDeviceComm;

/// The initialized console server: the driver endpoint and the launch
/// arguments, upstream's globals as `ConsoleServerInitialization` leaves them.
pub struct ConsoleServer {
    device_comm: ConDrvDeviceComm,
    launch_args: ConsoleArguments,
}

impl ConsoleServer {
    /// The driver endpoint the session is served over.
    pub const fn device_comm(&self) -> &ConDrvDeviceComm {
        &self.device_comm
    }

    /// The arguments the host was started with.
    pub const fn launch_args(&self) -> &ConsoleArguments {
        &self.launch_args
    }

    /// The endpoint and the launch arguments, for a caller that wraps the
    /// endpoint in an `Rc` and runs its own IO loop.
    pub fn into_parts(self) -> (ConDrvDeviceComm, ConsoleArguments) {
        (self.device_comm, self.launch_args)
    }
}

/// `Entrypoints::StartConsoleForServerHandle`, which is
/// `ConsoleCreateIoThreadLegacy`: `ConsoleServerInitialization` over the server
/// handle and the launch arguments.
///
/// # Errors
///
/// `E_HANDLE` when the server handle is not a usable handle.
pub fn start_console_for_server_handle(server: OwnedHandle, args: ConsoleArguments) -> Result<ConsoleServer, HResult> {
    let device_comm = ConDrvDeviceComm::new(server)?;
    Ok(ConsoleServer {
        device_comm,
        launch_args: args,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::os::windows::io::FromRawHandle;

    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

    #[test]
    fn the_server_keeps_its_endpoint_and_arguments() {
        let file = std::fs::File::open("NUL").expect("the NUL device opens");
        let mut args = ConsoleArguments::new("conhost.exe --headless", 0, 0);
        assert_eq!(args.parse_commandline(), HResult::S_OK);

        let server = start_console_for_server_handle(OwnedHandle::from(file), args).expect("the server starts");

        assert_eq!(server.launch_args().original_command_line(), "conhost.exe --headless");
        assert!(server.launch_args().is_headless());
    }

    #[test]
    #[allow(unsafe_code)]
    fn an_invalid_server_handle_is_rejected() {
        // SAFETY: the invalid handle is a value, not an opened resource;
        // dropping it asks `CloseHandle` to close an invalid handle, which is a
        // no-op failure.
        let handle = unsafe { OwnedHandle::from_raw_handle(INVALID_HANDLE_VALUE) };

        let result = start_console_for_server_handle(handle, ConsoleArguments::new("", 0, 0));

        assert_eq!(result.err(), Some(HResult::E_HANDLE));
    }
}
