//! `RAW_READ_DATA` — a raw read hands characters back with no edit line.
//!
//! Ported from `readDataRaw.hpp`/`.cpp`. Upstream's `Notify` checks the wait
//! termination reason and then calls `ReadCharacterInput`; the termination
//! reasons are the server's wait queue (ADR 015), so the portable form is the
//! character read itself. A read that waits carries nothing forward: it only
//! waits when no character was available, so a retry starts from the same
//! state.

use crate::input_buffer::InputBuffer;
use crate::read_data::ReadData;
use crate::stream::read_character_input;

/// A raw read: up to `capacity` characters, no edit line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawReadData {
    capacity: usize,
}

impl RawReadData {
    /// Creates a read that returns at most `capacity` characters.
    pub const fn new(capacity: usize) -> Self {
        Self { capacity }
    }
}

impl ReadData for RawReadData {
    type Output = String;

    fn read(&mut self, input: &mut InputBuffer) -> Option<String> {
        read_character_input(input, self.capacity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::{InputRecord, KeyEventRecord};

    fn press(character: char) -> InputRecord {
        InputRecord::Key(KeyEventRecord::pressed(character))
    }

    #[test]
    fn a_raw_read_returns_the_characters_waiting() {
        let mut input = InputBuffer::new();
        input.write(press('h'));
        input.write(press('i'));

        let mut read = RawReadData::new(8);
        assert_eq!(read.read(&mut input).as_deref(), Some("hi"));
        assert!(read.read(&mut input).is_none());
    }

    #[test]
    fn a_raw_read_waits_when_nothing_arrived() {
        let mut input = InputBuffer::new();
        let mut read = RawReadData::new(8);
        assert!(read.read(&mut input).is_none());
    }

    #[test]
    fn the_capacity_limits_one_read() {
        let mut input = InputBuffer::new();
        input.write(press('a'));
        input.write(press('b'));
        input.write(press('c'));

        let mut read = RawReadData::new(2);
        assert_eq!(read.read(&mut input).as_deref(), Some("ab"));

        let mut read = RawReadData::new(2);
        assert_eq!(read.read(&mut input).as_deref(), Some("c"));
    }
}
