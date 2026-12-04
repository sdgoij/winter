//! `IoDispatchers` — the routines that serve a driver IO.
//!
//! Ported from `src/server/IoDispatchers.h` and `IoDispatchers.cpp`, in this
//! slice:
//!
//! - `ConsoleDispatchRequest`, which hands a user-defined IO to
//!   [`ApiSorter`];
//! - `ConsoleCloseObject`, which reclaims the object handle the driver carried.
//!
//! `ConsoleHandleConnectionRequest`, `ConsoleCreateObject` and
//! `ConsoleClientDisconnectRoutine` are not ported yet: connect and disconnect
//! need the host's console creation, handoff and `RemoveConsole`, and create
//! needs the host's screen-buffer factory (`handle.cpp`'s
//! `ConsoleCreateScreenBuffer`) plus the client-object type the handle slots
//! name. The message already carries the create payload and the object handle,
//! so those routines have what they need in place when they land.

use types::{HResult, NtStatus};

use crate::api_message::ApiMessage;
use crate::api_sorter::{ApiRoutines, ApiSorter};
use crate::console_abi::condrv::{
    CD_IO_OBJECT_TYPE_CURRENT_INPUT, CD_IO_OBJECT_TYPE_CURRENT_OUTPUT, CD_IO_OBJECT_TYPE_GENERIC,
    CD_IO_OBJECT_TYPE_NEW_OUTPUT,
};
use crate::console_object::{ClientObject, ConsoleInputObject, ConsoleOutputObject, ScreenBufferFactory};
use crate::io_sorter::IoReply;
use crate::object_handle::{ConsoleHandleData, GENERIC_READ, GENERIC_WRITE};

/// `IoDispatchers`.
pub struct IoDispatchers;

impl IoDispatchers {
    /// `ConsoleDispatchRequest`. A user-defined IO carries a console API
    /// request, so it goes to the sorter unchanged.
    pub fn console_dispatch_request<'message>(
        api: &mut dyn ApiRoutines,
        message: &'message mut ApiMessage,
    ) -> IoReply<'message> {
        ApiSorter::console_dispatch_request(api, message)
    }

    /// `ConsoleCloseObject`. Drops the object the message names.
    ///
    /// A null handle is not an error: upstream's `delete nullptr` does nothing,
    /// and the reply is the same either way.
    pub fn console_close_object(message: &mut ApiMessage) -> &mut ApiMessage {
        if let Some(handle) = message.get_object_handle::<ClientObject>() {
            // SAFETY: the driver carries the pointer this process created and
            // hands it back exactly once, here; `from_raw` takes that ownership
            // again.
            let handle = unsafe { ConsoleHandleData::from_raw(handle.as_ptr()) };
            handle.release_object_count();
            drop(handle);
        }

        message.set_reply_status(NtStatus::SUCCESS);
        message
    }

    /// `ConsoleCreateObject`. Resolves the requested object, allocates a handle
    /// on it and hands the handle to the driver.
    ///
    /// Returns `None` when the handle was transferred, and the message when the
    /// request failed, so the caller completes it with the status set.
    pub fn console_create_object<'message>(
        message: &'message mut ApiMessage,
        current_input: Option<&std::rc::Rc<ConsoleInputObject>>,
        current_output: Option<&std::rc::Rc<ConsoleOutputObject>>,
        screen_buffers: &mut dyn ScreenBufferFactory,
    ) -> IoReply<'message> {
        let create = message.create_object();
        let object_type = resolve_object_type(create.object_type, create.desired_access);
        message.create_object_mut().object_type = object_type;

        let allocated: Result<ConsoleHandleData<ClientObject>, NtStatus> = match object_type {
            CD_IO_OBJECT_TYPE_CURRENT_INPUT => {
                current_input.map_or(Err(NtStatus::from_hresult(HResult::E_HANDLE)), |object| {
                    object
                        .allocate_io_handle(create.desired_access, create.share_mode)
                        .map_err(NtStatus::from_hresult)
                })
            }
            CD_IO_OBJECT_TYPE_CURRENT_OUTPUT => {
                current_output.map_or(Err(NtStatus::from_hresult(HResult::E_HANDLE)), |object| {
                    object
                        .allocate_io_handle(create.desired_access, create.share_mode)
                        .map_err(NtStatus::from_hresult)
                })
            }
            CD_IO_OBJECT_TYPE_NEW_OUTPUT => {
                let screen_buffer = message.create_screen_buffer();
                screen_buffers
                    .create_screen_buffer(message, &create, &screen_buffer)
                    .and_then(|object| {
                        object
                            .allocate_io_handle(create.desired_access, create.share_mode)
                            .map_err(NtStatus::from_hresult)
                    })
            }
            _ => Err(NtStatus::INVALID_PARAMETER),
        };

        let handle = match allocated {
            Ok(handle) => handle,
            Err(status) => {
                message.set_reply_status(status);
                return Some(message);
            }
        };

        let raw = handle.into_raw();
        let id = message.put_handle(raw.cast());
        message.set_reply_status(NtStatus::SUCCESS);
        message.set_reply_information(id);

        if message.complete_io().is_success() {
            // The driver owns the handle; the close routine reclaims it.
        } else {
            // SAFETY: the completion failed, so the driver never received the
            // pointer; reclaim it exactly once.
            let handle = unsafe { ConsoleHandleData::from_raw(raw) };
            handle.release_object_count();
            drop(handle);
        }

        None
    }
}

/// `CD_IO_OBJECT_TYPE_GENERIC` resolved through the requested access, as
/// upstream does before it switches on the type.
const fn resolve_object_type(object_type: u32, desired_access: u32) -> u32 {
    if object_type != CD_IO_OBJECT_TYPE_GENERIC {
        return object_type;
    }

    let access = desired_access & (GENERIC_READ | GENERIC_WRITE);
    if access == GENERIC_READ {
        CD_IO_OBJECT_TYPE_CURRENT_INPUT
    } else if access == GENERIC_WRITE {
        CD_IO_OBJECT_TYPE_CURRENT_OUTPUT
    } else {
        object_type
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use core::cell::Cell;
    use std::rc::Rc;

    use crate::console_abi::condrv::{CdCreateObjectInformation, CdIoDescriptor};
    use crate::console_abi::conmsgl2::ConsoleCreateScreenBufferMsg;
    use crate::device_comm::IDeviceComm;
    use crate::test_device::TestDevice;

    #[test]
    fn closing_a_null_handle_succeeds() {
        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.object = 0;

        let _ = IoDispatchers::console_close_object(&mut message);

        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
    }

    #[test]
    fn a_user_io_is_dispatched_by_the_api_sorter() {
        use crate::api_sorter::ConsoleApiRoutine;
        use types::HResult;

        struct NoRoutines;
        impl ApiRoutines for NoRoutines {
            fn call(&mut self, _: ConsoleApiRoutine, _: &mut ApiMessage) -> (HResult, bool) {
                (HResult::S_OK, false)
            }
        }

        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor = CdIoDescriptor::default();
        message.header_mut().api_number = 0;

        let reply = IoDispatchers::console_dispatch_request(&mut NoRoutines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::ILLEGAL_FUNCTION);
    }

    use crate::console_abi::condrv::CD_IO_OBJECT_TYPE_NEW_OUTPUT;
    use crate::console_object::{ClientObject, ConsoleInputObject, ConsoleOutputObject, ScreenBufferFactory};
    use crate::object_handle::{FILE_SHARE_READ, FILE_SHARE_WRITE, GENERIC_READ, GENERIC_WRITE};
    use host::input_buffer::InputBuffer;
    use host::screen_info::ScreenInformation;
    use std::cell::RefCell;

    fn input() -> Rc<ConsoleInputObject> {
        ConsoleInputObject::create(Rc::new(RefCell::new(InputBuffer::new())))
    }

    fn output() -> Rc<ConsoleOutputObject> {
        ConsoleOutputObject::create(Rc::new(RefCell::new(ScreenInformation::new(
            80,
            25,
            0,
            types::TextAttribute::default(),
            types::TextAttribute::default(),
        ))))
    }

    struct NoFactory;

    impl ScreenBufferFactory for NoFactory {
        fn create_screen_buffer(
            &mut self,
            _: &mut ApiMessage,
            _: &CdCreateObjectInformation,
            _: &ConsoleCreateScreenBufferMsg,
        ) -> Result<Rc<ConsoleOutputObject>, NtStatus> {
            panic!("the request does not create a screen buffer");
        }
    }

    struct ReturningFactory {
        object: Rc<ConsoleOutputObject>,
        called: Rc<Cell<bool>>,
    }

    impl ScreenBufferFactory for ReturningFactory {
        fn create_screen_buffer(
            &mut self,
            _: &mut ApiMessage,
            _: &CdCreateObjectInformation,
            _: &ConsoleCreateScreenBufferMsg,
        ) -> Result<Rc<ConsoleOutputObject>, NtStatus> {
            self.called.set(true);
            Ok(Rc::clone(&self.object))
        }
    }

    fn create_message(device: &Rc<TestDevice>, object_type: u32, access: u32, share: u32) -> ApiMessage {
        let mut message = ApiMessage::new(device.clone());
        let create = message.create_object_mut();
        create.object_type = object_type;
        create.desired_access = access;
        create.share_mode = share;
        message
    }

    fn reclaim(device: &TestDevice, id: usize) {
        let pointer = device.get_handle(id) as *mut ConsoleHandleData<ClientObject>;
        // SAFETY: the driver's handle is reclaimed exactly once, as the close
        // routine would.
        let handle = unsafe { ConsoleHandleData::from_raw(pointer) };
        handle.release_object_count();
        drop(handle);
    }

    #[test]
    fn a_generic_read_create_allocates_an_input_handle() {
        let device = Rc::new(TestDevice::default());
        let input = input();
        let mut message = create_message(&device, CD_IO_OBJECT_TYPE_GENERIC, GENERIC_READ, FILE_SHARE_READ);
        let mut factory = NoFactory;

        let reply = IoDispatchers::console_create_object(&mut message, Some(&input), None, &mut factory);

        assert!(reply.is_none());
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
        assert_eq!(input.header().borrow().open_count(), 1);

        let id = message.complete.io_status.information;
        assert_ne!(id, 0);
        reclaim(&device, id);
        assert_eq!(input.header().borrow().open_count(), 0);
    }

    #[test]
    fn a_generic_write_create_allocates_an_output_handle() {
        let device = Rc::new(TestDevice::default());
        let output = output();
        let mut message = create_message(&device, CD_IO_OBJECT_TYPE_GENERIC, GENERIC_WRITE, FILE_SHARE_WRITE);
        let mut factory = NoFactory;

        let reply = IoDispatchers::console_create_object(&mut message, None, Some(&output), &mut factory);

        assert!(reply.is_none());
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
        assert_eq!(output.header().borrow().open_count(), 1);
        reclaim(&device, message.complete.io_status.information);
        assert_eq!(output.header().borrow().open_count(), 0);
    }

    #[test]
    fn a_new_output_create_asks_the_factory() {
        let device = Rc::new(TestDevice::default());
        let new_output = output();
        let called = Rc::new(Cell::new(false));
        let mut factory = ReturningFactory {
            object: Rc::clone(&new_output),
            called: Rc::clone(&called),
        };
        let mut message = create_message(&device, CD_IO_OBJECT_TYPE_NEW_OUTPUT, GENERIC_WRITE, FILE_SHARE_WRITE);

        let reply = IoDispatchers::console_create_object(&mut message, None, None, &mut factory);

        assert!(reply.is_none());
        assert!(called.get());
        assert_eq!(new_output.header().borrow().open_count(), 1);
        reclaim(&device, message.complete.io_status.information);
        assert_eq!(new_output.header().borrow().open_count(), 0);
    }

    #[test]
    fn an_unknown_object_type_is_invalid() {
        let device = Rc::new(TestDevice::default());
        let mut message = create_message(&device, 9, GENERIC_READ, FILE_SHARE_READ);
        let mut factory = NoFactory;

        let reply = IoDispatchers::console_create_object(&mut message, None, None, &mut factory);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::INVALID_PARAMETER);
    }

    #[test]
    fn a_missing_object_is_a_handle_error() {
        let device = Rc::new(TestDevice::default());
        let mut message = create_message(&device, CD_IO_OBJECT_TYPE_GENERIC, GENERIC_READ, FILE_SHARE_READ);
        let mut factory = NoFactory;

        let reply = IoDispatchers::console_create_object(&mut message, None, None, &mut factory);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::from_hresult(HResult::E_HANDLE));
    }

    #[test]
    fn a_sharing_violation_fails_the_create() {
        let device = Rc::new(TestDevice::default());
        let input = input();
        let mut factory = NoFactory;
        let mut first = create_message(&device, CD_IO_OBJECT_TYPE_GENERIC, GENERIC_READ, 0);
        let reply = IoDispatchers::console_create_object(&mut first, Some(&input), None, &mut factory);
        assert!(reply.is_none());

        let mut second = create_message(&device, CD_IO_OBJECT_TYPE_GENERIC, GENERIC_READ, 0);
        let reply = IoDispatchers::console_create_object(&mut second, Some(&input), None, &mut factory);

        assert!(reply.is_some());
        assert_eq!(second.reply_status(), NtStatus::from_hresult(HResult::from_win32(32)));

        reclaim(&device, first.complete.io_status.information);
    }

    #[test]
    fn closing_an_object_handle_releases_its_count() {
        let device = Rc::new(TestDevice::default());
        let input = input();
        let Ok(handle) = input.allocate_io_handle(GENERIC_READ, FILE_SHARE_READ) else {
            panic!("the object has no other handles");
        };
        let raw = handle.into_raw();
        let id = device.put_handle(raw.cast());
        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.object = id;

        let _ = IoDispatchers::console_close_object(&mut message);

        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
        assert_eq!(input.header().borrow().open_count(), 0);
    }
}
