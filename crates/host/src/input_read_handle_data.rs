//! `INPUT_READ_HANDLE_DATA`, the state a console input handle keeps across
//! read calls.
//!
//! Ported from `inputReadHandleData.h` and `inputReadHandleData.cpp`.
//!
//! A read that cannot fill the client's buffer leaves the rest pending here so
//! the next read on the same handle resumes it, and the count of readers queued
//! on the handle lets a close tell whether any are still waiting. Upstream holds
//! the count in an atomic because the server's wait threads share the handle;
//! here the owning state is borrowed mutably, so a plain counter is enough.

/// The continuation state for one console input handle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputReadHandleData {
    /// Whether part of a read's input is stored in [`Self::buffer`].
    input_pending: bool,
    /// Whether the pending input belongs to a multiline read.
    multiline: bool,
    /// How many readers are queued on this handle.
    read_count: usize,
    /// The part of a read that could not be returned yet.
    buffer: String,
}

impl InputReadHandleData {
    /// Creates a handle with no readers and no pending input.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one more reader waiting on this handle.
    pub fn increment_read_count(&mut self) {
        self.read_count += 1;
    }

    /// Records one fewer reader waiting on this handle.
    ///
    /// # Panics
    ///
    /// If no reader is waiting. Upstream treats the underflow as a programming
    /// error, so this fails fast rather than wrapping.
    pub fn decrement_read_count(&mut self) {
        self.read_count = self.read_count.checked_sub(1).expect("input read count underflow");
    }

    /// Returns how many readers are waiting on this handle.
    pub const fn read_count(&self) -> usize {
        self.read_count
    }

    /// Returns whether part of a read's input is stored.
    pub const fn is_input_pending(&self) -> bool {
        self.input_pending
    }

    /// Returns whether the pending input belongs to a multiline read.
    ///
    /// # Panics
    ///
    /// If no input is pending; there is no multiline continuation without one,
    /// which upstream asserts.
    pub fn is_multiline_input(&self) -> bool {
        assert!(self.input_pending, "multiline input without pending input");
        self.multiline
    }

    /// Stores `pending` as the continuation of a single-line read.
    pub fn save_pending_input(&mut self, pending: &str) {
        self.input_pending = true;
        self.update_pending(pending);
    }

    /// Stores `pending` as the continuation of a multiline read.
    pub fn save_multiline_pending_input(&mut self, pending: &str) {
        self.multiline = true;
        self.save_pending_input(pending);
    }

    /// Replaces the stored continuation.
    pub fn update_pending(&mut self, pending: &str) {
        self.buffer.clear();
        self.buffer.push_str(pending);
    }

    /// Clears the continuation once it has been consumed.
    pub fn complete_pending(&mut self) {
        self.input_pending = false;
        self.multiline = false;
        self.buffer.clear();
    }

    /// Returns the stored continuation.
    pub fn pending_input(&self) -> &str {
        &self.buffer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_handle_has_no_readers_and_no_input() {
        let handle = InputReadHandleData::new();
        assert_eq!(handle.read_count(), 0);
        assert!(!handle.is_input_pending());
        assert_eq!(handle.pending_input(), "");
    }

    #[test]
    fn readers_are_counted() {
        let mut handle = InputReadHandleData::new();
        handle.increment_read_count();
        handle.increment_read_count();
        assert_eq!(handle.read_count(), 2);

        handle.decrement_read_count();
        assert_eq!(handle.read_count(), 1);
    }

    #[test]
    #[should_panic(expected = "input read count underflow")]
    fn decrementing_past_zero_is_a_bug() {
        let mut handle = InputReadHandleData::new();
        handle.decrement_read_count();
    }

    #[test]
    fn a_pending_read_is_kept_until_completed() {
        let mut handle = InputReadHandleData::new();
        handle.save_pending_input("abc");

        assert!(handle.is_input_pending());
        assert!(!handle.is_multiline_input());
        assert_eq!(handle.pending_input(), "abc");

        handle.complete_pending();
        assert!(!handle.is_input_pending());
        assert_eq!(handle.pending_input(), "");
    }

    #[test]
    fn multiline_pending_input_is_marked() {
        let mut handle = InputReadHandleData::new();
        handle.save_multiline_pending_input("a\nb");

        assert!(handle.is_input_pending());
        assert!(handle.is_multiline_input());
        assert_eq!(handle.pending_input(), "a\nb");

        handle.complete_pending();
        assert!(!handle.is_input_pending());
    }

    #[test]
    #[should_panic(expected = "multiline input without pending input")]
    fn multiline_without_pending_is_a_bug() {
        InputReadHandleData::new().is_multiline_input();
    }

    #[test]
    fn updating_pending_replaces_the_continuation() {
        let mut handle = InputReadHandleData::new();
        handle.save_pending_input("one");
        handle.update_pending("two");
        assert_eq!(handle.pending_input(), "two");
    }
}
