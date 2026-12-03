//! The layer-3 console request messages.
//!
//! Ported from `dep/Console/conmsgl3.h`. A layer-3 message is a
//! [`ConsoleMsgHeader`] followed by [`ConsoleMsgBodyL3`]. The port targets the
//! native 64-bit branch, so the `*_MSG64` variants a WOW64 build selects are not
//! defined; on 64-bit their layout would be the same.

use core::ffi::c_void;

use super::conmsgl1::{ConsoleMsgHeader, Coord};
use super::wincon::{ConsoleSelectionInfo, LF_FACESIZE, Point, Rect, SmallRect};

/// The keyboard-layout-name text, a `WCHAR`/`char` union.
#[repr(C)]
#[derive(Clone, Copy)]
pub union ConsoleLayoutName {
    /// The wide name.
    pub wide: [u16; 9],
    /// The narrow name.
    pub ansi: [u8; 9],
}

/// `CONSOLE_GETNUMBEROFFONTS_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetNumberOfFontsMsg {
    pub number_of_fonts: u32,
}

/// `CONSOLE_GETSELECTIONINFO_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetSelectionInfoMsg {
    pub selection_info: ConsoleSelectionInfo,
}

/// `CONSOLE_GETMOUSEINFO_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetMouseInfoMsg {
    pub num_buttons: u32,
}

/// `CONSOLE_GETFONTINFO_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetFontInfoMsg {
    pub maximum_window: u8,
    pub num_fonts: u32,
}

/// `CONSOLE_GETFONTSIZE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetFontSizeMsg {
    pub font_index: u32,
    pub font_size: Coord,
}

/// `CONSOLE_CURRENTFONT_MSG`, shared by get and set.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleCurrentFontMsg {
    pub maximum_window: u8,
    pub font_index: u32,
    pub font_size: Coord,
    pub font_family: u32,
    pub font_weight: u32,
    pub face_name: [u16; LF_FACESIZE],
}

/// `CONSOLE_SETFONT_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetFontMsg {
    pub font_index: u32,
}

/// `CONSOLE_SETICON_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleSetIconMsg {
    pub h_icon: *mut c_void,
}

/// `CONSOLE_ADDALIAS_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleAddAliasMsg {
    pub source_length: u16,
    pub target_length: u16,
    pub exe_length: u16,
    pub unicode: u8,
}

/// `CONSOLE_GETALIAS_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetAliasMsg {
    pub source_length: u16,
    pub target_length: u16,
    pub exe_length: u16,
    pub unicode: u8,
}

/// `CONSOLE_GETALIASESLENGTH_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetAliasesLengthMsg {
    pub aliases_length: u32,
    pub unicode: u8,
}

/// `CONSOLE_GETALIASEXESLENGTH_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetAliasExesLengthMsg {
    pub alias_exes_length: u32,
    pub unicode: u8,
}

/// `CONSOLE_GETALIASES_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetAliasesMsg {
    pub unicode: u8,
    pub aliases_buffer_length: u32,
}

/// `CONSOLE_GETALIASEXES_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetAliasExesMsg {
    pub alias_exes_buffer_length: u32,
    pub unicode: u8,
}

/// `CONSOLE_EXPUNGECOMMANDHISTORY_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleExpungeCommandHistoryMsg {
    pub unicode: u8,
}

/// `CONSOLE_SETNUMBEROFCOMMANDS_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetNumberOfCommandsMsg {
    pub num_commands: u32,
    pub unicode: u8,
}

/// `CONSOLE_GETCOMMANDHISTORYLENGTH_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetCommandHistoryLengthMsg {
    pub command_history_length: u32,
    pub unicode: u8,
}

/// `CONSOLE_GETCOMMANDHISTORY_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetCommandHistoryMsg {
    pub command_buffer_length: u32,
    pub unicode: u8,
}

/// `CONSOLE_INVALIDATERECT_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleInvalidateRectMsg {
    pub rect: SmallRect,
}

/// `CONSOLE_VDM_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleVdmMsg {
    pub i_function: u32,
    pub bool_val: u8,
    pub point: Point,
    pub rect: Rect,
}

/// `CONSOLE_SETCURSOR_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleSetCursorMsg {
    pub cursor_handle: *mut c_void,
}

/// `CONSOLE_SHOWCURSOR_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleShowCursorMsg {
    pub b_show: u8,
    pub display_count: u32,
}

/// `CONSOLE_MENUCONTROL_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleMenuControlMsg {
    pub command_id_low: u32,
    pub command_id_high: u32,
    pub h_menu: *mut c_void,
}

/// `CONSOLE_SETPALETTE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleSetPaletteMsg {
    pub h_palette: *mut c_void,
    pub dw_usage: u32,
}

/// `CONSOLE_SETDISPLAYMODE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetDisplayModeMsg {
    pub dw_flags: u32,
    pub screen_buffer_dimensions: Coord,
}

/// `CONSOLE_REGISTERVDM_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleRegisterVdmMsg {
    pub register_flags: u32,
    pub start_event: *mut c_void,
    pub end_event: *mut c_void,
    pub error_event: *mut c_void,
    pub state_length: u32,
    pub state_buffer: *mut c_void,
    pub vdm_buffer: *mut c_void,
}

/// `CONSOLE_GETHARDWARESTATE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetHardwareStateMsg {
    pub resolution: Coord,
    pub font_size: Coord,
}

/// `CONSOLE_SETHARDWARESTATE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetHardwareStateMsg {
    pub resolution: Coord,
    pub font_size: Coord,
}

/// `CONSOLE_GETDISPLAYMODE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetDisplayModeMsg {
    pub mode_flags: u32,
}

/// `CONSOLE_GETKEYBOARDLAYOUTNAME_MSG`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConsoleGetKeyboardLayoutNameMsg {
    pub layout: ConsoleLayoutName,
    pub b_ansi: u8,
}

/// `CONSOLE_SETKEYSHORTCUTS_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetKeyShortcutsMsg {
    pub set: u8,
    pub reserve_keys: u8,
}

/// `CONSOLE_SETMENUCLOSE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetMenuCloseMsg {
    pub enable: u8,
}

/// `CONSOLE_CHAR_TYPE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleCharTypeMsg {
    pub coord_check: Coord,
    pub dw_type: u32,
}

/// `CONSOLE_LOCAL_EUDC_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleLocalEudcMsg {
    pub code_point: u16,
    pub font_size: Coord,
}

/// `CONSOLE_CURSOR_MODE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleCursorModeMsg {
    pub blink: u8,
    pub db_enable: u8,
}

/// `CONSOLE_REGISTEROS2_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleRegisterOs2Msg {
    pub f_os2_register: u8,
}

/// `CONSOLE_SETOS2OEMFORMAT_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSetOs2OemFormatMsg {
    pub f_os2_oem_format: u8,
}

/// `CONSOLE_NLS_MODE_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleNlsModeMsg {
    pub ready: u8,
    pub nls_mode: u32,
}

/// `CONSOLE_GETCONSOLEWINDOW_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleGetConsoleWindowMsg {
    pub hwnd: *mut c_void,
}

/// `CONSOLE_GETCONSOLEPROCESSLIST_MSG`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleGetConsoleProcessListMsg {
    pub dw_process_count: u32,
}

/// `CONSOLE_HISTORY_MSG`, shared by get and set.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleHistoryMsg {
    pub history_buffer_size: u32,
    pub number_of_history_buffers: u32,
    pub dw_flags: u32,
}

/// The layer-3 API numbers, `CONSOLE_API_NUMBER_L3`.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleApiNumberL3(pub u32);

impl ConsoleApiNumberL3 {
    pub const GET_NUMBER_OF_FONTS: Self = Self(0x0300_0000);
    pub const GET_MOUSE_INFO: Self = Self(0x0300_0001);
    pub const GET_FONT_INFO: Self = Self(0x0300_0002);
    pub const GET_FONT_SIZE: Self = Self(0x0300_0003);
    pub const GET_CURRENT_FONT: Self = Self(0x0300_0004);
    pub const SET_FONT: Self = Self(0x0300_0005);
    pub const SET_ICON: Self = Self(0x0300_0006);
    pub const INVALIDATE_BITMAP_RECT: Self = Self(0x0300_0007);
    pub const VDM_OPERATION: Self = Self(0x0300_0008);
    pub const SET_CURSOR: Self = Self(0x0300_0009);
    pub const SHOW_CURSOR: Self = Self(0x0300_000a);
    pub const MENU_CONTROL: Self = Self(0x0300_000b);
    pub const SET_PALETTE: Self = Self(0x0300_000c);
    pub const SET_DISPLAY_MODE: Self = Self(0x0300_000d);
    pub const REGISTER_VDM: Self = Self(0x0300_000e);
    pub const GET_HARDWARE_STATE: Self = Self(0x0300_000f);
    pub const SET_HARDWARE_STATE: Self = Self(0x0300_0010);
    pub const GET_DISPLAY_MODE: Self = Self(0x0300_0011);
    pub const ADD_ALIAS: Self = Self(0x0300_0012);
    pub const GET_ALIAS: Self = Self(0x0300_0013);
    pub const GET_ALIASES_LENGTH: Self = Self(0x0300_0014);
    pub const GET_ALIAS_EXES_LENGTH: Self = Self(0x0300_0015);
    pub const GET_ALIASES: Self = Self(0x0300_0016);
    pub const GET_ALIAS_EXES: Self = Self(0x0300_0017);
    pub const EXPUNGE_COMMAND_HISTORY: Self = Self(0x0300_0018);
    pub const SET_NUMBER_OF_COMMANDS: Self = Self(0x0300_0019);
    pub const GET_COMMAND_HISTORY_LENGTH: Self = Self(0x0300_001a);
    pub const GET_COMMAND_HISTORY: Self = Self(0x0300_001b);
    pub const SET_KEY_SHORTCUTS: Self = Self(0x0300_001c);
    pub const SET_MENU_CLOSE: Self = Self(0x0300_001d);
    pub const GET_KEYBOARD_LAYOUT_NAME: Self = Self(0x0300_001e);
    pub const GET_CONSOLE_WINDOW: Self = Self(0x0300_001f);
    pub const CHAR_TYPE: Self = Self(0x0300_0020);
    pub const SET_LOCAL_EUDC: Self = Self(0x0300_0021);
    pub const SET_CURSOR_MODE: Self = Self(0x0300_0022);
    pub const GET_CURSOR_MODE: Self = Self(0x0300_0023);
    pub const REGISTER_OS2: Self = Self(0x0300_0024);
    pub const SET_OS2_OEM_FORMAT: Self = Self(0x0300_0025);
    pub const GET_NLS_MODE: Self = Self(0x0300_0026);
    pub const SET_NLS_MODE: Self = Self(0x0300_0027);
    pub const GET_SELECTION_INFO: Self = Self(0x0300_0028);
    pub const GET_CONSOLE_PROCESS_LIST: Self = Self(0x0300_0029);
    pub const GET_HISTORY: Self = Self(0x0300_002a);
    pub const SET_HISTORY: Self = Self(0x0300_002b);
    pub const SET_CURRENT_FONT: Self = Self(0x0300_002c);
}

/// The layer-3 body, `CONSOLE_MSG_BODY_L3`.
#[repr(C)]
#[derive(Clone, Copy)]
pub union ConsoleMsgBodyL3 {
    pub get_number_of_console_fonts: ConsoleGetNumberOfFontsMsg,
    pub get_console_mouse_info: ConsoleGetMouseInfoMsg,
    pub get_console_font_info: ConsoleGetFontInfoMsg,
    pub get_console_font_size: ConsoleGetFontSizeMsg,
    pub get_current_console_font: ConsoleCurrentFontMsg,
    pub set_console_font: ConsoleSetFontMsg,
    pub invalidate_console_bitmap_rect: ConsoleInvalidateRectMsg,
    pub vdm_console_operation: ConsoleVdmMsg,
    pub show_console_cursor: ConsoleShowCursorMsg,
    pub set_console_display_mode: ConsoleSetDisplayModeMsg,
    pub register_console_vdm: ConsoleRegisterVdmMsg,
    pub set_console_cursor: ConsoleSetCursorMsg,
    pub set_console_icon: ConsoleSetIconMsg,
    pub console_menu_control: ConsoleMenuControlMsg,
    pub set_console_palette: ConsoleSetPaletteMsg,
    pub get_console_window: ConsoleGetConsoleWindowMsg,
    pub get_console_hardware_state: ConsoleGetHardwareStateMsg,
    pub set_console_hardware_state: ConsoleSetHardwareStateMsg,
    pub get_console_display_mode: ConsoleGetDisplayModeMsg,
    pub add_console_alias_w: ConsoleAddAliasMsg,
    pub get_console_alias_w: ConsoleGetAliasMsg,
    pub get_console_aliases_length_w: ConsoleGetAliasesLengthMsg,
    pub get_console_alias_exes_length_w: ConsoleGetAliasExesLengthMsg,
    pub get_console_aliases_w: ConsoleGetAliasesMsg,
    pub get_console_alias_exes_w: ConsoleGetAliasExesMsg,
    pub expunge_console_command_history_w: ConsoleExpungeCommandHistoryMsg,
    pub set_console_number_of_commands_w: ConsoleSetNumberOfCommandsMsg,
    pub get_console_command_history_length_w: ConsoleGetCommandHistoryLengthMsg,
    pub get_console_command_history_w: ConsoleGetCommandHistoryMsg,
    pub set_console_key_shortcuts: ConsoleSetKeyShortcutsMsg,
    pub set_console_menu_close: ConsoleSetMenuCloseMsg,
    pub get_keyboard_layout_name: ConsoleGetKeyboardLayoutNameMsg,
    pub get_console_char_type: ConsoleCharTypeMsg,
    pub set_console_local_eudc: ConsoleLocalEudcMsg,
    pub set_console_cursor_mode: ConsoleCursorModeMsg,
    pub get_console_cursor_mode: ConsoleCursorModeMsg,
    pub register_console_os2: ConsoleRegisterOs2Msg,
    pub set_console_os2_oem_format: ConsoleSetOs2OemFormatMsg,
    pub get_console_nls_mode: ConsoleNlsModeMsg,
    pub set_console_nls_mode: ConsoleNlsModeMsg,
    pub get_console_selection_info: ConsoleGetSelectionInfoMsg,
    pub get_console_process_list: ConsoleGetConsoleProcessListMsg,
    pub set_current_console_font: ConsoleCurrentFontMsg,
    pub set_console_history: ConsoleHistoryMsg,
    pub get_console_history: ConsoleHistoryMsg,
}

/// A complete layer-3 message, `CONSOLE_MSG_L3`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConsoleMsgL3 {
    pub header: ConsoleMsgHeader,
    pub u: ConsoleMsgBodyL3,
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_structures_match_the_header_sizes() {
        assert_eq!(size_of::<ConsoleGetNumberOfFontsMsg>(), 4);
        assert_eq!(size_of::<ConsoleGetSelectionInfoMsg>(), 16);
        assert_eq!(size_of::<ConsoleGetMouseInfoMsg>(), 4);
        assert_eq!(size_of::<ConsoleGetFontInfoMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetFontSizeMsg>(), 8);
        assert_eq!(size_of::<ConsoleCurrentFontMsg>(), 84);
        assert_eq!(size_of::<ConsoleSetFontMsg>(), 4);
        assert_eq!(size_of::<ConsoleSetIconMsg>(), 8);
        assert_eq!(size_of::<ConsoleAddAliasMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetAliasMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetAliasesLengthMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetAliasExesLengthMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetAliasesMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetAliasExesMsg>(), 8);
        assert_eq!(size_of::<ConsoleExpungeCommandHistoryMsg>(), 1);
        assert_eq!(size_of::<ConsoleSetNumberOfCommandsMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetCommandHistoryLengthMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetCommandHistoryMsg>(), 8);
        assert_eq!(size_of::<ConsoleInvalidateRectMsg>(), 8);
        assert_eq!(size_of::<ConsoleVdmMsg>(), 32);
        assert_eq!(size_of::<ConsoleSetCursorMsg>(), 8);
        assert_eq!(size_of::<ConsoleShowCursorMsg>(), 8);
        assert_eq!(size_of::<ConsoleMenuControlMsg>(), 16);
        assert_eq!(size_of::<ConsoleSetPaletteMsg>(), 16);
        assert_eq!(size_of::<ConsoleSetDisplayModeMsg>(), 8);
        assert_eq!(size_of::<ConsoleRegisterVdmMsg>(), 56);
        assert_eq!(size_of::<ConsoleGetHardwareStateMsg>(), 8);
        assert_eq!(size_of::<ConsoleSetHardwareStateMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetDisplayModeMsg>(), 4);
        assert_eq!(size_of::<ConsoleGetKeyboardLayoutNameMsg>(), 20);
        assert_eq!(size_of::<ConsoleSetKeyShortcutsMsg>(), 2);
        assert_eq!(size_of::<ConsoleSetMenuCloseMsg>(), 1);
        assert_eq!(size_of::<ConsoleCharTypeMsg>(), 8);
        assert_eq!(size_of::<ConsoleLocalEudcMsg>(), 6);
        assert_eq!(size_of::<ConsoleCursorModeMsg>(), 2);
        assert_eq!(size_of::<ConsoleRegisterOs2Msg>(), 1);
        assert_eq!(size_of::<ConsoleSetOs2OemFormatMsg>(), 1);
        assert_eq!(size_of::<ConsoleNlsModeMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetConsoleWindowMsg>(), 8);
        assert_eq!(size_of::<ConsoleGetConsoleProcessListMsg>(), 4);
        assert_eq!(size_of::<ConsoleHistoryMsg>(), 12);
        assert_eq!(size_of::<ConsoleMsgBodyL3>(), 88);
        assert_eq!(size_of::<ConsoleMsgL3>(), 96);
    }

    #[test]
    fn the_api_numbers_are_the_layer_and_index() {
        assert_eq!(ConsoleApiNumberL3::GET_NUMBER_OF_FONTS.0, 3 << 24);
        assert_eq!(ConsoleApiNumberL3::SET_CURRENT_FONT.0, (3 << 24) + 44);
    }
}
