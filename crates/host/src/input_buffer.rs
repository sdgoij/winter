//! `InputBuffer` — the console's pending input records.
//!
//! Ported from `src/host/inputBuffer.cpp`. Upstream's buffer also owns the
//! `TerminalInput` encoder and the Win32 read buffering (code-page conversion,
//! wait queues, `NTSTATUS`). In this port the encoder lives in `term` and the
//! input modes in the adapter (ADR 009), so the buffer is the storage, its
//! modes and the coalescing rules; a reader takes what is there and keeps the
//! remainder itself.

use std::collections::VecDeque;

use types::{ControlKeyState, InputRecord, KeyEventRecord, MouseEventFlags};

/// The console's input modes, the `ENABLE_*` flags of `InputMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputMode(u32);

impl InputMode {
    // The values are the `ENABLE_*` flags a client passes to `SetConsoleMode`;
    // a mode is carried between the client and the host as these raw bits, so
    // each one has to keep the SDK's value. `ENABLE_VIRTUAL_TERMINAL_INPUT` is
    // `0x0200`, not the bit after `ENABLE_WINDOW_INPUT`.
    /// `ENABLE_PROCESSED_INPUT` — Ctrl+C and friends are handled by the host.
    pub const PROCESSED: Self = Self(0x0001);
    /// `ENABLE_LINE_INPUT` — reads wait for a carriage return.
    pub const LINE: Self = Self(0x0002);
    /// `ENABLE_ECHO_INPUT` — read characters are echoed.
    pub const ECHO: Self = Self(0x0004);
    /// `ENABLE_WINDOW_INPUT` — window size changes are reported.
    pub const WINDOW: Self = Self(0x0008);
    /// `ENABLE_MOUSE_INPUT` — mouse events are reported.
    pub const MOUSE: Self = Self(0x0010);
    /// `ENABLE_INSERT_MODE` — typed characters insert rather than overwrite.
    pub const INSERT: Self = Self(0x0020);
    /// `ENABLE_QUICK_EDIT_MODE` — the mouse selects text in the console.
    pub const QUICK_EDIT: Self = Self(0x0040);
    /// `ENABLE_EXTENDED_FLAGS` — lets a client change `ENABLE_QUICK_EDIT_MODE`.
    pub const EXTENDED_FLAGS: Self = Self(0x0080);
    /// `ENABLE_VIRTUAL_TERMINAL_INPUT` — input is translated to VT sequences.
    pub const VIRTUAL_TERMINAL: Self = Self(0x0200);

    /// The mode a new console starts in.
    pub const fn new_console() -> Self {
        Self(Self::LINE.0 | Self::PROCESSED.0 | Self::ECHO.0 | Self::MOUSE.0)
    }

    /// Returns whether every bit in `other` is set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Returns a mode set with `other` added.
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns a mode set with `other` removed.
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Returns the raw `ENABLE_*` bits, as the console API carries them.
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Returns a mode from the raw `ENABLE_*` bits.
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }
}

impl Default for InputMode {
    fn default() -> Self {
        Self::new_console()
    }
}

/// The records a client has written but not yet read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputBuffer {
    modes: InputMode,
    storage: VecDeque<InputRecord>,
}

impl InputBuffer {
    /// Creates an empty buffer with the default console modes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the input modes.
    pub const fn modes(&self) -> InputMode {
        self.modes
    }

    /// Replaces the input modes.
    pub fn set_modes(&mut self, modes: InputMode) {
        self.modes = modes;
    }

    /// Returns whether input is translated to VT sequences.
    pub const fn is_virtual_terminal_input(&self) -> bool {
        self.modes.contains(InputMode::VIRTUAL_TERMINAL)
    }

    /// Returns the number of pending records.
    pub fn len(&self) -> usize {
        self.storage.len()
    }

    /// Returns whether no records are pending.
    pub fn is_empty(&self) -> bool {
        self.storage.is_empty()
    }

    /// Stores one record, coalescing it with the last when it is a repeat.
    ///
    /// Returns the number of records stored, which is one whether the record
    /// was appended or merged.
    pub fn write(&mut self, record: InputRecord) -> usize {
        if self.storage.is_empty() || !self.coalesce(&record) {
            self.storage.push_back(record);
        }
        1
    }

    /// Stores a batch of records.
    ///
    /// Upstream only coalesces a single record at a time, because callers
    /// depend on a batch keeping its boundaries; a batch of one takes the
    /// coalescing path.
    pub fn write_events(&mut self, records: impl IntoIterator<Item = InputRecord>) -> usize {
        let mut records = records.into_iter();
        let Some(first) = records.next() else {
            return 0;
        };

        let rest: Vec<InputRecord> = records.collect();
        if rest.is_empty() {
            return self.write(first);
        }

        self.storage.push_back(first);
        let written = 1 + rest.len();
        self.storage.extend(rest);
        written
    }

    /// Inserts `records` before everything already stored.
    pub fn prepend(&mut self, records: impl IntoIterator<Item = InputRecord>) -> usize {
        let mut existing = std::mem::take(&mut self.storage);
        let written = self.write_events(records);
        self.storage.append(&mut existing);
        written
    }

    /// Stores `text` as one key record per character.
    ///
    /// A NUL character is `Ctrl+@` on a PC keyboard, and is stored as such, as
    /// upstream's `VkKeyScanW(0)` reports.
    pub fn write_text(&mut self, text: &str) -> usize {
        let mut written = 0;
        for character in text.chars() {
            let control_keys = if character == '\0' {
                ControlKeyState {
                    left_ctrl: true,
                    ..ControlKeyState::default()
                }
            } else {
                ControlKeyState::default()
            };
            self.storage.push_back(InputRecord::Key(KeyEventRecord {
                control_keys,
                ..KeyEventRecord::pressed(character)
            }));
            written += 1;
        }
        written
    }

    /// Copies up to `count` records without removing them.
    pub fn peek(&self, count: usize) -> Vec<InputRecord> {
        self.storage.iter().take(count).copied().collect()
    }

    /// Removes and returns up to `count` records.
    pub fn read(&mut self, count: usize) -> Vec<InputRecord> {
        let take = count.min(self.storage.len());
        self.storage.drain(..take).collect()
    }

    /// Removes the next record, splitting a repeated key press into single
    /// presses.
    ///
    /// Upstream's `InputBuffer::Read(..., Stream = true)` hands a key that was
    /// coalesced with repeat count `N` over `N` calls, each standing for one
    /// press. The raw character read is the stream consumer, so it takes this
    /// path rather than [`read`](Self::read).
    pub fn read_streamed(&mut self) -> Option<InputRecord> {
        if let InputRecord::Key(key) = self.storage.front()?
            && key.repeat_count > 1
        {
            let mut single = *key;
            single.repeat_count = 1;
            if let Some(InputRecord::Key(stored)) = self.storage.front_mut() {
                stored.repeat_count -= 1;
            }
            return Some(InputRecord::Key(single));
        }
        self.storage.pop_front()
    }

    /// Drops every pending record.
    pub fn flush(&mut self) {
        self.storage.clear();
    }

    /// Drops every pending record that is not a key event.
    pub fn flush_all_but_keys(&mut self) {
        self.storage.retain(InputRecord::is_key);
    }

    /// Merges `incoming` into the last record when the two describe one event.
    fn coalesce(&mut self, incoming: &InputRecord) -> bool {
        let Some(last) = self.storage.back_mut() else {
            return false;
        };

        match (last, incoming) {
            (InputRecord::Mouse(last), InputRecord::Mouse(incoming))
                if last.event_flags.contains(MouseEventFlags::MOVED)
                    && incoming.event_flags.contains(MouseEventFlags::MOVED) =>
            {
                last.position = incoming.position;
                true
            }
            (InputRecord::WindowSize(last), InputRecord::WindowSize(incoming)) => {
                *last = *incoming;
                true
            }
            // A repeat of the same key press adds to the repeat count. Upstream
            // also merges when the scan code differs under an IME conversion
            // flag, which has no portable counterpart. A `char` cannot be a lone
            // surrogate, so upstream's surrogate-pair exclusion is structural.
            (InputRecord::Key(last), InputRecord::Key(incoming))
                if last.key_down
                    && incoming.key_down
                    && last.scan_code == incoming.scan_code
                    && last.character == incoming.character
                    && last.control_keys == incoming.control_keys =>
            {
                last.repeat_count = last.repeat_count.saturating_add(incoming.repeat_count);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::{FocusEventRecord, KeyEventRecord, MouseEventRecord, WindowSizeEventRecord};

    #[test]
    fn the_input_mode_bits_are_the_console_api_flags() {
        // A mode is the raw `CONSOLE_MODE` a client sees through
        // `GetConsoleMode` and writes with `SetConsoleMode`.
        assert_eq!(InputMode::PROCESSED.bits(), 0x0001);
        assert_eq!(InputMode::LINE.bits(), 0x0002);
        assert_eq!(InputMode::ECHO.bits(), 0x0004);
        assert_eq!(InputMode::WINDOW.bits(), 0x0008);
        assert_eq!(InputMode::MOUSE.bits(), 0x0010);
        assert_eq!(InputMode::INSERT.bits(), 0x0020);
        assert_eq!(InputMode::QUICK_EDIT.bits(), 0x0040);
        assert_eq!(InputMode::EXTENDED_FLAGS.bits(), 0x0080);
        assert_eq!(InputMode::VIRTUAL_TERMINAL.bits(), 0x0200);
        assert_eq!(InputMode::new_console().bits(), 0x0017);
    }

    #[test]
    fn the_input_mode_round_trips_through_its_bits() {
        let mode = InputMode::LINE.with(InputMode::VIRTUAL_TERMINAL);

        assert_eq!(InputMode::from_bits(mode.bits()), mode);
        assert_eq!(mode.bits(), 0x0202);
    }

    fn keys(buffer: &InputBuffer) -> Vec<char> {
        buffer
            .storage
            .iter()
            .filter_map(InputRecord::key)
            .map(|record| record.character)
            .collect()
    }

    #[test]
    fn a_new_console_has_the_default_modes() {
        let buffer = InputBuffer::new();
        assert!(buffer.is_empty());
        assert!(buffer.modes().contains(InputMode::LINE));
        assert!(buffer.modes().contains(InputMode::PROCESSED));
        assert!(buffer.modes().contains(InputMode::ECHO));
        assert!(buffer.modes().contains(InputMode::MOUSE));
        assert!(!buffer.is_virtual_terminal_input());
    }

    #[test]
    fn a_written_record_can_be_read_back() {
        let mut buffer = InputBuffer::new();
        assert_eq!(buffer.write(InputRecord::Key(KeyEventRecord::pressed('a'))), 1);

        let read = buffer.read(1);
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].key().map(|record| record.character), Some('a'));
        assert!(buffer.is_empty());
    }

    #[test]
    fn a_repeated_key_press_adds_to_the_repeat_count() {
        let mut buffer = InputBuffer::new();
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('a')));
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('a')));

        assert_eq!(buffer.len(), 1);
        let record = buffer.peek(1)[0].key().copied().unwrap_or_default();
        assert_eq!(record.repeat_count, 2);
    }

    #[test]
    fn a_streamed_read_splits_a_repeated_key() {
        let mut buffer = InputBuffer::new();
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('a')));
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('a')));
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('a')));

        for _ in 0..3 {
            let record = buffer.read_streamed().expect("a press");
            assert_eq!(
                record.key().map(|key| (key.character, key.repeat_count)),
                Some(('a', 1))
            );
        }
        assert!(buffer.read_streamed().is_none());
    }

    #[test]
    fn a_streamed_read_removes_whole_records_when_they_do_not_repeat() {
        let mut buffer = InputBuffer::new();
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('a')));
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('b')));

        assert_eq!(
            buffer
                .read_streamed()
                .and_then(|record| record.key().map(|key| key.character)),
            Some('a')
        );
        assert_eq!(
            buffer
                .read_streamed()
                .and_then(|record| record.key().map(|key| key.character)),
            Some('b')
        );
        assert!(buffer.read_streamed().is_none());
    }

    #[test]
    fn a_different_key_is_stored_separately() {
        let mut buffer = InputBuffer::new();
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('a')));
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('b')));

        assert_eq!(buffer.len(), 2);
        assert_eq!(keys(&buffer), ['a', 'b']);
    }

    #[test]
    fn a_key_release_is_not_coalesced() {
        let mut buffer = InputBuffer::new();
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('a')));
        buffer.write(InputRecord::Key(KeyEventRecord::released('a')));

        assert_eq!(buffer.len(), 2);
    }

    #[test]
    fn a_mouse_move_updates_the_last_position() {
        let mut buffer = InputBuffer::new();
        buffer.write(InputRecord::Mouse(MouseEventRecord::moved((1, 2))));
        buffer.write(InputRecord::Mouse(MouseEventRecord::moved((3, 4))));

        assert_eq!(buffer.len(), 1);
        let InputRecord::Mouse(record) = buffer.peek(1)[0] else {
            panic!("the record is a mouse event");
        };
        assert_eq!(record.position, (3, 4));
    }

    #[test]
    fn a_window_size_event_replaces_the_previous_one() {
        let mut buffer = InputBuffer::new();
        buffer.write(InputRecord::WindowSize(WindowSizeEventRecord { size: (80, 24) }));
        buffer.write(InputRecord::WindowSize(WindowSizeEventRecord { size: (100, 40) }));

        assert_eq!(buffer.len(), 1);
        assert_eq!(
            buffer.peek(1)[0],
            InputRecord::WindowSize(WindowSizeEventRecord { size: (100, 40) })
        );
    }

    #[test]
    fn a_batch_keeps_its_boundaries() {
        let mut buffer = InputBuffer::new();
        let written = buffer.write_events([
            InputRecord::Key(KeyEventRecord::pressed('a')),
            InputRecord::Key(KeyEventRecord::pressed('a')),
        ]);

        assert_eq!(written, 2);
        assert_eq!(buffer.len(), 2);
    }

    #[test]
    fn a_batch_of_one_coalesces() {
        let mut buffer = InputBuffer::new();
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('a')));
        buffer.write_events([InputRecord::Key(KeyEventRecord::pressed('a'))]);

        assert_eq!(buffer.len(), 1);
    }

    #[test]
    fn written_text_becomes_one_record_per_character() {
        let mut buffer = InputBuffer::new();
        assert_eq!(buffer.write_text("ab"), 2);
        assert_eq!(keys(&buffer), ['a', 'b']);
    }

    #[test]
    fn a_nul_character_is_ctrl_at() {
        let mut buffer = InputBuffer::new();
        buffer.write_text("\0");

        let record = buffer.peek(1)[0].key().copied().unwrap_or_default();
        assert_eq!(record.character, '\0');
        assert!(record.control_keys.left_ctrl);
    }

    #[test]
    fn prepending_puts_the_records_first() {
        let mut buffer = InputBuffer::new();
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('b')));
        buffer.prepend([InputRecord::Key(KeyEventRecord::pressed('a'))]);

        assert_eq!(keys(&buffer), ['a', 'b']);
    }

    #[test]
    fn peek_does_not_consume_and_read_does() {
        let mut buffer = InputBuffer::new();
        buffer.write_text("ab");

        assert_eq!(buffer.peek(1).len(), 1);
        assert_eq!(buffer.len(), 2);
        assert_eq!(buffer.read(1).len(), 1);
        assert_eq!(buffer.len(), 1);
    }

    #[test]
    fn flushing_drops_everything() {
        let mut buffer = InputBuffer::new();
        buffer.write_text("ab");
        buffer.flush();
        assert!(buffer.is_empty());
    }

    #[test]
    fn flushing_all_but_keys_keeps_the_keys() {
        let mut buffer = InputBuffer::new();
        buffer.write(InputRecord::Key(KeyEventRecord::pressed('a')));
        buffer.write(InputRecord::Focus(FocusEventRecord { focused: true }));
        buffer.write(InputRecord::Mouse(MouseEventRecord::moved((1, 1))));

        buffer.flush_all_but_keys();
        assert_eq!(buffer.len(), 1);
        assert!(buffer.peek(1)[0].is_key());
    }

    #[test]
    fn reading_past_the_end_returns_what_is_there() {
        let mut buffer = InputBuffer::new();
        buffer.write_text("a");
        assert_eq!(buffer.read(5).len(), 1);
        assert!(buffer.read(5).is_empty());
    }
}
