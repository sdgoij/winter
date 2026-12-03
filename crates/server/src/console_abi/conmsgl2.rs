//! The layer-2 console request messages.
//!
//! Ported from `dep/Console/conmsgl2.h`. A layer-2 message is a
//! [`ConsoleMsgHeader`] followed by [`ConsoleMsgBodyL2`].

use super::conmsgl1::{ConsoleMsgHeader, Coord};
use super::wincon::{CharInfo, SmallRect};

/// `CONSOLE_ASCII`.
pub const CONSOLE_ASCII: u32 = 0x1;
/// `CONSOLE_REAL_UNICODE`.
pub const CONSOLE_REAL_UNICODE: u32 = 0x2;
/// `CONSOLE_ATTRIBUTE`.
pub const CONSOLE_ATTRIBUTE: u32 = 0x3;
/// `CONSOLE_FALSE_UNICODE`.
pub const CONSOLE_FALSE_UNICODE: u32 = 0x4;

/// `CONSOLE_CREATESCREENBUFFER_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleCreateScreenBufferMsg {
    pub flags: u32,
    pub bitmap_info_length: u32,
    pub usage: u32,
}

/// `CONSOLE_FILLCONSOLEOUTPUT_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleFillConsoleOutputMsg {
    pub write_coord: Coord,
    pub element_type: u32,
    pub element: u16,
    pub length: u32,
}

/// `CONSOLE_CTRLEVENT_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleCtrlEventMsg {
    pub ctrl_event: u32,
    pub process_group_id: u32,
}

/// `CONSOLE_SETCP_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetcpMsg {
    pub code_page: u32,
    pub output: u8,
}

/// `CONSOLE_GETCURSORINFO_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetCursorInfoMsg {
    pub cursor_size: u32,
    pub visible: u8,
}

/// `CONSOLE_SETCURSORINFO_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetCursorInfoMsg {
    pub cursor_size: u32,
    pub visible: u8,
}

/// `CONSOLE_SCREENBUFFERINFO_MSG`, shared by get and set.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleScreenBufferInfoMsg {
    pub size: Coord,
    pub cursor_position: Coord,
    pub scroll_position: Coord,
    pub attributes: u16,
    pub current_window_size: Coord,
    pub maximum_window_size: Coord,
    pub popup_attributes: u16,
    pub fullscreen_supported: u8,
    pub color_table: [u32; 16],
}

/// `CONSOLE_SETSCREENBUFFERSIZE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetScreenBufferSizeMsg {
    pub size: Coord,
}

/// `CONSOLE_SETCURSORPOSITION_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetCursorPositionMsg {
    pub cursor_position: Coord,
}

/// `CONSOLE_GETLARGESTWINDOWSIZE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetLargestWindowSizeMsg {
    pub size: Coord,
}

/// `CONSOLE_SCROLLSCREENBUFFER_MSG`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConsoleScrollScreenBufferMsg {
    pub scroll_rectangle: SmallRect,
    pub clip_rectangle: SmallRect,
    pub clip: u8,
    pub unicode: u8,
    pub destination_origin: Coord,
    pub fill: CharInfo,
}

/// `CONSOLE_SETTEXTATTRIBUTE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetTextAttributeMsg {
    pub attributes: u16,
}

/// `CONSOLE_SETWINDOWINFO_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetWindowInfoMsg {
    pub absolute: u8,
    pub window: SmallRect,
}

/// `CONSOLE_READCONSOLEOUTPUTSTRING_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleReadConsoleOutputStringMsg {
    pub read_coord: Coord,
    pub string_type: u32,
    pub num_records: u32,
}

/// `CONSOLE_WRITECONSOLEINPUT_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleWriteConsoleInputMsg {
    pub num_records: u32,
    pub unicode: u8,
    pub append: u8,
}

/// `CONSOLE_WRITECONSOLEOUTPUTSTRING_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleWriteConsoleOutputStringMsg {
    pub write_coord: Coord,
    pub string_type: u32,
    pub num_records: u32,
}

/// `CONSOLE_WRITECONSOLEOUTPUT_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleWriteConsoleOutputMsg {
    pub char_region: SmallRect,
    pub unicode: u8,
}

/// `CONSOLE_READCONSOLEOUTPUT_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleReadConsoleOutputMsg {
    pub char_region: SmallRect,
    pub unicode: u8,
}

/// `CONSOLE_GETTITLE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetTitleMsg {
    pub title_length: u32,
    pub unicode: u8,
    pub original: u8,
}

/// `CONSOLE_SETTITLE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetTitleMsg {
    pub unicode: u8,
}

/// The layer-2 API numbers, `CONSOLE_API_NUMBER_L2`.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleApiNumberL2(pub u32);

impl ConsoleApiNumberL2 {
    pub const FILL_CONSOLE_OUTPUT: Self = Self(0x0200_0000);
    pub const GENERATE_CTRL_EVENT: Self = Self(0x0200_0001);
    pub const SET_ACTIVE_SCREEN_BUFFER: Self = Self(0x0200_0002);
    pub const FLUSH_INPUT_BUFFER: Self = Self(0x0200_0003);
    pub const SET_CP: Self = Self(0x0200_0004);
    pub const GET_CURSOR_INFO: Self = Self(0x0200_0005);
    pub const SET_CURSOR_INFO: Self = Self(0x0200_0006);
    pub const GET_SCREEN_BUFFER_INFO: Self = Self(0x0200_0007);
    pub const SET_SCREEN_BUFFER_INFO: Self = Self(0x0200_0008);
    pub const SET_SCREEN_BUFFER_SIZE: Self = Self(0x0200_0009);
    pub const SET_CURSOR_POSITION: Self = Self(0x0200_000a);
    pub const GET_LARGEST_WINDOW_SIZE: Self = Self(0x0200_000b);
    pub const SCROLL_SCREEN_BUFFER: Self = Self(0x0200_000c);
    pub const SET_TEXT_ATTRIBUTE: Self = Self(0x0200_000d);
    pub const SET_WINDOW_INFO: Self = Self(0x0200_000e);
    pub const READ_CONSOLE_OUTPUT_STRING: Self = Self(0x0200_000f);
    pub const WRITE_CONSOLE_INPUT: Self = Self(0x0200_0010);
    pub const WRITE_CONSOLE_OUTPUT: Self = Self(0x0200_0011);
    pub const WRITE_CONSOLE_OUTPUT_STRING: Self = Self(0x0200_0012);
    pub const READ_CONSOLE_OUTPUT: Self = Self(0x0200_0013);
    pub const GET_TITLE: Self = Self(0x0200_0014);
    pub const SET_TITLE: Self = Self(0x0200_0015);
}

/// The layer-2 body, `CONSOLE_MSG_BODY_L2`.
#[repr(C)]
#[derive(Clone, Copy)]
pub union ConsoleMsgBodyL2 {
    pub generate_console_ctrl_event: ConsoleCtrlEventMsg,
    pub fill_console_output: ConsoleFillConsoleOutputMsg,
    pub set_console_cp: ConsoleSetcpMsg,
    pub get_console_cursor_info: ConsoleGetCursorInfoMsg,
    pub set_console_cursor_info: ConsoleSetCursorInfoMsg,
    pub get_console_screen_buffer_info: ConsoleScreenBufferInfoMsg,
    pub set_console_screen_buffer_info: ConsoleScreenBufferInfoMsg,
    pub set_console_screen_buffer_size: ConsoleSetScreenBufferSizeMsg,
    pub set_console_cursor_position: ConsoleSetCursorPositionMsg,
    pub get_largest_console_window_size: ConsoleGetLargestWindowSizeMsg,
    pub scroll_console_screen_buffer: ConsoleScrollScreenBufferMsg,
    pub set_console_text_attribute: ConsoleSetTextAttributeMsg,
    pub set_console_window_info: ConsoleSetWindowInfoMsg,
    pub read_console_output_string: ConsoleReadConsoleOutputStringMsg,
    pub write_console_input: ConsoleWriteConsoleInputMsg,
    pub write_console_output_string: ConsoleWriteConsoleOutputStringMsg,
    pub write_console_output: ConsoleWriteConsoleOutputMsg,
    pub read_console_output: ConsoleReadConsoleOutputMsg,
    pub set_console_title: ConsoleSetTitleMsg,
    pub get_console_title: ConsoleGetTitleMsg,
}

/// A complete layer-2 message, `CONSOLE_MSG_L2`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConsoleMsgL2 {
    pub header: ConsoleMsgHeader,
    pub u: ConsoleMsgBodyL2,
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_structures_match_the_header_sizes() {
        assert_eq!(size_of::<ConsoleCreateScreenBufferMsg>(), 12);
        assert_eq!(size_of::<ConsoleFillConsoleOutputMsg>(), 16);
        assert_eq!(size_of::<ConsoleCtrlEventMsg>(), 8);
        assert_eq!(size_of::<ConsoleSetcpMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetCursorInfoMsg>(), 8);
        assert_eq!(size_of::<ConsoleSetCursorInfoMsg>(), 8);
        assert_eq!(size_of::<ConsoleScreenBufferInfoMsg>(), 92);
        assert_eq!(size_of::<ConsoleSetScreenBufferSizeMsg>(), 4);
        assert_eq!(size_of::<ConsoleSetCursorPositionMsg>(), 4);
        assert_eq!(size_of::<ConsoleGetLargestWindowSizeMsg>(), 4);
        assert_eq!(size_of::<ConsoleScrollScreenBufferMsg>(), 26);
        assert_eq!(size_of::<ConsoleSetTextAttributeMsg>(), 2);
        assert_eq!(size_of::<ConsoleSetWindowInfoMsg>(), 10);
        assert_eq!(size_of::<ConsoleReadConsoleOutputStringMsg>(), 12);
        assert_eq!(size_of::<ConsoleWriteConsoleInputMsg>(), 8);
        assert_eq!(size_of::<ConsoleWriteConsoleOutputStringMsg>(), 12);
        assert_eq!(size_of::<ConsoleWriteConsoleOutputMsg>(), 10);
        assert_eq!(size_of::<ConsoleReadConsoleOutputMsg>(), 10);
        assert_eq!(size_of::<ConsoleGetTitleMsg>(), 8);
        assert_eq!(size_of::<ConsoleSetTitleMsg>(), 1);
        assert_eq!(size_of::<ConsoleMsgBodyL2>(), 92);
        assert_eq!(size_of::<ConsoleMsgL2>(), 100);
    }

    #[test]
    fn the_api_numbers_are_the_layer_and_index() {
        assert_eq!(ConsoleApiNumberL2::FILL_CONSOLE_OUTPUT.0, 2 << 24);
        assert_eq!(ConsoleApiNumberL2::SET_TITLE.0, (2 << 24) + 21);
    }
}
