//! The system timer period while the shell runs.
//!
//! The reactor schedules the next tick with a `DispatcherQueueTimer`, and its
//! shortest interval is the system timer period: 15.6 ms unless a process asks
//! for better. A pty draining output wants to come back in about a millisecond,
//! not a frame, or the shell idles between bursts. The shell raises the period
//! for its lifetime; Windows rounds a requested 1 ms to whatever it allows.

use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};

/// Holds the raised timer period, and lowers it again on drop.
pub struct TimerResolution(u32);

impl TimerResolution {
    /// Raises the system timer period to `period` milliseconds, if allowed.
    pub fn new(period: u32) -> Option<Self> {
        // SAFETY: `timeBeginPeriod` only changes the process-wide timer period;
        // the matching `timeEndPeriod` runs in `Drop`.
        let result = unsafe { timeBeginPeriod(period) };
        (result == 0).then_some(Self(period))
    }
}

impl Drop for TimerResolution {
    fn drop(&mut self) {
        // SAFETY: balances the `timeBeginPeriod` in `new`.
        unsafe { timeEndPeriod(self.0) };
    }
}
