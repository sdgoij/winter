//! `DirectReadData` — a direct read hands input events back untouched.
//!
//! Ported from `readDataDirect.hpp`/`.cpp`. `ReadConsoleInput` returns as soon
//! as at least one event is waiting, up to the requested count; it waits only
//! when none is. Upstream's `Notify` also checks the wait termination reason,
//! which is the server's queue (ADR 015), so the portable form is the event
//! read.

use crate::input_buffer::InputBuffer;
use crate::read_data::ReadData;
use types::InputRecord;

/// A direct read: up to `event_read_count` input events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectReadData {
    event_read_count: usize,
}

impl DirectReadData {
    /// Creates a read that returns at most `event_read_count` events.
    pub const fn new(event_read_count: usize) -> Self {
        Self { event_read_count }
    }
}

impl ReadData for DirectReadData {
    type Output = Vec<InputRecord>;

    fn read(&mut self, input: &mut InputBuffer) -> Option<Vec<InputRecord>> {
        if self.event_read_count == 0 {
            return Some(Vec::new());
        }
        let events = input.read(self.event_read_count);
        (!events.is_empty()).then_some(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::{FocusEventRecord, KeyEventRecord, MouseEventRecord};

    #[test]
    fn a_direct_read_returns_at_least_one_event() {
        let mut input = InputBuffer::new();
        input.write(InputRecord::Focus(FocusEventRecord { focused: true }));
        input.write(InputRecord::Key(KeyEventRecord::pressed('a')));
        input.write(InputRecord::Mouse(MouseEventRecord::moved((3, 4))));

        let mut read = DirectReadData::new(2);
        let first = read.read(&mut input).expect("events");
        assert_eq!(first.len(), 2);
        assert!(first[0].is_key() || matches!(first[0], InputRecord::Focus(_)));

        let second = read.read(&mut input).expect("one more");
        assert_eq!(second.len(), 1);
        assert!(read.read(&mut input).is_none());
    }

    #[test]
    fn a_direct_read_waits_when_nothing_arrived() {
        let mut input = InputBuffer::new();
        let mut read = DirectReadData::new(4);
        assert!(read.read(&mut input).is_none());
    }

    #[test]
    fn an_empty_request_completes_with_no_events() {
        let mut input = InputBuffer::new();
        input.write(InputRecord::Key(KeyEventRecord::pressed('a')));

        let mut read = DirectReadData::new(0);
        assert_eq!(read.read(&mut input), Some(Vec::new()));
        // The zero-count read consumed nothing.
        assert_eq!(input.len(), 1);
    }
}
