//! The console API's `INPUT_RECORD` layout, encoded from and decoded into
//! [`types::InputRecord`].
//!
//! Upstream passes `INPUT_RECORD` arrays through the API by reinterpreting the
//! payload buffer (`ApiDispatchers.cpp`'s `reinterpret_cast<INPUT_RECORD*>`,
//! and `WaitBlock.cpp`'s copy into the reply). The port cannot do that: its
//! canonical record is the Rust enum in `types`, chosen so the host and the
//! adapter share one type (ADR 002). This module is the one place the wire
//! layout lives, so the dispatchers and the wait blocks can move records
//! without each spelling out the offsets.
//!
//! The layout is the Win32 one on a little-endian target: a `WORD` event type,
//! two bytes of padding, then a sixteen-byte union. A record is twenty bytes.

use types::{
    ControlKeyState, FocusEventRecord, InputRecord, KeyEventRecord, MenuEventRecord, MouseEventRecord,
    WindowSizeEventRecord,
};

/// `KEY_EVENT`.
pub const KEY_EVENT: u16 = 0x0001;
/// `MOUSE_EVENT`.
pub const MOUSE_EVENT: u16 = 0x0002;
/// `WINDOW_BUFFER_SIZE_EVENT`.
pub const WINDOW_BUFFER_SIZE_EVENT: u16 = 0x0004;
/// `MENU_EVENT`.
pub const MENU_EVENT: u16 = 0x0008;
/// `FOCUS_EVENT`.
pub const FOCUS_EVENT: u16 = 0x0010;

/// `sizeof(INPUT_RECORD)`.
pub const INPUT_RECORD_SIZE: usize = 20;

/// The event union's offset: after the `WORD` and its padding.
const EVENT_OFFSET: usize = 4;

/// Encodes up to `buffer.len() / INPUT_RECORD_SIZE` records, newest first among
/// the slice's order, and returns how many were written.
pub fn write_records(records: &[InputRecord], buffer: &mut [u8]) -> usize {
    let count = records.len().min(buffer.len() / INPUT_RECORD_SIZE);

    for (record, chunk) in records
        .iter()
        .zip(buffer.as_chunks_mut::<INPUT_RECORD_SIZE>().0)
        .take(count)
    {
        write_record(*record, chunk);
    }

    count
}

/// Decodes every whole record in `buffer`. A trailing partial record is
/// ignored, and an event type this port has no variant for is skipped.
pub fn read_records(buffer: &[u8]) -> Vec<InputRecord> {
    buffer
        .as_chunks::<INPUT_RECORD_SIZE>()
        .0
        .iter()
        .filter_map(|chunk| read_record(chunk))
        .collect()
}

/// Encodes one record into a slice of at least [`INPUT_RECORD_SIZE`] bytes.
fn write_record(record: InputRecord, buffer: &mut [u8]) {
    match record {
        InputRecord::Key(key) => {
            put_u16(buffer, 0, KEY_EVENT);
            put_i32(buffer, EVENT_OFFSET, i32::from(key.key_down));
            put_u16(buffer, EVENT_OFFSET + 4, key.repeat_count);
            put_u16(buffer, EVENT_OFFSET + 6, key.virtual_key);
            put_u16(buffer, EVENT_OFFSET + 8, key.scan_code);
            put_u16(buffer, EVENT_OFFSET + 10, char_unit(key.character));
            put_u32(
                buffer,
                EVENT_OFFSET + 12,
                u32::from(key.control_keys.to_console_flags()),
            );
        }
        InputRecord::Mouse(mouse) => {
            put_u16(buffer, 0, MOUSE_EVENT);
            put_i16(buffer, EVENT_OFFSET, mouse.position.0);
            put_i16(buffer, EVENT_OFFSET + 2, mouse.position.1);
            put_u32(buffer, EVENT_OFFSET + 4, mouse.button_state);
            put_u32(
                buffer,
                EVENT_OFFSET + 8,
                u32::from(mouse.control_keys.to_console_flags()),
            );
            put_u32(buffer, EVENT_OFFSET + 12, u32::from(mouse.event_flags.bits()));
        }
        InputRecord::WindowSize(size) => {
            put_u16(buffer, 0, WINDOW_BUFFER_SIZE_EVENT);
            put_i16(buffer, EVENT_OFFSET, size.size.0);
            put_i16(buffer, EVENT_OFFSET + 2, size.size.1);
        }
        InputRecord::Focus(focus) => {
            put_u16(buffer, 0, FOCUS_EVENT);
            put_i32(buffer, EVENT_OFFSET, i32::from(focus.focused));
        }
        InputRecord::Menu(menu) => {
            put_u16(buffer, 0, MENU_EVENT);
            put_u32(buffer, EVENT_OFFSET, menu.command_id);
        }
    }
}

/// Decodes one record, or `None` for an event type this port does not model.
fn read_record(buffer: &[u8]) -> Option<InputRecord> {
    let record = match get_u16(buffer, 0) {
        KEY_EVENT => InputRecord::Key(KeyEventRecord {
            key_down: get_i32(buffer, EVENT_OFFSET) != 0,
            repeat_count: get_u16(buffer, EVENT_OFFSET + 4),
            virtual_key: get_u16(buffer, EVENT_OFFSET + 6),
            scan_code: get_u16(buffer, EVENT_OFFSET + 8),
            character: char::from_u32(u32::from(get_u16(buffer, EVENT_OFFSET + 10))).unwrap_or('\u{fffd}'),
            control_keys: ControlKeyState::from_console_flags(get_u32(buffer, EVENT_OFFSET + 12) as u16),
        }),
        MOUSE_EVENT => InputRecord::Mouse(MouseEventRecord {
            position: (get_i16(buffer, EVENT_OFFSET), get_i16(buffer, EVENT_OFFSET + 2)),
            button_state: get_u32(buffer, EVENT_OFFSET + 4),
            control_keys: ControlKeyState::from_console_flags(get_u32(buffer, EVENT_OFFSET + 8) as u16),
            event_flags: types::MouseEventFlags::from_bits(get_u32(buffer, EVENT_OFFSET + 12) as u8),
        }),
        WINDOW_BUFFER_SIZE_EVENT => InputRecord::WindowSize(WindowSizeEventRecord {
            size: (get_i16(buffer, EVENT_OFFSET), get_i16(buffer, EVENT_OFFSET + 2)),
        }),
        FOCUS_EVENT => InputRecord::Focus(FocusEventRecord {
            focused: get_i32(buffer, EVENT_OFFSET) != 0,
        }),
        MENU_EVENT => InputRecord::Menu(MenuEventRecord {
            command_id: get_u32(buffer, EVENT_OFFSET),
        }),
        _ => return None,
    };

    Some(record)
}

/// The UTF-16 unit a key record carries. The canonical record's field is a
/// `char`; a non-BMP character has no single unit, so it becomes `'\0'`.
fn char_unit(character: char) -> u16 {
    u16::try_from(u32::from(character)).unwrap_or(0)
}

fn put_u16(buffer: &mut [u8], offset: usize, value: u16) {
    buffer[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(buffer: &mut [u8], offset: usize, value: u32) {
    buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_i16(buffer: &mut [u8], offset: usize, value: i16) {
    buffer[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_i32(buffer: &mut [u8], offset: usize, value: i32) {
    buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn get_u16(buffer: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buffer[offset], buffer[offset + 1]])
}

fn get_u32(buffer: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buffer[offset],
        buffer[offset + 1],
        buffer[offset + 2],
        buffer[offset + 3],
    ])
}

fn get_i16(buffer: &[u8], offset: usize) -> i16 {
    i16::from_le_bytes([buffer[offset], buffer[offset + 1]])
}

fn get_i32(buffer: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes([
        buffer[offset],
        buffer[offset + 1],
        buffer[offset + 2],
        buffer[offset + 3],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::MouseEventFlags;

    fn key_record() -> KeyEventRecord {
        KeyEventRecord {
            key_down: true,
            repeat_count: 3,
            virtual_key: 0x41,
            scan_code: 0x1e,
            character: 'a',
            control_keys: ControlKeyState {
                shift: true,
                left_ctrl: true,
                ..ControlKeyState::default()
            },
        }
    }

    #[test]
    fn a_key_record_is_the_win32_layout() {
        let mut buffer = [0u8; INPUT_RECORD_SIZE];

        assert_eq!(write_records(&[InputRecord::Key(key_record())], &mut buffer), 1);

        assert_eq!(&buffer[0..2], &KEY_EVENT.to_le_bytes());
        assert_eq!(&buffer[2..4], &[0, 0]);
        assert_eq!(&buffer[4..8], &1i32.to_le_bytes());
        assert_eq!(&buffer[8..10], &3u16.to_le_bytes());
        assert_eq!(&buffer[10..12], &0x41u16.to_le_bytes());
        assert_eq!(&buffer[12..14], &0x1eu16.to_le_bytes());
        assert_eq!(&buffer[14..16], &(u32::from('a') as u16).to_le_bytes());
        // SHIFT_PRESENTED | LEFT_CTRL_PRESSED
        assert_eq!(&buffer[16..20], &(0x0010u32 | 0x0008).to_le_bytes());
    }

    #[test]
    fn a_mouse_record_is_the_win32_layout() {
        let mouse = MouseEventRecord {
            position: (7, 9),
            button_state: 0x0003,
            control_keys: ControlKeyState::default(),
            event_flags: MouseEventFlags::MOVED.union(MouseEventFlags::WHEELED),
        };
        let mut buffer = [0u8; INPUT_RECORD_SIZE];

        assert_eq!(write_records(&[InputRecord::Mouse(mouse)], &mut buffer), 1);

        assert_eq!(&buffer[0..2], &MOUSE_EVENT.to_le_bytes());
        assert_eq!(&buffer[4..6], &7i16.to_le_bytes());
        assert_eq!(&buffer[6..8], &9i16.to_le_bytes());
        assert_eq!(&buffer[8..12], &0x0003u32.to_le_bytes());
        assert_eq!(&buffer[12..16], &0u32.to_le_bytes());
        assert_eq!(&buffer[16..20], &0x0005u32.to_le_bytes());
    }

    #[test]
    fn every_variant_round_trips() {
        let records = [
            InputRecord::Key(key_record()),
            InputRecord::Mouse(MouseEventRecord::moved((3, 4))),
            InputRecord::WindowSize(WindowSizeEventRecord { size: (80, 25) }),
            InputRecord::Focus(FocusEventRecord { focused: true }),
            InputRecord::Menu(MenuEventRecord { command_id: 0x1234 }),
        ];
        let mut buffer = [0u8; INPUT_RECORD_SIZE * 5];

        assert_eq!(write_records(&records, &mut buffer), 5);
        assert_eq!(read_records(&buffer), records);
    }

    #[test]
    fn only_whole_records_fit_the_buffer() {
        let records = [InputRecord::Focus(FocusEventRecord { focused: true }); 3];
        let mut buffer = [0u8; INPUT_RECORD_SIZE * 2 + 4];

        assert_eq!(write_records(&records, &mut buffer), 2);

        let mut short = [0u8; INPUT_RECORD_SIZE - 1];
        assert_eq!(write_records(&records, &mut short), 0);
    }

    #[test]
    fn a_partial_trailing_record_is_ignored() {
        let records = [InputRecord::Menu(MenuEventRecord { command_id: 1 })];
        let mut buffer = [0u8; INPUT_RECORD_SIZE + 7];
        let _ = write_records(&records, &mut buffer);

        assert_eq!(read_records(&buffer), vec![records[0]]);
    }

    #[test]
    fn an_unknown_event_type_is_skipped() {
        let mut buffer = [0u8; INPUT_RECORD_SIZE];
        buffer[0..2].copy_from_slice(&0x4000u16.to_le_bytes());

        assert!(read_records(&buffer).is_empty());
    }

    #[test]
    fn a_non_bmp_character_has_no_single_unit() {
        let record = KeyEventRecord {
            character: '🚀',
            ..KeyEventRecord::pressed('a')
        };
        let mut buffer = [0u8; INPUT_RECORD_SIZE];

        let _ = write_records(&[InputRecord::Key(record)], &mut buffer);

        assert_eq!(&buffer[14..16], &0u16.to_le_bytes());
    }
}
