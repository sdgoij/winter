//! `WaitTerminationReason`, why a queued console wait woke.
//!
//! Ported from `src/server/WaitTerminationReason.h`. Upstream's `NoReason` is
//! the empty flag set.

use bitflags::bitflags;

bitflags! {
    /// The reason a console wait block was terminated.
    ///
    /// A read treats Ctrl+C as "keep waiting" and Ctrl+Break as "return
    /// alerted"; the other two end the wait because its thread or handle is
    /// going away.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct WaitTerminationReason: u8 {
        /// Ctrl+C was pressed. A read ignores it and keeps waiting.
        const CTRL_C = 0x1;
        /// Ctrl+Break was pressed. A read returns `STATUS_ALERTED`.
        const CTRL_BREAK = 0x2;
        /// The thread that owns the wait is exiting.
        const THREAD_DYING = 0x4;
        /// The handle the wait is on is closing.
        const HANDLE_CLOSING = 0x8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_reason_is_the_empty_set() {
        assert!(WaitTerminationReason::empty().is_empty());
    }

    #[test]
    fn the_flags_are_the_console_bits() {
        assert_eq!(WaitTerminationReason::CTRL_C.bits(), 0x1);
        assert_eq!(WaitTerminationReason::CTRL_BREAK.bits(), 0x2);
        assert_eq!(WaitTerminationReason::THREAD_DYING.bits(), 0x4);
        assert_eq!(WaitTerminationReason::HANDLE_CLOSING.bits(), 0x8);
    }

    #[test]
    fn reasons_combine() {
        let reason = WaitTerminationReason::CTRL_C | WaitTerminationReason::THREAD_DYING;
        assert!(reason.contains(WaitTerminationReason::CTRL_C));
        assert!(reason.contains(WaitTerminationReason::THREAD_DYING));
        assert!(!reason.contains(WaitTerminationReason::HANDLE_CLOSING));
    }
}
