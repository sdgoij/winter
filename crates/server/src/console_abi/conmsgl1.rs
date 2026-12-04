//! The layer-1 console request messages.
//!
//! Ported from `dep/Console/conmsgl1.h`, the DDK header the Windows Terminal
//! repo vendors. A layer-1 message is a `ConsoleMsgHeader` followed by a body
//! union; the client fills the request fields, the server the `OUT` fields, and
//! `ApiSorter` indexes the body by `header.api_number`.

use core::ffi::c_void;

/// `MAX_PATH`, the largest path the startup message carries.
pub const MAX_PATH: usize = 260;

/// A `COORD`, a cell position.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Coord {
    /// The column.
    pub x: i16,
    /// The row.
    pub y: i16,
}

/// The startup message a console is created with, `CONSOLE_SERVER_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleServerMsg {
    /// The icon.
    pub icon_id: u32,
    /// The hot key.
    pub hot_key: u32,
    /// The startup flags.
    pub startup_flags: u32,
    /// The fill attribute.
    pub fill_attribute: u16,
    /// How the window shows itself.
    pub show_window: u16,
    /// The screen buffer size.
    pub screen_buffer_size: Coord,
    /// The window size.
    pub window_size: Coord,
    /// The window origin.
    pub window_origin: Coord,
    /// The process group.
    pub process_group_id: u32,
    /// Whether the client is a console application.
    pub console_app: u8,
    /// Whether the window is visible.
    pub window_visible: u8,
    /// The title length in bytes, as the client sends it.
    pub title_length: u16,
    /// The title.
    pub title: [u16; MAX_PATH + 1],
    /// The application name length in bytes, as the client sends it.
    pub application_name_length: u16,
    /// The application name.
    pub application_name: [u16; 128],
    /// The current directory length in bytes, as the client sends it.
    pub current_directory_length: u16,
    /// The current directory.
    pub current_directory: [u16; MAX_PATH + 1],
}

/// The broker data, `CONSOLE_BROKER_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleBrokerMsg {
    /// The desktop the console belongs to.
    pub desktop_name: [u16; MAX_PATH],
}

/// `CONSOLE_GETCP_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetcpMsg {
    /// The code page.
    pub code_page: u32,
    /// Whether the output code page is asked for.
    pub output: u8,
}

/// `CONSOLE_MODE_MSG`, shared by get and set.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleModeMsg {
    /// The console mode.
    pub mode: u32,
}

/// `CONSOLE_GETNUMBEROFINPUTEVENTS_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetNumberOfInputEventsMsg {
    /// How many input events are ready.
    pub ready_events: u32,
}

/// `CONSOLE_GETCONSOLEINPUT_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetConsoleInputMsg {
    /// How many records to read.
    pub num_records: u32,
    /// The peek or wait flags.
    pub flags: u16,
    /// Whether the records are Unicode.
    pub unicode: u8,
}

/// `CONSOLE_READCONSOLE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleReadConsoleMsg {
    /// Whether the read is Unicode.
    pub unicode: u8,
    /// Whether Ctrl+Z ends the read.
    pub process_control_z: u8,
    /// The length of the executable name that follows.
    pub exe_name_length: u16,
    /// The number of initial bytes the client already has.
    pub initial_num_bytes: u32,
    /// The mask of keys that end the read.
    pub ctrl_wakeup_mask: u32,
    /// The modifiers of the key that ended the read.
    pub control_key_state: u32,
    /// How many bytes were read.
    pub num_bytes: u32,
}

/// `CONSOLE_WRITECONSOLE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleWriteConsoleMsg {
    /// How many bytes were written.
    pub num_bytes: u32,
    /// Whether the write is Unicode.
    pub unicode: u8,
}

/// `CONSOLE_LANGID_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleLangIdMsg {
    /// The language id.
    pub lang_id: u16,
}

/// `CONSOLE_MAPBITMAP_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleMapBitmapMsg {
    /// The mutex the bitmap is protected by.
    pub mutex: *mut c_void,
    /// The shared bitmap.
    pub bitmap: *mut c_void,
}

/// `CONSOLE_MSG_HEADER`, which starts every console message.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleMsgHeader {
    /// The API number, layer in the high byte and index in the rest.
    pub api_number: u32,
    /// The size of the request body the client filled.
    pub api_descriptor_size: u32,
}

/// The layer-1 API numbers, `CONSOLE_API_NUMBER_L1`.
///
/// Layer 1 is `1 << 24`; the index is the low 24 bits.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleApiNumberL1(pub u32);

impl ConsoleApiNumberL1 {
    pub const GET_CP: Self = Self(0x0100_0000);
    pub const GET_MODE: Self = Self(0x0100_0001);
    pub const SET_MODE: Self = Self(0x0100_0002);
    pub const GET_NUMBER_OF_INPUT_EVENTS: Self = Self(0x0100_0003);
    pub const GET_CONSOLE_INPUT: Self = Self(0x0100_0004);
    pub const READ_CONSOLE: Self = Self(0x0100_0005);
    pub const WRITE_CONSOLE: Self = Self(0x0100_0006);
    pub const NOTIFY_LAST_CLOSE: Self = Self(0x0100_0007);
    pub const GET_LANG_ID: Self = Self(0x0100_0008);
    pub const MAP_BITMAP: Self = Self(0x0100_0009);
}

/// The layer-1 body, `CONSOLE_MSG_BODY_L1`.
///
/// On a 64-bit process `MapBitmap` is `ConsoleMapBitmapMsg`; a WOW64 process
/// uses the 64-bit variant instead, whose layout on 64-bit is the same.
#[repr(C)]
#[derive(Clone, Copy)]
pub union ConsoleMsgBodyL1 {
    pub get_console_cp: ConsoleGetcpMsg,
    pub get_console_mode: ConsoleModeMsg,
    pub set_console_mode: ConsoleModeMsg,
    pub get_number_of_input_events: ConsoleGetNumberOfInputEventsMsg,
    pub get_console_input: ConsoleGetConsoleInputMsg,
    pub read_console: ConsoleReadConsoleMsg,
    pub write_console: ConsoleWriteConsoleMsg,
    pub get_console_lang_id: ConsoleLangIdMsg,
    pub map_bitmap: ConsoleMapBitmapMsg,
}

/// A complete layer-1 message, `CONSOLE_MSG_L1`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConsoleMsgL1 {
    pub header: ConsoleMsgHeader,
    pub u: ConsoleMsgBodyL1,
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_structures_match_the_header_sizes() {
        assert_eq!(size_of::<Coord>(), 4);
        assert_eq!(size_of::<ConsoleServerMsg>(), 1340);
        assert_eq!(size_of::<ConsoleBrokerMsg>(), 520);
        assert_eq!(size_of::<ConsoleGetcpMsg>(), 8);
        assert_eq!(size_of::<ConsoleModeMsg>(), 4);
        assert_eq!(size_of::<ConsoleGetNumberOfInputEventsMsg>(), 4);
        assert_eq!(size_of::<ConsoleGetConsoleInputMsg>(), 8);
        assert_eq!(size_of::<ConsoleReadConsoleMsg>(), 20);
        assert_eq!(size_of::<ConsoleWriteConsoleMsg>(), 8);
        assert_eq!(size_of::<ConsoleLangIdMsg>(), 2);
        assert_eq!(size_of::<ConsoleMapBitmapMsg>(), 16);
        assert_eq!(size_of::<ConsoleMsgHeader>(), 8);
        // The union is its largest member rounded up to the map-bitmap
        // alignment, and the message is the header plus the union.
        assert_eq!(size_of::<ConsoleMsgBodyL1>(), 24);
        assert_eq!(size_of::<ConsoleMsgL1>(), 32);
    }

    #[test]
    fn the_api_numbers_are_the_layer_and_index() {
        assert_eq!(ConsoleApiNumberL1::GET_CP.0, 1 << 24);
        assert_eq!(ConsoleApiNumberL1::READ_CONSOLE.0, (1 << 24) + 5);
        assert_eq!(ConsoleApiNumberL1::MAP_BITMAP.0, (1 << 24) + 9);
    }
}
