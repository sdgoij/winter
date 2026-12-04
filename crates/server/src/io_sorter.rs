//! `IoSorter` — routes one driver IO to the routine that serves it.
//!
//! Ported from `src/server/IoSorter.h` and `.cpp`. The IO carries a function
//! code rather than an API number: a user-defined IO is a console API request
//! and goes to [`ApiSorter`](crate::api_sorter::ApiSorter) through the
//! [`IoRoutines`] boundary; connect, disconnect, create and close go to the
//! matching `IoDispatchers` routine; the three raw IOs are served as the layer-1
//! read, write and flush routines.
//!
//! Upstream's `ReplyMsg` out-parameter is the return value: `Some` is the
//! message to complete inline, `None` means the routine will complete it later.

use types::NtStatus;

use crate::api_message::{ApiMessage, zeroed_complete};
use crate::api_message_state::ApiMessageState;
use crate::api_sorter::{ApiRoutines, ConsoleApiRoutine};
use crate::console_abi::condrv::{
    CONSOLE_IO_CLOSE_OBJECT, CONSOLE_IO_CONNECT, CONSOLE_IO_CREATE_OBJECT, CONSOLE_IO_DISCONNECT, CONSOLE_IO_RAW_FLUSH,
    CONSOLE_IO_RAW_READ, CONSOLE_IO_RAW_WRITE, CONSOLE_IO_USER_DEFINED,
};
use crate::console_abi::conmsgl1::{ConsoleApiNumberL1, ConsoleReadConsoleMsg, ConsoleWriteConsoleMsg};

/// The message to complete inline, or `None` when its routine will complete it
/// later. Borrows the message it names.
pub type IoReply<'message> = Option<&'message mut ApiMessage>;

/// The IO routines `IoSorter` dispatches to, upstream's `IoDispatchers`.
///
/// The routines are a later module; this boundary keeps the sorter's routing
/// complete and testable on its own.
pub trait IoRoutines {
    /// `ConsoleDispatchRequest`, a user-defined IO that carries a console API
    /// request.
    fn console_dispatch_request<'message>(
        &mut self,
        api: &mut dyn ApiRoutines,
        message: &'message mut ApiMessage,
    ) -> IoReply<'message>;

    /// `ConsoleHandleConnectionRequest`.
    fn console_handle_connection_request<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message>;

    /// `ConsoleClientDisconnectRoutine`.
    fn console_client_disconnect_routine<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message>;

    /// `ConsoleCreateObject`.
    fn console_create_object<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message>;

    /// `ConsoleCloseObject`.
    fn console_close_object<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message>;
}

/// Completes a raw read or write through one layer-1 routine, as upstream does
/// for the two cases.
fn complete_raw<'message>(
    api: &mut dyn ApiRoutines,
    message: &'message mut ApiMessage,
    routine: ConsoleApiRoutine,
) -> IoReply<'message> {
    let (result, reply_pending) = api.call(routine, message);
    if reply_pending {
        return None;
    }

    message.set_reply_status(NtStatus::from_hresult(result));
    Some(message)
}

/// `IoSorter`, the IO function table.
pub struct IoSorter;

impl IoSorter {
    /// `ServiceIoOperation`. Resets the message, then routes it by its
    /// descriptor's function code.
    pub fn service_io_operation<'message>(
        api: &mut dyn ApiRoutines,
        io: &mut dyn IoRoutines,
        message: &'message mut ApiMessage,
    ) -> IoReply<'message> {
        message.state = ApiMessageState::default();
        message.complete = zeroed_complete();
        message.complete.identifier = message.packet.descriptor.identifier;

        match message.packet.descriptor.function {
            CONSOLE_IO_USER_DEFINED => io.console_dispatch_request(api, message),
            CONSOLE_IO_CONNECT => io.console_handle_connection_request(message),
            CONSOLE_IO_DISCONNECT => io.console_client_disconnect_routine(message),
            CONSOLE_IO_CREATE_OBJECT => io.console_create_object(message),
            CONSOLE_IO_CLOSE_OBJECT => io.console_close_object(message),
            CONSOLE_IO_RAW_WRITE => {
                message.body_l1_mut().write_console = ConsoleWriteConsoleMsg::default();
                // The wait blocks identify a pending raw write by this number.
                message.header_mut().api_number = ConsoleApiNumberL1::WRITE_CONSOLE.0;
                complete_raw(api, message, ConsoleApiRoutine::ServerWriteConsole)
            }
            CONSOLE_IO_RAW_READ => {
                message.body_l1_mut().read_console = ConsoleReadConsoleMsg::default();
                message.body_l1_mut().read_console.process_control_z = 1;
                message.header_mut().api_number = ConsoleApiNumberL1::READ_CONSOLE.0;
                complete_raw(api, message, ConsoleApiRoutine::ServerReadConsole)
            }
            CONSOLE_IO_RAW_FLUSH => {
                let (result, reply_pending) = api.call(ConsoleApiRoutine::ServerFlushConsoleInputBuffer, message);
                debug_assert!(!reply_pending, "a flush cannot pend");
                message.set_reply_status(NtStatus::from_hresult(result));
                Some(message)
            }
            _ => {
                message.set_reply_status(NtStatus::UNSUCCESSFUL);
                Some(message)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console_abi::condrv::Luid;
    use crate::test_device::TestDevice;
    use std::cell::RefCell;
    use std::rc::Rc;
    use types::HResult;

    struct RecordingApi {
        calls: Vec<ConsoleApiRoutine>,
        result: HResult,
        pending: bool,
    }

    impl Default for RecordingApi {
        fn default() -> Self {
            Self {
                calls: Vec::new(),
                result: HResult::S_OK,
                pending: false,
            }
        }
    }

    impl ApiRoutines for RecordingApi {
        fn call(&mut self, routine: ConsoleApiRoutine, _: &mut ApiMessage) -> (HResult, bool) {
            self.calls.push(routine);
            (self.result, self.pending)
        }
    }

    #[derive(Default)]
    struct RecordingIo {
        calls: RefCell<Vec<&'static str>>,
    }

    impl IoRoutines for RecordingIo {
        fn console_dispatch_request<'message>(
            &mut self,
            _: &mut dyn ApiRoutines,
            message: &'message mut ApiMessage,
        ) -> IoReply<'message> {
            self.calls.borrow_mut().push("user");
            Some(message)
        }

        fn console_handle_connection_request<'message>(
            &mut self,
            message: &'message mut ApiMessage,
        ) -> IoReply<'message> {
            self.calls.borrow_mut().push("connect");
            Some(message)
        }

        fn console_client_disconnect_routine<'message>(
            &mut self,
            message: &'message mut ApiMessage,
        ) -> IoReply<'message> {
            self.calls.borrow_mut().push("disconnect");
            Some(message)
        }

        fn console_create_object<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message> {
            self.calls.borrow_mut().push("create");
            Some(message)
        }

        fn console_close_object<'message>(&mut self, message: &'message mut ApiMessage) -> IoReply<'message> {
            self.calls.borrow_mut().push("close");
            Some(message)
        }
    }

    /// The write body of a message under test.
    #[allow(unsafe_code)]
    fn write_body(message: &ApiMessage) -> ConsoleWriteConsoleMsg {
        // SAFETY: the test set the write function, so the write arm is the live
        // one.
        unsafe { message.packet.payload.message.body.l1.write_console }
    }

    /// The read body of a message under test.
    #[allow(unsafe_code)]
    fn read_body(message: &ApiMessage) -> ConsoleReadConsoleMsg {
        // SAFETY: the test set the read function, so the read arm is the live
        // one.
        unsafe { message.packet.payload.message.body.l1.read_console }
    }

    fn request(device: &Rc<TestDevice>, function: u32) -> ApiMessage {
        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.function = function;
        message.packet.descriptor.identifier = Luid {
            low_part: 7,
            high_part: 9,
        };
        message
    }

    #[test]
    fn the_preamble_clears_the_message_and_keeps_the_identifier() {
        let device = Rc::new(TestDevice::default());
        let mut api = RecordingApi::default();
        let mut io = RecordingIo::default();
        let mut message = request(&device, 0xffff_ffff);
        message.state.write_offset = 5;
        message.complete.io_status.information = 9;

        let reply = IoSorter::service_io_operation(&mut api, &mut io, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.state, ApiMessageState::default());
        assert_eq!(message.complete.io_status.information, 0);
        assert_eq!(
            message.complete.identifier,
            Luid {
                low_part: 7,
                high_part: 9
            }
        );
        assert_eq!(message.reply_status(), NtStatus::UNSUCCESSFUL);
    }

    #[test]
    fn the_object_functions_reach_the_io_routines() {
        let cases = [
            (CONSOLE_IO_USER_DEFINED, "user"),
            (CONSOLE_IO_CONNECT, "connect"),
            (CONSOLE_IO_DISCONNECT, "disconnect"),
            (CONSOLE_IO_CREATE_OBJECT, "create"),
            (CONSOLE_IO_CLOSE_OBJECT, "close"),
        ];

        for (function, expected) in cases {
            let device = Rc::new(TestDevice::default());
            let mut api = RecordingApi::default();
            let mut io = RecordingIo::default();
            let mut message = request(&device, function);

            let reply = IoSorter::service_io_operation(&mut api, &mut io, &mut message);

            assert!(reply.is_some());
            assert_eq!(*io.calls.borrow(), vec![expected]);
            assert!(api.calls.is_empty());
        }
    }

    #[test]
    fn a_raw_write_becomes_a_write_console_request() {
        let device = Rc::new(TestDevice::default());
        let mut api = RecordingApi::default();
        let mut io = RecordingIo::default();
        let mut message = request(&device, CONSOLE_IO_RAW_WRITE);
        message.body_l1_mut().write_console.num_bytes = 123;
        message.body_l1_mut().write_console.unicode = 1;

        let reply = IoSorter::service_io_operation(&mut api, &mut io, &mut message);

        assert!(reply.is_some());
        assert_eq!(api.calls, vec![ConsoleApiRoutine::ServerWriteConsole]);
        assert_eq!(message.header().api_number, ConsoleApiNumberL1::WRITE_CONSOLE.0);
        assert_eq!(write_body(&message), ConsoleWriteConsoleMsg::default());
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
    }

    #[test]
    fn a_raw_read_becomes_a_read_console_request_with_ctrl_z() {
        let device = Rc::new(TestDevice::default());
        let mut api = RecordingApi::default();
        let mut io = RecordingIo::default();
        let mut message = request(&device, CONSOLE_IO_RAW_READ);
        message.body_l1_mut().read_console.num_bytes = 123;

        let reply = IoSorter::service_io_operation(&mut api, &mut io, &mut message);

        assert!(reply.is_some());
        assert_eq!(api.calls, vec![ConsoleApiRoutine::ServerReadConsole]);
        assert_eq!(message.header().api_number, ConsoleApiNumberL1::READ_CONSOLE.0);
        let body = read_body(&message);
        assert_eq!(body.num_bytes, 0);
        assert_eq!(body.process_control_z, 1);
    }

    #[test]
    fn a_pending_raw_read_is_completed_later() {
        let device = Rc::new(TestDevice::default());
        let mut api = RecordingApi {
            pending: true,
            ..RecordingApi::default()
        };
        let mut io = RecordingIo::default();
        let mut message = request(&device, CONSOLE_IO_RAW_READ);

        let reply = IoSorter::service_io_operation(&mut api, &mut io, &mut message);

        assert!(reply.is_none());
        assert_eq!(api.calls, vec![ConsoleApiRoutine::ServerReadConsole]);
    }

    #[test]
    fn a_raw_flush_reaches_the_flush_routine() {
        let device = Rc::new(TestDevice::default());
        let mut api = RecordingApi::default();
        let mut io = RecordingIo::default();
        let mut message = request(&device, CONSOLE_IO_RAW_FLUSH);

        let reply = IoSorter::service_io_operation(&mut api, &mut io, &mut message);

        assert!(reply.is_some());
        assert_eq!(api.calls, vec![ConsoleApiRoutine::ServerFlushConsoleInputBuffer]);
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
    }

    #[test]
    fn a_raw_write_failure_converts_its_hresult() {
        let device = Rc::new(TestDevice::default());
        let mut api = RecordingApi {
            result: HResult::E_FAIL,
            ..RecordingApi::default()
        };
        let mut io = RecordingIo::default();
        let mut message = request(&device, CONSOLE_IO_RAW_WRITE);

        let reply = IoSorter::service_io_operation(&mut api, &mut io, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status().0, 0xC007_4005u32 as i32);
    }
}
