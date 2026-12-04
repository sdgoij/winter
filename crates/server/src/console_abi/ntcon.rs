//! `ntcon.h` — the console constants that are not in the public SDK headers.
//!
//! Ported from the DDK header the Windows Terminal repo vendors under
//! `dep/Console/ntcon.h`.

use core::ffi::c_void;

/// `CONSOLE_DETACHED_PROCESS`, a process started without a console.
pub const CONSOLE_DETACHED_PROCESS: *mut c_void = -1isize as *mut c_void;
/// `CONSOLE_NEW_CONSOLE`.
pub const CONSOLE_NEW_CONSOLE: *mut c_void = -2isize as *mut c_void;
/// `CONSOLE_CREATE_NO_WINDOW`.
pub const CONSOLE_CREATE_NO_WINDOW: *mut c_void = -3isize as *mut c_void;

/// `SYSTEM_ROOT_CONSOLE_EVENT`.
pub const SYSTEM_ROOT_CONSOLE_EVENT: u32 = 3;
/// `CONSOLE_GRAPHICS_BUFFER`.
pub const CONSOLE_GRAPHICS_BUFFER: u32 = 2;

/// `CONSOLE_READ_NOREMOVE`, a peek rather than a read.
pub const CONSOLE_READ_NOREMOVE: u16 = 0x0001;
/// `CONSOLE_READ_NOWAIT`, return immediately rather than wait for input.
pub const CONSOLE_READ_NOWAIT: u16 = 0x0002;
/// `CONSOLE_READ_VALID`, the flags a `GetConsoleInput` request may set.
pub const CONSOLE_READ_VALID: u16 = CONSOLE_READ_NOREMOVE | CONSOLE_READ_NOWAIT;

/// `CONSOLE_IGNORE_CTRL_C`, in `PEB::ProcessParameters::ConsoleFlags`.
pub const CONSOLE_IGNORE_CTRL_C: u32 = 0x1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_read_flags_are_the_header_values() {
        assert_eq!(CONSOLE_READ_NOREMOVE, 0x0001);
        assert_eq!(CONSOLE_READ_NOWAIT, 0x0002);
        assert_eq!(CONSOLE_READ_VALID, 0x0003);
    }

    #[test]
    fn a_valid_request_sets_no_bit_outside_the_mask() {
        for flags in 0..=CONSOLE_READ_VALID {
            assert_eq!(flags & !CONSOLE_READ_VALID, 0);
        }
        assert_ne!(0x0004 & !CONSOLE_READ_VALID, 0);
    }
}
