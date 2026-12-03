//! The character read behind a raw console read.
//!
//! Ported from `GetChar` and `ReadCharacterInput` in `stream.h`/`stream.cpp`.
//!
//! A client that turns off line input reads characters as they arrive: each key
//! press yields its character, key releases and non-key records are skipped,
//! and Escape and a line feed are ignored unless the client is reading
//! virtual-terminal input. Upstream also converts to the client's code page and
//! checks the layout's `VkKeyScanW(0)` for the NUL key; both are Win32-only and
//! not ported, so this works in Unicode throughout.

use crate::input_buffer::InputBuffer;
use types::InputRecord;
use types::virtual_key::VK_ESCAPE;

/// Reads one character, skipping what upstream skips.
///
/// `None` means no character is waiting. The caller decides whether that is a
/// wait or the end of the immediate data.
fn get_char(input: &mut InputBuffer) -> Option<char> {
    let virtual_terminal = input.is_virtual_terminal_input();
    loop {
        let record = input.read_streamed()?;
        let InputRecord::Key(key) = record else {
            // `GetChar` discards the non-key records it reads.
            continue;
        };
        if !key.key_down {
            // A release carries no character of its own.
            continue;
        }

        // A character wins over the key code, except that Escape and a line
        // feed are ignored unless the client reads VT input, which delivers
        // them as characters.
        if key.character != '\0' && (virtual_terminal || (key.virtual_key != VK_ESCAPE && key.character != '\n')) {
            return Some(key.character);
        }

        // Ctrl+@ is the NUL character. Upstream confirms it against the
        // layout's `VkKeyScanW(0)`; the portable host recognises the Ctrl-held
        // NUL that `InputBuffer::write_text` stores, which is the same key.
        if key.character == '\0' && key.control_keys.ctrl() {
            return Some('\0');
        }
    }
}

/// Reads characters until `capacity` is reached or no more input is waiting.
///
/// Returns the characters read, or `None` when none was available, which is
/// upstream's `CONSOLE_STATUS_WAIT`. A read that got at least one character
/// succeeds with what it has rather than waiting to fill the buffer, as
/// upstream does once `noDataReadYet` is cleared. `capacity` counts characters;
/// upstream counts bytes and converts to the client's code page, which is the
/// server's job here.
pub fn read_character_input(input: &mut InputBuffer, capacity: usize) -> Option<String> {
    let mut text = String::new();
    let mut read = 0;
    while read < capacity {
        let Some(character) = get_char(input) else {
            break;
        };
        text.push(character);
        read += 1;
    }
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_buffer::InputMode;
    use types::{ControlKeyState, FocusEventRecord, KeyEventRecord};

    fn press(character: char) -> InputRecord {
        InputRecord::Key(KeyEventRecord::pressed(character))
    }

    fn escape() -> InputRecord {
        let mut key = KeyEventRecord::pressed('\u{1b}');
        key.virtual_key = VK_ESCAPE;
        InputRecord::Key(key)
    }

    #[test]
    fn a_key_press_yields_its_character() {
        let mut input = InputBuffer::new();
        input.write(press('a'));

        assert_eq!(read_character_input(&mut input, 8).as_deref(), Some("a"));
        assert!(input.is_empty());
    }

    #[test]
    fn a_key_release_and_a_non_key_record_are_skipped() {
        let mut input = InputBuffer::new();
        input.write(InputRecord::Key(KeyEventRecord::released('a')));
        input.write(InputRecord::Focus(FocusEventRecord { focused: true }));
        input.write(press('b'));

        assert_eq!(read_character_input(&mut input, 8).as_deref(), Some("b"));
    }

    #[test]
    fn escape_and_line_feed_are_ignored_outside_virtual_terminal_input() {
        let mut input = InputBuffer::new();
        input.write(escape());
        input.write(press('\n'));
        input.write(press('x'));

        assert_eq!(read_character_input(&mut input, 8).as_deref(), Some("x"));
    }

    #[test]
    fn escape_and_line_feed_are_characters_in_virtual_terminal_input() {
        let mut input = InputBuffer::new();
        input.set_modes(InputMode::VIRTUAL_TERMINAL);
        input.write(escape());
        input.write(press('\n'));

        assert_eq!(read_character_input(&mut input, 8).as_deref(), Some("\u{1b}\n"));
    }

    #[test]
    fn a_repeated_press_yields_one_character_per_repeat() {
        let mut input = InputBuffer::new();
        input.write(press('a'));
        input.write(press('a'));
        input.write(press('a'));

        assert_eq!(read_character_input(&mut input, 2).as_deref(), Some("aa"));
        assert_eq!(read_character_input(&mut input, 2).as_deref(), Some("a"));
        assert!(read_character_input(&mut input, 2).is_none());
    }

    #[test]
    fn a_held_ctrl_nul_is_a_character() {
        let mut input = InputBuffer::new();
        // `write_text` stores NUL as Ctrl+@, the key that produces it.
        input.write_text("\0");

        assert_eq!(read_character_input(&mut input, 8).as_deref(), Some("\0"));
    }

    #[test]
    fn a_key_with_no_character_is_skipped() {
        let mut input = InputBuffer::new();
        let mut function_key = KeyEventRecord::pressed('\0');
        function_key.virtual_key = 0x70; // VK_F1
        input.write(InputRecord::Key(function_key));
        input.write(press('z'));

        assert_eq!(read_character_input(&mut input, 8).as_deref(), Some("z"));
    }

    #[test]
    fn no_waiting_character_is_none() {
        let mut input = InputBuffer::new();
        assert!(read_character_input(&mut input, 8).is_none());
    }

    #[test]
    fn the_capacity_stops_the_read_and_leaves_the_rest() {
        let mut input = InputBuffer::new();
        input.write(press('a'));
        input.write(press('b'));
        input.write(press('c'));

        assert_eq!(read_character_input(&mut input, 2).as_deref(), Some("ab"));
        assert_eq!(read_character_input(&mut input, 2).as_deref(), Some("c"));
    }

    #[test]
    fn a_nul_without_ctrl_is_not_a_character() {
        let mut input = InputBuffer::new();
        let mut key = KeyEventRecord::pressed('\0');
        key.control_keys = ControlKeyState::default();
        input.write(InputRecord::Key(key));

        assert!(read_character_input(&mut input, 8).is_none());
    }
}
