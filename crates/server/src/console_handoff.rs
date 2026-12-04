//! `attemptHandoff` — handing an interactive session to its delegation target.
//!
//! Ported from `src/server/IoDispatchers.cpp`'s `attemptHandoff` and the
//! `IConsoleHandoff`/`IDefaultTerminalMarker` interfaces from
//! `host/proxy/IConsoleHandoff.idl`. Once [`should_attempt_handoff`] says yes and
//! the delegation pair names a custom target, this creates that target, gives it
//! the driver's server handle, the console's input event, the client's attach
//! descriptor, one end of a fresh signal pipe and this process's handle, and
//! receives the client process the target is now serving.
//!
//! Resuming responsibility is the caller's: upstream starts a
//! `HostSignalInputThread`, waits for the client process and exits without
//! answering the connect. The port returns both handles so the application's IO
//! loop can do the same; the thread itself is not ported.
//!
//! Windows only, behind the `conhost` feature (ADR 097). The COM interfaces are
//! hand-written vtable types because `windows-sys` carries the raw COM calls but
//! not the generated `IConsoleHandoff` bindings.

use core::ffi::c_void;

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::rc::Rc;

use host::console_information::ConsoleInformation;
use host::delegation_config::{DelegationPair, Guid};
use types::HResult;
use windows_sys::Win32::Foundation::{DuplicateHandle, GetLastError};
use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows_sys::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::core::{GUID, IUnknown_Vtbl};

use crate::api_message::ApiMessage;
use crate::console_abi::condrv::CdIoDescriptor;
use crate::console_connection::ConsoleApiConnectInfo;
use crate::console_object::{ConsoleInputObject, ConsoleOutputObject};
use crate::device_comm::IDeviceComm;
use crate::io_dispatchers::{HandoffContext, should_attempt_handoff};

/// `IID_IConsoleHandoff`, E686C757-9A35-4A1C-B3CE-0BCC8B5C69F4.
const IID_ICONSOLE_HANDOFF: GUID = GUID::from_u128(0xE686C757_9A35_4A1C_B3CE_0BCC8B5C69F4);
/// `IID_IDefaultTerminalMarker`, 746E6BC0-AB05-4E38-AB14-71E86763141F.
const IID_IDEFAULT_TERMINAL_MARKER: GUID = GUID::from_u128(0x746E6BC0_AB05_4E38_AB14_71E86763141F);

/// `CONSOLE_PORTABLE_ATTACH_MSG`, the attach descriptor the target needs to
/// finish the client's connection.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsolePortableAttachMsg {
    /// The low half of the driver request's identifier.
    pub id_low_part: u32,
    /// The high half.
    pub id_high_part: i32,
    /// The client process.
    pub process: u64,
    /// The console object the request names.
    pub object: u64,
    /// One of the `CONSOLE_IO_*` functions.
    pub function: u32,
    /// The size of the request payload.
    pub input_size: u32,
    /// The size of the reply payload.
    pub output_size: u32,
}

impl ConsolePortableAttachMsg {
    /// Packs the fields from the driver descriptor.
    pub fn from_descriptor(descriptor: &CdIoDescriptor) -> Self {
        Self {
            id_low_part: descriptor.identifier.low_part,
            id_high_part: descriptor.identifier.high_part,
            process: descriptor.process as u64,
            object: descriptor.object as u64,
            function: descriptor.function,
            input_size: descriptor.input_size,
            output_size: descriptor.output_size,
        }
    }

    /// Packs the descriptor of the connect message being served.
    pub fn from_message(message: &ApiMessage) -> Self {
        Self::from_descriptor(&message.packet.descriptor)
    }
}

/// What a successful handoff produced.
pub struct HandoffSuccess {
    /// The process the target is now serving. The caller waits on it, then
    /// exits.
    pub client_process: OwnedHandle,
    /// This side of the signal pipe. The caller relays its signals to the OS.
    pub signal_pipe: OwnedHandle,
}

/// The result of serving a connect request.
pub enum ConnectionRequest<'message> {
    /// The console was created; the message carries the reply to complete, and
    /// the objects are its current input and output. They are `None` when the
    /// request failed before they were created.
    Served {
        /// The reply to complete.
        message: &'message mut ApiMessage,
        /// The console's current input object.
        input: Option<Rc<ConsoleInputObject>>,
        /// The console's current output object.
        output: Option<Rc<ConsoleOutputObject>>,
    },
    /// The session was handed off. The caller must not answer the connect; it
    /// relays the signals, waits for the client process and exits.
    HandedOff(HandoffSuccess),
}

/// `attemptHandoff`. Returns `Some` when the session was handed off and the
/// caller must stop serving it, `None` when it should carry on as the console.
///
/// Upstream treats a failed activation or handshake as a logged miss and starts
/// normally, which is why every error is a `None` here.
#[allow(clippy::too_many_arguments)]
pub fn attempt_handoff(
    context: &HandoffContext<'_>,
    console: &ConsoleInformation,
    connect: &ConsoleApiConnectInfo,
    input_event: *mut c_void,
    device_comm: &dyn IDeviceComm,
    pair: &mut DelegationPair,
    default_terminal_marker_check_required: &mut bool,
    message: &ApiMessage,
) -> Option<HandoffSuccess> {
    if !should_attempt_handoff(context, console, connect) {
        return None;
    }

    // `_shouldAttemptHandoff` does not check for a target; `attemptHandoff`
    // does, so the predicate can be logged separately.
    if !pair.is_custom() {
        return None;
    }

    let _coinit = CoInit::initialize()?;

    let handoff = ComPtr::create(pair.console).ok()?;

    if *default_terminal_marker_check_required && !handoff.implements_default_terminal_marker() {
        // Windows chose Terminal, but Terminal does not want the session. Fall
        // back to hosting it here, as upstream does.
        *pair = DelegationPair::CONHOST;
        *default_terminal_marker_check_required = false;
        return None;
    }

    let server_handle = device_comm.get_server_handle().ok()?;
    let (our_side, their_side) = create_signal_pipe().ok()?;
    let our_process = duplicate_current_process().ok()?;
    let attach = ConsolePortableAttachMsg::from_message(message);

    let client_process = handoff
        .establish_handoff(
            server_handle,
            input_event,
            &attach,
            their_side.as_raw_handle(),
            our_process.as_raw_handle(),
        )
        .ok()?;

    // Upstream closes its copy of the target's pipe end and of the duplicated
    // process handle once the target has taken them. It also closes the input
    // event, which this port's caller owns, so that handle is left alone.
    drop(their_side);
    drop(our_process);

    // `handoff` is declared after `_coinit`, so reverse drop order releases the
    // COM object before `CoUninitialize`, as upstream's locals do.
    Some(HandoffSuccess {
        client_process,
        signal_pipe: our_side,
    })
}

/// `wil::CoInitializeEx(COINIT_MULTITHREADED)`, uninitialized on drop only when
/// this call actually initialized COM (`S_FALSE` means another owner did).
struct CoInit {
    uninitialize: bool,
}

impl CoInit {
    fn initialize() -> Option<Self> {
        // SAFETY: no reserved value and a valid threading model.
        let hr = unsafe { CoInitializeEx(core::ptr::null(), COINIT_MULTITHREADED as u32) };
        if !HResult(hr).is_success() {
            return None;
        }
        Some(Self {
            uninitialize: hr == HResult::S_OK.0,
        })
    }
}

impl Drop for CoInit {
    fn drop(&mut self) {
        if self.uninitialize {
            // SAFETY: every successful `CoInitializeEx` is balanced once.
            unsafe { CoUninitialize() };
        }
    }
}

/// `IConsoleHandoff`'s vtable: the `IUnknown` slots then `EstablishHandoff`.
#[repr(C)]
struct IConsoleHandoffVtbl {
    base: IUnknown_Vtbl,
    establish_handoff: unsafe extern "system" fn(
        this: *mut c_void,
        server: *mut c_void,
        input_event: *mut c_void,
        msg: *const ConsolePortableAttachMsg,
        signal_pipe: *mut c_void,
        inbox_process: *mut c_void,
        process: *mut *mut c_void,
    ) -> i32,
}

/// A COM interface pointer to `IConsoleHandoff`.
#[repr(C)]
struct IConsoleHandoff {
    vtbl: *const IConsoleHandoffVtbl,
}

/// An owning `IConsoleHandoff` pointer; `Drop` releases it.
struct ComPtr(*mut c_void);

impl ComPtr {
    fn create(clsid: Guid) -> Result<Self, HResult> {
        let clsid = to_guid(clsid);
        let mut object: *mut c_void = core::ptr::null_mut();
        // SAFETY: the vtable that `object` points at is the target's, and the
        // IID names the interface this call requests.
        let hr = unsafe {
            CoCreateInstance(
                &clsid,
                core::ptr::null_mut(),
                CLSCTX_LOCAL_SERVER,
                &IID_ICONSOLE_HANDOFF,
                &mut object,
            )
        };
        if HResult(hr).is_success() && !object.is_null() {
            Ok(Self(object))
        } else {
            Err(HResult(hr))
        }
    }

    fn implements_default_terminal_marker(&self) -> bool {
        let mut marker: *mut c_void = core::ptr::null_mut();
        // SAFETY: `self.0` is a live interface; `QueryInterface` fills `marker`
        // with an owned reference when it succeeds.
        let hr = unsafe {
            let object = self.0 as *const IConsoleHandoff;
            ((*(*object).vtbl).base.QueryInterface)(self.0, &IID_IDEFAULT_TERMINAL_MARKER, &mut marker)
        };
        if !HResult(hr).is_success() || marker.is_null() {
            return false;
        }
        // SAFETY: a successful `QueryInterface` returns a referenced interface;
        // release it once.
        unsafe {
            let vtbl = *(marker as *const *const IUnknown_Vtbl);
            ((*vtbl).Release)(marker);
        }
        true
    }

    fn establish_handoff(
        &self,
        server: *mut c_void,
        input_event: *mut c_void,
        message: &ConsolePortableAttachMsg,
        signal_pipe: *mut c_void,
        inbox_process: *mut c_void,
    ) -> Result<OwnedHandle, HResult> {
        let mut process: *mut c_void = core::ptr::null_mut();
        // SAFETY: the arguments are the handles and descriptor upstream passes;
        // the target writes an owned process handle into `process` on success.
        let hr = unsafe {
            let object = self.0 as *const IConsoleHandoff;
            ((*(*object).vtbl).establish_handoff)(
                self.0,
                server,
                input_event,
                message,
                signal_pipe,
                inbox_process,
                &mut process,
            )
        };
        if HResult(hr).is_success() && !process.is_null() {
            // SAFETY: the target transferred a handle this process owns.
            Ok(unsafe { OwnedHandle::from_raw_handle(process) })
        } else {
            Err(HResult(hr))
        }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        // SAFETY: `self.0` is the referenced interface `create` returned.
        unsafe {
            let object = self.0 as *const IConsoleHandoff;
            ((*(*object).vtbl).base.Release)(self.0);
        }
    }
}

/// `CreatePipe`, as `(our side, their side)`: the target writes, this side
/// reads.
fn create_signal_pipe() -> Result<(OwnedHandle, OwnedHandle), HResult> {
    let mut read: *mut c_void = core::ptr::null_mut();
    let mut write: *mut c_void = core::ptr::null_mut();
    // SAFETY: both out-parameters are valid writable slots and no attributes are
    // supplied.
    let ok = unsafe { CreatePipe(&mut read, &mut write, core::ptr::null(), 0) };
    if ok == 0 {
        // SAFETY: the call failed, so the thread's last error is meaningful.
        return Err(HResult::from_win32(unsafe { GetLastError() }));
    }
    // SAFETY: both handles were just created and are owned here.
    unsafe { Ok((OwnedHandle::from_raw_handle(read), OwnedHandle::from_raw_handle(write))) }
}

/// `DuplicateHandle(GetCurrentProcess(), GetCurrentProcess(), ..., SYNCHRONIZE,
/// FALSE, 0)`, the process handle the target tracks.
fn duplicate_current_process() -> Result<OwnedHandle, HResult> {
    let mut duplicate: *mut c_void = core::ptr::null_mut();
    // SAFETY: the pseudo-handle names this process, and `duplicate` is a valid
    // out-parameter.
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: duplicating the pseudo-handle within this process yields an owned
    // handle with synchronize access.
    let ok = unsafe { DuplicateHandle(process, process, process, &mut duplicate, SYNCHRONIZE, 0, 0) };
    if ok == 0 {
        // SAFETY: the call failed, so the thread's last error is meaningful.
        return Err(HResult::from_win32(unsafe { GetLastError() }));
    }
    // SAFETY: the duplicate is a new handle this process owns.
    unsafe { Ok(OwnedHandle::from_raw_handle(duplicate)) }
}

/// The `windows-sys` `GUID` with the port's `Guid`'s layout.
const fn to_guid(value: Guid) -> GUID {
    GUID {
        data1: value.data1,
        data2: value.data2,
        data3: value.data3,
        data4: value.data4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::console_abi::condrv::Luid;

    #[test]
    fn the_attach_message_copies_every_descriptor_field() {
        let descriptor = CdIoDescriptor {
            identifier: Luid {
                low_part: 0x1234_5678,
                high_part: 0x0123_4567,
            },
            process: 0x1111,
            object: 0x2222,
            function: 0x0000_0007,
            input_size: 0x88,
            output_size: 0x99,
            reserved: 0,
        };

        let attach = ConsolePortableAttachMsg::from_descriptor(&descriptor);

        assert_eq!(attach.id_low_part, 0x1234_5678);
        assert_eq!(attach.id_high_part, 0x0123_4567);
        assert_eq!(attach.process, 0x1111);
        assert_eq!(attach.object, 0x2222);
        assert_eq!(attach.function, 7);
        assert_eq!(attach.input_size, 0x88);
        assert_eq!(attach.output_size, 0x99);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_attach_message_keeps_its_wire_layout() {
        assert_eq!(core::mem::size_of::<ConsolePortableAttachMsg>(), 40);
        assert_eq!(core::mem::align_of::<ConsolePortableAttachMsg>(), 8);
    }
}
