//! `ApiDispatchers` — the console API routines the server serves.
//!
//! Ported from `src/server/ApiDispatchers.h` and `ApiDispatchers.cpp`, one
//! routine at a time. The routines are thin: they resolve the message's object,
//! hand the request to a host routine, and turn the result into a reply and an
//! optional pending state. The host side is [`IApiRoutines`], upstream's
//! interface of the same name (`src/server/IApiRoutines.h`).
//!
//! This slice ports `ServerWriteConsole`. The read routine needs the exe-name
//! and initial-data payload decoding and the Ctrl+Z rule; it lands with its
//! host routine.

use core::ffi::c_void;

use host::input_buffer::{InputBuffer, InputMode};
use host::input_read_handle_data::InputReadHandleData;
use host::screen_info::ScreenInformation;
use types::HResult;

use crate::api_message::ApiMessage;
use crate::console_object::ClientObject;
#[cfg(all(windows, feature = "conhost"))]
use crate::object_handle::GENERIC_READ;
use crate::object_handle::GENERIC_WRITE;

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

/// The host routines the dispatchers call, upstream's `IApiRoutines`.
///
/// This is the console API's host side, distinct from
/// [`ApiRoutines`](crate::api_sorter::ApiRoutines), which names the dispatcher
/// entries themselves. The interface grows with the routines that need it.
pub trait IApiRoutines {
    /// `WriteConsoleWImpl`. Writes `text` and reports the characters accepted.
    fn write_console_w(
        &mut self,
        screen: &mut ScreenInformation,
        text: &[u16],
        characters_read: &mut usize,
    ) -> ConsoleApiResult;

    /// `WriteConsoleAImpl`. Writes `text` and reports the characters accepted.
    fn write_console_a(
        &mut self,
        screen: &mut ScreenInformation,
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
        input: &mut InputBuffer,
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
    let mut screen = object.screen().borrow_mut();
    let result = if unicode {
        let text = decode_utf16(buffer);
        routines.write_console_w(&mut screen, &text, &mut characters_read)
    } else {
        routines.write_console_a(&mut screen, buffer, &mut characters_read)
    };
    drop(screen);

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

    let mut input = object.buffer().borrow_mut();
    let Some(read_handle) = handle.client_input_mut() else {
        return (HResult::E_NOT_VALID_STATE, false);
    };

    let mut control_key_state = request.control_key_state;
    let mut bytes_written = 0usize;
    let result = routines.read_console(
        &mut input,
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
    drop(input);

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
    use crate::test_device::TestDevice;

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
    }

    impl RecordingRoutines {
        fn result(&self) -> ConsoleApiResult {
            self.result.unwrap_or(ConsoleApiResult::Done)
        }
    }

    impl IApiRoutines for RecordingRoutines {
        fn write_console_w(
            &mut self,
            _: &mut ScreenInformation,
            text: &[u16],
            characters_read: &mut usize,
        ) -> ConsoleApiResult {
            self.wide = text.to_vec();
            *characters_read = self.characters_read;
            self.result()
        }

        fn write_console_a(
            &mut self,
            _: &mut ScreenInformation,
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
            _: &mut InputBuffer,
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
            _: &mut ScreenInformation,
            _: &[u16],
            characters: &mut usize,
        ) -> ConsoleApiResult {
            *characters = 0;
            ConsoleApiResult::Done
        }

        fn write_console_a(&mut self, _: &mut ScreenInformation, _: &[u8], characters: &mut usize) -> ConsoleApiResult {
            *characters = 0;
            ConsoleApiResult::Done
        }

        fn get_console_input_mode(&mut self, _: &InputBuffer) -> InputMode {
            self.mode_calls += 1;
            self.input_mode
        }

        fn read_console(
            &mut self,
            _: &mut InputBuffer,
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
