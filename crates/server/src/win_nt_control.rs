//! `WinNTControl` — the pieces of `ntdll` the console host calls directly.
//!
//! Ported from `src/server/WinNTControl.h` and `.cpp`. Upstream loads
//! `ntdll.dll` from `System32` only, so no directory traversal is possible, and
//! resolves `NtOpenFile` once for the process. The Rust port keeps the same
//! singleton and the same lookup.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use core::ffi::c_void;
use core::mem;
use core::mem::{size_of, size_of_val};
use core::ptr;
use std::sync::OnceLock;

use types::{HResult, NtStatus};

use windows_sys::Win32::Foundation::{FARPROC, GetLastError, HANDLE, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};

use crate::console_abi::condrv::IoStatusBlock;

/// `UNICODE_STRING`, a counted UTF-16 string.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnicodeString {
    /// The length in bytes, not counting a terminator.
    pub length: u16,
    /// The size of the buffer in bytes.
    pub maximum_length: u16,
    /// The characters.
    pub buffer: *mut u16,
}

impl UnicodeString {
    /// Wraps a character buffer. The length is the slice's byte length; the
    /// maximum leaves room for a terminator, as `DeviceHandle` does.
    pub fn new(buffer: &mut [u16]) -> Self {
        Self {
            length: size_of_val(buffer) as u16,
            maximum_length: (size_of_val(buffer) + size_of::<u16>()) as u16,
            buffer: buffer.as_mut_ptr(),
        }
    }
}

/// `OBJECT_ATTRIBUTES`, how an NT object is named when it is opened.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ObjectAttributes {
    /// The structure's size.
    pub length: u32,
    /// The directory the name is relative to, if any.
    pub root_directory: HANDLE,
    /// The object's name.
    pub object_name: *mut UnicodeString,
    /// The `OBJ_*` open flags.
    pub attributes: u32,
    /// A security descriptor, or null.
    pub security_descriptor: *mut c_void,
    /// Quality of service, or null.
    pub security_quality_of_service: *mut c_void,
}

impl ObjectAttributes {
    /// `InitializeObjectAttributes` with no security descriptor.
    pub fn new(object_name: *mut UnicodeString, attributes: u32, root_directory: HANDLE) -> Self {
        Self {
            length: size_of::<Self>() as u32,
            root_directory,
            object_name,
            attributes,
            security_descriptor: ptr::null_mut(),
            security_quality_of_service: ptr::null_mut(),
        }
    }
}

/// `PfnNtOpenFile`, the `NtOpenFile` signature.
type PfnNtOpenFile =
    unsafe extern "system" fn(*mut HANDLE, u32, *const ObjectAttributes, *mut IoStatusBlock, u32, u32) -> i32;

/// `WinNTControl`, the `ntdll` entry points the server uses.
pub struct WinNTControl {
    /// The module, held only so it stays loaded.
    _ntdll: HMODULE,
    open_file: PfnNtOpenFile,
}

// SAFETY: both fields are process-global and only read after the singleton is
// initialized; the module handle is never freed.
#[allow(unsafe_code)]
unsafe impl Send for WinNTControl {}
#[allow(unsafe_code)]
unsafe impl Sync for WinNTControl {}

impl WinNTControl {
    /// `GetInstance`. The lookup happens once; a failure is remembered.
    fn get_instance() -> Result<&'static Self, HResult> {
        static INSTANCE: OnceLock<Result<WinNTControl, HResult>> = OnceLock::new();
        INSTANCE.get_or_init(Self::load).as_ref().map_err(|result| *result)
    }

    /// Loads `ntdll.dll` and resolves `NtOpenFile`.
    #[allow(unsafe_code)]
    fn load() -> Result<Self, HResult> {
        let name: Vec<u16> = "ntdll.dll".encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: the name is NUL-terminated and the flags restrict the search
        // to System32.
        let ntdll = unsafe { LoadLibraryExW(name.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if ntdll.is_null() {
            // SAFETY: reads the calling thread's last-error value.
            return Err(HResult::from_win32(unsafe { GetLastError() }));
        }

        // SAFETY: `ntdll` is a live module and the name is NUL-terminated.
        let symbol: FARPROC = unsafe { GetProcAddress(ntdll, c"NtOpenFile".as_ptr().cast()) };
        let Some(symbol) = symbol else {
            // SAFETY: reads the calling thread's last-error value.
            return Err(HResult::from_win32(unsafe { GetLastError() }));
        };

        // SAFETY: `NtOpenFile` has the documented signature above.
        let open_file = unsafe { mem::transmute::<unsafe extern "system" fn() -> isize, PfnNtOpenFile>(symbol) };
        Ok(Self {
            _ntdll: ntdll,
            open_file,
        })
    }

    /// `NtOpenFile`, documented at
    /// <https://learn.microsoft.com/windows/win32/api/winternl/nf-winternl-ntopenfile>.
    ///
    /// # Safety
    ///
    /// `file_handle` must be a valid out-pointer for a handle, and
    /// `object_attributes` and `io_status_block` must point to live, aligned
    /// values for the duration of the call.
    pub unsafe fn nt_open_file(
        file_handle: *mut HANDLE,
        desired_access: u32,
        object_attributes: *const ObjectAttributes,
        io_status_block: *mut IoStatusBlock,
        share_access: u32,
        open_options: u32,
    ) -> NtStatus {
        match Self::get_instance() {
            Ok(instance) => {
                // SAFETY: the caller passes live pointers, as the NT API requires.
                let status = unsafe {
                    (instance.open_file)(
                        file_handle,
                        desired_access,
                        object_attributes,
                        io_status_block,
                        share_access,
                        open_options,
                    )
                };
                NtStatus(status)
            }
            Err(result) => NtStatus::from_hresult(result),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ntdll_loads_and_nt_open_file_resolves() {
        assert!(WinNTControl::get_instance().is_ok());
    }

    #[test]
    fn a_name_is_counted_in_bytes_and_leaves_room_for_a_terminator() {
        let mut name: Vec<u16> = "\\Device".encode_utf16().collect();
        let string = UnicodeString::new(&mut name);

        assert_eq!(string.length, 14);
        assert_eq!(string.maximum_length, 16);
        assert_eq!(string.buffer, name.as_mut_ptr());
    }
}
