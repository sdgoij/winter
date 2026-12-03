//! `HRESULT`, the status a console API routine returns.
//!
//! The console server's routines report success and failure as an `HRESULT`;
//! [`NtStatus`](crate::NtStatus) is the status the reply carries back to the
//! client. Only the values the ported routines use are named here.

use core::fmt;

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

    /// Whether the result reports success, upstream's `SUCCEEDED`.
    pub const fn is_success(self) -> bool {
        self.0 >= 0
    }

    /// The low sixteen bits, upstream's `HRESULT_CODE`. `NTSTATUS_FROM_HRESULT`
    /// converts through this.
    pub const fn code(self) -> u16 {
        (self.0 & 0xffff) as u16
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
    fn display_is_the_hex_value() {
        assert_eq!(HResult::E_FAIL.to_string(), "HRESULT 0x80004005");
    }
}
