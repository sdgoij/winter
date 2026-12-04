//! `ApiDispatchers` — the console API routines the server serves.
//!
//! Ported from `src/server/ApiDispatchers.h` and `ApiDispatchers.cpp`, one
//! routine at a time. The routines are thin: they resolve the message's object,
//! hand the request to a host routine, and turn the result into a reply and an
//! optional pending state. The host side is [`IApiRoutines`], upstream's
//! interface of the same name (`src/server/IApiRoutines.h`).
//!
//! This slice ports the startup, write and input-read routines. A read that
//! cannot be served immediately is queued with the input buffer's shared
//! handle and its edit state, so a later `WriteConsoleInput` can complete it.
//! The same `Rc<RefCell<ConsoleInformation>>` is shared with the IO loop, so a
//! cooked read records into the console's own history.

use core::ffi::c_void;
use std::cell::RefCell;
use std::rc::Rc;

use host::input_buffer::{InputBuffer, InputMode};
use host::input_read_handle_data::InputReadHandleData;
use host::screen_info::{OutputMode, ScreenInformation};
#[cfg(all(windows, feature = "conhost"))]
use types::NtStatus;
use types::{HResult, InputRecord, Viewport};
use utils::{Point, Size};

use crate::api_message::ApiMessage;
use crate::console_abi::conmsgl1::Coord;
#[cfg(all(windows, feature = "conhost"))]
use crate::console_abi::conmsgl2::{CONSOLE_ASCII, CONSOLE_ATTRIBUTE, CONSOLE_FALSE_UNICODE, CONSOLE_REAL_UNICODE};
use crate::console_abi::ntcon::{CONSOLE_READ_NOREMOVE, CONSOLE_READ_NOWAIT, CONSOLE_READ_VALID};
use crate::console_abi::wincon::{CharInfo, ConsoleSelectionInfo, LF_FACESIZE, SmallRect};
use crate::console_object::ClientObject;
use crate::input_record_wire;
use crate::object_handle::{GENERIC_READ, GENERIC_WRITE};

/// What a host API routine reported.
///
/// Upstream returns an `HRESULT` and uses the sentinel `CONSOLE_STATUS_WAIT`
/// for "cannot be served yet", which the dispatcher turns into a pending reply.
/// The port keeps the three outcomes distinct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleApiResult {
    /// The routine finished; the count is in the out-parameter.
    Done,
    /// The request cannot be served yet; the caller queues it.
    Wait,
    /// The routine failed.
    Failed(HResult),
}

/// `CONSOLE_SCREEN_BUFFER_INFOEX`, as the host hands it over. The window is
/// left/top/right/bottom, inclusive as upstream's `SMALL_RECT`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleScreenBufferInfoEx {
    /// The buffer size in cells.
    pub size: (i16, i16),
    /// The cursor cell.
    pub cursor_position: (i16, i16),
    /// The visible window, left/top/right/bottom.
    pub window: (i16, i16, i16, i16),
    /// The current text attributes.
    pub attributes: u16,
    /// The largest window the display allows.
    pub maximum_window_size: (i16, i16),
    /// The popup text attributes.
    pub popup_attributes: u16,
    /// Whether full-screen mode is supported.
    pub fullscreen_supported: bool,
    /// The 16 console colors.
    pub color_table: [u32; 16],
}

/// `CONSOLE_FONT_INFOEX`, as the host hands it over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleFontInfoEx {
    /// `cbSize`, the structure size the client expects.
    pub cb_size: u32,
    /// `nFont`, the font's index.
    pub font_index: u32,
    /// `dwFontSize`, the cell size.
    pub font_size: (i16, i16),
    /// `FontFamily`.
    pub font_family: u32,
    /// `FontWeight`.
    pub font_weight: u32,
    /// `FaceName`.
    pub face_name: [u16; LF_FACESIZE],
}

impl ConsoleFontInfoEx {
    /// The `cbSize` the client sends and expects.
    pub const SIZE: u32 = 84;
}

/// `CONSOLE_HISTORY_INFO`, as the host hands it over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleHistoryInfo {
    /// `cbSize`.
    pub cb_size: u32,
    /// `HistoryBufferSize`.
    pub history_buffer_size: u32,
    /// `NumberOfHistoryBuffers`.
    pub number_of_history_buffers: u32,
    /// `dwFlags`.
    pub flags: u32,
}

impl ConsoleHistoryInfo {
    /// The `cbSize` upstream sends.
    pub const SIZE: u32 = 16;
}

/// The host routines the dispatchers call, upstream's `IApiRoutines`.
///
/// This is the console API's host side, distinct from
/// [`ApiRoutines`](crate::api_sorter::ApiRoutines), which names the dispatcher
/// entries themselves. The interface grows with the routines that need it.
pub trait IApiRoutines {
    /// `WriteConsoleWImpl`. Writes `text` and reports the characters accepted.
    fn write_console_w(
        &mut self,
        screen: &Rc<RefCell<ScreenInformation>>,
        text: &[u16],
        characters_read: &mut usize,
    ) -> ConsoleApiResult;

    /// `WriteConsoleAImpl`. Writes `text` and reports the characters accepted.
    fn write_console_a(
        &mut self,
        screen: &Rc<RefCell<ScreenInformation>>,
        text: &[u8],
        characters_read: &mut usize,
    ) -> ConsoleApiResult;

    /// `GetConsoleInputModeImpl`. The input mode flags a raw read consults.
    fn get_console_input_mode(&mut self, input: &InputBuffer) -> InputMode;

    /// `ReadConsoleImpl`. Reads into the message's output buffer and reports the
    /// bytes it wrote and the modifier state it saw.
    // The argument list mirrors upstream `ReadConsoleImpl`; grouping it would
    // stop the two being read side by side.
    #[allow(clippy::too_many_arguments)]
    fn read_console(
        &mut self,
        input: &Rc<RefCell<InputBuffer>>,
        message: &mut ApiMessage,
        initial_data: &[u16],
        exe_name: &[u16],
        read_handle: &mut InputReadHandleData,
        unicode: bool,
        client: *mut c_void,
        ctrl_wakeup_mask: u32,
        control_key_state: &mut u32,
        bytes_written: &mut usize,
    ) -> ConsoleApiResult;

    /// `GetConsoleInputImpl`. Reads up to `max_records` events into `events`.
    // The argument list mirrors upstream `GetConsoleInputImpl`.
    #[allow(clippy::too_many_arguments)]
    fn get_console_input(
        &mut self,
        input: &Rc<RefCell<InputBuffer>>,
        events: &mut Vec<InputRecord>,
        max_records: usize,
        read_handle: &mut InputReadHandleData,
        unicode: bool,
        peek: bool,
        wait_allowed: bool,
        message: &mut ApiMessage,
    ) -> ConsoleApiResult;

    /// `GetConsoleInputCodePageImpl`.
    fn get_console_input_code_page(&mut self) -> u32;

    /// `GetConsoleOutputCodePageImpl`.
    fn get_console_output_code_page(&mut self) -> u32;

    /// `GetConsoleOutputModeImpl`.
    fn get_console_output_mode(&mut self, screen: &ScreenInformation) -> OutputMode;

    /// `SetConsoleInputModeImpl`.
    fn set_console_input_mode(&mut self, input: &mut InputBuffer, mode: InputMode) -> HResult;

    /// `SetConsoleOutputModeImpl`.
    fn set_console_output_mode(&mut self, screen: &mut ScreenInformation, mode: OutputMode) -> HResult;

    /// `GetNumberOfConsoleInputEventsImpl`.
    fn number_of_console_input_events(&mut self, input: &InputBuffer) -> u32;

    /// `GetConsoleLangIdImpl`.
    fn get_console_lang_id(&mut self) -> Result<u16, HResult>;

    /// `SetConsoleInputCodePageImpl`.
    fn set_console_input_code_page(&mut self, code_page: u32) -> HResult;

    /// `SetConsoleOutputCodePageImpl`.
    fn set_console_output_code_page(&mut self, code_page: u32) -> HResult;

    /// `SetConsoleActiveScreenBufferImpl`.
    fn set_console_active_screen_buffer(&mut self, screen: &ScreenInformation);

    /// `FlushConsoleInputBuffer`.
    fn flush_console_input_buffer(&mut self, input: &mut InputBuffer);

    /// `GetConsoleCursorInfoImpl`. Reports the cursor size and visibility.
    fn get_console_cursor_info(&mut self, screen: &ScreenInformation) -> (u32, bool);

    /// `SetConsoleCursorInfoImpl`.
    fn set_console_cursor_info(&mut self, screen: &mut ScreenInformation, cursor_size: u32, visible: bool) -> HResult;

    /// `SetConsoleTextAttributeImpl`.
    fn set_console_text_attribute(&mut self, screen: &mut ScreenInformation, attributes: u16) -> HResult;

    /// `GetConsoleScreenBufferInfoExImpl`.
    fn get_console_screen_buffer_info(&mut self, screen: &ScreenInformation) -> ConsoleScreenBufferInfoEx;

    /// `SetConsoleScreenBufferInfoExImpl`.
    fn set_console_screen_buffer_info(
        &mut self,
        screen: &mut ScreenInformation,
        info: &ConsoleScreenBufferInfoEx,
    ) -> HResult;

    /// `SetConsoleScreenBufferSizeImpl`.
    fn set_console_screen_buffer_size(&mut self, screen: &mut ScreenInformation, size: (i16, i16)) -> HResult;

    /// `SetConsoleCursorPositionImpl`.
    fn set_console_cursor_position(&mut self, screen: &mut ScreenInformation, position: (i16, i16)) -> HResult;

    /// `GetLargestConsoleWindowSizeImpl`.
    fn get_largest_console_window_size(&mut self, screen: &ScreenInformation) -> (i16, i16);

    /// `FillConsoleOutputAttributeImpl`. Reports how many cells it wrote.
    #[allow(clippy::too_many_arguments)]
    fn fill_console_output_attribute(
        &mut self,
        screen: &mut ScreenInformation,
        attribute: u16,
        length: usize,
        position: (i16, i16),
        written: &mut usize,
        powershell: bool,
    ) -> HResult;

    /// `FillConsoleOutputCharacterWImpl`. Reports how many cells it wrote.
    #[allow(clippy::too_many_arguments)]
    fn fill_console_output_character_w(
        &mut self,
        screen: &mut ScreenInformation,
        character: u16,
        length: usize,
        position: (i16, i16),
        written: &mut usize,
        powershell: bool,
    ) -> HResult;

    /// `FillConsoleOutputCharacterAImpl`. Reports how many cells it wrote.
    #[allow(clippy::too_many_arguments)]
    fn fill_console_output_character_a(
        &mut self,
        screen: &mut ScreenInformation,
        character: u8,
        length: usize,
        position: (i16, i16),
        written: &mut usize,
    ) -> HResult;

    /// `SetConsoleWindowInfoImpl`.
    fn set_console_window_info(&mut self, screen: &mut ScreenInformation, absolute: bool, window: Viewport) -> HResult;

    /// `ScrollConsoleScreenBufferWImpl`.
    #[allow(clippy::too_many_arguments)]
    fn scroll_console_screen_buffer_w(
        &mut self,
        screen: &mut ScreenInformation,
        source: Viewport,
        target: (i16, i16),
        clip: Option<Viewport>,
        fill_character: u16,
        fill_attribute: u16,
        cmd_shim: bool,
    ) -> HResult;

    /// `ScrollConsoleScreenBufferAImpl`.
    #[allow(clippy::too_many_arguments)]
    fn scroll_console_screen_buffer_a(
        &mut self,
        screen: &mut ScreenInformation,
        source: Viewport,
        target: (i16, i16),
        clip: Option<Viewport>,
        fill_character: u8,
        fill_attribute: u16,
    ) -> HResult;

    /// `WriteConsoleInputWImpl`. Adds `records` to the input buffer and reports
    /// how many it accepted.
    fn write_console_input_w(
        &mut self,
        input: &mut InputBuffer,
        records: &[InputRecord],
        written: &mut usize,
        append: bool,
    ) -> HResult;

    /// `WriteConsoleInputAImpl`. The narrow records carry their byte in the
    /// record's character field, as upstream's `INPUT_RECORD` union does.
    fn write_console_input_a(
        &mut self,
        input: &mut InputBuffer,
        records: &[InputRecord],
        written: &mut usize,
        append: bool,
    ) -> HResult;

    /// `ReadConsoleOutputAttributeImpl`. Fills `buffer` with cell attributes and
    /// reports how many it wrote.
    fn read_console_output_attribute(
        &mut self,
        screen: &ScreenInformation,
        position: (i16, i16),
        buffer: &mut [u16],
        written: &mut usize,
    ) -> HResult;

    /// `ReadConsoleOutputCharacterWImpl`. Fills `buffer` with code units and
    /// reports how many it wrote.
    fn read_console_output_character_w(
        &mut self,
        screen: &ScreenInformation,
        position: (i16, i16),
        buffer: &mut [u16],
        written: &mut usize,
    ) -> HResult;

    /// `ReadConsoleOutputCharacterAImpl`.
    fn read_console_output_character_a(
        &mut self,
        screen: &ScreenInformation,
        position: (i16, i16),
        buffer: &mut [u8],
        written: &mut usize,
    ) -> HResult;

    /// `WriteConsoleOutputCharacterAImpl`. Writes `text` and reports how many
    /// characters it consumed.
    fn write_console_output_character_a(
        &mut self,
        screen: &mut ScreenInformation,
        text: &[u8],
        position: (i16, i16),
        used: &mut usize,
    ) -> HResult;

    /// `WriteConsoleOutputCharacterWImpl`.
    fn write_console_output_character_w(
        &mut self,
        screen: &mut ScreenInformation,
        text: &[u16],
        position: (i16, i16),
        used: &mut usize,
    ) -> HResult;

    /// `WriteConsoleOutputAttributeImpl`.
    fn write_console_output_attribute(
        &mut self,
        screen: &mut ScreenInformation,
        attributes: &[u16],
        position: (i16, i16),
        used: &mut usize,
    ) -> HResult;

    /// `WriteConsoleOutputAImpl`. Writes the cells and reports the rectangle it
    /// covered.
    fn write_console_output_a(
        &mut self,
        screen: &mut ScreenInformation,
        buffer: &mut [CharInfo],
        region: Viewport,
        written: &mut Viewport,
    ) -> HResult;

    /// `WriteConsoleOutputWImpl`.
    fn write_console_output_w(
        &mut self,
        screen: &mut ScreenInformation,
        buffer: &mut [CharInfo],
        region: Viewport,
        written: &mut Viewport,
    ) -> HResult;

    /// `ReadConsoleOutputAImpl`. Fills the cells and reports the rectangle it
    /// read.
    fn read_console_output_a(
        &mut self,
        screen: &ScreenInformation,
        buffer: &mut [CharInfo],
        region: Viewport,
        read: &mut Viewport,
    ) -> HResult;

    /// `ReadConsoleOutputWImpl`.
    fn read_console_output_w(
        &mut self,
        screen: &ScreenInformation,
        buffer: &mut [CharInfo],
        region: Viewport,
        read: &mut Viewport,
    ) -> HResult;

    /// `GetConsoleTitleWImpl`. Writes up to `buffer.len()` units, reports how
    /// many it wrote and how many the whole title needs.
    fn get_console_title_w(
        &mut self,
        buffer: &mut [u16],
        written: &mut usize,
        needed: &mut usize,
        original: bool,
    ) -> HResult;

    /// `GetConsoleTitleAImpl`.
    fn get_console_title_a(
        &mut self,
        buffer: &mut [u8],
        written: &mut usize,
        needed: &mut usize,
        original: bool,
    ) -> HResult;

    /// `SetConsoleTitleWImpl`.
    fn set_console_title_w(&mut self, title: &[u16]) -> HResult;

    /// `SetConsoleTitleAImpl`.
    fn set_console_title_a(&mut self, title: &[u8]) -> HResult;

    /// `GenerateConsoleCtrlEvent`'s host half. Resolves `process_group_id`
    /// against the console's process list — attaching it when the id names a
    /// child of a member — records it as the limiting group and raises `event`
    /// through `HandleCtrlEvent`.
    ///
    /// Upstream reaches that console state from the dispatcher; the port keeps
    /// the list and the Ctrl flags with their owner, so the dispatcher forwards.
    fn generate_console_ctrl_event(&mut self, event: u32, process_group_id: u32) -> HResult;

    /// `GetConsoleFontSizeImpl`. Writes the font's cell size.
    fn get_console_font_size(&mut self, screen: &ScreenInformation, font_index: u32, size: &mut (i16, i16)) -> HResult;

    /// `GetCurrentConsoleFontExImpl`. Fills the font description.
    fn get_current_console_font(
        &mut self,
        screen: &ScreenInformation,
        maximum_window: bool,
        info: &mut ConsoleFontInfoEx,
    ) -> HResult;

    /// `AddConsoleAliasAImpl`.
    fn add_console_alias_a(&mut self, source: &[u8], target: &[u8], exe_name: &[u8]) -> HResult;

    /// `AddConsoleAliasWImpl`.
    fn add_console_alias_w(&mut self, source: &[u16], target: &[u16], exe_name: &[u16]) -> HResult;

    /// `GetConsoleAliasAImpl`. Writes the target and reports how many bytes.
    fn get_console_alias_a(
        &mut self,
        source: &[u8],
        target: &mut [u8],
        written: &mut usize,
        exe_name: &[u8],
    ) -> HResult;

    /// `GetConsoleAliasWImpl`.
    fn get_console_alias_w(
        &mut self,
        source: &[u16],
        target: &mut [u16],
        written: &mut usize,
        exe_name: &[u16],
    ) -> HResult;

    /// `GetConsoleAliasesLengthAImpl`. Reports the length in characters.
    fn get_console_aliases_length_a(&mut self, exe_name: &[u8], length: &mut usize) -> HResult;

    /// `GetConsoleAliasesLengthWImpl`.
    fn get_console_aliases_length_w(&mut self, exe_name: &[u16], length: &mut usize) -> HResult;

    /// `GetConsoleAliasExesLengthAImpl`.
    fn get_console_alias_exes_length_a(&mut self, length: &mut usize) -> HResult;

    /// `GetConsoleAliasExesLengthWImpl`.
    fn get_console_alias_exes_length_w(&mut self, length: &mut usize) -> HResult;

    /// `GetConsoleAliasesAImpl`.
    fn get_console_aliases_a(&mut self, exe_name: &[u8], aliases: &mut [u8], written: &mut usize) -> HResult;

    /// `GetConsoleAliasesWImpl`.
    fn get_console_aliases_w(&mut self, exe_name: &[u16], aliases: &mut [u16], written: &mut usize) -> HResult;

    /// `GetConsoleAliasExesAImpl`.
    fn get_console_alias_exes_a(&mut self, aliases: &mut [u8], written: &mut usize) -> HResult;

    /// `GetConsoleAliasExesWImpl`.
    fn get_console_alias_exes_w(&mut self, aliases: &mut [u16], written: &mut usize) -> HResult;

    /// `ExpungeConsoleCommandHistoryAImpl`.
    fn expunge_console_command_history_a(&mut self, exe_name: &[u8]) -> HResult;

    /// `ExpungeConsoleCommandHistoryWImpl`.
    fn expunge_console_command_history_w(&mut self, exe_name: &[u16]) -> HResult;

    /// `SetConsoleNumberOfCommandsAImpl`.
    fn set_console_number_of_commands_a(&mut self, exe_name: &[u8], commands: u32) -> HResult;

    /// `SetConsoleNumberOfCommandsWImpl`.
    fn set_console_number_of_commands_w(&mut self, exe_name: &[u16], commands: u32) -> HResult;

    /// `GetConsoleCommandHistoryLengthAImpl`. Reports characters.
    fn get_console_command_history_length_a(&mut self, exe_name: &[u8], length: &mut usize) -> HResult;

    /// `GetConsoleCommandHistoryLengthWImpl`.
    fn get_console_command_history_length_w(&mut self, exe_name: &[u16], length: &mut usize) -> HResult;

    /// `GetConsoleCommandHistoryAImpl`.
    fn get_console_command_history_a(&mut self, exe_name: &[u8], history: &mut [u8], written: &mut usize) -> HResult;

    /// `GetConsoleCommandHistoryWImpl`.
    fn get_console_command_history_w(&mut self, exe_name: &[u16], history: &mut [u16], written: &mut usize) -> HResult;

    /// `GetConsoleDisplayModeImpl`. The console's global mode flags.
    fn get_console_display_mode(&mut self) -> u32;

    /// `SetConsoleDisplayModeImpl`. Sets `flags` and reports the buffer size.
    fn set_console_display_mode(
        &mut self,
        screen: &mut ScreenInformation,
        flags: u32,
        size: &mut (i16, i16),
    ) -> HResult;

    /// `GetConsoleHistoryInfoImpl`. Fills the history settings.
    fn get_console_history_info(&mut self, info: &mut ConsoleHistoryInfo);

    /// `SetConsoleHistoryInfoImpl`.
    fn set_console_history_info(&mut self, info: &ConsoleHistoryInfo) -> HResult;

    /// `ConsoleProcessList::GetProcessList`. Fills `buffer` newest first and
    /// reports the list's length: `Ok` when the ids fit, `Err` with the needed
    /// count when they do not.
    fn get_console_process_list(&mut self, buffer: &mut [u32]) -> Result<usize, usize>;

    /// `SetCurrentConsoleFontExImpl`.
    fn set_current_console_font(
        &mut self,
        screen: &mut ScreenInformation,
        maximum_window: bool,
        info: &ConsoleFontInfoEx,
    ) -> HResult;

    /// `GetNumberOfConsoleMouseButtonsImpl`.
    fn get_number_of_console_mouse_buttons(&mut self) -> u32;

    /// `GetConsoleWindowImpl`. The host's window, null when there is none.
    fn get_console_window(&mut self) -> *mut c_void;

    /// `GetConsoleSelectionInfoImpl`.
    fn get_console_selection_info(&mut self) -> ConsoleSelectionInfo;
}

/// `ServerWriteConsole`. Resolves the screen buffer, decodes the payload for the
/// requested width, and reports the bytes written.
pub fn server_write_console(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let unicode = message.write_console().unicode != 0;

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    let object = match handle.get_screen_buffer(GENERIC_WRITE) {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let buffer = match message.get_input_buffer() {
        Ok(buffer) => buffer,
        Err(status) => return (status, false),
    };

    let mut characters_read = 0usize;
    let result = if unicode {
        let text = decode_utf16(buffer);
        routines.write_console_w(object.screen(), &text, &mut characters_read)
    } else {
        routines.write_console_a(object.screen(), buffer, &mut characters_read)
    };

    // The reply's count is in bytes, so a wide write converts back.
    let bytes = if unicode {
        characters_read.saturating_mul(2)
    } else {
        characters_read
    };
    message.write_console_mut().num_bytes = u32::try_from(bytes).unwrap_or(u32::MAX);

    match result {
        ConsoleApiResult::Done => {
            message.set_reply_information(bytes);
            (HResult::S_OK, false)
        }
        // A pending request is completed by its wait block, which sets the reply
        // information once the remaining bytes are written.
        ConsoleApiResult::Wait => (HResult::S_OK, true),
        ConsoleApiResult::Failed(status) => {
            message.set_reply_information(bytes);
            (status, false)
        }
    }
}

/// `ServerReadConsole`. Resolves the input object, decodes the exe-name and
/// initial-character payload, and hands the read to the host routine.
///
/// The read routine takes the message so it can queue a wait; the output buffer
/// is therefore allocated here (as upstream does) and fetched again by the
/// routine, rather than lent across the call.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_read_console(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.read_console();
    message.read_console_mut().num_bytes = 0;

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &mut *handle.as_ptr() };

    if !handle.allows(GENERIC_READ) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.input_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let capacity = match message.get_output_buffer() {
        Ok(buffer) => u32::try_from(buffer.len()).unwrap_or(u32::MAX),
        Err(status) => return (status, false),
    };
    if request.initial_num_bytes > capacity {
        return (HResult::E_INVALIDARG, false);
    }

    let payload = match message.get_input_buffer() {
        Ok(payload) => payload,
        Err(status) => return (status, false),
    };
    let exe_bytes = usize::from(request.exe_name_length).saturating_mul(2);
    let initial_bytes = request.initial_num_bytes as usize;
    if exe_bytes + initial_bytes > payload.len() {
        return (HResult::E_INVALIDARG, false);
    }
    // Initial characters are only a wide-read feature.
    if initial_bytes > 0 && request.unicode == 0 {
        return (HResult::E_INVALIDARG, false);
    }
    let exe_name = decode_utf16(&payload[..exe_bytes]);
    let initial_data = decode_utf16(&payload[exe_bytes..exe_bytes + initial_bytes]);

    if request.process_control_z != 0 {
        let mode = {
            let input = object.buffer().borrow();
            routines.get_console_input_mode(&input)
        };
        message.read_console_mut().process_control_z = u8::from(mode.contains(InputMode::PROCESSED));
    }

    let Some(process) = message.get_process_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    let client = process.as_ptr().cast::<c_void>();

    let Some(read_handle) = handle.client_input_mut() else {
        return (HResult::E_NOT_VALID_STATE, false);
    };

    let mut control_key_state = request.control_key_state;
    let mut bytes_written = 0usize;
    let result = routines.read_console(
        object.buffer(),
        message,
        &initial_data,
        &exe_name,
        read_handle,
        request.unicode != 0,
        client,
        request.ctrl_wakeup_mask,
        &mut control_key_state,
        &mut bytes_written,
    );

    {
        let body = message.read_console_mut();
        body.num_bytes = u32::try_from(bytes_written).unwrap_or(u32::MAX);
        body.control_key_state = control_key_state;
    }

    match result {
        ConsoleApiResult::Done => {
            apply_control_z(message);
            let num_bytes = message.read_console().num_bytes as usize;
            message.set_reply_information(num_bytes);
            (HResult::S_OK, false)
        }
        // The wait block completes a pending read once input arrives.
        ConsoleApiResult::Wait => (HResult::S_OK, true),
        ConsoleApiResult::Failed(status) => {
            message.set_reply_information(bytes_written);
            (status, false)
        }
    }
}

/// The ReadConsole half of the Ctrl+Z rule: a raw read that got a leading
/// `^Z` with `ProcessControlZ` enabled returns zero bytes, ending the stream.
#[cfg(all(windows, feature = "conhost"))]
fn apply_control_z(message: &mut ApiMessage) {
    let body = message.read_console();
    if body.process_control_z != 0
        && body.num_bytes > 0
        && message.output_buffer().and_then(|buffer| buffer.first().copied()) == Some(0x1a)
    {
        message.read_console_mut().num_bytes = 0;
    }
}

/// `ServerGetConsoleInput`. Resolves the input object and hands the request to
/// the host routine, writing the records it produced.
pub fn server_get_console_input(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.get_console_input();
    message.get_console_input_mut().num_records = 0;

    // Any flag outside the mask makes the request invalid.
    if request.flags & !CONSOLE_READ_VALID != 0 {
        return (HResult::E_INVALIDARG, false);
    }

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &mut *handle.as_ptr() };

    if !handle.allows(GENERIC_READ) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.input_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let capacity = match message.get_output_buffer() {
        Ok(buffer) => buffer.len() / input_record_wire::INPUT_RECORD_SIZE,
        Err(status) => return (status, false),
    };

    let peek = request.flags & CONSOLE_READ_NOREMOVE != 0;
    let wait_allowed = request.flags & CONSOLE_READ_NOWAIT == 0;

    let Some(read_handle) = handle.client_input_mut() else {
        return (HResult::E_NOT_VALID_STATE, false);
    };
    let mut events = Vec::new();
    let result = routines.get_console_input(
        object.buffer(),
        &mut events,
        capacity,
        read_handle,
        request.unicode != 0,
        peek,
        wait_allowed,
        message,
    );

    message.get_console_input_mut().num_records = u32::try_from(events.len()).unwrap_or(u32::MAX);
    let bytes_written = events.len().saturating_mul(input_record_wire::INPUT_RECORD_SIZE);

    match result {
        ConsoleApiResult::Done => {
            if let Ok(buffer) = message.get_output_buffer() {
                input_record_wire::write_records(&events, buffer);
            }
            message.set_reply_information(bytes_written);
            (HResult::S_OK, false)
        }
        // The wait block completes a pending request; the reply length is still
        // reported, as upstream does.
        ConsoleApiResult::Wait => {
            message.set_reply_information(bytes_written);
            (HResult::S_OK, true)
        }
        ConsoleApiResult::Failed(status) => (status, false),
    }
}

/// `ServerGetConsoleCP`. Asks the host for the input or output code page.
pub fn server_get_console_cp(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let output = message.console_get_cp().output != 0;
    let code_page = if output {
        routines.get_console_output_code_page()
    } else {
        routines.get_console_input_code_page()
    };
    message.console_get_cp_mut().code_page = code_page;
    (HResult::S_OK, false)
}

/// `ServerGetConsoleMode`. Reads the mode from whichever object the handle names.
pub fn server_get_console_mode(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    let mode = if handle.is_input() {
        if !handle.allows(GENERIC_READ) {
            return (HResult::E_ACCESSDENIED, false);
        }
        let object = match handle.input_object() {
            Ok(object) => object,
            Err(status) => return (status, false),
        };
        let mode = {
            let input = object.buffer().borrow();
            routines.get_console_input_mode(&input)
        };
        mode.bits()
    } else {
        if !handle.allows(GENERIC_READ) {
            return (HResult::E_ACCESSDENIED, false);
        }
        let object = match handle.output_object() {
            Ok(object) => object,
            Err(status) => return (status, false),
        };
        let mode = {
            let screen = object.screen().borrow();
            routines.get_console_output_mode(&screen)
        };
        mode.bits()
    };

    message.console_mode_mut().mode = mode;
    (HResult::S_OK, false)
}

/// `ServerSetConsoleMode`. Stores the mode on whichever object the handle names.
pub fn server_set_console_mode(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let mode = message.console_mode().mode;

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: as `server_get_console_mode`.
    let handle = unsafe { &*handle.as_ptr() };

    if handle.is_input() {
        if !handle.allows(GENERIC_WRITE) {
            return (HResult::E_ACCESSDENIED, false);
        }
        let object = match handle.input_object() {
            Ok(object) => object,
            Err(status) => return (status, false),
        };
        let mut input = object.buffer().borrow_mut();
        (
            routines.set_console_input_mode(&mut input, InputMode::from_bits(mode)),
            false,
        )
    } else {
        if !handle.allows(GENERIC_WRITE) {
            return (HResult::E_ACCESSDENIED, false);
        }
        let object = match handle.output_object() {
            Ok(object) => object,
            Err(status) => return (status, false),
        };
        let mut screen = object.screen().borrow_mut();
        (
            routines.set_console_output_mode(&mut screen, OutputMode::from_bits_retain(mode)),
            false,
        )
    }
}

/// `ServerGetNumberOfInputEvents`. Reports how many records are ready.
pub fn server_get_number_of_input_events(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: as `server_get_console_mode`.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_READ) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.input_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let ready = {
        let input = object.buffer().borrow();
        routines.number_of_console_input_events(&input)
    };
    message.number_of_input_events_mut().ready_events = ready;
    (HResult::S_OK, false)
}

/// `ServerGetConsoleLangId`.
pub fn server_get_console_lang_id(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    match routines.get_console_lang_id() {
        Ok(lang_id) => {
            message.lang_id_mut().lang_id = lang_id;
            (HResult::S_OK, false)
        }
        Err(status) => (status, false),
    }
}

/// `ServerDeprecatedApi`. A retired request reports it is not implemented.
pub fn server_deprecated_api(_message: &ApiMessage) -> (HResult, bool) {
    (HResult::E_NOTIMPL, false)
}

/// `ServerSetConsoleCP`.
pub fn server_set_console_cp(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.set_console_cp();
    let status = if request.output != 0 {
        routines.set_console_output_code_page(request.code_page)
    } else {
        routines.set_console_input_code_page(request.code_page)
    };
    (status, false)
}

/// `ServerFlushConsoleInputBuffer`.
pub fn server_flush_console_input_buffer(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &mut *handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.input_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let mut input = object.buffer().borrow_mut();
    routines.flush_console_input_buffer(&mut input);
    (HResult::S_OK, false)
}

/// `ServerSetConsoleActiveScreenBuffer`.
pub fn server_set_console_active_screen_buffer(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: as `server_flush_console_input_buffer`.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let screen = object.screen().borrow();
    routines.set_console_active_screen_buffer(&screen);
    (HResult::S_OK, false)
}

/// `ServerGetConsoleCursorInfo`.
pub fn server_get_console_cursor_info(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: as `server_flush_console_input_buffer`.
    let handle = unsafe { &*handle.as_ptr() };

    // Upstream resolves the screen buffer with write access even for this read.
    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let (cursor_size, visible) = {
        let screen = object.screen().borrow();
        routines.get_console_cursor_info(&screen)
    };
    let body = message.get_cursor_info_mut();
    body.cursor_size = cursor_size;
    body.visible = u8::from(visible);
    (HResult::S_OK, false)
}

/// `ServerSetConsoleCursorInfo`.
pub fn server_set_console_cursor_info(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.set_cursor_info();

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: as `server_flush_console_input_buffer`.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let mut screen = object.screen().borrow_mut();
    (
        routines.set_console_cursor_info(&mut screen, request.cursor_size, request.visible != 0),
        false,
    )
}

/// `ServerSetConsoleTextAttribute`.
pub fn server_set_console_text_attribute(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let attributes = message.set_text_attribute().attributes;

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: as `server_flush_console_input_buffer`.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let mut screen = object.screen().borrow_mut();
    (routines.set_console_text_attribute(&mut screen, attributes), false)
}

/// A wire `COORD` from a cell pair.
const fn coord(position: (i16, i16)) -> Coord {
    Coord {
        x: position.0,
        y: position.1,
    }
}

/// The inclusive viewport a wire `SMALL_RECT` names.
fn viewport_from(rect: SmallRect) -> Viewport {
    Viewport::from_origin_size(
        Point::new(i32::from(rect.left), i32::from(rect.top)),
        Size::new(
            i32::from(rect.right) - i32::from(rect.left) + 1,
            i32::from(rect.bottom) - i32::from(rect.top) + 1,
        ),
    )
}

/// The inclusive wire `SMALL_RECT` a viewport names. A cell outside `i16` saturates.
#[cfg(all(windows, feature = "conhost"))]
fn small_rect_from(viewport: Viewport) -> SmallRect {
    let cell = |value: i32| value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    let origin = viewport.origin();
    let size = viewport.size();

    SmallRect {
        left: cell(origin.x()),
        top: cell(origin.y()),
        right: cell(origin.x() + size.width() - 1),
        bottom: cell(origin.y() + size.height() - 1),
    }
}

/// `ServerGetConsoleScreenBufferInfo`.
pub fn server_get_console_screen_buffer_info(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_READ) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    // Upstream waits for a ConPTY cursor synchronization here when the buffer
    // asks for it; the port's frame loop owns that synchronization, so the
    // server has nothing to wait on.
    let info = {
        let screen = object.screen().borrow();
        routines.get_console_screen_buffer_info(&screen)
    };

    let body = message.screen_buffer_info_mut();
    body.size = coord(info.size);
    body.cursor_position = coord(info.cursor_position);
    body.scroll_position = Coord {
        x: info.window.0,
        y: info.window.1,
    };
    body.current_window_size = Coord {
        x: info.window.2.wrapping_sub(info.window.0),
        y: info.window.3.wrapping_sub(info.window.1),
    };
    body.attributes = info.attributes;
    body.maximum_window_size = coord(info.maximum_window_size);
    body.popup_attributes = info.popup_attributes;
    body.fullscreen_supported = u8::from(info.fullscreen_supported);
    body.color_table = info.color_table;

    (HResult::S_OK, false)
}

/// `ServerSetConsoleScreenBufferInfo`.
pub fn server_set_console_screen_buffer_info(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let request = message.screen_buffer_info();

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: as `server_get_console_screen_buffer_info`.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let info = ConsoleScreenBufferInfoEx {
        size: (request.size.x, request.size.y),
        cursor_position: (request.cursor_position.x, request.cursor_position.y),
        window: (
            request.scroll_position.x,
            request.scroll_position.y,
            request.scroll_position.x.wrapping_add(request.current_window_size.x),
            request.scroll_position.y.wrapping_add(request.current_window_size.y),
        ),
        attributes: request.attributes,
        maximum_window_size: (request.maximum_window_size.x, request.maximum_window_size.y),
        popup_attributes: request.popup_attributes,
        fullscreen_supported: request.fullscreen_supported != 0,
        color_table: request.color_table,
    };

    let mut screen = object.screen().borrow_mut();
    (routines.set_console_screen_buffer_info(&mut screen, &info), false)
}

/// `ServerSetConsoleScreenBufferSize`.
pub fn server_set_console_screen_buffer_size(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let size = message.set_screen_buffer_size().size;

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: as `server_get_console_screen_buffer_info`.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let mut screen = object.screen().borrow_mut();
    (
        routines.set_console_screen_buffer_size(&mut screen, (size.x, size.y)),
        false,
    )
}

/// `ServerSetConsoleCursorPosition`.
pub fn server_set_console_cursor_position(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let position = message.set_cursor_position().cursor_position;

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: as `server_get_console_screen_buffer_info`.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let mut screen = object.screen().borrow_mut();
    (
        routines.set_console_cursor_position(&mut screen, (position.x, position.y)),
        false,
    )
}

/// `ServerGetLargestConsoleWindowSize`.
pub fn server_get_largest_console_window_size(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: as `server_get_console_screen_buffer_info`.
    let handle = unsafe { &*handle.as_ptr() };

    // Upstream resolves the buffer with write access even for this query.
    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let size = {
        let screen = object.screen().borrow();
        routines.get_largest_console_window_size(&screen)
    };
    message.largest_window_size_mut().size = coord(size);

    (HResult::S_OK, false)
}

/// `ServerFillConsoleOutput`.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_fill_console_output(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.fill_console_output();
    let fill = request.length as usize;
    message.fill_console_output_mut().length = 0;

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let Some(process) = message.get_process_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver holds the process pointer until the client disconnects.
    let powershell = unsafe { (*process.as_ptr()).get_shim_policy().is_powershell_exe() };

    let position = (request.write_coord.x, request.write_coord.y);
    let mut written = 0usize;
    let status = match request.element_type {
        CONSOLE_ATTRIBUTE => {
            let mut screen = object.screen().borrow_mut();
            routines.fill_console_output_attribute(
                &mut screen,
                request.element,
                fill,
                position,
                &mut written,
                powershell,
            )
        }
        CONSOLE_REAL_UNICODE | CONSOLE_FALSE_UNICODE => {
            let mut screen = object.screen().borrow_mut();
            routines.fill_console_output_character_w(
                &mut screen,
                request.element,
                fill,
                position,
                &mut written,
                powershell,
            )
        }
        CONSOLE_ASCII => {
            let mut screen = object.screen().borrow_mut();
            routines.fill_console_output_character_a(&mut screen, request.element as u8, fill, position, &mut written)
        }
        _ => return (HResult::E_INVALIDARG, false),
    };

    message.fill_console_output_mut().length = u32::try_from(written).unwrap_or(u32::MAX);
    (status, false)
}

/// `ServerSetConsoleWindowInfo`.
pub fn server_set_console_window_info(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.set_window_info();

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: as `server_set_console_cursor_position`.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let rect = request.window;
    let window = viewport_from(rect);

    let mut screen = object.screen().borrow_mut();
    (
        routines.set_console_window_info(&mut screen, request.absolute != 0, window),
        false,
    )
}

/// `ServerScrollConsoleScreenBuffer`.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_scroll_console_screen_buffer(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let request = message.scroll_console_screen_buffer();

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let Some(process) = message.get_process_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver holds the process pointer until the client disconnects.
    let cmd_shim = unsafe { (*process.as_ptr()).get_shim_policy().is_cmd_exe() };

    let source = viewport_from(request.scroll_rectangle);
    let target = (request.destination_origin.x, request.destination_origin.y);
    let clip = (request.clip != 0).then(|| viewport_from(request.clip_rectangle));
    let fill_attribute = request.fill.attributes;

    let mut screen = object.screen().borrow_mut();
    let status = if request.unicode != 0 {
        let fill = message.scroll_fill_unicode();
        routines.scroll_console_screen_buffer_w(&mut screen, source, target, clip, fill, fill_attribute, cmd_shim)
    } else {
        let fill = message.scroll_fill_ascii();
        routines.scroll_console_screen_buffer_a(&mut screen, source, target, clip, fill, fill_attribute)
    };

    (status, false)
}

/// `ServerWriteConsoleInput`. Adds the request's `INPUT_RECORD`s to the input
/// buffer and reports how many the host accepted.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_write_console_input(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.write_console_input();
    message.write_console_input_mut().num_records = 0;

    let Some(process) = message.get_process_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver holds the process pointer until the client disconnects.
    if !unsafe { (*process.as_ptr()).get_policy() }.can_write_input_buffer() {
        return (HResult::E_ACCESSDENIED, false);
    }

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.input_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let records = match message.get_input_buffer() {
        Ok(payload) => input_record_wire::read_records(payload),
        Err(status) => return (status, false),
    };

    let mut input = object.buffer().borrow_mut();
    let mut written = 0usize;
    let status = if request.unicode != 0 {
        routines.write_console_input_w(&mut input, &records, &mut written, request.append != 0)
    } else {
        routines.write_console_input_a(&mut input, &records, &mut written, request.append != 0)
    };
    drop(input);

    if status.is_success() {
        message.write_console_input_mut().num_records = u32::try_from(written).unwrap_or(u32::MAX);
        // A reader queued on this buffer can now be served.
        object.wait_queue().borrow_mut().notify_waiters(false);
    }

    (status, false)
}

/// `ServerReadConsoleOutputString`. Reads attributes or characters back into the
/// reply buffer. `NumRecords` counts the chosen element; the reply length is the
/// whole buffer, which the client trims.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_read_console_output_string(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.read_console_output_string();
    message.read_console_output_string_mut().num_records = 0;

    let Some(process) = message.get_process_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver holds the process pointer until the client disconnects.
    if !unsafe { (*process.as_ptr()).get_policy() }.can_read_output_buffer() {
        return (HResult::E_ACCESSDENIED, false);
    }

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_READ) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let capacity = match message.get_output_buffer() {
        Ok(buffer) => buffer.len(),
        Err(status) => return (status, false),
    };
    let position = (request.read_coord.x, request.read_coord.y);

    let mut written = 0usize;
    let status = match request.string_type {
        CONSOLE_ATTRIBUTE => {
            let mut units = vec![0u16; capacity / 2];
            let status = {
                let screen = object.screen().borrow();
                routines.read_console_output_attribute(&screen, position, &mut units, &mut written)
            };
            if status.is_success() {
                write_units(message, &units, written);
            }
            status
        }
        CONSOLE_REAL_UNICODE | CONSOLE_FALSE_UNICODE => {
            let mut units = vec![0u16; capacity / 2];
            let status = {
                let screen = object.screen().borrow();
                routines.read_console_output_character_w(&screen, position, &mut units, &mut written)
            };
            if status.is_success() {
                write_units(message, &units, written);
            }
            status
        }
        CONSOLE_ASCII => {
            let mut bytes = vec![0u8; capacity];
            let status = {
                let screen = object.screen().borrow();
                routines.read_console_output_character_a(&screen, position, &mut bytes, &mut written)
            };
            if status.is_success()
                && let Ok(buffer) = message.get_output_buffer()
            {
                let count = written.min(bytes.len());
                buffer[..count].copy_from_slice(&bytes[..count]);
            }
            status
        }
        _ => return (HResult::E_INVALIDARG, false),
    };

    if !status.is_success() {
        return (status, false);
    }

    message.read_console_output_string_mut().num_records = u32::try_from(written).unwrap_or(u32::MAX);
    message.set_reply_information(capacity);

    (HResult::S_OK, false)
}

/// `ServerWriteConsoleOutputString`. Writes characters or attributes and reports
/// how many elements it consumed, including after a partial write.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_write_console_output_string(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let request = message.write_console_output_string();
    message.write_console_output_string_mut().num_records = 0;

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let position = (request.write_coord.x, request.write_coord.y);
    let mut used = 0usize;
    let status = {
        let payload = match message.get_input_buffer() {
            Ok(payload) => payload,
            Err(status) => return (status, false),
        };

        match request.string_type {
            CONSOLE_ASCII => {
                let mut screen = object.screen().borrow_mut();
                routines.write_console_output_character_a(&mut screen, payload, position, &mut used)
            }
            CONSOLE_REAL_UNICODE | CONSOLE_FALSE_UNICODE => {
                let text = decode_utf16(payload);
                let mut screen = object.screen().borrow_mut();
                routines.write_console_output_character_w(&mut screen, &text, position, &mut used)
            }
            CONSOLE_ATTRIBUTE => {
                let attributes = decode_utf16(payload);
                let mut screen = object.screen().borrow_mut();
                routines.write_console_output_attribute(&mut screen, &attributes, position, &mut used)
            }
            _ => return (HResult::E_INVALIDARG, false),
        }
    };

    message.write_console_output_string_mut().num_records = u32::try_from(used).unwrap_or(u32::MAX);

    (status, false)
}

/// `ServerWriteConsoleOutput`. Writes a rectangle of `CHAR_INFO` cells and
/// reports the part it covered. The request's rectangle is zeroed first, so a
/// failure reports nothing written.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_write_console_output(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.write_console_output();
    let region = viewport_from(request.char_region);
    let mut written = Viewport::from_origin_size(region.origin(), Size::new(0, 0));
    message.write_console_output_mut().char_region = small_rect_from(written);

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let mut cells = match message.get_input_buffer() {
        Ok(payload) => char_infos(payload),
        Err(status) => return (status, false),
    };
    if cells.len() < region.area() {
        return (HResult::E_INVALIDARG, false);
    }

    let mut screen = object.screen().borrow_mut();
    let status = if request.unicode != 0 {
        routines.write_console_output_w(&mut screen, &mut cells, region, &mut written)
    } else {
        routines.write_console_output_a(&mut screen, &mut cells, region, &mut written)
    };
    drop(screen);

    if status.is_success() {
        message.write_console_output_mut().char_region = small_rect_from(written);
    }

    (status, false)
}

/// `ServerReadConsoleOutput`. Reads a rectangle of `CHAR_INFO` cells into the
/// reply buffer. The request's rectangle is zeroed first, so a failure reports
/// nothing read.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_read_console_output(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.read_console_output();
    let region = viewport_from(request.char_region);
    let zero = Viewport::from_origin_size(region.origin(), Size::new(0, 0));
    message.read_console_output_mut().char_region = small_rect_from(zero);

    let Some(process) = message.get_process_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver holds the process pointer until the client disconnects.
    if !unsafe { (*process.as_ptr()).get_policy() }.can_read_output_buffer() {
        return (HResult::E_ACCESSDENIED, false);
    }

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_READ) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let capacity = match message.get_output_buffer() {
        Ok(buffer) => buffer.len(),
        Err(status) => return (status, false),
    };
    // `char_infos` pins a cell at four bytes, as `wincon`'s layout test does.
    let area = region.area();
    if area > 0 && capacity / 4 < area {
        return (HResult::E_INVALIDARG, false);
    }

    let mut cells = vec![CharInfo::new(0, 0); capacity / 4];
    let mut read = Viewport::default();
    let status = if request.unicode != 0 {
        let screen = object.screen().borrow();
        routines.read_console_output_w(&screen, &mut cells, region, &mut read)
    } else {
        let screen = object.screen().borrow();
        routines.read_console_output_a(&screen, &mut cells, region, &mut read)
    };

    if !status.is_success() {
        return (status, false);
    }

    write_cells(message, &cells);
    message.read_console_output_mut().char_region = small_rect_from(read);
    message.set_reply_information(capacity);

    (HResult::S_OK, false)
}

/// The `CHAR_INFO` cells a payload holds. A trailing partial cell is ignored.
#[cfg(all(windows, feature = "conhost"))]
fn char_infos(bytes: &[u8]) -> Vec<CharInfo> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| {
            CharInfo::new(
                u16::from_le_bytes([chunk[0], chunk[1]]),
                u16::from_le_bytes([chunk[2], chunk[3]]),
            )
        })
        .collect()
}

/// Writes the cells little-endian, four bytes each, into the reply buffer.
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
fn write_cells(message: &mut ApiMessage, cells: &[CharInfo]) {
    if let Ok(buffer) = message.get_output_buffer() {
        for (chunk, cell) in buffer.as_chunks_mut::<4>().0.iter_mut().zip(cells) {
            // SAFETY: the union's wide arm is initialized - the cells were built
            // by `char_infos`, zeroed above, or written by the host routine.
            let character = unsafe { cell.character.unicode_char };
            chunk[..2].copy_from_slice(&character.to_le_bytes());
            chunk[2..].copy_from_slice(&cell.attributes.to_le_bytes());
        }
    }
}

/// Writes `units` little-endian, two bytes each, into the reply buffer.
#[cfg(all(windows, feature = "conhost"))]
fn write_units(message: &mut ApiMessage, units: &[u16], written: usize) {
    if let Ok(buffer) = message.get_output_buffer() {
        let count = written.min(units.len());
        for (chunk, unit) in buffer.as_chunks_mut::<2>().0.iter_mut().zip(&units[..count]) {
            *chunk = unit.to_le_bytes();
        }
    }
}

/// `ServerGetConsoleTitle`. Writes the title into the reply and reports both the
/// written and the needed length. The wide arm logs and discards the host's
/// failure, as upstream does; the narrow arm returns it.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_title(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.get_console_title();

    let capacity = match message.get_output_buffer() {
        Ok(buffer) => buffer.len(),
        Err(status) => return (status, false),
    };

    let mut written = 0usize;
    let mut needed = 0usize;
    let status = if request.unicode != 0 {
        let mut units = vec![0u16; capacity / 2];
        let _ = routines.get_console_title_w(&mut units, &mut written, &mut needed, request.original != 0);
        write_units(message, &units, written);
        message.get_console_title_mut().title_length = u32::try_from(needed).unwrap_or(u32::MAX);
        message.set_reply_information(written.saturating_mul(2));
        // Upstream logs the failure and still reports success for the wide arm.
        HResult::S_OK
    } else {
        let status = {
            let buffer = match message.get_output_buffer() {
                Ok(buffer) => buffer,
                Err(status) => return (status, false),
            };
            routines.get_console_title_a(buffer, &mut written, &mut needed, request.original != 0)
        };
        message.get_console_title_mut().title_length = u32::try_from(needed).unwrap_or(u32::MAX);
        message.set_reply_information(written);
        status
    };

    (status, false)
}

/// `ServerSetConsoleTitle`. Decodes the request's title and hands it to the host.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_set_console_title(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.set_console_title();

    let status = {
        let payload = match message.get_input_buffer() {
            Ok(payload) => payload,
            Err(status) => return (status, false),
        };

        if request.unicode != 0 {
            let title = decode_utf16(payload);
            routines.set_console_title_w(&title)
        } else {
            routines.set_console_title_a(payload)
        }
    };

    (status, false)
}

/// `ServerGenerateConsoleCtrlEvent`. The request names an event and a process
/// group; the group's resolution and the event's record are console state, so
/// the host routine owns them.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_generate_console_ctrl_event(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let request = message.generate_console_ctrl_event();

    (
        routines.generate_console_ctrl_event(request.ctrl_event, request.process_group_id),
        false,
    )
}

/// `ServerGetConsoleFontSize`. Reads the font's cell size through the screen
/// buffer's read access.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_font_size(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.get_console_font_size();

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_READ) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let mut size = (request.font_size.x, request.font_size.y);
    let status = {
        let screen = object.screen().borrow();
        routines.get_console_font_size(&screen, request.font_index, &mut size)
    };

    message.get_console_font_size_mut().font_size = Coord { x: size.0, y: size.1 };

    (status, false)
}

/// `ServerGetConsoleCurrentFont`. Fills the current font's description through
/// the screen buffer's read access.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_current_console_font(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.get_current_console_font();

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_READ) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let mut info = ConsoleFontInfoEx::default();
    let status = {
        let screen = object.screen().borrow();
        routines.get_current_console_font(&screen, request.maximum_window != 0, &mut info)
    };

    if status.is_success() {
        let body = message.get_current_console_font_mut();
        body.font_index = info.font_index;
        body.font_size = Coord {
            x: info.font_size.0,
            y: info.font_size.1,
        };
        body.font_family = info.font_family;
        body.font_weight = info.font_weight;
        body.face_name = info.face_name;
    }

    (status, false)
}

/// `ERROR_INSUFFICIENT_BUFFER`, the code the alias client turns into
/// `STATUS_BUFFER_TOO_SMALL`.
#[cfg(all(windows, feature = "conhost"))]
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

/// `STATUS_BUFFER_TOO_SMALL` as a routine result. The alias client checks for
/// this exact value, so it must not be converted from an `HRESULT`.
#[cfg(all(windows, feature = "conhost"))]
const BUFFER_TOO_SMALL: HResult = HResult(NtStatus::BUFFER_TOO_SMALL.0);

/// The alias request's back-to-back strings, upstream's length and alignment
/// checks included. A wide payload's lengths are bytes, so both must be even.
#[cfg(all(windows, feature = "conhost"))]
fn split_alias_strings<const N: usize>(payload: &[u8], lengths: [u16; N], unicode: bool) -> Option<[&[u8]; N]> {
    let bytes: usize = lengths.iter().map(|&length| usize::from(length)).sum();
    let mask = u16::from(unicode);
    let misaligned = lengths.iter().fold(0u16, |acc, &length| acc | length) & mask != 0;

    if bytes > payload.len() || misaligned {
        return None;
    }

    let mut slices = [&payload[..0]; N];
    let mut offset = 0;
    for (slot, &length) in slices.iter_mut().zip(&lengths) {
        let length = usize::from(length);
        *slot = &payload[offset..offset + length];
        offset += length;
    }

    Some(slices)
}

/// The alias API's `STATUS_BUFFER_TOO_SMALL` mapping: both the raw Win32 code
/// and its `HRESULT` become the NTSTATUS the client expects.
#[cfg(all(windows, feature = "conhost"))]
fn map_insufficient_buffer(status: HResult) -> HResult {
    if status == HResult::from_win32(ERROR_INSUFFICIENT_BUFFER) || status.0 == ERROR_INSUFFICIENT_BUFFER as i32 {
        BUFFER_TOO_SMALL
    } else {
        status
    }
}

/// `ServerAddConsoleAlias`. Splits the request's three strings and hands them to
/// the host routine.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_add_console_alias(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.add_console_alias();
    let lengths = [request.exe_length, request.source_length, request.target_length];
    let unicode = request.unicode != 0;

    let status = {
        let payload = match message.get_input_buffer() {
            Ok(payload) => payload,
            Err(status) => return (status, false),
        };
        let Some([exe, source, target]) = split_alias_strings(payload, lengths, unicode) else {
            return (HResult::E_INVALIDARG, false);
        };

        if unicode {
            routines.add_console_alias_w(&decode_utf16(source), &decode_utf16(target), &decode_utf16(exe))
        } else {
            routines.add_console_alias_a(source, target, exe)
        }
    };

    (status, false)
}

/// `ServerGetConsoleAlias`. Reports the target's byte length and maps the
/// client's insufficient-buffer code to the NTSTATUS it expects.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_alias(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.get_console_alias();
    let unicode = request.unicode != 0;
    let capacity = match message.get_output_buffer() {
        Ok(buffer) => buffer.len(),
        Err(status) => return (status, false),
    };

    let mut written = 0usize;
    let status = {
        let payload = match message.get_input_buffer() {
            Ok(payload) => payload,
            Err(status) => return (status, false),
        };
        let Some([exe, source]) = split_alias_strings(payload, [request.exe_length, request.source_length], unicode)
        else {
            return (HResult::E_INVALIDARG, false);
        };
        let exe = exe.to_vec();
        let source = source.to_vec();

        if unicode {
            let mut target = vec![0u16; capacity / 2];
            let status =
                routines.get_console_alias_w(&decode_utf16(&source), &mut target, &mut written, &decode_utf16(&exe));
            write_units(message, &target, written);
            status
        } else {
            let target = match message.get_output_buffer() {
                Ok(target) => target,
                Err(status) => return (status, false),
            };
            routines.get_console_alias_a(&source, target, &mut written, &exe)
        }
    };

    let bytes = if unicode { written.saturating_mul(2) } else { written };
    message.get_console_alias_mut().target_length = u16::try_from(bytes).unwrap_or(u16::MAX);
    message.set_reply_information(bytes);

    (map_insufficient_buffer(status), false)
}

/// `ServerGetConsoleAliasesLength`. The reply's length is in bytes.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_aliases_length(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.get_console_aliases_length();
    let unicode = request.unicode != 0;
    let mut length = 0usize;

    let status = {
        let payload = match message.get_input_buffer() {
            Ok(payload) => payload,
            Err(status) => return (status, false),
        };

        if unicode {
            routines.get_console_aliases_length_w(&decode_utf16(payload), &mut length)
        } else {
            routines.get_console_aliases_length_a(payload, &mut length)
        }
    };

    if !status.is_success() {
        return (status, false);
    }

    let bytes = if unicode { length.saturating_mul(2) } else { length };
    message.get_console_aliases_length_mut().aliases_length = u32::try_from(bytes).unwrap_or(u32::MAX);

    (HResult::S_OK, false)
}

/// `ServerGetConsoleAliasExesLength`.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_alias_exes_length(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let request = message.get_console_alias_exes_length();
    let unicode = request.unicode != 0;
    let mut length = 0usize;

    let status = if unicode {
        routines.get_console_alias_exes_length_w(&mut length)
    } else {
        routines.get_console_alias_exes_length_a(&mut length)
    };

    if !status.is_success() {
        return (status, false);
    }

    let bytes = if unicode { length.saturating_mul(2) } else { length };
    message.get_console_alias_exes_length_mut().alias_exes_length = u32::try_from(bytes).unwrap_or(u32::MAX);

    (HResult::S_OK, false)
}

/// `ServerGetConsoleAliases`. Writes every alias for the executable.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_aliases(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.get_console_aliases();
    let unicode = request.unicode != 0;
    let capacity = match message.get_output_buffer() {
        Ok(buffer) => buffer.len(),
        Err(status) => return (status, false),
    };

    let mut written = 0usize;
    let status = {
        let payload = match message.get_input_buffer() {
            Ok(payload) => payload,
            Err(status) => return (status, false),
        };
        let exe = payload.to_vec();

        if unicode {
            let mut target = vec![0u16; capacity / 2];
            let status = routines.get_console_aliases_w(&decode_utf16(&exe), &mut target, &mut written);
            write_units(message, &target, written);
            status
        } else {
            let target = match message.get_output_buffer() {
                Ok(target) => target,
                Err(status) => return (status, false),
            };
            routines.get_console_aliases_a(&exe, target, &mut written)
        }
    };

    if !status.is_success() {
        return (status, false);
    }

    let bytes = if unicode { written.saturating_mul(2) } else { written };
    message.get_console_aliases_mut().aliases_buffer_length = u32::try_from(bytes).unwrap_or(u32::MAX);
    message.set_reply_information(bytes);

    (HResult::S_OK, false)
}

/// `ServerGetConsoleAliasExes`. Writes every executable that has aliases.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_alias_exes(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.get_console_alias_exes();
    let unicode = request.unicode != 0;
    let capacity = match message.get_output_buffer() {
        Ok(buffer) => buffer.len(),
        Err(status) => return (status, false),
    };

    let mut written = 0usize;
    let status = if unicode {
        let mut target = vec![0u16; capacity / 2];
        let status = routines.get_console_alias_exes_w(&mut target, &mut written);
        write_units(message, &target, written);
        status
    } else {
        let target = match message.get_output_buffer() {
            Ok(target) => target,
            Err(status) => return (status, false),
        };
        routines.get_console_alias_exes_a(target, &mut written)
    };

    if !status.is_success() {
        return (status, false);
    }

    let bytes = if unicode { written.saturating_mul(2) } else { written };
    message.get_console_alias_exes_mut().alias_exes_buffer_length = u32::try_from(bytes).unwrap_or(u32::MAX);
    message.set_reply_information(bytes);

    (HResult::S_OK, false)
}

/// `ServerExpungeConsoleCommandHistory`.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_expunge_console_command_history(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let request = message.expunge_console_command_history();
    let unicode = request.unicode != 0;

    let status = {
        let payload = match message.get_input_buffer() {
            Ok(payload) => payload,
            Err(status) => return (status, false),
        };

        if unicode {
            routines.expunge_console_command_history_w(&decode_utf16(payload))
        } else {
            routines.expunge_console_command_history_a(payload)
        }
    };

    (status, false)
}

/// `ServerSetConsoleNumberOfCommands`.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_set_console_number_of_commands(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let request = message.set_console_number_of_commands();
    let unicode = request.unicode != 0;
    let commands = request.num_commands;

    let status = {
        let payload = match message.get_input_buffer() {
            Ok(payload) => payload,
            Err(status) => return (status, false),
        };

        if unicode {
            routines.set_console_number_of_commands_w(&decode_utf16(payload), commands)
        } else {
            routines.set_console_number_of_commands_a(payload, commands)
        }
    };

    (status, false)
}

/// `ServerGetConsoleCommandHistoryLength`.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_command_history_length(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let request = message.get_console_command_history_length();
    let unicode = request.unicode != 0;
    let mut length = 0usize;

    let status = {
        let payload = match message.get_input_buffer() {
            Ok(payload) => payload,
            Err(status) => return (status, false),
        };

        if unicode {
            routines.get_console_command_history_length_w(&decode_utf16(payload), &mut length)
        } else {
            routines.get_console_command_history_length_a(payload, &mut length)
        }
    };

    if !status.is_success() {
        return (status, false);
    }

    let bytes = if unicode { length.saturating_mul(2) } else { length };
    message.get_console_command_history_length_mut().command_history_length = u32::try_from(bytes).unwrap_or(u32::MAX);

    (HResult::S_OK, false)
}

/// `ServerGetConsoleCommandHistory`.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_command_history(
    routines: &mut dyn IApiRoutines,
    message: &mut ApiMessage,
) -> (HResult, bool) {
    let request = message.get_console_command_history();
    let unicode = request.unicode != 0;
    let capacity = match message.get_output_buffer() {
        Ok(buffer) => buffer.len(),
        Err(status) => return (status, false),
    };

    let mut written = 0usize;
    let status = {
        let payload = match message.get_input_buffer() {
            Ok(payload) => payload,
            Err(status) => return (status, false),
        };
        let exe = payload.to_vec();

        if unicode {
            let mut target = vec![0u16; capacity / 2];
            let status = routines.get_console_command_history_w(&decode_utf16(&exe), &mut target, &mut written);
            write_units(message, &target, written);
            status
        } else {
            let target = match message.get_output_buffer() {
                Ok(target) => target,
                Err(status) => return (status, false),
            };
            routines.get_console_command_history_a(&exe, target, &mut written)
        }
    };

    if !status.is_success() {
        return (status, false);
    }

    let bytes = if unicode { written.saturating_mul(2) } else { written };
    message.get_console_command_history_mut().command_buffer_length = u32::try_from(bytes).unwrap_or(u32::MAX);
    message.set_reply_information(bytes);

    (HResult::S_OK, false)
}

/// `ServerSetConsoleDisplayMode`. Sets the display mode through the screen
/// buffer's write access and reports the buffer size the host chose.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_set_console_display_mode(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.set_console_display_mode();

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let mut size = (request.screen_buffer_dimensions.x, request.screen_buffer_dimensions.y);
    let status = {
        let mut screen = object.screen().borrow_mut();
        routines.set_console_display_mode(&mut screen, request.dw_flags, &mut size)
    };

    message.set_console_display_mode_mut().screen_buffer_dimensions = Coord { x: size.0, y: size.1 };

    (status, false)
}

/// `ServerGetConsoleDisplayMode`. Upstream never checked a handle for this one;
/// it reports the console's global flags.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_display_mode(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let flags = routines.get_console_display_mode();
    message.get_console_display_mode_mut().mode_flags = flags;

    (HResult::S_OK, false)
}

/// `ServerGetConsoleHistory`. Fills the reply from the host's history settings.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_history(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let mut info = ConsoleHistoryInfo {
        cb_size: ConsoleHistoryInfo::SIZE,
        ..ConsoleHistoryInfo::default()
    };
    routines.get_console_history_info(&mut info);

    let body = message.get_console_history_mut();
    body.history_buffer_size = info.history_buffer_size;
    body.number_of_history_buffers = info.number_of_history_buffers;
    body.dw_flags = info.flags;

    (HResult::S_OK, false)
}

/// `ServerSetConsoleHistory`. Builds the history settings the host stores.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_set_console_history(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.set_console_history();
    let info = ConsoleHistoryInfo {
        cb_size: ConsoleHistoryInfo::SIZE,
        history_buffer_size: request.history_buffer_size,
        number_of_history_buffers: request.number_of_history_buffers,
        flags: request.dw_flags,
    };

    (routines.set_console_history_info(&info), false)
}

/// `ServerGetConsoleProcessList`. The reply names the console's attached
/// processes newest first; `dwProcessCount` is the capacity on entry and the
/// list's length on return, as upstream has it.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_process_list(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let capacity = match message.get_output_buffer() {
        Ok(buffer) => buffer.len(),
        Err(status) => return (status, false),
    };

    let mut processes = vec![0u32; capacity / 4];
    message.get_console_process_list_mut().dw_process_count = u32::try_from(processes.len()).unwrap_or(u32::MAX);

    let count = match routines.get_console_process_list(&mut processes) {
        Ok(count) => {
            write_u32s(message, &processes, count);
            message.set_reply_information(count.saturating_mul(4));
            count
        }
        Err(required) => required,
    };

    message.get_console_process_list_mut().dw_process_count = u32::try_from(count).unwrap_or(u32::MAX);

    (HResult::S_OK, false)
}

/// `ServerSetCurrentConsoleFont`. Builds the font description upstream copies
/// and hands it to the host through the screen buffer's write access.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_set_current_console_font(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let request = message.set_current_console_font();

    let Some(handle) = message.get_object_handle::<ClientObject>() else {
        return (HResult::E_HANDLE, false);
    };
    // SAFETY: the driver carries the pointer this process created and does not
    // hand it back until it is closed.
    let handle = unsafe { &*handle.as_ptr() };

    if !handle.allows(GENERIC_WRITE) {
        return (HResult::E_ACCESSDENIED, false);
    }
    let object = match handle.output_object() {
        Ok(object) => object,
        Err(status) => return (status, false),
    };

    let info = ConsoleFontInfoEx {
        cb_size: ConsoleFontInfoEx::SIZE,
        font_size: (request.font_size.x, request.font_size.y),
        font_family: request.font_family,
        font_weight: request.font_weight,
        face_name: request.face_name,
        ..ConsoleFontInfoEx::default()
    };

    let mut screen = object.screen().borrow_mut();
    (
        routines.set_current_console_font(&mut screen, request.maximum_window != 0, &info),
        false,
    )
}

/// Writes `values` little-endian, four bytes each, into the reply buffer.
#[cfg(all(windows, feature = "conhost"))]
fn write_u32s(message: &mut ApiMessage, values: &[u32], written: usize) {
    if let Ok(buffer) = message.get_output_buffer() {
        let count = written.min(values.len());
        for (chunk, value) in buffer.as_chunks_mut::<4>().0.iter_mut().zip(&values[..count]) {
            *chunk = value.to_le_bytes();
        }
    }
}

/// `ServerGetConsoleMouseInfo`. Reports the mouse's button count.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_mouse_info(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let buttons = routines.get_number_of_console_mouse_buttons();
    message.get_console_mouse_info_mut().num_buttons = buttons;

    (HResult::S_OK, false)
}

/// `ServerGetConsoleWindow`. Reports the host's window handle.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_window(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let hwnd = routines.get_console_window();
    message.get_console_window_mut().hwnd = hwnd;

    (HResult::S_OK, false)
}

/// `ServerGetConsoleSelectionInfo`. Reports the host's selection state.
#[cfg(all(windows, feature = "conhost"))]
pub fn server_get_console_selection_info(routines: &mut dyn IApiRoutines, message: &mut ApiMessage) -> (HResult, bool) {
    let info = routines.get_console_selection_info();
    message.get_console_selection_info_mut().selection_info = info;

    (HResult::S_OK, false)
}

/// The UTF-16 code units a payload holds. An odd trailing byte is not a unit.
fn decode_utf16(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    use core::cell::RefCell;
    use core::ffi::c_void;
    use std::rc::Rc;

    use host::input_buffer::InputBuffer;
    use host::input_read_handle_data::InputReadHandleData;
    use types::TextAttribute;

    use crate::console_object::{ConsoleInputObject, ConsoleOutputObject};
    use crate::device_comm::IDeviceComm;
    use crate::object_handle::GENERIC_WRITE;
    #[cfg(all(windows, feature = "conhost"))]
    use crate::process_handle::ConsoleProcessHandle;
    use crate::test_device::TestDevice;

    type WideScroll = (Viewport, (i16, i16), Option<Viewport>, u16, u16, bool);
    type NarrowScroll = (Viewport, (i16, i16), Option<Viewport>, u8, u16);

    #[derive(Default)]
    struct RecordingRoutines {
        wide: Vec<u16>,
        narrow: Vec<u8>,
        characters_read: usize,
        result: Option<ConsoleApiResult>,
        reading: Vec<u8>,
        exe_name: Vec<u16>,
        initial_data: Vec<u16>,
        read_unicode: bool,
        read_control: u32,
        input_mode: InputMode,
        mode_calls: usize,
        read_result: Option<ConsoleApiResult>,
        queued: Vec<types::InputRecord>,
        max_records: usize,
        peek: bool,
        wait_allowed: bool,
        input_unicode: bool,
        input_result: Option<ConsoleApiResult>,
        input_calls: usize,
        input_code_page: u32,
        output_code_page: u32,
        output_mode: u32,
        set_input_mode: Option<InputMode>,
        set_output_mode: Option<u32>,
        set_input_result: HResult,
        set_output_result: HResult,
        input_events: u32,
        lang_id: u16,
        lang_result: Option<HResult>,
        set_input_cp: Option<u32>,
        set_output_cp: Option<u32>,
        set_cp_result: HResult,
        active_buffer_calls: usize,
        flush_calls: usize,
        cursor: (u32, bool),
        set_cursor: Option<(u32, bool)>,
        set_cursor_result: HResult,
        attribute: Option<u16>,
        set_attribute_result: HResult,
        screen_info: ConsoleScreenBufferInfoEx,
        set_screen_info: Option<ConsoleScreenBufferInfoEx>,
        set_screen_size: Option<(i16, i16)>,
        set_cursor_position: Option<(i16, i16)>,
        largest_window: (i16, i16),
        filled_attribute: Option<(u16, usize, (i16, i16), bool)>,
        filled_wide: Option<(u16, usize, (i16, i16), bool)>,
        filled_narrow: Option<(u8, usize, (i16, i16))>,
        fill_written: usize,
        fill_status: HResult,
        window_info: Option<(bool, Viewport)>,
        window_status: HResult,
        scrolled_wide: Option<WideScroll>,
        scrolled_narrow: Option<NarrowScroll>,
        scroll_status: HResult,
        written_input: Option<(Vec<InputRecord>, bool)>,
        written_input_unicode: bool,
        write_input_written: usize,
        write_input_status: HResult,
        read_attribute: Option<((i16, i16), usize)>,
        read_character_w: Option<((i16, i16), usize)>,
        read_character_a: Option<((i16, i16), usize)>,
        read_units: Vec<u16>,
        read_bytes: Vec<u8>,
        string_read_written: usize,
        string_status: HResult,
        written_char_a: Option<(Vec<u8>, (i16, i16))>,
        written_char_w: Option<(Vec<u16>, (i16, i16))>,
        written_attributes: Option<(Vec<u16>, (i16, i16))>,
        string_used: usize,
        written_output: Option<(Vec<(u16, u16)>, Viewport)>,
        written_output_unicode: bool,
        read_output: Option<(Viewport, usize)>,
        read_output_unicode: bool,
        read_output_cells: Vec<(u16, u16)>,
        output_view: Viewport,
        output_status: HResult,
        title_units: Vec<u16>,
        title_bytes: Vec<u8>,
        title_written: usize,
        title_needed: usize,
        title_status: HResult,
        title_original: Option<bool>,
        title_wide: bool,
        set_title_w: Option<Vec<u16>>,
        set_title_a: Option<Vec<u8>>,
        ctrl_event: Option<(u32, u32)>,
        ctrl_status: HResult,
        font_index: Option<u32>,
        font_size: (i16, i16),
        font_info: ConsoleFontInfoEx,
        font_maximum: Option<bool>,
        font_read_status: HResult,
        alias_calls: Vec<&'static str>,
        alias_written: usize,
        alias_units: Vec<u16>,
        alias_bytes: Vec<u8>,
        alias_length: usize,
        alias_status: HResult,
        added_alias_w: Option<(Vec<u16>, Vec<u16>, Vec<u16>)>,
        added_alias_a: Option<(Vec<u8>, Vec<u8>, Vec<u8>)>,
        alias_query_a: Option<(Vec<u8>, Vec<u8>)>,
        alias_query_w: Option<(Vec<u16>, Vec<u16>)>,
        history_calls: Vec<&'static str>,
        history_exe: Option<Vec<u8>>,
        history_count: Option<u32>,
        history_length: usize,
        history_status: HResult,
        display_mode: u32,
        display_flags: Option<u32>,
        display_size: (i16, i16),
        display_status: HResult,
        history_info: ConsoleHistoryInfo,
        history_set: Option<ConsoleHistoryInfo>,
        history_set_status: HResult,
        process_list: Vec<u32>,
        set_font: Option<(bool, ConsoleFontInfoEx)>,
        set_font_status: HResult,
        mouse_buttons: u32,
        window: *mut c_void,
        selection: ConsoleSelectionInfo,
    }

    impl RecordingRoutines {
        fn result(&self) -> ConsoleApiResult {
            self.result.unwrap_or(ConsoleApiResult::Done)
        }

        /// Fills `buffer` with the units a read should report and sets `written`.
        fn fill_units(&self, buffer: &mut [u16], written: &mut usize) {
            let count = self.string_read_written.min(buffer.len()).min(self.read_units.len());
            buffer[..count].copy_from_slice(&self.read_units[..count]);
            *written = count;
        }

        /// Fills `buffer` with the alias units and reports the count.
        fn fill_alias_units(&self, buffer: &mut [u16]) -> usize {
            let count = self.alias_written.min(buffer.len()).min(self.alias_units.len());
            buffer[..count].copy_from_slice(&self.alias_units[..count]);
            count
        }

        /// Fills `buffer` with the alias bytes and reports the count.
        fn fill_alias_bytes(&self, buffer: &mut [u8]) -> usize {
            let count = self.alias_written.min(buffer.len()).min(self.alias_bytes.len());
            buffer[..count].copy_from_slice(&self.alias_bytes[..count]);
            count
        }
    }

    #[allow(unsafe_code)]
    fn cell_pair(cell: &CharInfo) -> (u16, u16) {
        // SAFETY: the union's wide arm is initialized by `char_infos` or a test.
        (unsafe { cell.character.unicode_char }, cell.attributes)
    }

    impl IApiRoutines for RecordingRoutines {
        fn write_console_w(
            &mut self,
            _: &Rc<RefCell<ScreenInformation>>,
            text: &[u16],
            characters_read: &mut usize,
        ) -> ConsoleApiResult {
            self.wide = text.to_vec();
            *characters_read = self.characters_read;
            self.result()
        }

        fn write_console_a(
            &mut self,
            _: &Rc<RefCell<ScreenInformation>>,
            text: &[u8],
            characters_read: &mut usize,
        ) -> ConsoleApiResult {
            self.narrow = text.to_vec();
            *characters_read = self.characters_read;
            self.result()
        }

        fn get_console_input_mode(&mut self, _: &InputBuffer) -> InputMode {
            self.mode_calls += 1;
            self.input_mode
        }

        fn read_console(
            &mut self,
            _: &Rc<RefCell<InputBuffer>>,
            message: &mut ApiMessage,
            initial_data: &[u16],
            exe_name: &[u16],
            _: &mut InputReadHandleData,
            unicode: bool,
            _: *mut c_void,
            _: u32,
            control_key_state: &mut u32,
            bytes_written: &mut usize,
        ) -> ConsoleApiResult {
            self.exe_name = exe_name.to_vec();
            self.initial_data = initial_data.to_vec();
            self.read_unicode = unicode;
            *control_key_state = self.read_control;
            *bytes_written = self.reading.len();

            if let Ok(buffer) = message.get_output_buffer() {
                let count = self.reading.len().min(buffer.len());
                buffer[..count].copy_from_slice(&self.reading[..count]);
            }

            self.read_result.unwrap_or(ConsoleApiResult::Done)
        }

        fn get_console_input(
            &mut self,
            _: &Rc<RefCell<InputBuffer>>,
            events: &mut Vec<InputRecord>,
            max_records: usize,
            _: &mut InputReadHandleData,
            unicode: bool,
            peek: bool,
            wait_allowed: bool,
            _: &mut ApiMessage,
        ) -> ConsoleApiResult {
            self.input_calls += 1;
            self.max_records = max_records;
            self.peek = peek;
            self.wait_allowed = wait_allowed;
            self.input_unicode = unicode;

            let count = max_records.min(self.queued.len());
            events.extend(self.queued[..count].iter().copied());

            self.input_result.unwrap_or(ConsoleApiResult::Done)
        }

        fn get_console_input_code_page(&mut self) -> u32 {
            self.input_code_page
        }

        fn get_console_output_code_page(&mut self) -> u32 {
            self.output_code_page
        }

        fn get_console_output_mode(&mut self, _: &ScreenInformation) -> OutputMode {
            OutputMode::from_bits_retain(self.output_mode)
        }

        fn set_console_input_mode(&mut self, _: &mut InputBuffer, mode: InputMode) -> HResult {
            self.set_input_mode = Some(mode);
            self.set_input_result
        }

        fn set_console_output_mode(&mut self, _: &mut ScreenInformation, mode: OutputMode) -> HResult {
            self.set_output_mode = Some(mode.bits());
            self.set_output_result
        }

        fn number_of_console_input_events(&mut self, _: &InputBuffer) -> u32 {
            self.input_events
        }

        fn get_console_lang_id(&mut self) -> Result<u16, HResult> {
            match self.lang_result {
                Some(status) => Err(status),
                None => Ok(self.lang_id),
            }
        }

        fn set_console_input_code_page(&mut self, code_page: u32) -> HResult {
            self.set_input_cp = Some(code_page);
            self.set_cp_result
        }

        fn set_console_output_code_page(&mut self, code_page: u32) -> HResult {
            self.set_output_cp = Some(code_page);
            self.set_cp_result
        }

        fn set_console_active_screen_buffer(&mut self, _: &ScreenInformation) {
            self.active_buffer_calls += 1;
        }

        fn flush_console_input_buffer(&mut self, _: &mut InputBuffer) {
            self.flush_calls += 1;
        }

        fn get_console_cursor_info(&mut self, _: &ScreenInformation) -> (u32, bool) {
            self.cursor
        }

        fn set_console_cursor_info(&mut self, _: &mut ScreenInformation, bytes: u32, visible: bool) -> HResult {
            self.set_cursor = Some((bytes, visible));
            self.set_cursor_result
        }

        fn set_console_text_attribute(&mut self, _: &mut ScreenInformation, attributes: u16) -> HResult {
            self.attribute = Some(attributes);
            self.set_attribute_result
        }

        fn get_console_screen_buffer_info(&mut self, _: &ScreenInformation) -> ConsoleScreenBufferInfoEx {
            self.screen_info
        }

        fn set_console_screen_buffer_info(
            &mut self,
            _: &mut ScreenInformation,
            info: &ConsoleScreenBufferInfoEx,
        ) -> HResult {
            self.set_screen_info = Some(*info);
            HResult::S_OK
        }

        fn set_console_screen_buffer_size(&mut self, _: &mut ScreenInformation, size: (i16, i16)) -> HResult {
            self.set_screen_size = Some(size);
            HResult::S_OK
        }

        fn set_console_cursor_position(&mut self, _: &mut ScreenInformation, position: (i16, i16)) -> HResult {
            self.set_cursor_position = Some(position);
            HResult::S_OK
        }

        fn get_largest_console_window_size(&mut self, _: &ScreenInformation) -> (i16, i16) {
            self.largest_window
        }

        fn fill_console_output_attribute(
            &mut self,
            _: &mut ScreenInformation,
            attribute: u16,
            length: usize,
            position: (i16, i16),
            written: &mut usize,
            powershell: bool,
        ) -> HResult {
            self.filled_attribute = Some((attribute, length, position, powershell));
            *written = self.fill_written;
            self.fill_status
        }

        fn fill_console_output_character_w(
            &mut self,
            _: &mut ScreenInformation,
            character: u16,
            length: usize,
            position: (i16, i16),
            written: &mut usize,
            powershell: bool,
        ) -> HResult {
            self.filled_wide = Some((character, length, position, powershell));
            *written = self.fill_written;
            self.fill_status
        }

        fn fill_console_output_character_a(
            &mut self,
            _: &mut ScreenInformation,
            character: u8,
            length: usize,
            position: (i16, i16),
            written: &mut usize,
        ) -> HResult {
            self.filled_narrow = Some((character, length, position));
            *written = self.fill_written;
            self.fill_status
        }

        fn set_console_window_info(&mut self, _: &mut ScreenInformation, absolute: bool, window: Viewport) -> HResult {
            self.window_info = Some((absolute, window));
            self.window_status
        }

        fn scroll_console_screen_buffer_w(
            &mut self,
            _: &mut ScreenInformation,
            source: Viewport,
            target: (i16, i16),
            clip: Option<Viewport>,
            fill_character: u16,
            fill_attribute: u16,
            cmd_shim: bool,
        ) -> HResult {
            self.scrolled_wide = Some((source, target, clip, fill_character, fill_attribute, cmd_shim));
            self.scroll_status
        }

        fn scroll_console_screen_buffer_a(
            &mut self,
            _: &mut ScreenInformation,
            source: Viewport,
            target: (i16, i16),
            clip: Option<Viewport>,
            fill_character: u8,
            fill_attribute: u16,
        ) -> HResult {
            self.scrolled_narrow = Some((source, target, clip, fill_character, fill_attribute));
            self.scroll_status
        }

        fn write_console_input_w(
            &mut self,
            _: &mut InputBuffer,
            records: &[InputRecord],
            written: &mut usize,
            append: bool,
        ) -> HResult {
            self.written_input = Some((records.to_vec(), append));
            self.written_input_unicode = true;
            *written = self.write_input_written;
            self.write_input_status
        }

        fn write_console_input_a(
            &mut self,
            _: &mut InputBuffer,
            records: &[InputRecord],
            written: &mut usize,
            append: bool,
        ) -> HResult {
            self.written_input = Some((records.to_vec(), append));
            self.written_input_unicode = false;
            *written = self.write_input_written;
            self.write_input_status
        }

        fn read_console_output_attribute(
            &mut self,
            _: &ScreenInformation,
            position: (i16, i16),
            buffer: &mut [u16],
            written: &mut usize,
        ) -> HResult {
            self.read_attribute = Some((position, buffer.len()));
            self.fill_units(buffer, written);
            self.string_status
        }

        fn read_console_output_character_w(
            &mut self,
            _: &ScreenInformation,
            position: (i16, i16),
            buffer: &mut [u16],
            written: &mut usize,
        ) -> HResult {
            self.read_character_w = Some((position, buffer.len()));
            self.fill_units(buffer, written);
            self.string_status
        }

        fn read_console_output_character_a(
            &mut self,
            _: &ScreenInformation,
            position: (i16, i16),
            buffer: &mut [u8],
            written: &mut usize,
        ) -> HResult {
            self.read_character_a = Some((position, buffer.len()));
            let count = self.string_read_written.min(buffer.len()).min(self.read_bytes.len());
            buffer[..count].copy_from_slice(&self.read_bytes[..count]);
            *written = count;
            self.string_status
        }

        fn write_console_output_character_a(
            &mut self,
            _: &mut ScreenInformation,
            text: &[u8],
            position: (i16, i16),
            used: &mut usize,
        ) -> HResult {
            self.written_char_a = Some((text.to_vec(), position));
            *used = self.string_used;
            self.string_status
        }

        fn write_console_output_character_w(
            &mut self,
            _: &mut ScreenInformation,
            text: &[u16],
            position: (i16, i16),
            used: &mut usize,
        ) -> HResult {
            self.written_char_w = Some((text.to_vec(), position));
            *used = self.string_used;
            self.string_status
        }

        fn write_console_output_attribute(
            &mut self,
            _: &mut ScreenInformation,
            attributes: &[u16],
            position: (i16, i16),
            used: &mut usize,
        ) -> HResult {
            self.written_attributes = Some((attributes.to_vec(), position));
            *used = self.string_used;
            self.string_status
        }

        fn write_console_output_a(
            &mut self,
            _: &mut ScreenInformation,
            buffer: &mut [CharInfo],
            region: Viewport,
            written: &mut Viewport,
        ) -> HResult {
            self.written_output = Some((buffer.iter().map(cell_pair).collect(), region));
            self.written_output_unicode = false;
            *written = self.output_view;
            self.output_status
        }

        fn write_console_output_w(
            &mut self,
            _: &mut ScreenInformation,
            buffer: &mut [CharInfo],
            region: Viewport,
            written: &mut Viewport,
        ) -> HResult {
            self.written_output = Some((buffer.iter().map(cell_pair).collect(), region));
            self.written_output_unicode = true;
            *written = self.output_view;
            self.output_status
        }

        fn read_console_output_a(
            &mut self,
            _: &ScreenInformation,
            buffer: &mut [CharInfo],
            region: Viewport,
            read: &mut Viewport,
        ) -> HResult {
            self.read_output = Some((region, buffer.len()));
            self.read_output_unicode = false;
            fill_cells(buffer, &self.read_output_cells);
            *read = self.output_view;
            self.output_status
        }

        fn read_console_output_w(
            &mut self,
            _: &ScreenInformation,
            buffer: &mut [CharInfo],
            region: Viewport,
            read: &mut Viewport,
        ) -> HResult {
            self.read_output = Some((region, buffer.len()));
            self.read_output_unicode = true;
            fill_cells(buffer, &self.read_output_cells);
            *read = self.output_view;
            self.output_status
        }

        fn get_console_title_w(
            &mut self,
            buffer: &mut [u16],
            written: &mut usize,
            needed: &mut usize,
            original: bool,
        ) -> HResult {
            self.title_wide = true;
            self.title_original = Some(original);
            let count = self.title_written.min(buffer.len()).min(self.title_units.len());
            buffer[..count].copy_from_slice(&self.title_units[..count]);
            *written = count;
            *needed = self.title_needed;
            self.title_status
        }

        fn get_console_title_a(
            &mut self,
            buffer: &mut [u8],
            written: &mut usize,
            needed: &mut usize,
            original: bool,
        ) -> HResult {
            self.title_wide = false;
            self.title_original = Some(original);
            let count = self.title_written.min(buffer.len()).min(self.title_bytes.len());
            buffer[..count].copy_from_slice(&self.title_bytes[..count]);
            *written = count;
            *needed = self.title_needed;
            self.title_status
        }

        fn set_console_title_w(&mut self, title: &[u16]) -> HResult {
            self.set_title_w = Some(title.to_vec());
            self.title_status
        }

        fn set_console_title_a(&mut self, title: &[u8]) -> HResult {
            self.set_title_a = Some(title.to_vec());
            self.title_status
        }

        fn generate_console_ctrl_event(&mut self, event: u32, process_group_id: u32) -> HResult {
            self.ctrl_event = Some((event, process_group_id));
            self.ctrl_status
        }

        fn get_console_font_size(&mut self, _: &ScreenInformation, font_index: u32, size: &mut (i16, i16)) -> HResult {
            self.font_index = Some(font_index);
            *size = self.font_size;
            self.font_read_status
        }

        fn get_current_console_font(
            &mut self,
            _: &ScreenInformation,
            maximum_window: bool,
            info: &mut ConsoleFontInfoEx,
        ) -> HResult {
            self.font_maximum = Some(maximum_window);
            *info = self.font_info;
            self.font_read_status
        }

        fn add_console_alias_a(&mut self, source: &[u8], target: &[u8], exe_name: &[u8]) -> HResult {
            self.alias_calls.push("add_a");
            self.added_alias_a = Some((source.to_vec(), target.to_vec(), exe_name.to_vec()));
            self.alias_status
        }

        fn add_console_alias_w(&mut self, source: &[u16], target: &[u16], exe_name: &[u16]) -> HResult {
            self.alias_calls.push("add_w");
            self.added_alias_w = Some((source.to_vec(), target.to_vec(), exe_name.to_vec()));
            self.alias_status
        }

        fn get_console_alias_a(
            &mut self,
            source: &[u8],
            target: &mut [u8],
            written: &mut usize,
            exe_name: &[u8],
        ) -> HResult {
            self.alias_calls.push("alias_a");
            self.alias_query_a = Some((source.to_vec(), exe_name.to_vec()));
            *written = self.fill_alias_bytes(target);
            self.alias_status
        }

        fn get_console_alias_w(
            &mut self,
            source: &[u16],
            target: &mut [u16],
            written: &mut usize,
            exe_name: &[u16],
        ) -> HResult {
            self.alias_calls.push("alias_w");
            self.alias_query_w = Some((source.to_vec(), exe_name.to_vec()));
            *written = self.fill_alias_units(target);
            self.alias_status
        }

        fn get_console_aliases_length_a(&mut self, _: &[u8], length: &mut usize) -> HResult {
            self.alias_calls.push("aliases_length_a");
            *length = self.alias_length;
            self.alias_status
        }

        fn get_console_aliases_length_w(&mut self, _: &[u16], length: &mut usize) -> HResult {
            self.alias_calls.push("aliases_length_w");
            *length = self.alias_length;
            self.alias_status
        }

        fn get_console_alias_exes_length_a(&mut self, length: &mut usize) -> HResult {
            self.alias_calls.push("alias_exes_length_a");
            *length = self.alias_length;
            self.alias_status
        }

        fn get_console_alias_exes_length_w(&mut self, length: &mut usize) -> HResult {
            self.alias_calls.push("alias_exes_length_w");
            *length = self.alias_length;
            self.alias_status
        }

        fn get_console_aliases_a(&mut self, _: &[u8], aliases: &mut [u8], written: &mut usize) -> HResult {
            self.alias_calls.push("aliases_a");
            *written = self.fill_alias_bytes(aliases);
            self.alias_status
        }

        fn get_console_aliases_w(&mut self, _: &[u16], aliases: &mut [u16], written: &mut usize) -> HResult {
            self.alias_calls.push("aliases_w");
            *written = self.fill_alias_units(aliases);
            self.alias_status
        }

        fn get_console_alias_exes_a(&mut self, aliases: &mut [u8], written: &mut usize) -> HResult {
            self.alias_calls.push("alias_exes_a");
            *written = self.fill_alias_bytes(aliases);
            self.alias_status
        }

        fn get_console_alias_exes_w(&mut self, aliases: &mut [u16], written: &mut usize) -> HResult {
            self.alias_calls.push("alias_exes_w");
            *written = self.fill_alias_units(aliases);
            self.alias_status
        }

        fn expunge_console_command_history_a(&mut self, exe_name: &[u8]) -> HResult {
            self.history_calls.push("expunge_a");
            self.history_exe = Some(exe_name.to_vec());
            self.history_status
        }

        fn expunge_console_command_history_w(&mut self, _: &[u16]) -> HResult {
            self.history_calls.push("expunge_w");
            self.history_status
        }

        fn set_console_number_of_commands_a(&mut self, exe_name: &[u8], commands: u32) -> HResult {
            self.history_calls.push("set_a");
            self.history_exe = Some(exe_name.to_vec());
            self.history_count = Some(commands);
            self.history_status
        }

        fn set_console_number_of_commands_w(&mut self, _: &[u16], commands: u32) -> HResult {
            self.history_calls.push("set_w");
            self.history_count = Some(commands);
            self.history_status
        }

        fn get_console_command_history_length_a(&mut self, _: &[u8], length: &mut usize) -> HResult {
            self.history_calls.push("length_a");
            *length = self.history_length;
            self.history_status
        }

        fn get_console_command_history_length_w(&mut self, _: &[u16], length: &mut usize) -> HResult {
            self.history_calls.push("length_w");
            *length = self.history_length;
            self.history_status
        }

        fn get_console_command_history_a(&mut self, _: &[u8], history: &mut [u8], written: &mut usize) -> HResult {
            self.history_calls.push("history_a");
            *written = self.fill_alias_bytes(history);
            self.history_status
        }

        fn get_console_command_history_w(&mut self, _: &[u16], history: &mut [u16], written: &mut usize) -> HResult {
            self.history_calls.push("history_w");
            *written = self.fill_alias_units(history);
            self.history_status
        }

        fn get_console_display_mode(&mut self) -> u32 {
            self.display_mode
        }

        fn set_console_display_mode(
            &mut self,
            _: &mut ScreenInformation,
            flags: u32,
            size: &mut (i16, i16),
        ) -> HResult {
            self.display_flags = Some(flags);
            *size = self.display_size;
            self.display_status
        }

        fn get_console_history_info(&mut self, info: &mut ConsoleHistoryInfo) {
            *info = self.history_info;
        }

        fn set_console_history_info(&mut self, info: &ConsoleHistoryInfo) -> HResult {
            self.history_set = Some(*info);
            self.history_set_status
        }

        fn get_console_process_list(&mut self, buffer: &mut [u32]) -> Result<usize, usize> {
            let processes = &self.process_list;
            if buffer.len() < processes.len() {
                return Err(processes.len());
            }
            buffer[..processes.len()].copy_from_slice(processes);
            Ok(processes.len())
        }

        fn set_current_console_font(
            &mut self,
            _: &mut ScreenInformation,
            maximum_window: bool,
            info: &ConsoleFontInfoEx,
        ) -> HResult {
            self.set_font = Some((maximum_window, *info));
            self.set_font_status
        }

        fn get_number_of_console_mouse_buttons(&mut self) -> u32 {
            self.mouse_buttons
        }

        fn get_console_window(&mut self) -> *mut c_void {
            self.window
        }

        fn get_console_selection_info(&mut self) -> ConsoleSelectionInfo {
            self.selection
        }
    }

    /// Fills the cells a read routine reports.
    fn fill_cells(buffer: &mut [CharInfo], cells: &[(u16, u16)]) {
        for (cell, &(character, attributes)) in buffer.iter_mut().zip(cells) {
            *cell = CharInfo::new(character, attributes);
        }
    }

    struct Fixture {
        message: ApiMessage,
    }

    fn fixture(unicode: bool, payload: &[u8]) -> Fixture {
        let device = Rc::new(TestDevice {
            payload: payload.to_vec(),
            ..TestDevice::default()
        });
        let output = ConsoleOutputObject::create(Rc::new(RefCell::new(ScreenInformation::new(
            80,
            25,
            0,
            TextAttribute::default(),
            TextAttribute::default(),
        ))));

        let Ok(handle) = output.allocate_io_handle(GENERIC_WRITE, 0) else {
            panic!("the object has no other handles");
        };
        let raw = handle.into_raw();
        let id = device.put_handle(raw.cast());

        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.object = id;
        message.packet.descriptor.input_size = payload.len() as u32;
        message.write_console_mut().unicode = u8::from(unicode);

        Fixture { message }
    }

    fn reclaim(device: &TestDevice, id: usize) {
        let pointer = device.get_handle(id) as *mut crate::object_handle::ConsoleHandleData<ClientObject>;
        // SAFETY: the driver's handle is reclaimed exactly once here.
        let handle = unsafe { crate::object_handle::ConsoleHandleData::from_raw(pointer) };
        handle.release_object_count();
        drop(handle);
    }

    #[test]
    fn a_wide_write_reports_bytes_and_passes_units() {
        let mut fixture = fixture(true, &[0x68, 0x00, 0x69, 0x00]);
        let mut routines = RecordingRoutines {
            characters_read: 2,
            ..RecordingRoutines::default()
        };

        let (status, pending) = server_write_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::S_OK);
        assert!(!pending);
        assert_eq!(routines.wide, vec![0x68, 0x69]);
        assert_eq!(fixture.message.write_console().num_bytes, 4);
        assert_eq!(fixture.message.complete.io_status.information, 4);
    }

    #[test]
    fn a_narrow_write_reports_bytes_and_passes_them() {
        let mut fixture = fixture(false, b"hi");
        let mut routines = RecordingRoutines {
            characters_read: 2,
            ..RecordingRoutines::default()
        };

        let (status, pending) = server_write_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::S_OK);
        assert!(!pending);
        assert_eq!(routines.narrow, b"hi");
        assert_eq!(fixture.message.write_console().num_bytes, 2);
        assert_eq!(fixture.message.complete.io_status.information, 2);
    }

    #[test]
    fn a_waiting_write_is_pending() {
        let mut fixture = fixture(false, b"hi");
        let mut routines = RecordingRoutines {
            characters_read: 1,
            result: Some(ConsoleApiResult::Wait),
            ..RecordingRoutines::default()
        };

        let (status, pending) = server_write_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::S_OK);
        assert!(pending);
        assert_eq!(fixture.message.write_console().num_bytes, 1);
    }

    #[test]
    fn a_failed_write_reports_its_error_and_the_count() {
        let mut fixture = fixture(false, b"hi");
        let mut routines = RecordingRoutines {
            characters_read: 1,
            result: Some(ConsoleApiResult::Failed(HResult::E_FAIL)),
            ..RecordingRoutines::default()
        };

        let (status, pending) = server_write_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::E_FAIL);
        assert!(!pending);
        assert_eq!(fixture.message.write_console().num_bytes, 1);
    }

    #[test]
    fn a_handle_without_write_access_is_denied() {
        let device = Rc::new(TestDevice::default());
        let input = ConsoleInputObject::create(Rc::new(RefCell::new(InputBuffer::new())));
        let Ok(handle) = input.allocate_io_handle(crate::object_handle::GENERIC_READ, 0) else {
            panic!("the object has no other handles");
        };
        let raw = handle.into_raw();
        let id = device.put_handle(raw.cast());
        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.object = id;

        let mut routines = RecordingRoutines::default();
        let (status, pending) = server_write_console(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
        assert!(!pending);

        reclaim(&device, id);
    }

    #[test]
    fn an_input_object_cannot_serve_a_write() {
        let device = Rc::new(TestDevice::default());
        let input = ConsoleInputObject::create(Rc::new(RefCell::new(InputBuffer::new())));
        let Ok(handle) = input.allocate_io_handle(GENERIC_WRITE, 0) else {
            panic!("the object has no other handles");
        };
        let raw = handle.into_raw();
        let id = device.put_handle(raw.cast());
        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.object = id;

        let mut routines = RecordingRoutines::default();
        let (status, pending) = server_write_console(&mut routines, &mut message);

        assert_eq!(status, HResult::E_HANDLE);
        assert!(!pending);

        reclaim(&device, id);
    }

    #[test]
    fn a_missing_object_is_a_handle_error() {
        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.object = 0;

        let mut routines = RecordingRoutines::default();
        let (status, pending) = server_write_console(&mut routines, &mut message);

        assert_eq!(status, HResult::E_HANDLE);
        assert!(!pending);
    }

    fn input_message(output_size: u32) -> (Rc<TestDevice>, ApiMessage) {
        let device = Rc::new(TestDevice::default());
        let input = ConsoleInputObject::create(Rc::new(RefCell::new(InputBuffer::new())));
        let Ok(handle) = input.allocate_io_handle(
            crate::object_handle::GENERIC_READ | GENERIC_WRITE,
            crate::object_handle::FILE_SHARE_READ,
        ) else {
            panic!("the object has no other handles");
        };
        let raw = handle.into_raw();
        let id = device.put_handle(raw.cast());

        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.object = id;
        message.packet.descriptor.output_size = output_size;
        (device, message)
    }

    fn output_message(access: u32) -> (Rc<TestDevice>, ApiMessage) {
        output_message_with_process(access, u32::MAX, &[])
    }

    fn output_message_with_process(access: u32, process_id: u32, payload: &[u8]) -> (Rc<TestDevice>, ApiMessage) {
        #[cfg(not(all(windows, feature = "conhost")))]
        let _ = process_id;

        let device = Rc::new(TestDevice {
            payload: payload.to_vec(),
            ..TestDevice::default()
        });
        let output = ConsoleOutputObject::create(Rc::new(RefCell::new(ScreenInformation::new(
            80,
            25,
            0,
            TextAttribute::default(),
            TextAttribute::default(),
        ))));
        let Ok(handle) = output.allocate_io_handle(access, 0) else {
            panic!("the object has no other handles");
        };
        let raw = handle.into_raw();
        let id = device.put_handle(raw.cast());

        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.object = id;
        message.packet.descriptor.output_size = 40;
        message.packet.descriptor.input_size = payload.len() as u32;

        #[cfg(all(windows, feature = "conhost"))]
        {
            let process: ConsoleProcessHandle<ClientObject> = ConsoleProcessHandle::new(process_id, 1, 1);
            let process_pointer = Box::into_raw(Box::new(process));
            message.packet.descriptor.process = device.put_handle(process_pointer.cast());
        }

        (device, message)
    }

    fn queued_events() -> Vec<types::InputRecord> {
        vec![
            types::InputRecord::Key(types::KeyEventRecord::pressed('a')),
            types::InputRecord::Focus(types::FocusEventRecord { focused: true }),
        ]
    }

    #[test]
    fn console_input_writes_its_records() {
        let (_device, mut message) = input_message(40);
        let mut routines = RecordingRoutines {
            queued: queued_events(),
            ..RecordingRoutines::default()
        };

        let (status, pending) = server_get_console_input(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert!(!pending);
        assert_eq!(message.get_console_input().num_records, 2);
        assert_eq!(message.complete.io_status.information, 40);
        assert_eq!(routines.max_records, 2);
        assert!(!routines.peek);
        assert!(routines.wait_allowed);
        let buffer = message.output_buffer().unwrap_or_default();
        assert_eq!(&buffer[0..2], &input_record_wire::KEY_EVENT.to_le_bytes());
        assert_eq!(&buffer[20..22], &input_record_wire::FOCUS_EVENT.to_le_bytes());
    }

    #[test]
    fn the_read_flags_reach_the_host_routine() {
        let (_device, mut message) = input_message(40);
        message.get_console_input_mut().flags =
            crate::console_abi::ntcon::CONSOLE_READ_NOREMOVE | crate::console_abi::ntcon::CONSOLE_READ_NOWAIT;
        message.get_console_input_mut().unicode = 1;
        let mut routines = RecordingRoutines::default();

        let _ = server_get_console_input(&mut routines, &mut message);

        assert!(routines.peek);
        assert!(!routines.wait_allowed);
        assert!(routines.input_unicode);
    }

    #[test]
    fn an_unknown_read_flag_is_invalid() {
        let (_device, mut message) = input_message(40);
        message.get_console_input_mut().flags = 0x0004;
        let mut routines = RecordingRoutines::default();

        let (status, pending) = server_get_console_input(&mut routines, &mut message);

        assert_eq!(status, HResult::E_INVALIDARG);
        assert!(!pending);
        assert_eq!(routines.input_calls, 0);
    }

    #[test]
    fn the_record_count_is_limited_by_the_reply_buffer() {
        let (_device, mut message) = input_message(input_record_wire::INPUT_RECORD_SIZE as u32 - 1);
        let mut routines = RecordingRoutines {
            queued: queued_events(),
            ..RecordingRoutines::default()
        };

        let _ = server_get_console_input(&mut routines, &mut message);

        assert_eq!(routines.max_records, 0);
        assert_eq!(message.get_console_input().num_records, 0);
    }

    #[test]
    fn a_waiting_console_input_is_pending() {
        let (_device, mut message) = input_message(40);
        let mut routines = RecordingRoutines {
            input_result: Some(ConsoleApiResult::Wait),
            ..RecordingRoutines::default()
        };

        let (status, pending) = server_get_console_input(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert!(pending);
        assert_eq!(message.get_console_input().num_records, 0);
        assert_eq!(message.complete.io_status.information, 0);
    }

    #[test]
    fn a_failed_console_input_reports_its_error() {
        let (_device, mut message) = input_message(40);
        let mut routines = RecordingRoutines {
            input_result: Some(ConsoleApiResult::Failed(HResult::E_FAIL)),
            ..RecordingRoutines::default()
        };

        let (status, pending) = server_get_console_input(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
        assert!(!pending);
    }

    #[test]
    fn console_input_without_read_access_is_denied() {
        let device = Rc::new(TestDevice::default());
        let input = ConsoleInputObject::create(Rc::new(RefCell::new(InputBuffer::new())));
        let Ok(handle) = input.allocate_io_handle(GENERIC_WRITE, 0) else {
            panic!("the object has no other handles");
        };
        let raw = handle.into_raw();
        let id = device.put_handle(raw.cast());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.object = id;
        message.packet.descriptor.output_size = 40;

        let mut routines = RecordingRoutines::default();
        let (status, pending) = server_get_console_input(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
        assert!(!pending);
    }

    #[test]
    fn the_code_pages_come_from_the_host() {
        let (_device, mut message) = input_message(0);
        let mut routines = RecordingRoutines {
            input_code_page: 437,
            output_code_page: 65001,
            ..RecordingRoutines::default()
        };

        let _ = server_get_console_cp(&mut routines, &mut message);
        assert_eq!(message.console_get_cp().code_page, 437);

        message.console_get_cp_mut().output = 1;
        let _ = server_get_console_cp(&mut routines, &mut message);
        assert_eq!(message.console_get_cp().code_page, 65001);
    }

    #[test]
    fn the_input_mode_is_reported() {
        let (_device, mut message) = input_message(0);
        let mut routines = RecordingRoutines {
            input_mode: InputMode::LINE.with(InputMode::ECHO),
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_mode(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(
            message.console_mode().mode,
            InputMode::LINE.with(InputMode::ECHO).bits()
        );
    }

    #[test]
    fn the_output_mode_is_reported() {
        let (_device, mut message) = output_message(crate::object_handle::GENERIC_READ);
        let mut routines = RecordingRoutines {
            output_mode: OutputMode::PROCESSED_OUTPUT.bits(),
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_mode(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.console_mode().mode, OutputMode::PROCESSED_OUTPUT.bits());
    }

    #[test]
    fn the_input_mode_is_stored() {
        let (_device, mut message) = input_message(0);
        message.console_mode_mut().mode = 0x31;
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_mode(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.set_input_mode, Some(InputMode::from_bits(0x31)));
    }

    #[test]
    fn the_output_mode_is_stored() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        message.console_mode_mut().mode = 0x0005;
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_mode(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.set_output_mode, Some(0x0005));
    }

    #[test]
    fn a_failed_mode_set_is_reported() {
        let (_device, mut message) = input_message(0);
        let mut routines = RecordingRoutines {
            set_input_result: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_set_console_mode(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
    }

    #[test]
    fn the_event_count_comes_from_the_host() {
        let (_device, mut message) = input_message(0);
        let mut routines = RecordingRoutines {
            input_events: 5,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_number_of_input_events(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.number_of_input_events().ready_events, 5);
    }

    #[test]
    fn the_language_id_comes_from_the_host() {
        let (_device, mut message) = input_message(0);
        let mut routines = RecordingRoutines {
            lang_id: 0x0409,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_lang_id(&mut routines, &mut message);
        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.lang_id().lang_id, 0x0409);

        routines.lang_result = Some(HResult::E_FAIL);
        let (status, _) = server_get_console_lang_id(&mut routines, &mut message);
        assert_eq!(status, HResult::E_FAIL);
    }

    #[test]
    fn a_deprecated_request_is_not_implemented() {
        let (_device, message) = input_message(0);

        let (status, pending) = server_deprecated_api(&message);

        assert_eq!(status, HResult::E_NOTIMPL);
        assert!(!pending);
    }

    #[test]
    fn set_cp_routes_by_output() {
        let (_device, mut message) = input_message(0);
        let mut routines = RecordingRoutines::default();

        message.set_console_cp_mut().code_page = 65001;
        let (status, _) = server_set_console_cp(&mut routines, &mut message);
        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.set_input_cp, Some(65001));

        message.set_console_cp_mut().output = 1;
        message.set_console_cp_mut().code_page = 437;
        let (status, _) = server_set_console_cp(&mut routines, &mut message);
        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.set_output_cp, Some(437));

        routines.set_cp_result = HResult::E_FAIL;
        let (status, _) = server_set_console_cp(&mut routines, &mut message);
        assert_eq!(status, HResult::E_FAIL);
    }

    #[test]
    fn flushing_goes_to_the_input_object() {
        let (_device, mut message) = input_message(0);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_flush_console_input_buffer(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.flush_calls, 1);
    }

    #[test]
    fn activating_a_screen_buffer_goes_to_the_output_object() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_active_screen_buffer(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.active_buffer_calls, 1);
    }

    #[test]
    fn cursor_info_is_reported() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        let mut routines = RecordingRoutines {
            cursor: (25, true),
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_cursor_info(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.get_cursor_info().cursor_size, 25);
        assert_eq!(message.get_cursor_info().visible, 1);
    }

    #[test]
    fn cursor_info_is_stored() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        {
            let body = message.set_cursor_info_mut();
            body.cursor_size = 10;
            body.visible = 0;
        }
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_cursor_info(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.set_cursor, Some((10, false)));
    }

    #[test]
    fn the_text_attribute_is_stored() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        message.set_text_attribute_mut().attributes = 0x001f;
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_text_attribute(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.attribute, Some(0x001f));
    }

    #[test]
    fn the_screen_buffer_info_is_reported() {
        let (_device, mut message) = output_message(crate::object_handle::GENERIC_READ);
        let mut routines = RecordingRoutines {
            screen_info: ConsoleScreenBufferInfoEx {
                size: (80, 25),
                cursor_position: (3, 4),
                window: (0, 0, 79, 24),
                attributes: 0x0007,
                maximum_window_size: (120, 50),
                popup_attributes: 0x00f5,
                fullscreen_supported: true,
                color_table: std::array::from_fn(|index| index as u32),
            },
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_screen_buffer_info(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        let body = message.screen_buffer_info();
        assert_eq!((body.size.x, body.size.y), (80, 25));
        assert_eq!((body.cursor_position.x, body.cursor_position.y), (3, 4));
        assert_eq!((body.scroll_position.x, body.scroll_position.y), (0, 0));
        assert_eq!((body.current_window_size.x, body.current_window_size.y), (79, 24));
        assert_eq!(body.attributes, 0x0007);
        assert_eq!((body.maximum_window_size.x, body.maximum_window_size.y), (120, 50));
        assert_eq!(body.popup_attributes, 0x00f5);
        assert_eq!(body.fullscreen_supported, 1);
        assert_eq!(body.color_table[1], 1);
    }

    #[test]
    fn the_screen_buffer_info_is_stored() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        {
            let body = message.screen_buffer_info_mut();
            body.size = Coord { x: 100, y: 40 };
            body.cursor_position = Coord { x: 5, y: 6 };
            body.scroll_position = Coord { x: 1, y: 2 };
            body.current_window_size = Coord { x: 79, y: 24 };
            body.attributes = 0x0007;
            body.maximum_window_size = Coord { x: 120, y: 50 };
            body.popup_attributes = 0x00f5;
            body.fullscreen_supported = 1;
            body.color_table[0] = 42;
        }
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_screen_buffer_info(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        let Some(info) = routines.set_screen_info else {
            panic!("the host routine was called");
        };
        assert_eq!(info.size, (100, 40));
        assert_eq!(info.cursor_position, (5, 6));
        assert_eq!(info.window, (1, 2, 80, 26));
        assert_eq!(info.attributes, 0x0007);
        assert_eq!(info.maximum_window_size, (120, 50));
        assert_eq!(info.popup_attributes, 0x00f5);
        assert!(info.fullscreen_supported);
        assert_eq!(info.color_table[0], 42);
    }

    #[test]
    fn the_screen_buffer_size_is_stored() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        message.set_screen_buffer_size_mut().size = Coord { x: 100, y: 40 };
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_screen_buffer_size(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.set_screen_size, Some((100, 40)));
    }

    #[test]
    fn the_cursor_position_is_stored() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        message.set_cursor_position_mut().cursor_position = Coord { x: 5, y: 6 };
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_cursor_position(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.set_cursor_position, Some((5, 6)));
    }

    #[test]
    fn the_largest_window_size_is_reported() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        let mut routines = RecordingRoutines {
            largest_window: (120, 50),
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_largest_console_window_size(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(
            (
                message.largest_window_size().size.x,
                message.largest_window_size().size.y
            ),
            (120, 50)
        );
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn fill_console_output_writes_attributes() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        {
            let body = message.fill_console_output_mut();
            body.element_type = crate::console_abi::conmsgl2::CONSOLE_ATTRIBUTE;
            body.element = 0x001f;
            body.write_coord = Coord { x: 2, y: 3 };
            body.length = 10;
        }
        let mut routines = RecordingRoutines {
            fill_written: 7,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_fill_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.fill_console_output().length, 7);
        assert_eq!(routines.filled_attribute, Some((0x001f, 10, (2, 3), false)));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn fill_console_output_writes_wide_characters() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        {
            let body = message.fill_console_output_mut();
            body.element_type = crate::console_abi::conmsgl2::CONSOLE_REAL_UNICODE;
            body.element = u32::from('A') as u16;
            body.length = 4;
        }
        let mut routines = RecordingRoutines {
            fill_written: 4,
            ..RecordingRoutines::default()
        };

        let _ = server_fill_console_output(&mut routines, &mut message);

        assert_eq!(routines.filled_wide, Some((u32::from('A') as u16, 4, (0, 0), false)));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn fill_console_output_writes_narrow_characters() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        {
            let body = message.fill_console_output_mut();
            body.element_type = crate::console_abi::conmsgl2::CONSOLE_ASCII;
            body.element = u32::from('A') as u16;
            body.length = 4;
        }
        let mut routines = RecordingRoutines {
            fill_written: 4,
            ..RecordingRoutines::default()
        };

        let _ = server_fill_console_output(&mut routines, &mut message);

        assert_eq!(routines.filled_narrow, Some((b'A', 4, (0, 0))));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn an_unknown_fill_type_is_invalid() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        message.fill_console_output_mut().element_type = 0;
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_fill_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::E_INVALIDARG);
        assert!(routines.filled_attribute.is_none());
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_partial_fill_reports_its_count_and_error() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        message.fill_console_output_mut().element_type = crate::console_abi::conmsgl2::CONSOLE_ATTRIBUTE;
        let mut routines = RecordingRoutines {
            fill_written: 3,
            fill_status: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_fill_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
        assert_eq!(message.fill_console_output().length, 3);
    }

    #[test]
    fn the_window_info_is_stored() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        {
            let body = message.set_window_info_mut();
            body.absolute = 1;
            body.window = crate::console_abi::wincon::SmallRect {
                left: 1,
                top: 2,
                right: 80,
                bottom: 26,
            };
        }
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_window_info(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        let Some((absolute, window)) = routines.window_info else {
            panic!("the host routine was called");
        };
        assert!(absolute);
        assert_eq!(window.origin(), Point::new(1, 2));
        assert_eq!(window.size(), Size::new(80, 25));
    }

    #[test]
    fn a_failed_window_info_is_reported() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        let mut routines = RecordingRoutines {
            window_status: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_set_console_window_info(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_wide_scroll_forwards_its_rectangle_and_fill() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        let scroll_rect = crate::console_abi::wincon::SmallRect {
            left: 1,
            top: 2,
            right: 10,
            bottom: 20,
        };
        let clip_rect = crate::console_abi::wincon::SmallRect {
            left: 0,
            top: 0,
            right: 5,
            bottom: 5,
        };
        {
            let body = message.scroll_console_screen_buffer_mut();
            body.unicode = 1;
            body.scroll_rectangle = scroll_rect;
            body.destination_origin = Coord { x: 3, y: 4 };
            body.clip = 1;
            body.clip_rectangle = clip_rect;
            body.fill.character.unicode_char = u32::from('X') as u16;
            body.fill.attributes = 0x0007;
        }
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_scroll_console_screen_buffer(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        let Some((source, target, clip_view, fill, attribute, cmd_shim)) = routines.scrolled_wide else {
            panic!("the wide routine was called");
        };
        assert_eq!(source, viewport_from(scroll_rect));
        assert_eq!(target, (3, 4));
        assert_eq!(clip_view, Some(viewport_from(clip_rect)));
        assert_eq!(fill, u32::from('X') as u16);
        assert_eq!(attribute, 0x0007);
        assert!(!cmd_shim);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_narrow_scroll_forwards_its_ascii_fill() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        {
            let body = message.scroll_console_screen_buffer_mut();
            body.unicode = 0;
            body.scroll_rectangle = crate::console_abi::wincon::SmallRect {
                left: 0,
                top: 0,
                right: 9,
                bottom: 9,
            };
            body.fill.character.ascii_char = b'Y';
            body.fill.attributes = 0x0001;
        }
        let mut routines = RecordingRoutines::default();

        let _ = server_scroll_console_screen_buffer(&mut routines, &mut message);

        let Some((_, _, clip, fill, attribute)) = routines.scrolled_narrow else {
            panic!("the narrow routine was called");
        };
        assert_eq!(clip, None);
        assert_eq!(fill, b'Y');
        assert_eq!(attribute, 0x0001);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_failed_scroll_is_reported() {
        let (_device, mut message) = output_message(GENERIC_WRITE);
        let mut routines = RecordingRoutines {
            scroll_status: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_scroll_console_screen_buffer(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
    }

    #[cfg(all(windows, feature = "conhost"))]
    fn input_write_message(payload: &[u8], access: u32, process_id: u32) -> (Rc<TestDevice>, ApiMessage) {
        let device = Rc::new(TestDevice {
            payload: payload.to_vec(),
            ..TestDevice::default()
        });
        let input = ConsoleInputObject::create(Rc::new(RefCell::new(InputBuffer::new())));
        let Ok(handle) = input.allocate_io_handle(access, 0) else {
            panic!("the input object has no other handles");
        };
        let id = device.put_handle(handle.into_raw().cast());

        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.object = id;
        message.packet.descriptor.input_size = payload.len() as u32;

        let process: ConsoleProcessHandle<ClientObject> = ConsoleProcessHandle::new(process_id, 1, 1);
        let pointer = Box::into_raw(Box::new(process));
        message.packet.descriptor.process = device.put_handle(pointer.cast());

        (device, message)
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn writing_input_passes_the_records_and_the_append_flag() {
        let records = [
            InputRecord::Focus(types::FocusEventRecord { focused: true }),
            InputRecord::WindowSize(types::WindowSizeEventRecord { size: (80, 25) }),
        ];
        let mut payload = vec![0u8; input_record_wire::INPUT_RECORD_SIZE * records.len()];
        assert_eq!(input_record_wire::write_records(&records, &mut payload), records.len());
        let (_device, mut message) = input_write_message(&payload, GENERIC_WRITE, std::process::id());
        message.write_console_input_mut().unicode = 1;
        message.write_console_input_mut().append = 1;
        let mut routines = RecordingRoutines {
            write_input_written: 2,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_write_console_input(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.write_console_input().num_records, 2);
        let Some((passed, append)) = routines.written_input else {
            panic!("the host routine was called");
        };
        assert_eq!(passed, records);
        assert!(append);
        assert!(routines.written_input_unicode);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_narrow_input_write_uses_the_narrow_routine() {
        let (_device, mut message) = input_write_message(&[], GENERIC_WRITE, std::process::id());
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_write_console_input(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.written_input, Some((Vec::new(), false)));
        assert!(!routines.written_input_unicode);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_failed_input_write_leaves_the_count_zero() {
        let (_device, mut message) = input_write_message(&[], GENERIC_WRITE, std::process::id());
        let mut routines = RecordingRoutines {
            write_input_written: 1,
            write_input_status: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_write_console_input(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
        assert_eq!(message.write_console_input().num_records, 0);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn an_input_write_without_write_access_is_denied() {
        let (_device, mut message) = input_write_message(&[], GENERIC_READ, std::process::id());
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_write_console_input(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
        assert!(routines.written_input.is_none());
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn an_input_write_from_a_blocked_process_is_denied() {
        // A process id that cannot be opened yields the blocking policy.
        let (_device, mut message) = input_write_message(&[], GENERIC_WRITE, u32::MAX);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_write_console_input(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
        assert!(routines.written_input.is_none());
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn reading_output_attributes_fills_the_reply() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        {
            let body = message.read_console_output_string_mut();
            body.string_type = CONSOLE_ATTRIBUTE;
            body.read_coord = Coord { x: 2, y: 3 };
        }
        let mut routines = RecordingRoutines {
            read_units: vec![0x0007, 0x0010],
            string_read_written: 2,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_read_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.read_console_output_string().num_records, 2);
        assert_eq!(message.complete.io_status.information, 40);
        assert_eq!(routines.read_attribute, Some(((2, 3), 20)));
        assert_eq!(&message.output_buffer().unwrap()[..4], &[0x07, 0x00, 0x10, 0x00]);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn reading_output_characters_wide_reports_units() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        message.read_console_output_string_mut().string_type = CONSOLE_REAL_UNICODE;
        let mut routines = RecordingRoutines {
            read_units: vec![u32::from('H') as u16, u32::from('i') as u16],
            string_read_written: 2,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_read_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.read_console_output_string().num_records, 2);
        assert_eq!(routines.read_character_w, Some(((0, 0), 20)));
        assert_eq!(&message.output_buffer().unwrap()[..4], &[b'H', 0, b'i', 0]);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn reading_output_characters_narrow_copies_bytes() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        message.read_console_output_string_mut().string_type = CONSOLE_ASCII;
        let mut routines = RecordingRoutines {
            read_bytes: b"ab".to_vec(),
            string_read_written: 2,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_read_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.read_console_output_string().num_records, 2);
        assert_eq!(routines.read_character_a, Some(((0, 0), 40)));
        assert_eq!(&message.output_buffer().unwrap()[..2], b"ab");
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn an_unknown_output_string_type_is_invalid() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        message.read_console_output_string_mut().string_type = 99;
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_read_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::E_INVALIDARG);
        assert_eq!(message.read_console_output_string().num_records, 0);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn reading_output_from_a_blocked_process_is_denied() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, u32::MAX, &[]);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_read_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
        assert!(routines.read_attribute.is_none());
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn reading_output_without_read_access_is_denied() {
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, std::process::id(), &[]);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_read_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_failed_string_read_leaves_the_count_zero() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        message.read_console_output_string_mut().string_type = CONSOLE_ATTRIBUTE;
        let mut routines = RecordingRoutines {
            read_units: vec![0x0007],
            string_read_written: 1,
            string_status: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_read_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
        assert_eq!(message.read_console_output_string().num_records, 0);
        assert_eq!(message.complete.io_status.information, 0);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn writing_output_characters_narrow_passes_the_bytes() {
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, u32::MAX, b"abc");
        {
            let body = message.write_console_output_string_mut();
            body.string_type = CONSOLE_ASCII;
            body.write_coord = Coord { x: 4, y: 5 };
        }
        let mut routines = RecordingRoutines {
            string_used: 3,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_write_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.write_console_output_string().num_records, 3);
        assert_eq!(routines.written_char_a, Some((b"abc".to_vec(), (4, 5))));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn writing_output_characters_wide_decodes_units() {
        let payload: Vec<u8> = "hi".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, u32::MAX, &payload);
        message.write_console_output_string_mut().string_type = CONSOLE_REAL_UNICODE;
        let mut routines = RecordingRoutines {
            string_used: 2,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_write_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.write_console_output_string().num_records, 2);
        assert_eq!(
            routines.written_char_w,
            Some((vec![u32::from('h') as u16, u32::from('i') as u16], (0, 0)))
        );
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn writing_output_attributes_decodes_units() {
        let payload: Vec<u8> = [0x0007u16, 0x0010u16].into_iter().flat_map(u16::to_le_bytes).collect();
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, u32::MAX, &payload);
        message.write_console_output_string_mut().string_type = CONSOLE_ATTRIBUTE;
        let mut routines = RecordingRoutines {
            string_used: 2,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_write_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.write_console_output_string().num_records, 2);
        assert_eq!(routines.written_attributes, Some((vec![0x0007, 0x0010], (0, 0))));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn an_unknown_output_write_type_is_invalid() {
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, u32::MAX, &[]);
        message.write_console_output_string_mut().string_type = 99;
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_write_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::E_INVALIDARG);
        assert_eq!(message.write_console_output_string().num_records, 0);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_partial_output_write_reports_its_count() {
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, u32::MAX, b"abc");
        message.write_console_output_string_mut().string_type = CONSOLE_ASCII;
        let mut routines = RecordingRoutines {
            string_used: 1,
            string_status: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_write_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
        assert_eq!(message.write_console_output_string().num_records, 1);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn writing_output_without_write_access_is_denied() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_write_console_output_string(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
    }

    #[cfg(all(windows, feature = "conhost"))]
    fn cell_payload(cells: &[(u16, u16)]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(cells.len() * 4);
        for &(character, attributes) in cells {
            bytes.extend_from_slice(&character.to_le_bytes());
            bytes.extend_from_slice(&attributes.to_le_bytes());
        }
        bytes
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn writing_output_cells_reports_the_covered_rectangle() {
        let payload = cell_payload(&[(u32::from('A') as u16, 0x0007), (u32::from('B') as u16, 0x0010)]);
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, u32::MAX, &payload);
        let region = SmallRect {
            left: 1,
            top: 2,
            right: 2,
            bottom: 2,
        };
        {
            let body = message.write_console_output_mut();
            body.unicode = 1;
            body.char_region = region;
        }
        let covered = Viewport::from_origin_size(Point::new(1, 2), Size::new(2, 1));
        let mut routines = RecordingRoutines {
            output_view: covered,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_write_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        let Some((cells, request)) = routines.written_output else {
            panic!("the host routine was called");
        };
        assert_eq!(cells, vec![(65, 0x0007), (66, 0x0010)]);
        assert_eq!(request, viewport_from(region));
        assert!(routines.written_output_unicode);
        assert_eq!(message.write_console_output().char_region, region);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_narrow_output_write_uses_the_narrow_routine() {
        let payload = cell_payload(&[(u32::from('a') as u16, 0x0001)]);
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, u32::MAX, &payload);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_write_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert!(!routines.written_output_unicode);
        assert!(routines.written_output.is_some());
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_short_output_write_is_invalid() {
        let payload = cell_payload(&[(1, 2)]);
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, u32::MAX, &payload);
        message.write_console_output_mut().char_region = SmallRect {
            left: 1,
            top: 2,
            right: 2,
            bottom: 2,
        };
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_write_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::E_INVALIDARG);
        assert!(routines.written_output.is_none());
        let rect = message.write_console_output().char_region;
        assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (1, 2, 0, 1));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_failed_output_write_reports_a_zero_region() {
        let payload = cell_payload(&[(1, 2)]);
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, u32::MAX, &payload);
        message.write_console_output_mut().char_region = SmallRect {
            left: 3,
            top: 4,
            right: 3,
            bottom: 4,
        };
        let mut routines = RecordingRoutines {
            output_status: HResult::E_FAIL,
            output_view: Viewport::from_origin_size(Point::new(3, 4), Size::new(1, 1)),
            ..RecordingRoutines::default()
        };

        let (status, _) = server_write_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
        let rect = message.write_console_output().char_region;
        assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (3, 4, 2, 3));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn writing_output_cells_without_write_access_is_denied() {
        let payload = cell_payload(&[(1, 2)]);
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &payload);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_write_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn reading_output_cells_fills_the_reply() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        let region = SmallRect {
            left: 0,
            top: 0,
            right: 1,
            bottom: 0,
        };
        {
            let body = message.read_console_output_mut();
            body.unicode = 1;
            body.char_region = region;
        }
        let view = viewport_from(region);
        let mut routines = RecordingRoutines {
            read_output_cells: vec![(65, 0x0007), (66, 0x0010)],
            output_view: view,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_read_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.read_output, Some((view, 10)));
        assert!(routines.read_output_unicode);
        assert_eq!(message.read_console_output().char_region, region);
        assert_eq!(message.complete.io_status.information, 40);
        assert_eq!(
            &message.output_buffer().unwrap()[..8],
            &cell_payload(&[(65, 0x0007), (66, 0x0010)])
        );
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_narrow_output_read_uses_the_narrow_routine() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_read_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert!(!routines.read_output_unicode);
        assert!(routines.read_output.is_some());
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_read_larger_than_the_reply_is_invalid() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        message.read_console_output_mut().char_region = SmallRect {
            left: 0,
            top: 0,
            right: 3,
            bottom: 2,
        };
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_read_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::E_INVALIDARG);
        assert!(routines.read_output.is_none());
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn reading_output_cells_from_a_blocked_process_is_denied() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, u32::MAX, &[]);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_read_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_failed_output_read_leaves_a_zero_region() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        message.read_console_output_mut().char_region = SmallRect {
            left: 2,
            top: 3,
            right: 3,
            bottom: 4,
        };
        let mut routines = RecordingRoutines {
            output_status: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_read_console_output(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
        assert_eq!(message.complete.io_status.information, 0);
        let rect = message.read_console_output().char_region;
        assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (2, 3, 1, 2));
    }

    #[cfg(all(windows, feature = "conhost"))]
    fn message_with_payload(payload: &[u8], output_size: u32) -> (Rc<TestDevice>, ApiMessage) {
        let device = Rc::new(TestDevice {
            payload: payload.to_vec(),
            ..TestDevice::default()
        });
        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.input_size = payload.len() as u32;
        message.packet.descriptor.output_size = output_size;
        (device, message)
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_wide_title_reports_written_and_needed() {
        let (_device, mut message) = message_with_payload(&[], 10);
        message.get_console_title_mut().unicode = 1;
        message.get_console_title_mut().original = 1;
        let mut routines = RecordingRoutines {
            title_units: vec![u32::from('h') as u16, u32::from('i') as u16],
            title_written: 2,
            title_needed: 7,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_title(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.get_console_title().title_length, 7);
        assert_eq!(message.complete.io_status.information, 4);
        assert!(routines.title_wide);
        assert_eq!(routines.title_original, Some(true));
        assert_eq!(&message.output_buffer().unwrap()[..4], &[b'h', 0, b'i', 0]);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_narrow_title_reports_bytes() {
        let (_device, mut message) = message_with_payload(&[], 10);
        let mut routines = RecordingRoutines {
            title_bytes: b"hi".to_vec(),
            title_written: 2,
            title_needed: 7,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_title(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.get_console_title().title_length, 7);
        assert_eq!(message.complete.io_status.information, 2);
        assert!(!routines.title_wide);
        assert_eq!(routines.title_original, Some(false));
        assert_eq!(&message.output_buffer().unwrap()[..2], b"hi");
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_wide_title_failure_is_discarded() {
        let (_device, mut message) = message_with_payload(&[], 10);
        message.get_console_title_mut().unicode = 1;
        let mut routines = RecordingRoutines {
            title_status: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_title(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.get_console_title().title_length, 0);
        assert_eq!(message.complete.io_status.information, 0);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_narrow_title_failure_is_reported() {
        let (_device, mut message) = message_with_payload(&[], 10);
        let mut routines = RecordingRoutines {
            title_status: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_title(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_wide_title_is_decoded() {
        let payload: Vec<u8> = "hi".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let (_device, mut message) = message_with_payload(&payload, 0);
        message.set_console_title_mut().unicode = 1;
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_title(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(
            routines.set_title_w,
            Some(vec![u32::from('h') as u16, u32::from('i') as u16])
        );
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_narrow_title_is_passed_through() {
        let (_device, mut message) = message_with_payload(b"hi", 0);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_title(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.set_title_a, Some(b"hi".to_vec()));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_ctrl_event_forwards_its_event_and_group() {
        let (_device, mut message) = message_with_payload(&[], 0);
        {
            let body = message.generate_console_ctrl_event_mut();
            body.ctrl_event = 0;
            body.process_group_id = 7;
        }
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_generate_console_ctrl_event(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.ctrl_event, Some((0, 7)));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_failed_ctrl_event_is_reported() {
        let (_device, mut message) = message_with_payload(&[], 0);
        let mut routines = RecordingRoutines {
            ctrl_status: HResult::E_INVALIDARG,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_generate_console_ctrl_event(&mut routines, &mut message);

        assert_eq!(status, HResult::E_INVALIDARG);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_font_size_is_reported() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        message.get_console_font_size_mut().font_index = 2;
        let mut routines = RecordingRoutines {
            font_size: (8, 16),
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_font_size(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.font_index, Some(2));
        assert_eq!(message.get_console_font_size().font_size, Coord { x: 8, y: 16 });
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_font_size_read_without_read_access_is_denied() {
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, std::process::id(), &[]);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_get_console_font_size(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_current_font_is_reported() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        message.get_current_console_font_mut().maximum_window = 1;
        let mut face_name = [0u16; LF_FACESIZE];
        face_name[..8].copy_from_slice(&"Consolas".encode_utf16().collect::<Vec<_>>());
        let mut routines = RecordingRoutines {
            font_info: ConsoleFontInfoEx {
                cb_size: 84,
                font_index: 3,
                font_size: (9, 18),
                font_family: 54,
                font_weight: 400,
                face_name,
            },
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_current_console_font(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.font_maximum, Some(true));
        let body = message.get_current_console_font();
        assert_eq!(body.font_index, 3);
        assert_eq!(body.font_size, Coord { x: 9, y: 18 });
        assert_eq!(body.font_family, 54);
        assert_eq!(body.font_weight, 400);
        assert_eq!(&body.face_name[..8], &face_name[..8]);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_failed_current_font_leaves_the_body_zeroed() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        let mut routines = RecordingRoutines {
            font_read_status: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_current_console_font(&mut routines, &mut message);

        assert_eq!(status, HResult::E_FAIL);
        let body = message.get_current_console_font();
        assert_eq!(body.font_index, 0);
        assert_eq!(body.face_name, [0u16; LF_FACESIZE]);
    }

    #[cfg(all(windows, feature = "conhost"))]
    fn utf16_bytes(units: &[u16]) -> Vec<u8> {
        units.iter().flat_map(|unit| unit.to_le_bytes()).collect()
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn adding_a_wide_alias_splits_the_three_strings() {
        let exe: Vec<u16> = "cmd.exe".encode_utf16().collect();
        let source: Vec<u16> = "ls".encode_utf16().collect();
        let target: Vec<u16> = "dir".encode_utf16().collect();
        let payload = [utf16_bytes(&exe), utf16_bytes(&source), utf16_bytes(&target)].concat();
        let (_device, mut message) = message_with_payload(&payload, 0);
        {
            let body = message.add_console_alias_mut();
            body.unicode = 1;
            body.exe_length = utf16_bytes(&exe).len() as u16;
            body.source_length = utf16_bytes(&source).len() as u16;
            body.target_length = utf16_bytes(&target).len() as u16;
        }
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_add_console_alias(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.alias_calls, vec!["add_w"]);
        assert_eq!(routines.added_alias_w, Some((source, target, exe)));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_misaligned_wide_alias_is_invalid() {
        let (_device, mut message) = message_with_payload(&[b'a', 0], 0);
        {
            let body = message.add_console_alias_mut();
            body.unicode = 1;
            body.exe_length = 1;
        }
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_add_console_alias(&mut routines, &mut message);

        assert_eq!(status, HResult::E_INVALIDARG);
        assert!(routines.alias_calls.is_empty());
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn an_overlong_alias_payload_is_invalid() {
        let (_device, mut message) = message_with_payload(b"abc", 0);
        message.add_console_alias_mut().exe_length = 5;
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_add_console_alias(&mut routines, &mut message);

        assert_eq!(status, HResult::E_INVALIDARG);
        assert!(routines.alias_calls.is_empty());
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_wide_alias_is_written_to_the_reply() {
        let exe: Vec<u16> = "cmd.exe".encode_utf16().collect();
        let source: Vec<u16> = "ls".encode_utf16().collect();
        let payload = [utf16_bytes(&exe), utf16_bytes(&source)].concat();
        let (_device, mut message) = message_with_payload(&payload, 20);
        {
            let body = message.get_console_alias_mut();
            body.unicode = 1;
            body.exe_length = utf16_bytes(&exe).len() as u16;
            body.source_length = utf16_bytes(&source).len() as u16;
        }
        let mut routines = RecordingRoutines {
            alias_units: "dir".encode_utf16().collect(),
            alias_written: 3,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_alias(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.alias_query_w, Some((source, exe)));
        assert_eq!(message.get_console_alias().target_length, 6);
        assert_eq!(message.complete.io_status.information, 6);
        assert_eq!(
            &message.output_buffer().unwrap()[..6],
            &utf16_bytes(&"dir".encode_utf16().collect::<Vec<_>>())
        );
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn an_alias_that_does_not_fit_is_buffer_too_small() {
        let (_device, mut message) = message_with_payload(b"", 20);
        let mut routines = RecordingRoutines {
            alias_status: HResult::from_win32(ERROR_INSUFFICIENT_BUFFER),
            alias_written: 2,
            alias_bytes: b"hi".to_vec(),
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_alias(&mut routines, &mut message);

        assert_eq!(status, HResult(NtStatus::BUFFER_TOO_SMALL.0));
        assert_eq!(message.get_console_alias().target_length, 2);
        assert_eq!(message.complete.io_status.information, 2);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_aliases_length_is_in_bytes() {
        let (_device, mut message) = message_with_payload(b"", 0);
        message.get_console_aliases_length_mut().unicode = 1;
        let mut routines = RecordingRoutines {
            alias_length: 3,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_aliases_length(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.alias_calls, vec!["aliases_length_w"]);
        assert_eq!(message.get_console_aliases_length().aliases_length, 6);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_alias_exes_length_is_in_bytes() {
        let (_device, mut message) = message_with_payload(&[], 0);
        let mut routines = RecordingRoutines {
            alias_length: 4,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_alias_exes_length(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.alias_calls, vec!["alias_exes_length_a"]);
        assert_eq!(message.get_console_alias_exes_length().alias_exes_length, 4);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn getting_the_aliases_writes_them() {
        let (_device, mut message) = message_with_payload(b"cmd.exe", 20);
        let mut routines = RecordingRoutines {
            alias_bytes: b"ls=dir".to_vec(),
            alias_written: 6,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_aliases(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.alias_calls, vec!["aliases_a"]);
        assert_eq!(message.get_console_aliases().aliases_buffer_length, 6);
        assert_eq!(message.complete.io_status.information, 6);
        assert_eq!(&message.output_buffer().unwrap()[..6], b"ls=dir");
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn getting_the_alias_exes_writes_them() {
        let (_device, mut message) = message_with_payload(&[], 20);
        message.get_console_alias_exes_mut().unicode = 1;
        let mut routines = RecordingRoutines {
            alias_units: "cmd".encode_utf16().collect(),
            alias_written: 3,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_alias_exes(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.alias_calls, vec!["alias_exes_w"]);
        assert_eq!(message.get_console_alias_exes().alias_exes_buffer_length, 6);
        assert_eq!(
            &message.output_buffer().unwrap()[..6],
            &utf16_bytes(&"cmd".encode_utf16().collect::<Vec<_>>())
        );
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn expunging_history_names_the_executable() {
        let (_device, mut message) = message_with_payload(b"cmd.exe", 0);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_expunge_console_command_history(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.history_calls, vec!["expunge_a"]);
        assert_eq!(routines.history_exe, Some(b"cmd.exe".to_vec()));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn setting_the_history_count_forwards_it() {
        let payload = utf16_bytes(&"cmd".encode_utf16().collect::<Vec<_>>());
        let (_device, mut message) = message_with_payload(&payload, 0);
        {
            let body = message.set_console_number_of_commands_mut();
            body.unicode = 1;
            body.num_commands = 50;
        }
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_number_of_commands(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.history_calls, vec!["set_w"]);
        assert_eq!(routines.history_count, Some(50));
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_history_length_is_in_bytes() {
        let (_device, mut message) = message_with_payload(b"", 0);
        message.get_console_command_history_length_mut().unicode = 1;
        let mut routines = RecordingRoutines {
            history_length: 5,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_command_history_length(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.history_calls, vec!["length_w"]);
        assert_eq!(message.get_console_command_history_length().command_history_length, 10);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn getting_the_history_writes_it() {
        let (_device, mut message) = message_with_payload(b"cmd.exe", 20);
        let mut routines = RecordingRoutines {
            alias_bytes: b"dir\r\n".to_vec(),
            alias_written: 5,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_command_history(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.history_calls, vec!["history_a"]);
        assert_eq!(message.get_console_command_history().command_buffer_length, 5);
        assert_eq!(message.complete.io_status.information, 5);
        assert_eq!(&message.output_buffer().unwrap()[..5], b"dir\r\n");
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_wide_history_is_written_as_units() {
        let payload = utf16_bytes(&"cmd".encode_utf16().collect::<Vec<_>>());
        let (_device, mut message) = message_with_payload(&payload, 20);
        message.get_console_command_history_mut().unicode = 1;
        let mut routines = RecordingRoutines {
            alias_units: "dir".encode_utf16().collect(),
            alias_written: 3,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_command_history(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.history_calls, vec!["history_w"]);
        assert_eq!(message.get_console_command_history().command_buffer_length, 6);
        assert_eq!(
            &message.output_buffer().unwrap()[..6],
            &utf16_bytes(&"dir".encode_utf16().collect::<Vec<_>>())
        );
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn setting_the_display_mode_reports_the_buffer() {
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, std::process::id(), &[]);
        {
            let body = message.set_console_display_mode_mut();
            body.dw_flags = 1;
            body.screen_buffer_dimensions = Coord { x: 1, y: 2 };
        }
        let mut routines = RecordingRoutines {
            display_size: (120, 40),
            ..RecordingRoutines::default()
        };

        let (status, _) = server_set_console_display_mode(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.display_flags, Some(1));
        assert_eq!(
            message.set_console_display_mode().screen_buffer_dimensions,
            Coord { x: 120, y: 40 }
        );
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_display_mode_write_without_write_access_is_denied() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_display_mode(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
        assert_eq!(routines.display_flags, None);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_display_mode_is_reported() {
        let (_device, mut message) = message_with_payload(&[], 0);
        let mut routines = RecordingRoutines {
            display_mode: 3,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_display_mode(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.get_console_display_mode().mode_flags, 3);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_history_settings_are_reported() {
        let (_device, mut message) = message_with_payload(&[], 0);
        let mut routines = RecordingRoutines {
            history_info: ConsoleHistoryInfo {
                cb_size: ConsoleHistoryInfo::SIZE,
                history_buffer_size: 50,
                number_of_history_buffers: 4,
                flags: 2,
            },
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_history(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        let body = message.get_console_history();
        assert_eq!(body.history_buffer_size, 50);
        assert_eq!(body.number_of_history_buffers, 4);
        assert_eq!(body.dw_flags, 2);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_history_settings_are_stored() {
        let (_device, mut message) = message_with_payload(&[], 0);
        {
            let body = message.set_console_history_mut();
            body.history_buffer_size = 50;
            body.number_of_history_buffers = 4;
            body.dw_flags = 2;
        }
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_console_history(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(
            routines.history_set,
            Some(ConsoleHistoryInfo {
                cb_size: ConsoleHistoryInfo::SIZE,
                history_buffer_size: 50,
                number_of_history_buffers: 4,
                flags: 2,
            })
        );
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_process_list_is_written() {
        let (_device, mut message) = message_with_payload(&[], 20);
        let mut routines = RecordingRoutines {
            process_list: vec![11, 22],
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_process_list(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.get_console_process_list().dw_process_count, 2);
        assert_eq!(message.complete.io_status.information, 8);
        assert_eq!(
            message.output_buffer().unwrap()[..8],
            [11u32.to_le_bytes(), 22u32.to_le_bytes()].concat()
        );
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_short_process_list_reports_the_needed_count() {
        let (_device, mut message) = message_with_payload(&[], 4);
        let mut routines = RecordingRoutines {
            process_list: vec![11, 22],
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_process_list(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.get_console_process_list().dw_process_count, 2);
        assert_eq!(message.complete.io_status.information, 0);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn setting_the_current_font_forwards_the_description() {
        let (_device, mut message) = output_message_with_process(GENERIC_WRITE, std::process::id(), &[]);
        let mut face_name = [0u16; LF_FACESIZE];
        face_name[..8].copy_from_slice(&"Consolas".encode_utf16().collect::<Vec<_>>());
        {
            let body = message.set_current_console_font_mut();
            body.maximum_window = 1;
            body.font_size = Coord { x: 9, y: 18 };
            body.font_family = 54;
            body.font_weight = 400;
            body.face_name = face_name;
        }
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_current_console_font(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        let Some((maximum, info)) = routines.set_font else {
            panic!("the host routine was called");
        };
        assert!(maximum);
        assert_eq!(info.cb_size, ConsoleFontInfoEx::SIZE);
        assert_eq!(info.font_size, (9, 18));
        assert_eq!(info.font_family, 54);
        assert_eq!(info.font_weight, 400);
        assert_eq!(info.face_name, face_name);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_current_font_write_without_write_access_is_denied() {
        let (_device, mut message) = output_message_with_process(GENERIC_READ, std::process::id(), &[]);
        let mut routines = RecordingRoutines::default();

        let (status, _) = server_set_current_console_font(&mut routines, &mut message);

        assert_eq!(status, HResult::E_ACCESSDENIED);
        assert!(routines.set_font.is_none());
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_mouse_button_count_is_reported() {
        let (_device, mut message) = message_with_payload(&[], 0);
        let mut routines = RecordingRoutines {
            mouse_buttons: 5,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_mouse_info(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.get_console_mouse_info().num_buttons, 5);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_console_window_is_reported() {
        let (_device, mut message) = message_with_payload(&[], 0);
        let window = 0x1234usize as *mut c_void;
        let mut routines = RecordingRoutines {
            window,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_window(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.get_console_window().hwnd, window);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_selection_info_is_reported() {
        let (_device, mut message) = message_with_payload(&[], 0);
        let selection = ConsoleSelectionInfo {
            flags: 0x0001,
            selection_anchor: Coord { x: 2, y: 3 },
            selection: SmallRect {
                left: 2,
                top: 3,
                right: 4,
                bottom: 3,
            },
        };
        let mut routines = RecordingRoutines {
            selection,
            ..RecordingRoutines::default()
        };

        let (status, _) = server_get_console_selection_info(&mut routines, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(message.get_console_selection_info().selection_info, selection);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_user_io_reaches_the_named_routine_through_the_table() {
        use crate::api_sorter::ApiRoutines as SorterRoutines;
        use crate::api_table::ApiTable;
        use crate::console_abi::condrv::CONSOLE_IO_USER_DEFINED;
        use crate::console_abi::conmsgl1::{ConsoleApiNumberL1, ConsoleGetcpMsg, ConsoleMsgHeader};
        use crate::io_dispatchers::IoDispatchers;
        use crate::io_sorter::{IoReply, IoRoutines, IoSorter};

        struct ForwardingIo;
        impl IoRoutines for ForwardingIo {
            fn console_dispatch_request<'message>(
                &mut self,
                api: &mut dyn SorterRoutines,
                message: &'message mut ApiMessage,
            ) -> IoReply<'message> {
                IoDispatchers::console_dispatch_request(api, message)
            }

            fn console_handle_connection_request<'message>(
                &mut self,
                message: &'message mut ApiMessage,
            ) -> IoReply<'message> {
                Some(message)
            }

            fn console_client_disconnect_routine<'message>(
                &mut self,
                message: &'message mut ApiMessage,
            ) -> IoReply<'message> {
                Some(message)
            }

            fn console_create_object<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message> {
                Some(message)
            }

            fn console_close_object<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message> {
                Some(message)
            }
        }

        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.function = CONSOLE_IO_USER_DEFINED;
        message.packet.descriptor.input_size =
            core::mem::size_of::<ConsoleMsgHeader>() as u32 + core::mem::size_of::<ConsoleGetcpMsg>() as u32;
        message.header_mut().api_number = ConsoleApiNumberL1::GET_CP.0;
        message.header_mut().api_descriptor_size = core::mem::size_of::<ConsoleGetcpMsg>() as u32;

        let mut routines = RecordingRoutines {
            input_code_page: 65001,
            ..RecordingRoutines::default()
        };
        let mut api = ApiTable::new(&mut routines);

        let mut io = ForwardingIo;
        let reply = IoSorter::service_io_operation(&mut api, &mut io, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.console_get_cp().code_page, 65001);
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_table_calls_the_named_routine() {
        use crate::api_sorter::ApiSorter;
        use crate::api_table::ApiTable;
        use crate::console_abi::conmsgl1::{ConsoleApiNumberL1, ConsoleGetcpMsg, ConsoleMsgHeader};

        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.input_size =
            core::mem::size_of::<ConsoleMsgHeader>() as u32 + core::mem::size_of::<ConsoleGetcpMsg>() as u32;
        message.header_mut().api_number = ConsoleApiNumberL1::GET_CP.0;
        message.header_mut().api_descriptor_size = core::mem::size_of::<ConsoleGetcpMsg>() as u32;

        let mut routines = RecordingRoutines {
            input_code_page: 65001,
            ..RecordingRoutines::default()
        };
        let mut table = ApiTable::new(&mut routines);

        let reply = ApiSorter::console_dispatch_request(&mut table, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.console_get_cp().code_page, 65001);
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn a_deprecated_routine_is_not_implemented() {
        use crate::api_sorter::ApiSorter;
        use crate::api_table::ApiTable;
        use crate::console_abi::conmsgl1::ConsoleMsgHeader;
        use crate::console_abi::conmsgl3::{ConsoleApiNumberL3, ConsoleGetNumberOfFontsMsg};

        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.input_size =
            core::mem::size_of::<ConsoleMsgHeader>() as u32 + core::mem::size_of::<ConsoleGetNumberOfFontsMsg>() as u32;
        message.header_mut().api_number = ConsoleApiNumberL3::GET_NUMBER_OF_FONTS.0;
        message.header_mut().api_descriptor_size = core::mem::size_of::<ConsoleGetNumberOfFontsMsg>() as u32;

        let mut routines = RecordingRoutines::default();
        let mut table = ApiTable::new(&mut routines);

        let _ = ApiSorter::console_dispatch_request(&mut table, &mut message);

        assert_eq!(message.reply_status(), NtStatus::from_hresult(HResult::E_NOTIMPL));
    }
}

#[cfg(all(test, windows, feature = "conhost"))]
mod read_tests {
    use super::*;

    use std::cell::RefCell;
    use std::rc::Rc;

    use host::input_buffer::InputBuffer;

    use crate::api_sorter::API_NUMBER_READCONSOLE;
    use crate::console_object::ConsoleInputObject;
    use crate::device_comm::IDeviceComm;
    use crate::object_handle::ConsoleHandleData;
    use crate::process_handle::ConsoleProcessHandle;
    use crate::test_device::TestDevice;

    #[derive(Default)]
    struct ReadRoutines {
        reading: Vec<u8>,
        control: u32,
        input_mode: InputMode,
        result: Option<ConsoleApiResult>,
        exe: Vec<u16>,
        initial: Vec<u16>,
        unicode: bool,
        mode_calls: usize,
    }

    impl IApiRoutines for ReadRoutines {
        fn write_console_w(
            &mut self,
            _: &Rc<RefCell<ScreenInformation>>,
            _: &[u16],
            characters: &mut usize,
        ) -> ConsoleApiResult {
            *characters = 0;
            ConsoleApiResult::Done
        }

        fn write_console_a(
            &mut self,
            _: &Rc<RefCell<ScreenInformation>>,
            _: &[u8],
            characters: &mut usize,
        ) -> ConsoleApiResult {
            *characters = 0;
            ConsoleApiResult::Done
        }

        fn get_console_input_mode(&mut self, _: &InputBuffer) -> InputMode {
            self.mode_calls += 1;
            self.input_mode
        }

        fn read_console(
            &mut self,
            _: &Rc<RefCell<InputBuffer>>,
            message: &mut ApiMessage,
            initial_data: &[u16],
            exe_name: &[u16],
            _: &mut InputReadHandleData,
            unicode: bool,
            _: *mut c_void,
            _: u32,
            control_key_state: &mut u32,
            bytes_written: &mut usize,
        ) -> ConsoleApiResult {
            self.exe = exe_name.to_vec();
            self.initial = initial_data.to_vec();
            self.unicode = unicode;
            *control_key_state = self.control;
            *bytes_written = self.reading.len();

            if let Ok(buffer) = message.get_output_buffer() {
                let count = self.reading.len().min(buffer.len());
                buffer[..count].copy_from_slice(&self.reading[..count]);
            }

            self.result.unwrap_or(ConsoleApiResult::Done)
        }

        fn get_console_input(
            &mut self,
            _: &Rc<RefCell<InputBuffer>>,
            _: &mut Vec<InputRecord>,
            _: usize,
            _: &mut InputReadHandleData,
            _: bool,
            _: bool,
            _: bool,
            _: &mut ApiMessage,
        ) -> ConsoleApiResult {
            ConsoleApiResult::Done
        }

        fn get_console_input_code_page(&mut self) -> u32 {
            0
        }

        fn get_console_output_code_page(&mut self) -> u32 {
            0
        }

        fn get_console_output_mode(&mut self, _: &ScreenInformation) -> OutputMode {
            OutputMode::empty()
        }

        fn set_console_input_mode(&mut self, _: &mut InputBuffer, _: InputMode) -> HResult {
            HResult::S_OK
        }

        fn set_console_output_mode(&mut self, _: &mut ScreenInformation, _: OutputMode) -> HResult {
            HResult::S_OK
        }

        fn number_of_console_input_events(&mut self, _: &InputBuffer) -> u32 {
            0
        }

        fn get_console_lang_id(&mut self) -> Result<u16, HResult> {
            Ok(0)
        }

        fn set_console_input_code_page(&mut self, _: u32) -> HResult {
            HResult::S_OK
        }

        fn set_console_output_code_page(&mut self, _: u32) -> HResult {
            HResult::S_OK
        }

        fn set_console_active_screen_buffer(&mut self, _: &ScreenInformation) {}

        fn flush_console_input_buffer(&mut self, _: &mut InputBuffer) {}

        fn get_console_cursor_info(&mut self, _: &ScreenInformation) -> (u32, bool) {
            (0, false)
        }

        fn set_console_cursor_info(&mut self, _: &mut ScreenInformation, _: u32, _: bool) -> HResult {
            HResult::S_OK
        }

        fn set_console_text_attribute(&mut self, _: &mut ScreenInformation, _: u16) -> HResult {
            HResult::S_OK
        }

        fn get_console_screen_buffer_info(&mut self, _: &ScreenInformation) -> ConsoleScreenBufferInfoEx {
            ConsoleScreenBufferInfoEx::default()
        }

        fn set_console_screen_buffer_info(
            &mut self,
            _: &mut ScreenInformation,
            _: &ConsoleScreenBufferInfoEx,
        ) -> HResult {
            HResult::S_OK
        }

        fn set_console_screen_buffer_size(&mut self, _: &mut ScreenInformation, _: (i16, i16)) -> HResult {
            HResult::S_OK
        }

        fn set_console_cursor_position(&mut self, _: &mut ScreenInformation, _: (i16, i16)) -> HResult {
            HResult::S_OK
        }

        fn get_largest_console_window_size(&mut self, _: &ScreenInformation) -> (i16, i16) {
            (0, 0)
        }

        fn fill_console_output_attribute(
            &mut self,
            _: &mut ScreenInformation,
            _: u16,
            _: usize,
            _: (i16, i16),
            _: &mut usize,
            _: bool,
        ) -> HResult {
            HResult::S_OK
        }

        fn fill_console_output_character_w(
            &mut self,
            _: &mut ScreenInformation,
            _: u16,
            _: usize,
            _: (i16, i16),
            _: &mut usize,
            _: bool,
        ) -> HResult {
            HResult::S_OK
        }

        fn fill_console_output_character_a(
            &mut self,
            _: &mut ScreenInformation,
            _: u8,
            _: usize,
            _: (i16, i16),
            _: &mut usize,
        ) -> HResult {
            HResult::S_OK
        }

        fn set_console_window_info(&mut self, _: &mut ScreenInformation, _: bool, _: Viewport) -> HResult {
            HResult::S_OK
        }

        fn scroll_console_screen_buffer_w(
            &mut self,
            _: &mut ScreenInformation,
            _: Viewport,
            _: (i16, i16),
            _: Option<Viewport>,
            _: u16,
            _: u16,
            _: bool,
        ) -> HResult {
            HResult::S_OK
        }

        fn scroll_console_screen_buffer_a(
            &mut self,
            _: &mut ScreenInformation,
            _: Viewport,
            _: (i16, i16),
            _: Option<Viewport>,
            _: u8,
            _: u16,
        ) -> HResult {
            HResult::S_OK
        }

        fn write_console_input_w(&mut self, _: &mut InputBuffer, _: &[InputRecord], _: &mut usize, _: bool) -> HResult {
            HResult::S_OK
        }

        fn write_console_input_a(&mut self, _: &mut InputBuffer, _: &[InputRecord], _: &mut usize, _: bool) -> HResult {
            HResult::S_OK
        }

        fn read_console_output_attribute(
            &mut self,
            _: &ScreenInformation,
            _: (i16, i16),
            _: &mut [u16],
            _: &mut usize,
        ) -> HResult {
            HResult::S_OK
        }

        fn read_console_output_character_w(
            &mut self,
            _: &ScreenInformation,
            _: (i16, i16),
            _: &mut [u16],
            _: &mut usize,
        ) -> HResult {
            HResult::S_OK
        }

        fn read_console_output_character_a(
            &mut self,
            _: &ScreenInformation,
            _: (i16, i16),
            _: &mut [u8],
            _: &mut usize,
        ) -> HResult {
            HResult::S_OK
        }

        fn write_console_output_character_a(
            &mut self,
            _: &mut ScreenInformation,
            _: &[u8],
            _: (i16, i16),
            _: &mut usize,
        ) -> HResult {
            HResult::S_OK
        }

        fn write_console_output_character_w(
            &mut self,
            _: &mut ScreenInformation,
            _: &[u16],
            _: (i16, i16),
            _: &mut usize,
        ) -> HResult {
            HResult::S_OK
        }

        fn write_console_output_attribute(
            &mut self,
            _: &mut ScreenInformation,
            _: &[u16],
            _: (i16, i16),
            _: &mut usize,
        ) -> HResult {
            HResult::S_OK
        }

        fn write_console_output_a(
            &mut self,
            _: &mut ScreenInformation,
            _: &mut [CharInfo],
            _: Viewport,
            _: &mut Viewport,
        ) -> HResult {
            HResult::S_OK
        }

        fn write_console_output_w(
            &mut self,
            _: &mut ScreenInformation,
            _: &mut [CharInfo],
            _: Viewport,
            _: &mut Viewport,
        ) -> HResult {
            HResult::S_OK
        }

        fn read_console_output_a(
            &mut self,
            _: &ScreenInformation,
            _: &mut [CharInfo],
            _: Viewport,
            _: &mut Viewport,
        ) -> HResult {
            HResult::S_OK
        }

        fn read_console_output_w(
            &mut self,
            _: &ScreenInformation,
            _: &mut [CharInfo],
            _: Viewport,
            _: &mut Viewport,
        ) -> HResult {
            HResult::S_OK
        }

        fn get_console_title_w(&mut self, _: &mut [u16], _: &mut usize, _: &mut usize, _: bool) -> HResult {
            HResult::S_OK
        }

        fn get_console_title_a(&mut self, _: &mut [u8], _: &mut usize, _: &mut usize, _: bool) -> HResult {
            HResult::S_OK
        }

        fn set_console_title_w(&mut self, _: &[u16]) -> HResult {
            HResult::S_OK
        }

        fn set_console_title_a(&mut self, _: &[u8]) -> HResult {
            HResult::S_OK
        }

        fn generate_console_ctrl_event(&mut self, _: u32, _: u32) -> HResult {
            HResult::S_OK
        }

        fn get_console_font_size(&mut self, _: &ScreenInformation, _: u32, _: &mut (i16, i16)) -> HResult {
            HResult::S_OK
        }

        fn get_current_console_font(&mut self, _: &ScreenInformation, _: bool, _: &mut ConsoleFontInfoEx) -> HResult {
            HResult::S_OK
        }

        fn add_console_alias_a(&mut self, _: &[u8], _: &[u8], _: &[u8]) -> HResult {
            HResult::S_OK
        }

        fn add_console_alias_w(&mut self, _: &[u16], _: &[u16], _: &[u16]) -> HResult {
            HResult::S_OK
        }

        fn get_console_alias_a(&mut self, _: &[u8], _: &mut [u8], _: &mut usize, _: &[u8]) -> HResult {
            HResult::S_OK
        }

        fn get_console_alias_w(&mut self, _: &[u16], _: &mut [u16], _: &mut usize, _: &[u16]) -> HResult {
            HResult::S_OK
        }

        fn get_console_aliases_length_a(&mut self, _: &[u8], _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn get_console_aliases_length_w(&mut self, _: &[u16], _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn get_console_alias_exes_length_a(&mut self, _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn get_console_alias_exes_length_w(&mut self, _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn get_console_aliases_a(&mut self, _: &[u8], _: &mut [u8], _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn get_console_aliases_w(&mut self, _: &[u16], _: &mut [u16], _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn get_console_alias_exes_a(&mut self, _: &mut [u8], _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn get_console_alias_exes_w(&mut self, _: &mut [u16], _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn expunge_console_command_history_a(&mut self, _: &[u8]) -> HResult {
            HResult::S_OK
        }

        fn expunge_console_command_history_w(&mut self, _: &[u16]) -> HResult {
            HResult::S_OK
        }

        fn set_console_number_of_commands_a(&mut self, _: &[u8], _: u32) -> HResult {
            HResult::S_OK
        }

        fn set_console_number_of_commands_w(&mut self, _: &[u16], _: u32) -> HResult {
            HResult::S_OK
        }

        fn get_console_command_history_length_a(&mut self, _: &[u8], _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn get_console_command_history_length_w(&mut self, _: &[u16], _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn get_console_command_history_a(&mut self, _: &[u8], _: &mut [u8], _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn get_console_command_history_w(&mut self, _: &[u16], _: &mut [u16], _: &mut usize) -> HResult {
            HResult::S_OK
        }

        fn get_console_display_mode(&mut self) -> u32 {
            0
        }

        fn set_console_display_mode(&mut self, _: &mut ScreenInformation, _: u32, _: &mut (i16, i16)) -> HResult {
            HResult::S_OK
        }

        fn get_console_history_info(&mut self, _: &mut ConsoleHistoryInfo) {}

        fn set_console_history_info(&mut self, _: &ConsoleHistoryInfo) -> HResult {
            HResult::S_OK
        }

        fn get_console_process_list(&mut self, _: &mut [u32]) -> Result<usize, usize> {
            Ok(0)
        }

        fn set_current_console_font(&mut self, _: &mut ScreenInformation, _: bool, _: &ConsoleFontInfoEx) -> HResult {
            HResult::S_OK
        }

        fn get_number_of_console_mouse_buttons(&mut self) -> u32 {
            0
        }

        fn get_console_window(&mut self) -> *mut c_void {
            core::ptr::null_mut()
        }

        fn get_console_selection_info(&mut self) -> ConsoleSelectionInfo {
            ConsoleSelectionInfo::default()
        }
    }

    struct Fixture {
        device: Rc<TestDevice>,
        process_pointer: *mut ConsoleProcessHandle<ClientObject>,
        object_id: usize,
        message: ApiMessage,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // SAFETY: leaked into the device in `fixture` and reclaimed once.
            drop(unsafe { Box::from_raw(self.process_pointer) });

            let pointer = self.device.get_handle(self.object_id) as *mut ConsoleHandleData<ClientObject>;
            // SAFETY: leaked into the device in `fixture` and reclaimed once.
            let handle = unsafe { ConsoleHandleData::from_raw(pointer) };
            handle.release_object_count();
            drop(handle);
        }
    }

    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    fn fixture(payload: &[u8], output_size: u32) -> Fixture {
        let device = Rc::new(TestDevice {
            payload: payload.to_vec(),
            ..TestDevice::default()
        });
        let input = ConsoleInputObject::create(Rc::new(RefCell::new(InputBuffer::new())));
        let Ok(handle) = input.allocate_io_handle(
            crate::object_handle::GENERIC_READ,
            crate::object_handle::FILE_SHARE_READ,
        ) else {
            panic!("the object has no other handles");
        };
        let raw = handle.into_raw();
        let object_id = device.put_handle(raw.cast());

        let process: ConsoleProcessHandle<ClientObject> = ConsoleProcessHandle::new(u32::MAX, 1, 1);
        let process_pointer = Box::into_raw(Box::new(process));
        let process_id = device.put_handle(process_pointer.cast());

        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.object = object_id;
        message.packet.descriptor.process = process_id;
        message.packet.descriptor.input_size = payload.len() as u32;
        message.packet.descriptor.output_size = output_size;
        message.header_mut().api_number = API_NUMBER_READCONSOLE;

        Fixture {
            device,
            process_pointer,
            object_id,
            message,
        }
    }

    #[test]
    fn a_read_reports_bytes_and_modifiers() {
        let mut fixture = fixture(&[], 8);
        let mut routines = ReadRoutines {
            reading: b"hi".to_vec(),
            control: 0x10,
            ..ReadRoutines::default()
        };

        let (status, pending) = server_read_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::S_OK);
        assert!(!pending);
        let body = fixture.message.read_console();
        assert_eq!(body.num_bytes, 2);
        assert_eq!(body.control_key_state, 0x10);
        assert_eq!(fixture.message.complete.io_status.information, 2);
        assert!(!routines.unicode);
    }

    #[test]
    fn the_exe_name_and_initial_characters_are_decoded() {
        let mut payload = utf16("app.exe");
        payload.extend(utf16("ab"));
        let mut fixture = fixture(&payload, 8);
        {
            let request = fixture.message.read_console_mut();
            request.exe_name_length = 7;
            request.initial_num_bytes = 4;
            request.unicode = 1;
        }
        let mut routines = ReadRoutines::default();

        let (status, _) = server_read_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(routines.exe, "app.exe".encode_utf16().collect::<Vec<_>>());
        assert_eq!(routines.initial, "ab".encode_utf16().collect::<Vec<_>>());
        assert!(routines.unicode);
    }

    #[test]
    fn initial_characters_require_a_wide_read() {
        let mut fixture = fixture(&[0x61, 0x00], 8);
        fixture.message.read_console_mut().initial_num_bytes = 2;

        let mut routines = ReadRoutines::default();
        let (status, pending) = server_read_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::E_INVALIDARG);
        assert!(!pending);
    }

    #[test]
    fn initial_characters_must_fit_the_reply() {
        let mut fixture = fixture(&[0x61, 0x00], 2);
        {
            let request = fixture.message.read_console_mut();
            request.initial_num_bytes = 4;
            request.unicode = 1;
        }

        let mut routines = ReadRoutines::default();
        let (status, pending) = server_read_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::E_INVALIDARG);
        assert!(!pending);
    }

    #[test]
    fn ctrl_z_ends_a_raw_read() {
        let mut fixture = fixture(&[], 8);
        fixture.message.read_console_mut().process_control_z = 1;
        let mut routines = ReadRoutines {
            reading: vec![0x1a],
            input_mode: InputMode::PROCESSED,
            ..ReadRoutines::default()
        };

        let (status, pending) = server_read_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::S_OK);
        assert!(!pending);
        assert_eq!(fixture.message.read_console().num_bytes, 0);
        assert_eq!(fixture.message.complete.io_status.information, 0);
        assert_eq!(routines.mode_calls, 1);
    }

    #[test]
    fn ctrl_z_needs_processed_input() {
        let mut fixture = fixture(&[], 8);
        fixture.message.read_console_mut().process_control_z = 1;
        let mut routines = ReadRoutines {
            reading: vec![0x1a],
            input_mode: InputMode::LINE,
            ..ReadRoutines::default()
        };

        let (status, _) = server_read_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::S_OK);
        assert_eq!(fixture.message.read_console().process_control_z, 0);
        assert_eq!(fixture.message.read_console().num_bytes, 1);
    }

    #[test]
    fn a_waiting_read_is_pending() {
        let mut fixture = fixture(&[], 8);
        let mut routines = ReadRoutines {
            result: Some(ConsoleApiResult::Wait),
            ..ReadRoutines::default()
        };

        let (status, pending) = server_read_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::S_OK);
        assert!(pending);
    }

    #[test]
    fn a_failed_read_reports_its_error() {
        let mut fixture = fixture(&[], 8);
        let mut routines = ReadRoutines {
            reading: vec![b'x'],
            result: Some(ConsoleApiResult::Failed(HResult::E_FAIL)),
            ..ReadRoutines::default()
        };

        let (status, pending) = server_read_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::E_FAIL);
        assert!(!pending);
        assert_eq!(fixture.message.complete.io_status.information, 1);
    }

    #[test]
    fn a_missing_process_is_a_handle_error() {
        let mut fixture = fixture(&[], 8);
        fixture.message.packet.descriptor.process = 0;

        let mut routines = ReadRoutines::default();
        let (status, pending) = server_read_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::E_HANDLE);
        assert!(!pending);
    }

    #[test]
    fn a_missing_object_is_a_handle_error() {
        let mut fixture = fixture(&[], 8);
        fixture.message.packet.descriptor.object = 0;

        let mut routines = ReadRoutines::default();
        let (status, pending) = server_read_console(&mut routines, &mut fixture.message);

        assert_eq!(status, HResult::E_HANDLE);
        assert!(!pending);
    }
}
