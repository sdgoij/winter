//! `ConsoleProcessHandle` — one attached client process.
//!
//! Ported from `src/server/ProcessHandle.h` and `ProcessHandle.cpp`. A process
//! handle carries the client's ids, its input and output handles, the policies
//! that apply to it, the raw process handle and its creation time.
//!
//! The port makes the handle's client object a type parameter, matching
//! [`ConsoleHandleData`], so a process cannot hold an input handle of one object
//! type and an output handle of another.
//!
//! Not ported here: `pWaitBlockQueue`, which lands with `WaitQueue`, and the
//! handle-table link that fills `input_handle`/`output_handle`, which lands with
//! the dispatchers. `GetConnectionInformation` already exchanges whatever the
//! slots hold, as upstream does.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use core::cell::Cell;
use core::ptr;

use std::cell::RefCell;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::rc::Rc;

use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, QueryFullProcessImageNameW};

use crate::console_abi::condrv::CdConnectionInformation;
use crate::console_shim_policy::ConsoleShimPolicy;
use crate::device_comm::IDeviceComm;
use crate::object_handle::ConsoleHandleData;
use crate::process_policy::ConsoleProcessPolicy;
use crate::wait_queue::ConsoleWaitQueue;

/// `MAXIMUM_ALLOWED`, the access the console asks for.
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
/// `PROCESS_NAME_WIN32`, the `QueryFullProcessImageNameW` format.
const PROCESS_NAME_WIN32: u32 = 0;
/// `MAX_PATH`, enough for an image path.
const MAX_PATH: usize = 260;

/// `ConsoleProcessHandle`.
pub struct ConsoleProcessHandle<Client> {
    /// `pWaitBlockQueue`, the queue of requests waiting on this client.
    pub wait_block_queue: Rc<RefCell<ConsoleWaitQueue>>,
    /// `pInputHandle`, once a client object is created on it.
    pub input_handle: Option<ConsoleHandleData<Client>>,
    /// `pOutputHandle`, once a client object is created on it.
    pub output_handle: Option<ConsoleHandleData<Client>>,
    /// `fRootProcess`.
    pub root_process: bool,
    /// `dwProcessId`.
    pub process_id: u32,
    /// `dwThreadId`.
    pub thread_id: u32,
    terminate_count: u32,
    process_group_id: u32,
    process: Option<OwnedHandle>,
    process_creation_time: Cell<FILETIME>,
    policy: ConsoleProcessPolicy,
    shim_policy: ConsoleShimPolicy,
}

impl<Client> ConsoleProcessHandle<Client> {
    /// Constructs the handle for a connecting client. A process that cannot be
    /// opened is not an error: it is logged upstream and the policies deny.
    pub fn new(process_id: u32, thread_id: u32, process_group_id: u32) -> Self {
        let process = open_process(process_id);
        let policy = ConsoleProcessPolicy::create_instance(raw_handle(&process));
        let shim_policy = client_name(&process)
            .map(|name| ConsoleShimPolicy::new(&name))
            .unwrap_or_default();

        Self {
            wait_block_queue: ConsoleWaitQueue::create(),
            input_handle: None,
            output_handle: None,
            root_process: false,
            process_id,
            thread_id,
            terminate_count: 0,
            process_group_id,
            process,
            process_creation_time: Cell::new(FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            }),
            policy,
            shim_policy,
        }
    }

    /// `GetPolicy`.
    pub const fn get_policy(&self) -> ConsoleProcessPolicy {
        self.policy
    }

    /// `GetShimPolicy`.
    pub const fn get_shim_policy(&self) -> ConsoleShimPolicy {
        self.shim_policy
    }

    /// `GetRawHandle`. Null when the process could not be opened.
    pub fn get_raw_handle(&self) -> HANDLE {
        raw_handle(&self.process)
    }

    /// `GetConnectionInformation`. The process and its two handles, translated
    /// through the device comm's handle exchange.
    pub fn get_connection_information(&self, device_comm: &dyn IDeviceComm) -> CdConnectionInformation {
        CdConnectionInformation {
            process: device_comm.put_handle(ptr::from_ref(self).cast()),
            input: self
                .input_handle
                .as_ref()
                .map_or(0, |handle| device_comm.put_handle(ptr::from_ref(handle).cast())),
            output: self
                .output_handle
                .as_ref()
                .map_or(0, |handle| device_comm.put_handle(ptr::from_ref(handle).cast())),
        }
    }

    /// `GetProcessCreationTime`. Filled lazily, then cached.
    #[allow(unsafe_code)]
    pub fn get_process_creation_time(&self) -> FILETIME {
        let cached = self.process_creation_time.get();
        if cached.dwHighDateTime == 0
            && cached.dwLowDateTime == 0
            && let Some(process) = &self.process
        {
            let mut creation = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let mut exit = creation;
            let mut kernel = creation;
            let mut user = creation;

            // SAFETY: the process handle is live for the call and every
            // pointer is a valid out-parameter.
            let read = unsafe {
                GetProcessTimes(
                    process.as_raw_handle(),
                    &mut creation,
                    &mut exit,
                    &mut kernel,
                    &mut user,
                )
            };
            if read != 0 {
                self.process_creation_time.set(creation);
            }
        }

        self.process_creation_time.get()
    }

    /// The process's connection group, used to scope Ctrl events.
    pub(crate) const fn process_group_id(&self) -> u32 {
        self.process_group_id
    }

    /// How many Ctrl-close attempts this process has been told about.
    pub(crate) const fn terminate_count(&self) -> u32 {
        self.terminate_count
    }

    /// Records one more Ctrl-close attempt.
    pub(crate) fn increment_terminate_count(&mut self) {
        self.terminate_count += 1;
    }
}

/// The raw handle an optional owned handle names, or null.
fn raw_handle(process: &Option<OwnedHandle>) -> HANDLE {
    process
        .as_ref()
        .map_or(ptr::null_mut(), |process| process.as_raw_handle())
}

/// `OpenProcess(MAXIMUM_ALLOWED, FALSE, process_id)`.
#[allow(unsafe_code)]
fn open_process(process_id: u32) -> Option<OwnedHandle> {
    // SAFETY: the call returns a new owned handle or null.
    let handle = unsafe { OpenProcess(MAXIMUM_ALLOWED, 0, process_id) };
    if handle.is_null() {
        return None;
    }

    // SAFETY: the handle came from OpenProcess and is owned; the OwnedHandle
    // closes it on drop.
    Some(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// The client's image file name, as `ConsoleShimPolicy` names it upstream.
#[allow(unsafe_code)]
fn client_name(process: &Option<OwnedHandle>) -> Option<String> {
    let process = process.as_ref()?;
    let mut buffer = [0u16; MAX_PATH];
    let mut size = buffer.len() as u32;

    // SAFETY: the process handle is live and the buffer is a valid, sized
    // out-buffer.
    let read = unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut size,
        )
    };
    if read == 0 {
        return None;
    }

    let path = String::from_utf16_lossy(&buffer[..size as usize]);
    Some(path.rsplit(['\\', '/']).next().unwrap_or(&path).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_device::TestDevice;

    #[test]
    fn a_missing_process_has_no_handle_and_no_policy() {
        let process: ConsoleProcessHandle<()> = ConsoleProcessHandle::new(u32::MAX, 1, 1);

        assert!(process.get_raw_handle().is_null());
        assert!(!process.get_policy().can_read_output_buffer());
        assert!(!process.get_policy().can_write_input_buffer());
        assert!(!process.get_shim_policy().is_cmd_exe());
        assert!(!process.get_shim_policy().is_powershell_exe());
    }

    #[test]
    fn a_missing_process_has_no_creation_time() {
        let process: ConsoleProcessHandle<()> = ConsoleProcessHandle::new(u32::MAX, 1, 1);

        let time = process.get_process_creation_time();

        assert_eq!(time.dwLowDateTime, 0);
        assert_eq!(time.dwHighDateTime, 0);
    }

    #[test]
    fn the_calling_process_opens() {
        let process: ConsoleProcessHandle<()> = ConsoleProcessHandle::new(std::process::id(), 1, 1);

        assert!(!process.get_raw_handle().is_null());
        assert!(process.get_policy().can_read_output_buffer());
    }

    #[test]
    fn the_connection_information_exchanges_the_slots() {
        let device = TestDevice::default();
        let mut process: ConsoleProcessHandle<()> = ConsoleProcessHandle::new(u32::MAX, 1, 1);

        let information = process.get_connection_information(&device);
        assert_ne!(information.process, 0);
        assert_eq!(information.input, 0);
        assert_eq!(information.output, 0);

        process.input_handle = Some(ConsoleHandleData::new(0, 0));
        let information = process.get_connection_information(&device);
        assert_ne!(information.input, 0);
        assert_eq!(information.output, 0);
    }

    #[test]
    fn the_ids_and_group_are_kept() {
        let process: ConsoleProcessHandle<()> = ConsoleProcessHandle::new(u32::MAX, 7, 42);

        assert_eq!(process.process_id, u32::MAX);
        assert_eq!(process.thread_id, 7);
        assert_eq!(process.process_group_id(), 42);
        assert!(!process.root_process);
    }

    #[test]
    fn the_terminate_count_accumulates() {
        let mut process: ConsoleProcessHandle<()> = ConsoleProcessHandle::new(u32::MAX, 1, 1);

        process.increment_terminate_count();
        process.increment_terminate_count();

        assert_eq!(process.terminate_count(), 2);
    }
}
