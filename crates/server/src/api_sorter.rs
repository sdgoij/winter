//! `ApiSorter` — validates a console API request and dispatches it.
//!
//! Ported from `src/server/ApiSorter.h` and `ApiSorter.cpp`. Upstream's tables
//! hold pointers to `ApiDispatchers::Server*` routines; those routines are a
//! later module, so the table names each routine with [`ConsoleApiRoutine`] and
//! the call goes through the [`ApiRoutines`] boundary. Everything else — the
//! three layers, their required sizes, the bounds checks and the status
//! conversion — is the upstream logic.

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;

use types::{HResult, NtStatus};

use crate::api_message::{ApiMessage, ApiMessageBody};
use crate::console_abi::conmsgl1::{
    ConsoleGetConsoleInputMsg, ConsoleGetNumberOfInputEventsMsg, ConsoleGetcpMsg, ConsoleLangIdMsg,
    ConsoleMapBitmapMsg, ConsoleModeMsg, ConsoleMsgHeader, ConsoleReadConsoleMsg, ConsoleWriteConsoleMsg,
};
use crate::console_abi::conmsgl2::{
    ConsoleCtrlEventMsg, ConsoleFillConsoleOutputMsg, ConsoleGetCursorInfoMsg, ConsoleGetLargestWindowSizeMsg,
    ConsoleGetTitleMsg, ConsoleReadConsoleOutputMsg, ConsoleReadConsoleOutputStringMsg, ConsoleScreenBufferInfoMsg,
    ConsoleScrollScreenBufferMsg, ConsoleSetCursorInfoMsg, ConsoleSetCursorPositionMsg, ConsoleSetScreenBufferSizeMsg,
    ConsoleSetTextAttributeMsg, ConsoleSetTitleMsg, ConsoleSetWindowInfoMsg, ConsoleSetcpMsg,
    ConsoleWriteConsoleInputMsg, ConsoleWriteConsoleOutputMsg, ConsoleWriteConsoleOutputStringMsg,
};
use crate::console_abi::conmsgl3::{
    ConsoleAddAliasMsg, ConsoleCharTypeMsg, ConsoleCurrentFontMsg, ConsoleCursorModeMsg,
    ConsoleExpungeCommandHistoryMsg, ConsoleGetAliasExesLengthMsg, ConsoleGetAliasExesMsg, ConsoleGetAliasMsg,
    ConsoleGetAliasesLengthMsg, ConsoleGetAliasesMsg, ConsoleGetCommandHistoryLengthMsg, ConsoleGetCommandHistoryMsg,
    ConsoleGetConsoleProcessListMsg, ConsoleGetConsoleWindowMsg, ConsoleGetDisplayModeMsg, ConsoleGetFontInfoMsg,
    ConsoleGetFontSizeMsg, ConsoleGetHardwareStateMsg, ConsoleGetKeyboardLayoutNameMsg, ConsoleGetMouseInfoMsg,
    ConsoleGetNumberOfFontsMsg, ConsoleGetSelectionInfoMsg, ConsoleHistoryMsg, ConsoleInvalidateRectMsg,
    ConsoleLocalEudcMsg, ConsoleMenuControlMsg, ConsoleNlsModeMsg, ConsoleRegisterOs2Msg, ConsoleRegisterVdmMsg,
    ConsoleSetCursorMsg, ConsoleSetDisplayModeMsg, ConsoleSetFontMsg, ConsoleSetHardwareStateMsg, ConsoleSetIconMsg,
    ConsoleSetKeyShortcutsMsg, ConsoleSetMenuCloseMsg, ConsoleSetNumberOfCommandsMsg, ConsoleSetOs2OemFormatMsg,
    ConsoleSetPaletteMsg, ConsoleShowCursorMsg, ConsoleVdmMsg,
};

/// `API_NUMBER_GETCONSOLEINPUT`, a request whose reply can pend.
pub const API_NUMBER_GETCONSOLEINPUT: u32 = 0x0100_0004;
/// `API_NUMBER_READCONSOLE`, a request whose reply can pend.
pub const API_NUMBER_READCONSOLE: u32 = 0x0100_0005;
/// `API_NUMBER_WRITECONSOLE`, a request whose reply can pend.
pub const API_NUMBER_WRITECONSOLE: u32 = 0x0100_0006;

/// One upstream `ApiDispatchers::Server*` routine.
#[allow(
    clippy::enum_variant_names,
    reason = "the variants are the upstream `ApiDispatchers::Server*` names"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleApiRoutine {
    /// `ServerGetConsoleCP`.
    ServerGetConsoleCp,
    /// `ServerGetConsoleMode`.
    ServerGetConsoleMode,
    /// `ServerSetConsoleMode`.
    ServerSetConsoleMode,
    /// `ServerGetNumberOfInputEvents`.
    ServerGetNumberOfInputEvents,
    /// `ServerGetConsoleInput`.
    ServerGetConsoleInput,
    /// `ServerReadConsole`.
    ServerReadConsole,
    /// `ServerWriteConsole`.
    ServerWriteConsole,
    /// `ServerGetConsoleLangId`.
    ServerGetConsoleLangId,
    /// `ServerFillConsoleOutput`.
    ServerFillConsoleOutput,
    /// `ServerGenerateConsoleCtrlEvent`.
    ServerGenerateConsoleCtrlEvent,
    /// `ServerSetConsoleActiveScreenBuffer`.
    ServerSetConsoleActiveScreenBuffer,
    /// `ServerFlushConsoleInputBuffer`.
    ServerFlushConsoleInputBuffer,
    /// `ServerSetConsoleCP`.
    ServerSetConsoleCp,
    /// `ServerGetConsoleCursorInfo`.
    ServerGetConsoleCursorInfo,
    /// `ServerSetConsoleCursorInfo`.
    ServerSetConsoleCursorInfo,
    /// `ServerGetConsoleScreenBufferInfo`.
    ServerGetConsoleScreenBufferInfo,
    /// `ServerSetConsoleScreenBufferInfo`.
    ServerSetConsoleScreenBufferInfo,
    /// `ServerSetConsoleScreenBufferSize`.
    ServerSetConsoleScreenBufferSize,
    /// `ServerSetConsoleCursorPosition`.
    ServerSetConsoleCursorPosition,
    /// `ServerGetLargestConsoleWindowSize`.
    ServerGetLargestConsoleWindowSize,
    /// `ServerScrollConsoleScreenBuffer`.
    ServerScrollConsoleScreenBuffer,
    /// `ServerSetConsoleTextAttribute`.
    ServerSetConsoleTextAttribute,
    /// `ServerSetConsoleWindowInfo`.
    ServerSetConsoleWindowInfo,
    /// `ServerReadConsoleOutputString`.
    ServerReadConsoleOutputString,
    /// `ServerWriteConsoleInput`.
    ServerWriteConsoleInput,
    /// `ServerWriteConsoleOutput`.
    ServerWriteConsoleOutput,
    /// `ServerWriteConsoleOutputString`.
    ServerWriteConsoleOutputString,
    /// `ServerReadConsoleOutput`.
    ServerReadConsoleOutput,
    /// `ServerGetConsoleTitle`.
    ServerGetConsoleTitle,
    /// `ServerSetConsoleTitle`.
    ServerSetConsoleTitle,
    /// `ServerGetConsoleMouseInfo`.
    ServerGetConsoleMouseInfo,
    /// `ServerGetConsoleFontSize`.
    ServerGetConsoleFontSize,
    /// `ServerGetConsoleCurrentFont`.
    ServerGetConsoleCurrentFont,
    /// `ServerSetConsoleDisplayMode`.
    ServerSetConsoleDisplayMode,
    /// `ServerGetConsoleDisplayMode`.
    ServerGetConsoleDisplayMode,
    /// `ServerAddConsoleAlias`.
    ServerAddConsoleAlias,
    /// `ServerGetConsoleAlias`.
    ServerGetConsoleAlias,
    /// `ServerGetConsoleAliasesLength`.
    ServerGetConsoleAliasesLength,
    /// `ServerGetConsoleAliasExesLength`.
    ServerGetConsoleAliasExesLength,
    /// `ServerGetConsoleAliases`.
    ServerGetConsoleAliases,
    /// `ServerGetConsoleAliasExes`.
    ServerGetConsoleAliasExes,
    /// `ServerExpungeConsoleCommandHistory`.
    ServerExpungeConsoleCommandHistory,
    /// `ServerSetConsoleNumberOfCommands`.
    ServerSetConsoleNumberOfCommands,
    /// `ServerGetConsoleCommandHistoryLength`.
    ServerGetConsoleCommandHistoryLength,
    /// `ServerGetConsoleCommandHistory`.
    ServerGetConsoleCommandHistory,
    /// `ServerGetConsoleWindow`.
    ServerGetConsoleWindow,
    /// `ServerGetConsoleSelectionInfo`.
    ServerGetConsoleSelectionInfo,
    /// `ServerGetConsoleProcessList`.
    ServerGetConsoleProcessList,
    /// `ServerGetConsoleHistory`.
    ServerGetConsoleHistory,
    /// `ServerSetConsoleHistory`.
    ServerSetConsoleHistory,
    /// `ServerSetConsoleCurrentFont`.
    ServerSetConsoleCurrentFont,
    /// `ServerDeprecatedApi`, which every retired request reaches.
    ServerDeprecatedApi,
}

/// One row of a layer table, `CONSOLE_API_DESCRIPTOR`.
#[derive(Debug, Clone, Copy)]
pub struct ApiDescriptor {
    /// The routine the request reaches.
    pub routine: ConsoleApiRoutine,
    /// The smallest request body the routine accepts, `sizeof(Struct)`.
    pub required_size: usize,
    /// The name upstream writes in a trace, `TraceName`.
    pub trace_name: &'static str,
}

/// `CONSOLE_API_STRUCT(Routine, Struct, TraceName)`.
const fn api(routine: ConsoleApiRoutine, required_size: usize, trace_name: &'static str) -> ApiDescriptor {
    ApiDescriptor {
        routine,
        required_size,
        trace_name,
    }
}

/// `CONSOLE_API_NO_PARAMETER(Routine, TraceName)`.
const fn no_parameter(routine: ConsoleApiRoutine, trace_name: &'static str) -> ApiDescriptor {
    api(routine, 0, trace_name)
}

/// `CONSOLE_API_DEPRECATED(Struct)`.
const fn deprecated(required_size: usize) -> ApiDescriptor {
    api(ConsoleApiRoutine::ServerDeprecatedApi, required_size, "Deprecated")
}

/// `CONSOLE_API_DEPRECATED_NO_PARAM()`.
const fn deprecated_no_parameter() -> ApiDescriptor {
    no_parameter(ConsoleApiRoutine::ServerDeprecatedApi, "Deprecated")
}

/// `ConsoleApiLayer1`.
static LAYER1: [ApiDescriptor; 10] = [
    api(
        ConsoleApiRoutine::ServerGetConsoleCp,
        size_of::<ConsoleGetcpMsg>(),
        "GetConsoleCP",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleMode,
        size_of::<ConsoleModeMsg>(),
        "GetConsoleMode",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleMode,
        size_of::<ConsoleModeMsg>(),
        "SetConsoleMode",
    ),
    api(
        ConsoleApiRoutine::ServerGetNumberOfInputEvents,
        size_of::<ConsoleGetNumberOfInputEventsMsg>(),
        "GetNumberOfConsoleInputEvents",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleInput,
        size_of::<ConsoleGetConsoleInputMsg>(),
        "GetConsoleInput",
    ),
    api(
        ConsoleApiRoutine::ServerReadConsole,
        size_of::<ConsoleReadConsoleMsg>(),
        "ReadConsole",
    ),
    api(
        ConsoleApiRoutine::ServerWriteConsole,
        size_of::<ConsoleWriteConsoleMsg>(),
        "WriteConsole",
    ),
    deprecated_no_parameter(),
    api(
        ConsoleApiRoutine::ServerGetConsoleLangId,
        size_of::<ConsoleLangIdMsg>(),
        "GetConsoleLangId",
    ),
    deprecated(size_of::<ConsoleMapBitmapMsg>()),
];

/// `ConsoleApiLayer2`.
static LAYER2: [ApiDescriptor; 22] = [
    api(
        ConsoleApiRoutine::ServerFillConsoleOutput,
        size_of::<ConsoleFillConsoleOutputMsg>(),
        "FillConsoleOutput",
    ),
    api(
        ConsoleApiRoutine::ServerGenerateConsoleCtrlEvent,
        size_of::<ConsoleCtrlEventMsg>(),
        "GenerateConsoleCtrlEvent",
    ),
    no_parameter(
        ConsoleApiRoutine::ServerSetConsoleActiveScreenBuffer,
        "SetConsoleActiveScreenBuffer",
    ),
    no_parameter(
        ConsoleApiRoutine::ServerFlushConsoleInputBuffer,
        "FlushConsoleInputBuffer",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleCp,
        size_of::<ConsoleSetcpMsg>(),
        "SetConsoleCP",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleCursorInfo,
        size_of::<ConsoleGetCursorInfoMsg>(),
        "GetConsoleCursorInfo",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleCursorInfo,
        size_of::<ConsoleSetCursorInfoMsg>(),
        "SetConsoleCursorInfo",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleScreenBufferInfo,
        size_of::<ConsoleScreenBufferInfoMsg>(),
        "GetConsoleScreenBufferInfo",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleScreenBufferInfo,
        size_of::<ConsoleScreenBufferInfoMsg>(),
        "SetConsoleScreenBufferInfo",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleScreenBufferSize,
        size_of::<ConsoleSetScreenBufferSizeMsg>(),
        "SetConsoleScreenBufferSize",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleCursorPosition,
        size_of::<ConsoleSetCursorPositionMsg>(),
        "SetConsoleCursorPosition",
    ),
    api(
        ConsoleApiRoutine::ServerGetLargestConsoleWindowSize,
        size_of::<ConsoleGetLargestWindowSizeMsg>(),
        "GetLargestConsoleWindowSize",
    ),
    api(
        ConsoleApiRoutine::ServerScrollConsoleScreenBuffer,
        size_of::<ConsoleScrollScreenBufferMsg>(),
        "ScrollConsoleScreenBuffer",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleTextAttribute,
        size_of::<ConsoleSetTextAttributeMsg>(),
        "SetConsoleTextAttribute",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleWindowInfo,
        size_of::<ConsoleSetWindowInfoMsg>(),
        "SetConsoleWindowInfo",
    ),
    api(
        ConsoleApiRoutine::ServerReadConsoleOutputString,
        size_of::<ConsoleReadConsoleOutputStringMsg>(),
        "ReadConsoleOutputString",
    ),
    api(
        ConsoleApiRoutine::ServerWriteConsoleInput,
        size_of::<ConsoleWriteConsoleInputMsg>(),
        "WriteConsoleInput",
    ),
    api(
        ConsoleApiRoutine::ServerWriteConsoleOutput,
        size_of::<ConsoleWriteConsoleOutputMsg>(),
        "WriteConsoleOutput",
    ),
    api(
        ConsoleApiRoutine::ServerWriteConsoleOutputString,
        size_of::<ConsoleWriteConsoleOutputStringMsg>(),
        "WriteConsoleOutputString",
    ),
    api(
        ConsoleApiRoutine::ServerReadConsoleOutput,
        size_of::<ConsoleReadConsoleOutputMsg>(),
        "ReadConsoleOutput",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleTitle,
        size_of::<ConsoleGetTitleMsg>(),
        "GetConsoleTitle",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleTitle,
        size_of::<ConsoleSetTitleMsg>(),
        "SetConsoleTitle",
    ),
];

/// `ConsoleApiLayer3`.
static LAYER3: [ApiDescriptor; 45] = [
    deprecated(size_of::<ConsoleGetNumberOfFontsMsg>()),
    api(
        ConsoleApiRoutine::ServerGetConsoleMouseInfo,
        size_of::<ConsoleGetMouseInfoMsg>(),
        "GetNumberOfConsoleMouseButtons",
    ),
    deprecated(size_of::<ConsoleGetFontInfoMsg>()),
    api(
        ConsoleApiRoutine::ServerGetConsoleFontSize,
        size_of::<ConsoleGetFontSizeMsg>(),
        "GetConsoleFontSize",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleCurrentFont,
        size_of::<ConsoleCurrentFontMsg>(),
        "GetCurrentConsoleFont",
    ),
    deprecated(size_of::<ConsoleSetFontMsg>()),
    deprecated(size_of::<ConsoleSetIconMsg>()),
    deprecated(size_of::<ConsoleInvalidateRectMsg>()),
    deprecated(size_of::<ConsoleVdmMsg>()),
    deprecated(size_of::<ConsoleSetCursorMsg>()),
    deprecated(size_of::<ConsoleShowCursorMsg>()),
    deprecated(size_of::<ConsoleMenuControlMsg>()),
    deprecated(size_of::<ConsoleSetPaletteMsg>()),
    api(
        ConsoleApiRoutine::ServerSetConsoleDisplayMode,
        size_of::<ConsoleSetDisplayModeMsg>(),
        "SetConsoleDisplayMode",
    ),
    deprecated(size_of::<ConsoleRegisterVdmMsg>()),
    deprecated(size_of::<ConsoleGetHardwareStateMsg>()),
    deprecated(size_of::<ConsoleSetHardwareStateMsg>()),
    api(
        ConsoleApiRoutine::ServerGetConsoleDisplayMode,
        size_of::<ConsoleGetDisplayModeMsg>(),
        "GetConsoleDisplayMode",
    ),
    api(
        ConsoleApiRoutine::ServerAddConsoleAlias,
        size_of::<ConsoleAddAliasMsg>(),
        "AddConsoleAlias",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleAlias,
        size_of::<ConsoleGetAliasMsg>(),
        "GetConsoleAlias",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleAliasesLength,
        size_of::<ConsoleGetAliasesLengthMsg>(),
        "GetConsoleAliasesLength",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleAliasExesLength,
        size_of::<ConsoleGetAliasExesLengthMsg>(),
        "GetConsoleAliasExesLength",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleAliases,
        size_of::<ConsoleGetAliasesMsg>(),
        "GetConsoleAliases",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleAliasExes,
        size_of::<ConsoleGetAliasExesMsg>(),
        "GetConsoleAliasExes",
    ),
    api(
        ConsoleApiRoutine::ServerExpungeConsoleCommandHistory,
        size_of::<ConsoleExpungeCommandHistoryMsg>(),
        "ExpungeConsoleCommandHistory",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleNumberOfCommands,
        size_of::<ConsoleSetNumberOfCommandsMsg>(),
        "SetConsoleNumberOfCommands",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleCommandHistoryLength,
        size_of::<ConsoleGetCommandHistoryLengthMsg>(),
        "GetConsoleCommandHistoryLength",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleCommandHistory,
        size_of::<ConsoleGetCommandHistoryMsg>(),
        "GetConsoleCommandHistory",
    ),
    deprecated(size_of::<ConsoleSetKeyShortcutsMsg>()),
    deprecated(size_of::<ConsoleSetMenuCloseMsg>()),
    deprecated(size_of::<ConsoleGetKeyboardLayoutNameMsg>()),
    api(
        ConsoleApiRoutine::ServerGetConsoleWindow,
        size_of::<ConsoleGetConsoleWindowMsg>(),
        "GetConsoleWindow",
    ),
    deprecated(size_of::<ConsoleCharTypeMsg>()),
    deprecated(size_of::<ConsoleLocalEudcMsg>()),
    deprecated(size_of::<ConsoleCursorModeMsg>()),
    deprecated(size_of::<ConsoleCursorModeMsg>()),
    deprecated(size_of::<ConsoleRegisterOs2Msg>()),
    deprecated(size_of::<ConsoleSetOs2OemFormatMsg>()),
    deprecated(size_of::<ConsoleNlsModeMsg>()),
    deprecated(size_of::<ConsoleNlsModeMsg>()),
    api(
        ConsoleApiRoutine::ServerGetConsoleSelectionInfo,
        size_of::<ConsoleGetSelectionInfoMsg>(),
        "GetConsoleSelectionInfo",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleProcessList,
        size_of::<ConsoleGetConsoleProcessListMsg>(),
        "GetConsoleProcessList",
    ),
    api(
        ConsoleApiRoutine::ServerGetConsoleHistory,
        size_of::<ConsoleHistoryMsg>(),
        "GetConsoleHistory",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleHistory,
        size_of::<ConsoleHistoryMsg>(),
        "SetConsoleHistory",
    ),
    api(
        ConsoleApiRoutine::ServerSetConsoleCurrentFont,
        size_of::<ConsoleCurrentFontMsg>(),
        "SetConsoleCurrentFont",
    ),
];

/// `ConsoleApiLayerTable`.
static LAYER_TABLE: [&[ApiDescriptor]; 3] = [&LAYER1, &LAYER2, &LAYER3];

/// The routines the sorter dispatches to, upstream's `ApiDispatchers`.
///
/// [`crate::api_table::ApiTable`] is the concrete table that maps each entry to
/// its ported `server_*` function.
pub trait ApiRoutines {
    /// Calls one routine, returning its `HRESULT` and whether the reply will
    /// pend, upstream's `ReplyPending`.
    fn call(&mut self, routine: ConsoleApiRoutine, message: &mut ApiMessage) -> (HResult, bool);
}

/// The reply body's address, upstream's `&Message->u`.
fn reply_body_pointer(message: &mut ApiMessage) -> *mut c_void {
    let payload = ptr::addr_of_mut!(message.packet.payload) as *mut u8;
    payload.wrapping_add(size_of::<ConsoleMsgHeader>()).cast::<c_void>()
}

/// `ApiSorter`, the request validation and dispatch.
pub struct ApiSorter;

impl ApiSorter {
    /// `ConsoleDispatchRequest`. Validates the request, dispatches it, and
    /// returns the message when it may be completed inline. `None` means the
    /// routine will complete it later.
    pub fn console_dispatch_request<'message>(
        routines: &mut dyn ApiRoutines,
        message: &'message mut ApiMessage,
    ) -> Option<&'message mut ApiMessage> {
        let header = message.header();
        let layer_number = (header.api_number >> 24).wrapping_sub(1);
        let api_number = header.api_number & 0x00ff_ffff;

        let descriptor = LAYER_TABLE
            .get(layer_number as usize)
            .and_then(|layer| layer.get(api_number as usize));
        let Some(descriptor) = descriptor else {
            message.set_reply_status(NtStatus::ILLEGAL_FUNCTION);
            return Some(message);
        };

        let header_size = size_of::<ConsoleMsgHeader>() as u32;
        let input_size = message.packet.descriptor.input_size;
        let descriptor_size = header.api_descriptor_size;
        if input_size < header_size
            || descriptor_size as usize > size_of::<ApiMessageBody>()
            || descriptor_size > input_size - header_size
            || (descriptor_size as usize) < descriptor.required_size
        {
            message.set_reply_status(NtStatus::ILLEGAL_FUNCTION);
            return Some(message);
        }

        message.complete.write.data = reply_body_pointer(message);
        message.complete.write.size = descriptor_size;
        message.state.write_offset = descriptor_size;
        message.state.read_offset = descriptor_size + header_size;

        let (result, reply_pending) = routines.call(descriptor.routine, message);

        if reply_pending {
            return None;
        }

        // Only `STATUS_BUFFER_TOO_SMALL` reaches the client as an NTSTATUS; the
        // alias API depends on the exact code. Everything else converts from
        // the routine's HRESULT.
        let status = if result.0 == NtStatus::BUFFER_TOO_SMALL.0 {
            NtStatus(result.0)
        } else {
            NtStatus::from_hresult(result)
        };
        message.set_reply_status(status);
        Some(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console_abi::conmsgl1::ConsoleApiNumberL1;
    use crate::console_abi::conmsgl2::ConsoleApiNumberL2;
    use crate::console_abi::conmsgl3::ConsoleApiNumberL3;
    use crate::test_device::TestDevice;
    use std::rc::Rc;

    #[derive(Default)]
    struct RecordingRoutines {
        calls: Vec<ConsoleApiRoutine>,
        result: HResult,
        pending: bool,
    }

    impl ApiRoutines for RecordingRoutines {
        fn call(&mut self, routine: ConsoleApiRoutine, _: &mut ApiMessage) -> (HResult, bool) {
            self.calls.push(routine);
            (self.result, self.pending)
        }
    }

    fn request(device: &Rc<TestDevice>, api_number: u32, descriptor_size: u32, input_size: u32) -> ApiMessage {
        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.input_size = input_size;
        message.header_mut().api_number = api_number;
        message.header_mut().api_descriptor_size = descriptor_size;
        message
    }

    #[test]
    fn the_layers_have_the_upstream_lengths() {
        assert_eq!(LAYER1.len(), 10);
        assert_eq!(LAYER2.len(), 22);
        assert_eq!(LAYER3.len(), 45);
    }

    #[test]
    fn the_rows_name_the_upstream_routines_and_sizes() {
        assert_eq!(LAYER1[5].routine, ConsoleApiRoutine::ServerReadConsole);
        assert_eq!(LAYER1[5].required_size, size_of::<ConsoleReadConsoleMsg>());
        assert_eq!(LAYER1[5].trace_name, "ReadConsole");

        assert_eq!(LAYER2[2].routine, ConsoleApiRoutine::ServerSetConsoleActiveScreenBuffer);
        assert_eq!(LAYER2[2].required_size, 0);

        assert_eq!(LAYER2[21].routine, ConsoleApiRoutine::ServerSetConsoleTitle);
        assert_eq!(LAYER2[21].required_size, 1);

        assert_eq!(LAYER3[0].routine, ConsoleApiRoutine::ServerDeprecatedApi);

        assert_eq!(LAYER3[44].routine, ConsoleApiRoutine::ServerSetConsoleCurrentFont);
        assert_eq!(LAYER3[44].required_size, size_of::<ConsoleCurrentFontMsg>());
    }

    #[test]
    fn a_valid_request_dispatches_and_positions_the_reply() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines::default();
        let mut message = request(
            &device,
            ConsoleApiNumberL1::GET_CP.0,
            size_of::<ConsoleGetcpMsg>() as u32,
            size_of::<ConsoleMsgHeader>() as u32 + size_of::<ConsoleGetcpMsg>() as u32,
        );

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_some());
        assert_eq!(routines.calls, vec![ConsoleApiRoutine::ServerGetConsoleCp]);
        assert_eq!(message.state.write_offset, size_of::<ConsoleGetcpMsg>() as u32);
        assert_eq!(
            message.state.read_offset,
            size_of::<ConsoleMsgHeader>() as u32 + size_of::<ConsoleGetcpMsg>() as u32
        );
        assert_eq!(message.complete.write.size, size_of::<ConsoleGetcpMsg>() as u32);
        assert!(!message.complete.write.data.is_null());
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
    }

    #[test]
    fn a_pending_routine_defers_the_completion() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines {
            pending: true,
            ..RecordingRoutines::default()
        };
        let mut message = request(
            &device,
            API_NUMBER_GETCONSOLEINPUT,
            size_of::<ConsoleGetConsoleInputMsg>() as u32,
            size_of::<ConsoleMsgHeader>() as u32 + size_of::<ConsoleGetConsoleInputMsg>() as u32,
        );

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_none());
        assert_eq!(routines.calls, vec![ConsoleApiRoutine::ServerGetConsoleInput]);
    }

    #[test]
    fn a_zero_layer_is_an_illegal_function() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines::default();
        let mut message = request(&device, 0, 0, 0);

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::ILLEGAL_FUNCTION);
        assert!(routines.calls.is_empty());
    }

    #[test]
    fn a_layer_past_the_table_is_an_illegal_function() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines::default();
        let mut message = request(&device, 0x0400_0000, 0, 8);

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::ILLEGAL_FUNCTION);
        assert!(routines.calls.is_empty());
    }

    #[test]
    fn an_index_past_the_layer_is_an_illegal_function() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines::default();
        let mut message = request(&device, 0x0100_000a, 0, 8);

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::ILLEGAL_FUNCTION);
        assert!(routines.calls.is_empty());
    }

    #[test]
    fn a_request_shorter_than_the_header_is_an_illegal_function() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines::default();
        let mut message = request(&device, ConsoleApiNumberL1::GET_CP.0, 0, 7);

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::ILLEGAL_FUNCTION);
        assert!(routines.calls.is_empty());
    }

    #[test]
    fn a_descriptor_larger_than_the_body_is_an_illegal_function() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines::default();
        let body_size = size_of::<ApiMessageBody>() as u32;
        let mut message = request(
            &device,
            ConsoleApiNumberL1::GET_CP.0,
            body_size + 1,
            size_of::<ConsoleMsgHeader>() as u32 + body_size + 1,
        );

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::ILLEGAL_FUNCTION);
        assert!(routines.calls.is_empty());
    }

    #[test]
    fn a_descriptor_past_the_input_is_an_illegal_function() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines::default();
        let header_size = size_of::<ConsoleMsgHeader>() as u32;
        let mut message = request(&device, ConsoleApiNumberL1::GET_CP.0, 12, header_size + 8);

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::ILLEGAL_FUNCTION);
        assert!(routines.calls.is_empty());
    }

    #[test]
    fn a_descriptor_smaller_than_the_required_size_is_an_illegal_function() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines::default();
        let header_size = size_of::<ConsoleMsgHeader>() as u32;
        // SetConsoleTitle needs one byte; the client sent none.
        let mut message = request(&device, ConsoleApiNumberL2::SET_TITLE.0, 0, header_size);

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::ILLEGAL_FUNCTION);
        assert!(routines.calls.is_empty());
    }

    #[test]
    fn a_deprecated_request_reaches_the_deprecated_routine() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines::default();
        let header_size = size_of::<ConsoleMsgHeader>() as u32;
        let mut message = request(
            &device,
            ConsoleApiNumberL3::GET_NUMBER_OF_FONTS.0,
            size_of::<ConsoleGetNumberOfFontsMsg>() as u32,
            header_size + size_of::<ConsoleGetNumberOfFontsMsg>() as u32,
        );

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_some());
        assert_eq!(routines.calls, vec![ConsoleApiRoutine::ServerDeprecatedApi]);
    }

    #[test]
    fn buffer_too_small_reaches_the_client_unchanged() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines {
            result: HResult(NtStatus::BUFFER_TOO_SMALL.0),
            ..RecordingRoutines::default()
        };
        let mut message = request(
            &device,
            ConsoleApiNumberL1::GET_CP.0,
            size_of::<ConsoleGetcpMsg>() as u32,
            size_of::<ConsoleMsgHeader>() as u32 + size_of::<ConsoleGetcpMsg>() as u32,
        );

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::BUFFER_TOO_SMALL);
    }

    #[test]
    fn a_failed_routine_converts_its_hresult() {
        let device = Rc::new(TestDevice::default());
        let mut routines = RecordingRoutines {
            result: HResult::E_FAIL,
            ..RecordingRoutines::default()
        };
        let mut message = request(
            &device,
            ConsoleApiNumberL1::GET_CP.0,
            size_of::<ConsoleGetcpMsg>() as u32,
            size_of::<ConsoleMsgHeader>() as u32 + size_of::<ConsoleGetcpMsg>() as u32,
        );

        let reply = ApiSorter::console_dispatch_request(&mut routines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status().0, 0xC007_4005u32 as i32);
    }
}
