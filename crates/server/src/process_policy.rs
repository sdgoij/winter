//! `ConsoleProcessPolicy` — what a connected client may read and write across
//! its console handles.
//!
//! Ported from `src/server/ProcessPolicy.h` and `.cpp`. Upstream resolves the
//! policy from the client's process token through two checks in the `Internal`
//! namespace; those are out of the open-source tree, and the build here uses the
//! published stubs (`src/internal/stubs.cpp`), which report no restriction. So
//! the ported rule is upstream's: a client whose token can be opened may read
//! the output buffer and write the input buffer; one whose token cannot is
//! denied both.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use core::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::TOKEN_READ;
use windows_sys::Win32::System::Threading::OpenProcessToken;

/// `ConsoleProcessPolicy`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleProcessPolicy {
    can_read_output_buffer: bool,
    can_write_input_buffer: bool,
}

impl ConsoleProcessPolicy {
    /// `s_CreateInstance`. Opens the process's token and applies the policy
    /// checks; a token that cannot be opened yields the blocking default.
    // A handle is validated by the kernel; null is the documented "could not
    // open" input, and upstream's signature takes the handle the same way.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    #[allow(unsafe_code)]
    pub fn create_instance(process: HANDLE) -> Self {
        let mut token: HANDLE = ptr::null_mut();
        // SAFETY: `process` is the caller's handle; `token` is a valid
        // out-pointer and receives an owned handle on success.
        let opened = unsafe { OpenProcessToken(process, TOKEN_READ, &mut token) } != 0;
        if !opened {
            return Self::default();
        }

        // SAFETY: the call succeeded, so `token` is a handle this process owns;
        // upstream closes it with `wil::unique_handle`.
        unsafe { CloseHandle(token) };

        // The internal AppModel and integrity-level checks are the open-source
        // stubs here: neither blocks.
        Self {
            can_read_output_buffer: true,
            can_write_input_buffer: true,
        }
    }

    /// Whether the client may read back from the output buffers.
    pub const fn can_read_output_buffer(&self) -> bool {
        self.can_read_output_buffer
    }

    /// Whether the client may write into the input buffer.
    pub const fn can_write_input_buffer(&self) -> bool {
        self.can_write_input_buffer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    #[test]
    fn a_process_that_cannot_be_opened_is_blocked() {
        let policy = ConsoleProcessPolicy::create_instance(ptr::null_mut());

        assert!(!policy.can_read_output_buffer());
        assert!(!policy.can_write_input_buffer());
    }

    #[test]
    fn the_calling_process_is_allowed() {
        // SAFETY: GetCurrentProcess returns a pseudo-handle that is always
        // valid for the caller.
        let policy = ConsoleProcessPolicy::create_instance(unsafe { GetCurrentProcess() });

        assert!(policy.can_read_output_buffer());
        assert!(policy.can_write_input_buffer());
    }

    #[test]
    fn the_default_blocks_both() {
        let policy = ConsoleProcessPolicy::default();

        assert!(!policy.can_read_output_buffer());
        assert!(!policy.can_write_input_buffer());
    }
}
