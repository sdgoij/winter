//! `CONSOLE_API_MSG` — one console API request and the buffers it is served from.
//!
//! Ported from `src/server/ApiMessage.h` and `ApiMessage.cpp`.
//!
//! The message is the driver's packet plus the state the server adds to serve
//! it. Upstream keeps raw pointers to the device comm, to the API routines and
//! to its two `small_vector` buffers; the Rust port keeps:
//!
//! - the device comm as a borrowed `&dyn IDeviceComm` (upstream's
//!   `IDeviceComm*`),
//! - the input and output payloads as `Option<Vec<u8>>` — `None` is upstream's
//!   null `State.InputBuffer`/`State.OutputBuffer`,
//! - the packet tail (`Descriptor` and the message union) as its own
//!   `#[repr(C)]` struct. A C-layout struct cannot hold a `Vec`, and the driver
//!   only overlays the tail, so the tail is the part whose layout is pinned.
//!
//! Copy construction needs no fixups; the reply body pointer is rebuilt when a
//! message is completed, once it sits at its final address. `GetProcessHandle`
//! and `GetObjectHandle` land with the handle tables; the message already
//! carries the descriptor they look up.

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use core::ptr::NonNull;
use std::rc::Rc;

use types::{HResult, NtStatus};

use crate::api_message_state::ApiMessageState;
use crate::console_abi::condrv::{
    CdCreateObjectInformation, CdIoBufferDescriptor, CdIoComplete, CdIoDescriptor, CdIoOperation, IoStatus,
    IoStatusBlock, Luid,
};
use crate::console_abi::conmsgl1::ConsoleMsgBodyL1;
use crate::console_abi::conmsgl1::ConsoleMsgHeader;
use crate::console_abi::conmsgl1::{
    ConsoleGetConsoleInputMsg, ConsoleGetNumberOfInputEventsMsg, ConsoleGetcpMsg, ConsoleLangIdMsg, ConsoleModeMsg,
    ConsoleReadConsoleMsg, ConsoleWriteConsoleMsg,
};
use crate::console_abi::conmsgl2::{
    ConsoleCreateScreenBufferMsg, ConsoleCtrlEventMsg, ConsoleFillConsoleOutputMsg, ConsoleGetCursorInfoMsg,
    ConsoleGetLargestWindowSizeMsg, ConsoleGetTitleMsg, ConsoleMsgBodyL2, ConsoleReadConsoleOutputMsg,
    ConsoleReadConsoleOutputStringMsg, ConsoleScreenBufferInfoMsg, ConsoleScrollScreenBufferMsg,
    ConsoleSetCursorInfoMsg, ConsoleSetCursorPositionMsg, ConsoleSetScreenBufferSizeMsg, ConsoleSetTextAttributeMsg,
    ConsoleSetTitleMsg, ConsoleSetWindowInfoMsg, ConsoleSetcpMsg, ConsoleWriteConsoleInputMsg,
    ConsoleWriteConsoleOutputMsg, ConsoleWriteConsoleOutputStringMsg,
};
use crate::console_abi::conmsgl3::{
    ConsoleAddAliasMsg, ConsoleCurrentFontMsg, ConsoleExpungeCommandHistoryMsg, ConsoleGetAliasExesLengthMsg,
    ConsoleGetAliasExesMsg, ConsoleGetAliasMsg, ConsoleGetAliasesLengthMsg, ConsoleGetAliasesMsg,
    ConsoleGetCommandHistoryLengthMsg, ConsoleGetCommandHistoryMsg, ConsoleGetConsoleProcessListMsg,
    ConsoleGetConsoleWindowMsg, ConsoleGetDisplayModeMsg, ConsoleGetFontSizeMsg, ConsoleGetMouseInfoMsg,
    ConsoleGetSelectionInfoMsg, ConsoleHistoryMsg, ConsoleMsgBodyL3, ConsoleSetDisplayModeMsg,
    ConsoleSetNumberOfCommandsMsg,
};
use crate::device_comm::IDeviceComm;
use crate::object_handle::ConsoleHandleData;

/// The create-object arm of [`ApiMessagePayload`].
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApiMessageCreate {
    /// `CreateObject`.
    pub create_object: CdCreateObjectInformation,
    /// `CreateScreenBuffer`.
    pub create_screen_buffer: ConsoleCreateScreenBufferMsg,
}

/// The API-request arm of [`ApiMessagePayload`]: a header and one layer's body.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ApiMessageRequest {
    /// `msgHeader`.
    pub header: ConsoleMsgHeader,
    /// `u`, the body of whichever layer the header names.
    pub body: ApiMessageBody,
}

/// The union of the three request layers, upstream's anonymous `u`.
#[repr(C)]
#[derive(Clone, Copy)]
pub union ApiMessageBody {
    /// A layer-1 body.
    pub l1: ConsoleMsgBodyL1,
    /// A layer-2 body.
    pub l2: ConsoleMsgBodyL2,
    /// A layer-3 body.
    pub l3: ConsoleMsgBodyL3,
}

/// The driver's packet payload, the anonymous union that follows the descriptor.
#[repr(C)]
#[derive(Clone, Copy)]
pub union ApiMessagePayload {
    /// The payload of `CONSOLE_IO_CREATE_OBJECT`.
    pub create: ApiMessageCreate,
    /// A console API request.
    pub message: ApiMessageRequest,
}

/// The driver's packet: `CD_IO_DESCRIPTOR` then the payload union.
///
/// This is the part of `CONSOLE_API_MSG` the driver reads and writes; the
/// fields above it in upstream's struct are server bookkeeping.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ApiMessagePacket {
    /// `Descriptor`.
    pub descriptor: CdIoDescriptor,
    /// The anonymous payload union.
    pub payload: ApiMessagePayload,
}

impl Default for ApiMessagePacket {
    /// Upstream zeroes the packet, because a union has no single initializer and
    /// the driver overlays only the bytes the request uses.
    #[allow(unsafe_code)]
    fn default() -> Self {
        // SAFETY: every field is an integer, a raw pointer or an array of them,
        // and all-zero is a valid value for each (null pointers are valid). The
        // payload is a union of such structs, so zeroed bytes are valid for any
        // arm.
        unsafe { core::mem::zeroed() }
    }
}

impl ApiMessagePacket {
    /// `msgHeader`, the first field of the request arm.
    ///
    /// The packet is zeroed on construction and the driver writes the request
    /// before `ApiSorter` reads it.
    #[allow(unsafe_code)]
    pub fn header(&self) -> ConsoleMsgHeader {
        // SAFETY: the packet's request arm starts at offset zero of the
        // payload, and the header is initialized (zeroed, then written by the
        // driver).
        unsafe { self.payload.message.header }
    }

    /// The message header, for the driver and for tests to fill.
    #[allow(unsafe_code)]
    pub fn header_mut(&mut self) -> &mut ConsoleMsgHeader {
        // SAFETY: the header lives at offset zero of the payload, and the
        // packet is zeroed on construction.
        unsafe { &mut self.payload.message.header }
    }
}

/// A completed console IO with a zeroed status, upstream's `CD_IO_COMPLETE{}`.
pub(crate) fn zeroed_complete() -> CdIoComplete {
    CdIoComplete {
        identifier: Luid::INVALID,
        io_status: IoStatusBlock {
            status: IoStatus { status: 0 },
            information: 0,
        },
        write: CdIoBufferDescriptor {
            data: ptr::null_mut(),
            size: 0,
            offset: 0,
        },
    }
}

/// `CONSOLE_API_MSG`, one console API request and the buffers serving it.
#[derive(Clone)]
pub struct ApiMessage {
    /// `Complete`, the completion returned to the driver.
    pub complete: CdIoComplete,
    /// `State`, the read and write positions.
    pub state: ApiMessageState,
    /// `Descriptor` and the request payload.
    pub packet: ApiMessagePacket,
    device_comm: Rc<dyn IDeviceComm>,
    input_buffer: Option<Vec<u8>>,
    output_buffer: Option<Vec<u8>>,
}

impl ApiMessage {
    /// `CONSOLE_API_MSG()`, with the device comm the message is served through.
    ///
    /// Upstream holds a raw pointer. The port shares ownership instead, so a
    /// message copied into a wait block keeps the comm alive.
    pub fn new(device_comm: Rc<dyn IDeviceComm>) -> Self {
        Self {
            complete: zeroed_complete(),
            state: ApiMessageState::default(),
            packet: ApiMessagePacket::default(),
            device_comm,
            input_buffer: None,
            output_buffer: None,
        }
    }

    /// A message for a request the driver already filled in.
    pub fn from_packet(device_comm: Rc<dyn IDeviceComm>, packet: ApiMessagePacket) -> Self {
        Self {
            packet,
            ..Self::new(device_comm)
        }
    }

    /// The status the reply will carry.
    #[allow(unsafe_code)]
    pub fn reply_status(&self) -> NtStatus {
        // SAFETY: `set_reply_status` writes the status arm, and the complete is
        // built with it; the status arm is the initialized one.
        NtStatus(unsafe { self.complete.io_status.status.status })
    }

    /// The message header.
    pub fn header(&self) -> ConsoleMsgHeader {
        self.packet.header()
    }

    /// The message header, for the driver and for tests to fill.
    pub fn header_mut(&mut self) -> &mut ConsoleMsgHeader {
        self.packet.header_mut()
    }

    /// The layer-1 body, for the routines that amend it before replying.
    #[allow(unsafe_code)]
    pub fn body_l1_mut(&mut self) -> &mut ConsoleMsgBodyL1 {
        // SAFETY: the body follows the header in the request arm; the packet is
        // zeroed on construction and the driver fills the arm the header names.
        unsafe { &mut self.packet.payload.message.body.l1 }
    }

    /// The `GetConsoleInput` body.
    #[allow(unsafe_code)]
    pub fn get_console_input(&self) -> ConsoleGetConsoleInputMsg {
        // SAFETY: the header names the arm, and the packet is zeroed then filled
        // by the driver.
        unsafe { self.packet.payload.message.body.l1.get_console_input }
    }

    /// The `GetConsoleInput` body, for amending the reply.
    #[allow(unsafe_code)]
    pub fn get_console_input_mut(&mut self) -> &mut ConsoleGetConsoleInputMsg {
        // SAFETY: as `get_console_input`.
        unsafe { &mut self.packet.payload.message.body.l1.get_console_input }
    }

    /// The `ReadConsole` body.
    #[allow(unsafe_code)]
    pub fn read_console(&self) -> ConsoleReadConsoleMsg {
        // SAFETY: as `get_console_input`.
        unsafe { self.packet.payload.message.body.l1.read_console }
    }

    /// The `ReadConsole` body, for amending the reply.
    #[allow(unsafe_code)]
    pub fn read_console_mut(&mut self) -> &mut ConsoleReadConsoleMsg {
        // SAFETY: as `get_console_input`.
        unsafe { &mut self.packet.payload.message.body.l1.read_console }
    }

    /// The `WriteConsole` body.
    #[allow(unsafe_code)]
    pub fn write_console(&self) -> ConsoleWriteConsoleMsg {
        // SAFETY: as `get_console_input`.
        unsafe { self.packet.payload.message.body.l1.write_console }
    }

    /// The `WriteConsole` body, for amending the reply.
    #[allow(unsafe_code)]
    pub fn write_console_mut(&mut self) -> &mut ConsoleWriteConsoleMsg {
        // SAFETY: as `get_console_input`.
        unsafe { &mut self.packet.payload.message.body.l1.write_console }
    }

    /// The `GetConsoleCP` body.
    #[allow(unsafe_code)]
    pub fn console_get_cp(&self) -> ConsoleGetcpMsg {
        // SAFETY: the header names the arm, and the packet is zeroed then filled
        // by the driver.
        unsafe { self.packet.payload.message.body.l1.get_console_cp }
    }

    /// The `GetConsoleCP` body, for amending the reply.
    #[allow(unsafe_code)]
    pub fn console_get_cp_mut(&mut self) -> &mut ConsoleGetcpMsg {
        // SAFETY: as `console_get_cp`.
        unsafe { &mut self.packet.payload.message.body.l1.get_console_cp }
    }

    /// The `GetConsoleMode` / `SetConsoleMode` body.
    #[allow(unsafe_code)]
    pub fn console_mode(&self) -> ConsoleModeMsg {
        // SAFETY: as `console_get_cp`.
        unsafe { self.packet.payload.message.body.l1.get_console_mode }
    }

    /// The `GetConsoleMode` / `SetConsoleMode` body, for amending the reply.
    #[allow(unsafe_code)]
    pub fn console_mode_mut(&mut self) -> &mut ConsoleModeMsg {
        // SAFETY: as `console_get_cp`.
        unsafe { &mut self.packet.payload.message.body.l1.get_console_mode }
    }

    /// The `GetNumberOfConsoleInputEvents` body.
    #[allow(unsafe_code)]
    pub fn number_of_input_events(&self) -> ConsoleGetNumberOfInputEventsMsg {
        // SAFETY: as `console_get_cp`.
        unsafe { self.packet.payload.message.body.l1.get_number_of_input_events }
    }

    /// The `GetNumberOfConsoleInputEvents` body, for amending the reply.
    #[allow(unsafe_code)]
    pub fn number_of_input_events_mut(&mut self) -> &mut ConsoleGetNumberOfInputEventsMsg {
        // SAFETY: as `console_get_cp`.
        unsafe { &mut self.packet.payload.message.body.l1.get_number_of_input_events }
    }

    /// The `GetConsoleLangId` body.
    #[allow(unsafe_code)]
    pub fn lang_id(&self) -> ConsoleLangIdMsg {
        // SAFETY: as `console_get_cp`.
        unsafe { self.packet.payload.message.body.l1.get_console_lang_id }
    }

    /// The `GetConsoleLangId` body, for amending the reply.
    #[allow(unsafe_code)]
    pub fn lang_id_mut(&mut self) -> &mut ConsoleLangIdMsg {
        // SAFETY: as `console_get_cp`.
        unsafe { &mut self.packet.payload.message.body.l1.get_console_lang_id }
    }

    /// The `SetConsoleCP` body.
    #[allow(unsafe_code)]
    pub fn set_console_cp(&self) -> ConsoleSetcpMsg {
        // SAFETY: the header names the arm, and the packet is zeroed then filled
        // by the driver.
        unsafe { self.packet.payload.message.body.l2.set_console_cp }
    }

    /// The `SetConsoleCP` body, for the driver and for tests to fill.
    #[allow(unsafe_code)]
    pub fn set_console_cp_mut(&mut self) -> &mut ConsoleSetcpMsg {
        // SAFETY: as `set_console_cp`.
        unsafe { &mut self.packet.payload.message.body.l2.set_console_cp }
    }

    /// The `GetConsoleCursorInfo` body.
    #[allow(unsafe_code)]
    pub fn get_cursor_info(&self) -> ConsoleGetCursorInfoMsg {
        // SAFETY: as `set_console_cp`.
        unsafe { self.packet.payload.message.body.l2.get_console_cursor_info }
    }

    /// The `GetConsoleCursorInfo` body, for amending the reply.
    #[allow(unsafe_code)]
    pub fn get_cursor_info_mut(&mut self) -> &mut ConsoleGetCursorInfoMsg {
        // SAFETY: as `set_console_cp`.
        unsafe { &mut self.packet.payload.message.body.l2.get_console_cursor_info }
    }

    /// The `SetConsoleCursorInfo` body.
    #[allow(unsafe_code)]
    pub fn set_cursor_info(&self) -> ConsoleSetCursorInfoMsg {
        // SAFETY: as `set_console_cp`.
        unsafe { self.packet.payload.message.body.l2.set_console_cursor_info }
    }

    /// The `SetConsoleCursorInfo` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn set_cursor_info_mut(&mut self) -> &mut ConsoleSetCursorInfoMsg {
        // SAFETY: as `set_console_cp`.
        unsafe { &mut self.packet.payload.message.body.l2.set_console_cursor_info }
    }

    /// The `SetConsoleTextAttribute` body.
    #[allow(unsafe_code)]
    pub fn set_text_attribute(&self) -> ConsoleSetTextAttributeMsg {
        // SAFETY: as `set_console_cp`.
        unsafe { self.packet.payload.message.body.l2.set_console_text_attribute }
    }

    /// The `SetConsoleTextAttribute` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn set_text_attribute_mut(&mut self) -> &mut ConsoleSetTextAttributeMsg {
        // SAFETY: as `set_console_cp`.
        unsafe { &mut self.packet.payload.message.body.l2.set_console_text_attribute }
    }

    /// The `GetConsoleScreenBufferInfo` / `SetConsoleScreenBufferInfo` body.
    #[allow(unsafe_code)]
    pub fn screen_buffer_info(&self) -> ConsoleScreenBufferInfoMsg {
        // SAFETY: the header names the arm, and the packet is zeroed then filled
        // by the driver.
        unsafe { self.packet.payload.message.body.l2.get_console_screen_buffer_info }
    }

    /// The `GetConsoleScreenBufferInfo` / `SetConsoleScreenBufferInfo` body, for
    /// amending it.
    #[allow(unsafe_code)]
    pub fn screen_buffer_info_mut(&mut self) -> &mut ConsoleScreenBufferInfoMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.get_console_screen_buffer_info }
    }

    /// The `SetConsoleScreenBufferSize` body.
    #[allow(unsafe_code)]
    pub fn set_screen_buffer_size(&self) -> ConsoleSetScreenBufferSizeMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.set_console_screen_buffer_size }
    }

    /// The `SetConsoleScreenBufferSize` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn set_screen_buffer_size_mut(&mut self) -> &mut ConsoleSetScreenBufferSizeMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.set_console_screen_buffer_size }
    }

    /// The `SetConsoleCursorPosition` body.
    #[allow(unsafe_code)]
    pub fn set_cursor_position(&self) -> ConsoleSetCursorPositionMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.set_console_cursor_position }
    }

    /// The `SetConsoleCursorPosition` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn set_cursor_position_mut(&mut self) -> &mut ConsoleSetCursorPositionMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.set_console_cursor_position }
    }

    /// The `GetLargestConsoleWindowSize` body.
    #[allow(unsafe_code)]
    pub fn largest_window_size(&self) -> ConsoleGetLargestWindowSizeMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.get_largest_console_window_size }
    }

    /// The `GetLargestConsoleWindowSize` body, for amending the reply.
    #[allow(unsafe_code)]
    pub fn largest_window_size_mut(&mut self) -> &mut ConsoleGetLargestWindowSizeMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.get_largest_console_window_size }
    }

    /// The `FillConsoleOutput` body.
    #[allow(unsafe_code)]
    pub fn fill_console_output(&self) -> ConsoleFillConsoleOutputMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.fill_console_output }
    }

    /// The `FillConsoleOutput` body, for amending the reply.
    #[allow(unsafe_code)]
    pub fn fill_console_output_mut(&mut self) -> &mut ConsoleFillConsoleOutputMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.fill_console_output }
    }

    /// The `SetConsoleWindowInfo` body.
    #[allow(unsafe_code)]
    pub fn set_window_info(&self) -> ConsoleSetWindowInfoMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.set_console_window_info }
    }

    /// The `SetConsoleWindowInfo` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn set_window_info_mut(&mut self) -> &mut ConsoleSetWindowInfoMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.set_console_window_info }
    }

    /// The `ScrollConsoleScreenBuffer` body.
    #[allow(unsafe_code)]
    pub fn scroll_console_screen_buffer(&self) -> ConsoleScrollScreenBufferMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.scroll_console_screen_buffer }
    }

    /// The `ScrollConsoleScreenBuffer` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn scroll_console_screen_buffer_mut(&mut self) -> &mut ConsoleScrollScreenBufferMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.scroll_console_screen_buffer }
    }

    /// The fill character of a wide scroll request, the `Fill.Char.UnicodeChar`
    /// arm.
    #[allow(unsafe_code)]
    pub fn scroll_fill_unicode(&self) -> u16 {
        // SAFETY: the header names the wide arm, and the packet is zeroed then
        // filled by the driver.
        unsafe {
            self.packet
                .payload
                .message
                .body
                .l2
                .scroll_console_screen_buffer
                .fill
                .character
                .unicode_char
        }
    }

    /// The fill character of a narrow scroll request, the `Fill.Char.AsciiChar`
    /// arm.
    #[allow(unsafe_code)]
    pub fn scroll_fill_ascii(&self) -> u8 {
        // SAFETY: the header names the narrow arm, and the packet is zeroed then
        // filled by the driver.
        unsafe {
            self.packet
                .payload
                .message
                .body
                .l2
                .scroll_console_screen_buffer
                .fill
                .character
                .ascii_char
        }
    }

    /// The `WriteConsoleInput` body.
    #[allow(unsafe_code)]
    pub fn write_console_input(&self) -> ConsoleWriteConsoleInputMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.write_console_input }
    }

    /// The `WriteConsoleInput` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn write_console_input_mut(&mut self) -> &mut ConsoleWriteConsoleInputMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.write_console_input }
    }

    /// The `ReadConsoleOutputString` body.
    #[allow(unsafe_code)]
    pub fn read_console_output_string(&self) -> ConsoleReadConsoleOutputStringMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.read_console_output_string }
    }

    /// The `ReadConsoleOutputString` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn read_console_output_string_mut(&mut self) -> &mut ConsoleReadConsoleOutputStringMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.read_console_output_string }
    }

    /// The `WriteConsoleOutputString` body.
    #[allow(unsafe_code)]
    pub fn write_console_output_string(&self) -> ConsoleWriteConsoleOutputStringMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.write_console_output_string }
    }

    /// The `WriteConsoleOutputString` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn write_console_output_string_mut(&mut self) -> &mut ConsoleWriteConsoleOutputStringMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.write_console_output_string }
    }

    /// The `WriteConsoleOutput` body.
    #[allow(unsafe_code)]
    pub fn write_console_output(&self) -> ConsoleWriteConsoleOutputMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.write_console_output }
    }

    /// The `WriteConsoleOutput` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn write_console_output_mut(&mut self) -> &mut ConsoleWriteConsoleOutputMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.write_console_output }
    }

    /// The `ReadConsoleOutput` body.
    #[allow(unsafe_code)]
    pub fn read_console_output(&self) -> ConsoleReadConsoleOutputMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.read_console_output }
    }

    /// The `ReadConsoleOutput` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn read_console_output_mut(&mut self) -> &mut ConsoleReadConsoleOutputMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.read_console_output }
    }

    /// The `GetConsoleTitle` body.
    #[allow(unsafe_code)]
    pub fn get_console_title(&self) -> ConsoleGetTitleMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.get_console_title }
    }

    /// The `GetConsoleTitle` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_title_mut(&mut self) -> &mut ConsoleGetTitleMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.get_console_title }
    }

    /// The `SetConsoleTitle` body.
    #[allow(unsafe_code)]
    pub fn set_console_title(&self) -> ConsoleSetTitleMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.set_console_title }
    }

    /// The `SetConsoleTitle` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn set_console_title_mut(&mut self) -> &mut ConsoleSetTitleMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.set_console_title }
    }

    /// The `GenerateConsoleCtrlEvent` body.
    #[allow(unsafe_code)]
    pub fn generate_console_ctrl_event(&self) -> ConsoleCtrlEventMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l2.generate_console_ctrl_event }
    }

    /// The `GenerateConsoleCtrlEvent` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn generate_console_ctrl_event_mut(&mut self) -> &mut ConsoleCtrlEventMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l2.generate_console_ctrl_event }
    }

    /// The `GetConsoleFontSize` body.
    #[allow(unsafe_code)]
    pub fn get_console_font_size(&self) -> ConsoleGetFontSizeMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_font_size }
    }

    /// The `GetConsoleFontSize` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_font_size_mut(&mut self) -> &mut ConsoleGetFontSizeMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_font_size }
    }

    /// The `GetCurrentConsoleFont` body.
    #[allow(unsafe_code)]
    pub fn get_current_console_font(&self) -> ConsoleCurrentFontMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_current_console_font }
    }

    /// The `GetCurrentConsoleFont` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_current_console_font_mut(&mut self) -> &mut ConsoleCurrentFontMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_current_console_font }
    }

    /// The `AddConsoleAlias` body.
    #[allow(unsafe_code)]
    pub fn add_console_alias(&self) -> ConsoleAddAliasMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.add_console_alias_w }
    }

    /// The `AddConsoleAlias` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn add_console_alias_mut(&mut self) -> &mut ConsoleAddAliasMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.add_console_alias_w }
    }

    /// The `GetConsoleAlias` body.
    #[allow(unsafe_code)]
    pub fn get_console_alias(&self) -> ConsoleGetAliasMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_alias_w }
    }

    /// The `GetConsoleAlias` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_alias_mut(&mut self) -> &mut ConsoleGetAliasMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_alias_w }
    }

    /// The `GetConsoleAliasesLength` body.
    #[allow(unsafe_code)]
    pub fn get_console_aliases_length(&self) -> ConsoleGetAliasesLengthMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_aliases_length_w }
    }

    /// The `GetConsoleAliasesLength` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_aliases_length_mut(&mut self) -> &mut ConsoleGetAliasesLengthMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_aliases_length_w }
    }

    /// The `GetConsoleAliasExesLength` body.
    #[allow(unsafe_code)]
    pub fn get_console_alias_exes_length(&self) -> ConsoleGetAliasExesLengthMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_alias_exes_length_w }
    }

    /// The `GetConsoleAliasExesLength` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_alias_exes_length_mut(&mut self) -> &mut ConsoleGetAliasExesLengthMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_alias_exes_length_w }
    }

    /// The `GetConsoleAliases` body.
    #[allow(unsafe_code)]
    pub fn get_console_aliases(&self) -> ConsoleGetAliasesMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_aliases_w }
    }

    /// The `GetConsoleAliases` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_aliases_mut(&mut self) -> &mut ConsoleGetAliasesMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_aliases_w }
    }

    /// The `GetConsoleAliasExes` body.
    #[allow(unsafe_code)]
    pub fn get_console_alias_exes(&self) -> ConsoleGetAliasExesMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_alias_exes_w }
    }

    /// The `GetConsoleAliasExes` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_alias_exes_mut(&mut self) -> &mut ConsoleGetAliasExesMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_alias_exes_w }
    }

    /// The `ExpungeConsoleCommandHistory` body.
    #[allow(unsafe_code)]
    pub fn expunge_console_command_history(&self) -> ConsoleExpungeCommandHistoryMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.expunge_console_command_history_w }
    }

    /// The `ExpungeConsoleCommandHistory` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn expunge_console_command_history_mut(&mut self) -> &mut ConsoleExpungeCommandHistoryMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.expunge_console_command_history_w }
    }

    /// The `SetConsoleNumberOfCommands` body.
    #[allow(unsafe_code)]
    pub fn set_console_number_of_commands(&self) -> ConsoleSetNumberOfCommandsMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.set_console_number_of_commands_w }
    }

    /// The `SetConsoleNumberOfCommands` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn set_console_number_of_commands_mut(&mut self) -> &mut ConsoleSetNumberOfCommandsMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.set_console_number_of_commands_w }
    }

    /// The `GetConsoleCommandHistoryLength` body.
    #[allow(unsafe_code)]
    pub fn get_console_command_history_length(&self) -> ConsoleGetCommandHistoryLengthMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_command_history_length_w }
    }

    /// The `GetConsoleCommandHistoryLength` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_command_history_length_mut(&mut self) -> &mut ConsoleGetCommandHistoryLengthMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_command_history_length_w }
    }

    /// The `GetConsoleCommandHistory` body.
    #[allow(unsafe_code)]
    pub fn get_console_command_history(&self) -> ConsoleGetCommandHistoryMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_command_history_w }
    }

    /// The `GetConsoleCommandHistory` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_command_history_mut(&mut self) -> &mut ConsoleGetCommandHistoryMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_command_history_w }
    }

    /// The `SetConsoleDisplayMode` body.
    #[allow(unsafe_code)]
    pub fn set_console_display_mode(&self) -> ConsoleSetDisplayModeMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.set_console_display_mode }
    }

    /// The `SetConsoleDisplayMode` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn set_console_display_mode_mut(&mut self) -> &mut ConsoleSetDisplayModeMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.set_console_display_mode }
    }

    /// The `GetConsoleDisplayMode` body.
    #[allow(unsafe_code)]
    pub fn get_console_display_mode(&self) -> ConsoleGetDisplayModeMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_display_mode }
    }

    /// The `GetConsoleDisplayMode` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_display_mode_mut(&mut self) -> &mut ConsoleGetDisplayModeMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_display_mode }
    }

    /// The `GetConsoleHistory` body.
    #[allow(unsafe_code)]
    pub fn get_console_history(&self) -> ConsoleHistoryMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_history }
    }

    /// The `GetConsoleHistory` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_history_mut(&mut self) -> &mut ConsoleHistoryMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_history }
    }

    /// The `SetConsoleHistory` body.
    #[allow(unsafe_code)]
    pub fn set_console_history(&self) -> ConsoleHistoryMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.set_console_history }
    }

    /// The `SetConsoleHistory` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn set_console_history_mut(&mut self) -> &mut ConsoleHistoryMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.set_console_history }
    }

    /// The `GetConsoleProcessList` body.
    #[allow(unsafe_code)]
    pub fn get_console_process_list(&self) -> ConsoleGetConsoleProcessListMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_process_list }
    }

    /// The `GetConsoleProcessList` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_process_list_mut(&mut self) -> &mut ConsoleGetConsoleProcessListMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_process_list }
    }

    /// The `SetCurrentConsoleFont` body.
    #[allow(unsafe_code)]
    pub fn set_current_console_font(&self) -> ConsoleCurrentFontMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.set_current_console_font }
    }

    /// The `SetCurrentConsoleFont` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn set_current_console_font_mut(&mut self) -> &mut ConsoleCurrentFontMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.set_current_console_font }
    }

    /// The `GetConsoleMouseInfo` body.
    #[allow(unsafe_code)]
    pub fn get_console_mouse_info(&self) -> ConsoleGetMouseInfoMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_mouse_info }
    }

    /// The `GetConsoleMouseInfo` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_mouse_info_mut(&mut self) -> &mut ConsoleGetMouseInfoMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_mouse_info }
    }

    /// The `GetConsoleWindow` body.
    #[allow(unsafe_code)]
    pub fn get_console_window(&self) -> ConsoleGetConsoleWindowMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_window }
    }

    /// The `GetConsoleWindow` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_window_mut(&mut self) -> &mut ConsoleGetConsoleWindowMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_window }
    }

    /// The `GetConsoleSelectionInfo` body.
    #[allow(unsafe_code)]
    pub fn get_console_selection_info(&self) -> ConsoleGetSelectionInfoMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { self.packet.payload.message.body.l3.get_console_selection_info }
    }

    /// The `GetConsoleSelectionInfo` body, for tests to fill.
    #[allow(unsafe_code)]
    pub fn get_console_selection_info_mut(&mut self) -> &mut ConsoleGetSelectionInfoMsg {
        // SAFETY: as `screen_buffer_info`.
        unsafe { &mut self.packet.payload.message.body.l3.get_console_selection_info }
    }

    /// The reply payload, once `get_output_buffer` has allocated it.
    pub fn output_buffer(&self) -> Option<&[u8]> {
        self.output_buffer.as_deref()
    }

    /// `CompleteIo` through the device comm the message was created with.
    pub fn complete_io(&self) -> HResult {
        self.device_comm.complete_io(&self.complete)
    }

    /// `PutHandle`. Turns a server object into the number the driver carries.
    pub fn put_handle(&self, handle: *const c_void) -> usize {
        self.device_comm.put_handle(handle)
    }

    /// `GetObjectHandle`. The console object the request names, as a pointer the
    /// driver carried between messages.
    ///
    /// The pointer must be treated as borrowed for the message's lifetime; the
    /// handler that owns the object is what keeps it alive, exactly as upstream
    /// relies on the driver's reference.
    pub fn get_object_handle<Client>(&self) -> Option<NonNull<ConsoleHandleData<Client>>> {
        NonNull::new(self.device_comm.get_handle(self.packet.descriptor.object).cast())
    }

    /// `GetProcessHandle`. The client process the request names.
    #[cfg(all(windows, feature = "conhost"))]
    pub fn get_process_handle<Client>(&self) -> Option<NonNull<crate::process_handle::ConsoleProcessHandle<Client>>> {
        NonNull::new(self.device_comm.get_handle(self.packet.descriptor.process).cast())
    }

    /// `CreateObject`, the payload of a create request.
    #[allow(unsafe_code)]
    pub fn create_object(&self) -> CdCreateObjectInformation {
        // SAFETY: the create arm is the live one for a create request, and the
        // packet is zeroed at construction then filled by the driver.
        unsafe { self.packet.payload.create.create_object }
    }

    /// The create payload, for amending it.
    #[allow(unsafe_code)]
    pub fn create_object_mut(&mut self) -> &mut CdCreateObjectInformation {
        // SAFETY: as `create_object`.
        unsafe { &mut self.packet.payload.create.create_object }
    }

    /// `CreateScreenBuffer`, the rest of a new-output create request.
    #[allow(unsafe_code)]
    pub fn create_screen_buffer(&self) -> ConsoleCreateScreenBufferMsg {
        // SAFETY: the create arm is the live one for a create request.
        unsafe { self.packet.payload.create.create_screen_buffer }
    }

    /// `ReadMessageInput`. Reads `buffer.len()` bytes starting `offset` bytes
    /// into the request payload the client wrote.
    pub fn read_message_input(&self, offset: u32, buffer: &mut [u8]) -> HResult {
        let operation = CdIoOperation {
            identifier: self.packet.descriptor.identifier,
            buffer: CdIoBufferDescriptor {
                data: buffer.as_mut_ptr().cast::<c_void>(),
                size: buffer.len() as u32,
                // Upstream adds the two `ULONG`s and lets them wrap.
                offset: self.state.read_offset.wrapping_add(offset),
            },
        };
        self.device_comm.read_input(&operation)
    }

    /// `GetInputBuffer`. Reads the request payload (from the read position on)
    /// once and returns it; later calls return the same bytes.
    pub fn get_input_buffer(&mut self) -> Result<&[u8], HResult> {
        if self.input_buffer.is_none() {
            if self.state.read_offset > self.packet.descriptor.input_size {
                return Err(HResult::E_FAIL);
            }

            let size = (self.packet.descriptor.input_size - self.state.read_offset) as usize;
            let mut buffer = vec![0u8; size];
            let result = self.read_message_input(0, &mut buffer);
            if !result.is_success() {
                return Err(result);
            }

            self.input_buffer = Some(buffer);
            self.state.input_buffer_size = size as u32;
        }

        Ok(self.input_buffer.as_deref().unwrap_or_default())
    }

    /// `GetOutputBuffer`. Allocates the reply payload (from the write position
    /// on) zeroed, once, and returns it; later calls return the same buffer.
    pub fn get_output_buffer(&mut self) -> Result<&mut [u8], HResult> {
        if self.output_buffer.is_none() {
            if self.state.write_offset > self.packet.descriptor.output_size {
                return Err(HResult::E_FAIL);
            }

            let size = (self.packet.descriptor.output_size - self.state.write_offset) as usize;
            self.output_buffer = Some(vec![0u8; size]);
            self.state.output_buffer_size = size as u32;
        }

        Ok(self.output_buffer.as_deref_mut().unwrap_or_default())
    }

    /// `ReleaseMessageBuffers`. Drops the payloads, writing the reply first if
    /// the completion reports success.
    pub fn release_message_buffers(&mut self) {
        // `complete.write.data` is a raw pointer into `packet`. A message that
        // waited in a block was copied there, carrying the source's pointer;
        // rebuild it here, while the message sits at its final address, so the
        // completion sends this message's own body.
        if !self.complete.write.data.is_null() {
            // SAFETY: `packet` is a live C-layout packet; the body follows the
            // header. `self` does not move during this borrow.
            let payload = ptr::addr_of!(self.packet.payload) as *const u8;
            self.complete.write.data = payload
                .wrapping_add(size_of::<ConsoleMsgHeader>())
                .cast_mut()
                .cast::<c_void>();
        }

        if self.input_buffer.is_some() {
            self.input_buffer = None;
            self.state.input_buffer_size = 0;
        }

        let succeeded = self.reply_status().is_success();
        if let Some(buffer) = self.output_buffer.as_mut() {
            if succeeded {
                let operation = CdIoOperation {
                    identifier: self.packet.descriptor.identifier,
                    buffer: CdIoBufferDescriptor {
                        data: buffer.as_mut_ptr().cast::<c_void>(),
                        size: self.complete.io_status.information as u32,
                        offset: self.state.write_offset,
                    },
                };

                // Upstream ignores the failure: the server pipe can be closed
                // under us, and logging it only produced noise.
                let _ = self.device_comm.write_output(&operation);
            }

            self.output_buffer = None;
            self.state.output_buffer_size = 0;
        }
    }

    /// `SetReplyStatus`. Sets the status the completion reports.
    pub fn set_reply_status(&mut self, status: NtStatus) {
        self.complete.io_status.status = IoStatus { status: status.0 };
    }

    /// `SetReplyInformation`. Sets the completion's count — the reply length for
    /// a write.
    pub fn set_reply_information(&mut self, information: usize) {
        self.complete.io_status.information = information;
    }
}

/// The ported message's tests.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_device::{Operation, TestDevice};
    use core::mem::size_of;

    fn message_with_request(device: &Rc<TestDevice>, input_size: u32, output_size: u32) -> ApiMessage {
        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.input_size = input_size;
        message.packet.descriptor.output_size = output_size;
        message
    }
    #[test]
    fn a_new_message_is_zeroed_and_empty() {
        let device = Rc::new(TestDevice::default());
        let message = ApiMessage::new(device.clone());

        assert_eq!(message.state, ApiMessageState::default());
        assert_eq!(message.packet.descriptor, CdIoDescriptor::default());
        assert_eq!(message.packet.header(), ConsoleMsgHeader::default());
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
    }

    #[test]
    fn the_packet_keeps_the_c_tail_layout() {
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(size_of::<CdIoDescriptor>(), 40);
            assert_eq!(size_of::<ApiMessageBody>(), 96);
            assert_eq!(size_of::<ApiMessageRequest>(), 104);
            assert_eq!(size_of::<ApiMessagePayload>(), 104);
            assert_eq!(size_of::<ApiMessagePacket>(), 144);
            assert_eq!(core::mem::offset_of!(ApiMessagePacket, payload), 40);
        }
    }

    #[test]
    fn the_input_buffer_reads_what_the_request_left() {
        let device = Rc::new(TestDevice {
            fill: 0xab,
            ..TestDevice::default()
        });
        let mut message = message_with_request(&device, 32, 0);
        message.state.read_offset = 8;

        let input = message.get_input_buffer();
        let Ok(input) = input else {
            panic!("the request has a readable payload");
        };
        assert_eq!(input.len(), 24);
        assert!(input.iter().all(|&byte| byte == 0xab));
        assert_eq!(message.state.input_buffer_size, 24);

        assert_eq!(
            *device.reads.borrow(),
            vec![Operation {
                offset: 8,
                size: 24,
                data: vec![0xab; 24],
            }]
        );
    }

    #[test]
    fn the_input_buffer_is_read_once() {
        let device = Rc::new(TestDevice::default());
        let mut message = message_with_request(&device, 16, 0);

        let _ = message.get_input_buffer();
        let _ = message.get_input_buffer();

        assert_eq!(device.reads.borrow().len(), 1);
    }

    #[test]
    fn an_offset_past_the_request_is_a_failure() {
        let device = Rc::new(TestDevice::default());
        let mut message = message_with_request(&device, 16, 16);
        message.state.read_offset = 17;

        assert_eq!(message.get_input_buffer(), Err(HResult::E_FAIL));
        assert!(device.reads.borrow().is_empty());
    }

    #[test]
    fn the_output_buffer_is_sized_and_zeroed() {
        let device = Rc::new(TestDevice::default());
        let mut message = message_with_request(&device, 0, 16);
        message.state.write_offset = 4;

        let output = message.get_output_buffer();
        let Ok(output) = output else {
            panic!("the reply has room for a payload");
        };
        assert_eq!(output.len(), 12);
        assert!(output.iter().all(|&byte| byte == 0));
        assert_eq!(message.state.output_buffer_size, 12);
    }

    #[test]
    fn an_offset_past_the_reply_is_a_failure() {
        let device = Rc::new(TestDevice::default());
        let mut message = message_with_request(&device, 0, 16);
        message.state.write_offset = 17;

        assert_eq!(message.get_output_buffer(), Err(HResult::E_FAIL));
    }

    #[test]
    fn releasing_a_successful_reply_writes_it() {
        let device = Rc::new(TestDevice::default());
        let mut message = message_with_request(&device, 0, 16);
        message.state.write_offset = 4;

        let Ok(output) = message.get_output_buffer() else {
            panic!("the reply has room for a payload");
        };
        output[..5].copy_from_slice(b"hello");
        message.set_reply_status(NtStatus::SUCCESS);
        message.set_reply_information(5);
        message.release_message_buffers();

        assert_eq!(
            *device.writes.borrow(),
            vec![Operation {
                offset: 4,
                size: 5,
                data: b"hello".to_vec(),
            }]
        );
        assert_eq!(message.state.output_buffer_size, 0);
    }

    #[test]
    fn releasing_a_failed_reply_writes_nothing() {
        let device = Rc::new(TestDevice::default());
        let mut message = message_with_request(&device, 0, 16);

        let _ = message.get_output_buffer();
        message.set_reply_status(NtStatus::ILLEGAL_FUNCTION);
        message.release_message_buffers();

        assert!(device.writes.borrow().is_empty());
        assert_eq!(message.state.output_buffer_size, 0);
    }

    #[test]
    fn releasing_forgets_the_input_buffer() {
        let device = Rc::new(TestDevice::default());
        let mut message = message_with_request(&device, 8, 0);

        let _ = message.get_input_buffer();
        message.release_message_buffers();

        assert_eq!(message.state.input_buffer_size, 0);
        let _ = message.get_input_buffer();
        assert_eq!(device.reads.borrow().len(), 2);
    }

    #[test]
    fn reading_an_offset_starts_from_the_read_position() {
        let device = Rc::new(TestDevice::default());
        let mut message = message_with_request(&device, 0, 0);
        message.state.read_offset = 12;

        let mut buffer = [0u8; 4];
        assert_eq!(message.read_message_input(3, &mut buffer), HResult::S_OK);

        assert_eq!(device.reads.borrow()[0].offset, 15);
        assert_eq!(device.reads.borrow()[0].size, 4);
    }

    #[test]
    fn the_reply_status_and_information_are_set() {
        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device.clone());

        message.set_reply_status(NtStatus::BUFFER_TOO_SMALL);
        message.set_reply_information(0x1234);

        assert_eq!(message.reply_status(), NtStatus::BUFFER_TOO_SMALL);
        assert_eq!(message.complete.io_status.information, 0x1234);
    }

    #[test]
    fn a_clone_owns_its_buffers() {
        let device = Rc::new(TestDevice::default());
        let mut message = message_with_request(&device, 8, 8);

        let _ = message.get_input_buffer();
        let mut clone = message.clone();
        message.release_message_buffers();

        assert_eq!(clone.state.input_buffer_size, 8);
        assert!(matches!(clone.get_input_buffer(), Ok(bytes) if bytes.len() == 8));
    }

    #[test]
    fn the_object_handle_round_trips_through_the_device() {
        let device = Rc::new(TestDevice::default());
        let handle: ConsoleHandleData<()> = ConsoleHandleData::new(0, 0);
        let raw = handle.into_raw();
        let id = device.put_handle(raw.cast());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.object = id;

        let Some(pointer) = message.get_object_handle::<()>() else {
            panic!("the descriptor names a handle");
        };
        assert_eq!(pointer.as_ptr(), raw);

        // SAFETY: the pointer came from `into_raw` and is reclaimed once here.
        drop(unsafe { ConsoleHandleData::from_raw(pointer.as_ptr()) });
    }

    #[test]
    fn an_unset_object_handle_is_none() {
        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.object = 0;

        assert!(message.get_object_handle::<()>().is_none());
    }

    #[test]
    fn the_create_payload_is_read_and_written() {
        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.create_object_mut().object_type = crate::console_abi::condrv::CD_IO_OBJECT_TYPE_GENERIC;

        assert_eq!(
            message.create_object().object_type,
            crate::console_abi::condrv::CD_IO_OBJECT_TYPE_GENERIC
        );
        assert_eq!(message.create_screen_buffer(), ConsoleCreateScreenBufferMsg::default());
    }

    #[cfg(all(windows, feature = "conhost"))]
    #[test]
    fn the_process_handle_round_trips_through_the_device() {
        use crate::process_handle::ConsoleProcessHandle;

        let device = Rc::new(TestDevice::default());
        let process: ConsoleProcessHandle<()> = ConsoleProcessHandle::new(u32::MAX, 1, 1);
        let raw = Box::into_raw(Box::new(process));
        let id = device.put_handle(raw.cast());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.process = id;

        let Some(pointer) = message.get_process_handle::<()>() else {
            panic!("the descriptor names a process");
        };
        assert_eq!(pointer.as_ptr(), raw);

        // SAFETY: the box was leaked into the device and is reclaimed once here.
        drop(unsafe { Box::from_raw(pointer.as_ptr()) });
    }
}
