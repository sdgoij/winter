//! `ConDrvDeviceComm` — the console driver endpoint over `\Device\ConDrv`.
//!
//! Ported from `src/server/ConDrvDeviceComm.h` and `.cpp`. Windows only, and
//! built only with the `conhost` feature (ADR 097). Every request is one
//! `DeviceIoControl`; the driver is the other end.
//!
//! The pending path is the one branch a test cannot reach without a driver: a
//! read that reports `ERROR_IO_PENDING` waits on the server event and then
//! reports success, as upstream does.

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;

use std::os::windows::io::{AsRawHandle, OwnedHandle};

use types::HResult;

use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, GetLastError, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Threading::WaitForSingleObjectEx;

use crate::api_message::{ApiMessage, ApiMessagePacket};
use crate::console_abi::condrv::{
    CdIoComplete, CdIoOperation, CdIoServerInformation, IOCTL_CONDRV_ALLOW_VIA_UIACCESS, IOCTL_CONDRV_COMPLETE_IO,
    IOCTL_CONDRV_READ_INPUT, IOCTL_CONDRV_READ_IO, IOCTL_CONDRV_SET_SERVER_INFORMATION, IOCTL_CONDRV_WRITE_OUTPUT,
};
use crate::device_comm::IDeviceComm;

/// `ConDrvDeviceComm`, the `IDeviceComm` the driver speaks.
pub struct ConDrvDeviceComm {
    server: OwnedHandle,
}

impl ConDrvDeviceComm {
    /// `ConDrvDeviceComm(HANDLE Server)`. The comm takes ownership of the
    /// server handle and closes it when dropped, as `wil::unique_handle` does.
    pub fn new(server: OwnedHandle) -> Result<Self, HResult> {
        if server.as_raw_handle() == INVALID_HANDLE_VALUE {
            return Err(HResult::E_HANDLE);
        }
        Ok(Self { server })
    }

    /// A second handle to the same server, for a thread that blocks in `ReadIo`.
    pub fn try_clone_server(&self) -> std::io::Result<OwnedHandle> {
        self.server.try_clone()
    }

    /// `_CallIoctl`. Sends one control code and its buffers to the driver.
    #[allow(unsafe_code)]
    fn call_ioctl(
        &self,
        control_code: u32,
        input: *const c_void,
        input_size: u32,
        output: *mut c_void,
        output_size: u32,
    ) -> HResult {
        call_ioctl(&self.server, control_code, input, input_size, output, output_size)
    }
}

/// `_CallIoctl` on `server`.
#[allow(unsafe_code)]
fn call_ioctl(
    server: &OwnedHandle,
    control_code: u32,
    input: *const c_void,
    input_size: u32,
    output: *mut c_void,
    output_size: u32,
) -> HResult {
    // Written is unused, but the call requires a place for it.
    let mut written = 0u32;
    // SAFETY: the buffers stay alive for the duration of the synchronous
    // call, and the server handle is owned by `server`.
    let succeeded = unsafe {
        DeviceIoControl(
            server.as_raw_handle(),
            control_code,
            input,
            input_size,
            output,
            output_size,
            &mut written,
            ptr::null_mut(),
        )
    };

    if succeeded == 0 {
        // SAFETY: `GetLastError` reads the calling thread's last-error
        // value and needs no context.
        HResult::from_win32(unsafe { GetLastError() })
    } else {
        HResult::S_OK
    }
}

/// `ReadIo`: blocks for the next client request and returns its packet.
///
/// A thread of its own can block here while the host loop pumps the terminal's
/// input, which a single thread cannot do: the driver read and the pty read are
/// both blocking.
pub fn read_io_packet(server: &OwnedHandle, reply: Option<&CdIoComplete>) -> Result<ApiMessagePacket, HResult> {
    let (input, input_size) = match reply {
        Some(reply) => (ptr::from_ref(reply).cast::<c_void>(), size_of::<CdIoComplete>() as u32),
        None => (ptr::null(), 0),
    };
    let mut packet = ApiMessagePacket::default();

    let result = call_ioctl(
        server,
        IOCTL_CONDRV_READ_IO,
        input,
        input_size,
        ptr::from_mut(&mut packet).cast::<c_void>(),
        size_of::<ApiMessagePacket>() as u32,
    );

    if result == HResult::from_win32(ERROR_IO_PENDING) {
        // SAFETY: the handle is the server's and stays alive for the call.
        unsafe {
            WaitForSingleObjectEx(server.as_raw_handle(), 0, 0);
        }
        return Ok(packet);
    }

    if result.is_success() { Ok(packet) } else { Err(result) }
}

impl IDeviceComm for ConDrvDeviceComm {
    fn set_server_information(&self, server_information: &CdIoServerInformation) -> HResult {
        self.call_ioctl(
            IOCTL_CONDRV_SET_SERVER_INFORMATION,
            ptr::from_ref(server_information).cast::<c_void>(),
            size_of::<CdIoServerInformation>() as u32,
            ptr::null_mut(),
            0,
        )
    }

    fn read_io(&self, reply: Option<&ApiMessage>, message: &mut ApiMessage) -> HResult {
        let result = read_io_packet(&self.server, reply.map(|reply| &reply.complete));
        match result {
            Ok(packet) => {
                message.packet = packet;
                HResult::S_OK
            }
            Err(status) => status,
        }
    }

    fn complete_io(&self, completion: &CdIoComplete) -> HResult {
        self.call_ioctl(
            IOCTL_CONDRV_COMPLETE_IO,
            ptr::from_ref(completion).cast::<c_void>(),
            size_of::<CdIoComplete>() as u32,
            ptr::null_mut(),
            0,
        )
    }

    fn read_input(&self, operation: &CdIoOperation) -> HResult {
        self.call_ioctl(
            IOCTL_CONDRV_READ_INPUT,
            ptr::from_ref(operation).cast::<c_void>(),
            size_of::<CdIoOperation>() as u32,
            ptr::null_mut(),
            0,
        )
    }

    fn write_output(&self, operation: &CdIoOperation) -> HResult {
        self.call_ioctl(
            IOCTL_CONDRV_WRITE_OUTPUT,
            ptr::from_ref(operation).cast::<c_void>(),
            size_of::<CdIoOperation>() as u32,
            ptr::null_mut(),
            0,
        )
    }

    fn allow_ui_access(&self) -> HResult {
        self.call_ioctl(IOCTL_CONDRV_ALLOW_VIA_UIACCESS, ptr::null(), 0, ptr::null_mut(), 0)
    }

    fn put_handle(&self, handle: *const c_void) -> usize {
        // ConDrv passes back whatever number it is given, as opaque data, so
        // the pointer itself travels as the handle.
        handle as usize
    }

    fn get_handle(&self, id: usize) -> *mut c_void {
        id as *mut c_void
    }

    fn get_server_handle(&self) -> Result<*mut c_void, HResult> {
        Ok(self.server.as_raw_handle())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::os::windows::io::FromRawHandle;

    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::CreateEventW;

    fn event() -> OwnedHandle {
        // SAFETY: null attributes and name mean an unnamed, default-security
        // event, and a non-null result is a handle the OwnedHandle now owns.
        let handle: HANDLE = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
        assert_ne!(handle, std::ptr::null_mut(), "CreateEventW failed");
        // SAFETY: the event handle is valid and not INVALID_HANDLE_VALUE; the
        // OwnedHandle closes it on drop.
        unsafe { OwnedHandle::from_raw_handle(handle) }
    }

    #[test]
    fn a_handle_travels_through_the_driver_unchanged() {
        let comm = ConDrvDeviceComm::new(event());
        let Ok(comm) = comm else {
            panic!("the event handle is valid");
        };

        let pointer = 0x1234usize as *const c_void;
        let id = comm.put_handle(pointer);
        assert_eq!(id, 0x1234);
        assert_eq!(comm.get_handle(id), pointer as *mut c_void);
    }

    #[test]
    fn the_server_handle_is_the_owned_one() {
        let handle = event();
        let expected = handle.as_raw_handle();
        let Ok(comm) = ConDrvDeviceComm::new(handle) else {
            panic!("the event handle is valid");
        };

        assert_eq!(comm.get_server_handle(), Ok(expected));
    }
}
