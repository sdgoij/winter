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

use host::screen_info::ScreenInformation;
use types::HResult;

use crate::api_message::ApiMessage;
use crate::console_object::ClientObject;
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
        // The payload is UTF-16; an odd trailing byte is not a character.
        let text: Vec<u16> = buffer
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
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

#[cfg(test)]
mod tests {
    use super::*;

    use core::cell::RefCell;
    use std::rc::Rc;

    use host::input_buffer::InputBuffer;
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
