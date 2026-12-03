//! `DeviceHandle` — the driver handles a console session is built from.
//!
//! Ported from `src/server/DeviceHandle.h` and `.cpp`. Every handle is opened
//! with [`WinNTControl::nt_open_file`], so the server never takes a dependency
//! on a driver-kit header.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use core::ptr;

use types::NtStatus;

use windows_sys::Win32::Foundation::HANDLE;

use crate::console_abi::condrv::{IoStatus, IoStatusBlock};
use crate::win_nt_control::{ObjectAttributes, UnicodeString, WinNTControl};

/// `FILE_SYNCHRONOUS_IO_NONALERT`, which makes a client handle synchronous.
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
/// `OBJ_CASE_INSENSITIVE`, matching a device name without regard to case.
const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;
/// `OBJ_INHERIT`, for a handle a child process must inherit.
const OBJ_INHERIT: u32 = 0x0000_0002;
/// `GENERIC_READ`.
const GENERIC_READ: u32 = 0x8000_0000;
/// `GENERIC_WRITE`.
const GENERIC_WRITE: u32 = 0x4000_0000;
/// `GENERIC_ALL`, which the server handle is opened with.
const GENERIC_ALL: u32 = 0x1000_0000;
/// `SYNCHRONIZE`.
const SYNCHRONIZE: u32 = 0x0010_0000;
/// `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`.
const FILE_SHARE_READ_WRITE_DELETE: u32 = 0x7;

/// `\Device\ConDrv\Server`.
const SERVER_DEVICE_NAME: &str = "\\Device\\ConDrv\\Server";

/// `CreateServerHandle`. Opens a new console server on the driver.
pub fn create_server_handle(inheritable: bool) -> Result<HANDLE, NtStatus> {
    let name: Vec<u16> = SERVER_DEVICE_NAME.encode_utf16().collect();
    create_handle(&name, GENERIC_ALL, ptr::null_mut(), inheritable, 0)
}

/// `CreateClientHandle`. Opens a client on `server_handle`, named `\Input`,
/// `\Output` or `\Reference`. No control IO is sent: the server opens these
/// itself.
pub fn create_client_handle(server_handle: HANDLE, name: &[u16], inheritable: bool) -> Result<HANDLE, NtStatus> {
    create_handle(
        name,
        GENERIC_READ | GENERIC_WRITE | SYNCHRONIZE,
        server_handle,
        inheritable,
        FILE_SYNCHRONOUS_IO_NONALERT,
    )
}

/// `_CreateHandle`. Builds the name and object attributes and opens the object.
fn create_handle(
    name: &[u16],
    desired_access: u32,
    parent: HANDLE,
    inheritable: bool,
    open_options: u32,
) -> Result<HANDLE, NtStatus> {
    let mut buffer = name.to_vec();
    let mut object_name = UnicodeString::new(&mut buffer);
    let flags = OBJ_CASE_INSENSITIVE | if inheritable { OBJ_INHERIT } else { 0 };
    let attributes = ObjectAttributes::new(ptr::from_mut(&mut object_name), flags, parent);
    let mut io_status = IoStatusBlock {
        status: IoStatus { status: 0 },
        information: 0,
    };
    let mut handle: HANDLE = ptr::null_mut();

    let status = unsafe {
        // SAFETY: the handle slot, object attributes and status block are all
        // live locals for the call, and the name buffer outlives it.
        WinNTControl::nt_open_file(
            &mut handle,
            desired_access,
            &attributes,
            &mut io_status,
            FILE_SHARE_READ_WRITE_DELETE,
            open_options,
        )
    };

    if status.is_success() { Ok(handle) } else { Err(status) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_is_the_driver_device() {
        assert_eq!(SERVER_DEVICE_NAME, "\\Device\\ConDrv\\Server");
    }

    #[test]
    fn an_unknown_device_reports_a_failure() {
        let name: Vec<u16> = "\\Device\\WinterNonexistentDevice".encode_utf16().collect();

        let result = create_handle(&name, GENERIC_ALL, ptr::null_mut(), false, 0);

        let Err(status) = result else {
            panic!("the device does not exist");
        };
        assert!(!status.is_success());
    }
}
