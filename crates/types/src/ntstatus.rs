//! `NTSTATUS`, the status a completed console request carries.
//!
//! The API routines return an [`HResult`]; the message's reply
//! status is an `NTSTATUS`, and the two differ, so
//! [`NtStatus::from_hresult`] ports upstream's `NTSTATUS_FROM_HRESULT`. Only
//! the values the ported server uses are named here.

use core::fmt;

use crate::HResult;

/// `FACILITY_NTWIN32`, the facility a converted Win32 code lands in.
const FACILITY_NTWIN32: u32 = 0x7 << 16;
/// `ERROR_SEVERITY_ERROR`.
const ERROR_SEVERITY_ERROR: u32 = 0xC000_0000;

/// An `NTSTATUS`.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NtStatus(pub i32);

impl NtStatus {
    /// `STATUS_SUCCESS`.
    pub const SUCCESS: Self = Self(0);
    /// `STATUS_ALERTED`, a wait ended because Ctrl+Break was pressed.
    pub const ALERTED: Self = Self(0x0000_0101);
    /// `STATUS_BUFFER_TOO_SMALL`. The alias API depends on this exact code.
    pub const BUFFER_TOO_SMALL: Self = Self(0xC000_0023u32 as i32);
    /// `STATUS_ILLEGAL_FUNCTION`, an unknown or mismatched API request.
    pub const ILLEGAL_FUNCTION: Self = Self(0xC000_008Cu32 as i32);
    /// `STATUS_UNSUCCESSFUL`, a request no routine handled.
    pub const UNSUCCESSFUL: Self = Self(0xC000_0001u32 as i32);
    /// `STATUS_INVALID_PARAMETER`, an argument the request cannot carry.
    pub const INVALID_PARAMETER: Self = Self(0xC000_000Du32 as i32);
    /// `STATUS_INVALID_BUFFER_SIZE`, a name or path outside its fixed buffer.
    pub const INVALID_BUFFER_SIZE: Self = Self(0xC000_0206u32 as i32);

    /// Whether the status reports success.
    pub const fn is_success(self) -> bool {
        self.0 >= 0
    }

    /// `NTSTATUS_FROM_HRESULT`, the conversion `host/precomp.h` defines.
    ///
    /// Upstream converts through `NTSTATUS_FROM_WIN32(HRESULT_CODE(hr))`: the
    /// low sixteen bits become a Win32 error in the `FACILITY_NTWIN32` facility.
    pub const fn from_hresult(result: HResult) -> Self {
        let code = result.code();
        if code == 0 {
            return Self::SUCCESS;
        }
        Self(((code as u32 & 0xffff) | FACILITY_NTWIN32 | ERROR_SEVERITY_ERROR) as i32)
    }
}

impl fmt::Display for NtStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "NTSTATUS {:#010x}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_constants_are_the_windows_values() {
        assert_eq!(NtStatus::SUCCESS.0, 0);
        assert_eq!(NtStatus::ALERTED.0, 0x0000_0101);
        assert_eq!(NtStatus::BUFFER_TOO_SMALL.0, 0xC000_0023u32 as i32);
        assert_eq!(NtStatus::ILLEGAL_FUNCTION.0, 0xC000_008Cu32 as i32);
        assert_eq!(NtStatus::UNSUCCESSFUL.0, 0xC000_0001u32 as i32);
        assert_eq!(NtStatus::INVALID_PARAMETER.0, 0xC000_000Du32 as i32);
        assert_eq!(NtStatus::INVALID_BUFFER_SIZE.0, 0xC000_0206u32 as i32);
    }

    #[test]
    fn success_is_non_negative() {
        assert!(NtStatus::SUCCESS.is_success());
        assert!(NtStatus::ALERTED.is_success());
        assert!(!NtStatus::BUFFER_TOO_SMALL.is_success());
        assert!(!NtStatus::ILLEGAL_FUNCTION.is_success());
    }

    #[test]
    fn an_hresult_converts_through_its_low_bits() {
        assert_eq!(NtStatus::from_hresult(HResult::S_OK), NtStatus::SUCCESS);
        // E_FAIL is 0x80004005; its code, 0x4005, lands in FACILITY_NTWIN32.
        assert_eq!(NtStatus::from_hresult(HResult::E_FAIL).0, 0xC007_4005u32 as i32);
        assert_eq!(NtStatus::from_hresult(HResult::E_UNEXPECTED).0, 0xC007_FFFFu32 as i32);
    }

    #[test]
    fn display_is_the_hex_value() {
        assert_eq!(NtStatus::ILLEGAL_FUNCTION.to_string(), "NTSTATUS 0xc000008c");
    }
}
