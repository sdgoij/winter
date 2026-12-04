//! `HRESULT`, the status a console API routine returns.
//!
//! The console server's routines report success and failure as an `HRESULT`;
//! [`NtStatus`](crate::NtStatus) is the status the reply carries back to the
//! client. Only the values the ported routines use are named here.

use core::fmt;

/// `FACILITY_WIN32`, the facility a converted Win32 code lands in.
const FACILITY_WIN32: u32 = 0x7 << 16;
/// The `HRESULT` error severity bit.
const SEVERITY_ERROR: u32 = 0x8000_0000;

/// An `HRESULT`.
///
/// Success is non-negative; failure is negative. The value is kept bit-for-bit
/// as the Windows type defines it.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HResult(pub i32);

impl HResult {
    /// `S_OK`, success.
    pub const S_OK: Self = Self(0);
    /// `E_FAIL`, an unspecified failure.
    pub const E_FAIL: Self = Self(0x8000_4005u32 as i32);
    /// `E_UNEXPECTED`, a failure no routine predicted.
    pub const E_UNEXPECTED: Self = Self(0x8000_FFFFu32 as i32);
    /// `E_HANDLE`, an invalid handle.
    pub const E_HANDLE: Self = Self(0x8007_0006u32 as i32);
    /// `E_NOT_VALID_STATE`, an operation against corrupt or closed state.
    pub const E_NOT_VALID_STATE: Self = Self(0x8007_0009u32 as i32);
    /// `E_INVALIDARG`, an argument the routine cannot accept.
    pub const E_INVALIDARG: Self = Self(0x8007_0057u32 as i32);
    /// `E_ACCESSDENIED`, an access a handle was not granted.
    pub const E_ACCESSDENIED: Self = Self(0x8007_0005u32 as i32);
    /// `E_NOTIMPL`, an operation this build does not implement.
    pub const E_NOTIMPL: Self = Self(0x8000_4001u32 as i32);

    /// Whether the result reports success, upstream's `SUCCEEDED`.
    pub const fn is_success(self) -> bool {
        self.0 >= 0
    }

    /// The low sixteen bits, upstream's `HRESULT_CODE`. `NTSTATUS_FROM_HRESULT`
    /// converts through this.
    pub const fn code(self) -> u16 {
        (self.0 & 0xffff) as u16
    }

    /// `HRESULT_FROM_WIN32`: a Win32 error code as an `HRESULT`.
    ///
    /// A zero code is success; otherwise the code lands in `FACILITY_WIN32`
    /// with the error severity bit set.
    pub const fn from_win32(code: u32) -> Self {
        if code == 0 {
            return Self::S_OK;
        }
        if (code as i32) < 0 {
            return Self(code as i32);
        }
        Self(((code & 0xffff) | FACILITY_WIN32 | SEVERITY_ERROR) as i32)
    }
}

impl Default for HResult {
    /// A result defaulting to success, for a mock that does not configure one.
    fn default() -> Self {
        Self::S_OK
    }
}

impl fmt::Display for HResult {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "HRESULT {:#010x}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_is_non_negative() {
        assert!(HResult::S_OK.is_success());
        assert!(!HResult::E_FAIL.is_success());
        assert!(!HResult::E_UNEXPECTED.is_success());
    }

    #[test]
    fn the_codes_are_the_windows_values() {
        assert_eq!(HResult::E_FAIL.0, 0x8000_4005u32 as i32);
        assert_eq!(HResult::E_UNEXPECTED.0, 0x8000_FFFFu32 as i32);
        assert_eq!(HResult::E_FAIL.code(), 0x4005);
        assert_eq!(HResult::S_OK.code(), 0);
    }

    #[test]
    fn a_win32_error_converts_to_its_facility() {
        assert_eq!(HResult::from_win32(0), HResult::S_OK);
        // ERROR_IO_PENDING is 997.
        assert_eq!(HResult::from_win32(997).0, 0x8007_03E5u32 as i32);
        // ERROR_INVALID_HANDLE is 6, which is E_HANDLE.
        assert_eq!(HResult::from_win32(6), HResult::E_HANDLE);
    }

    #[test]
    fn display_is_the_hex_value() {
        assert_eq!(HResult::E_FAIL.to_string(), "HRESULT 0x80004005");
    }
}
