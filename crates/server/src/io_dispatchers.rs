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

use types::NtStatus;

use crate::api_message::ApiMessage;
use crate::api_sorter::{ApiRoutines, ApiSorter};
use crate::io_sorter::IoReply;
use crate::object_handle::ConsoleHandleData;

/// `IoDispatchers`.
pub struct IoDispatchers;

impl IoDispatchers {
    /// `ConsoleDispatchRequest`. A user-defined IO carries a console API
    /// request, so it goes to the sorter unchanged.
    pub fn console_dispatch_request<'message>(
        api: &dyn ApiRoutines,
        message: &'message mut ApiMessage,
    ) -> IoReply<'message> {
        ApiSorter::console_dispatch_request(api, message)
    }

    /// `ConsoleCloseObject`. Drops the object the message names.
    ///
    /// A null handle is not an error: upstream's `delete nullptr` does nothing,
    /// and the reply is the same either way.
    pub fn console_close_object<Client>(message: &mut ApiMessage) -> &mut ApiMessage {
        if let Some(handle) = message.get_object_handle::<Client>() {
            // SAFETY: the driver carries the pointer this process created and
            // hands it back exactly once, here; `from_raw` takes that ownership
            // again and drops it.
            drop(unsafe { ConsoleHandleData::from_raw(handle.as_ptr()) });
        }

        message.set_reply_status(NtStatus::SUCCESS);
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use core::cell::Cell;
    use core::ffi::c_void;
    use std::rc::Rc;

    use crate::console_abi::condrv::CdIoDescriptor;
    use crate::device_comm::IDeviceComm;
    use crate::test_device::TestDevice;

    struct CountingClient(Rc<Cell<u32>>);

    impl Drop for CountingClient {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn closing_drops_the_object_handle() {
        let device = Rc::new(TestDevice::default());
        let drops = Rc::new(Cell::new(0));
        let mut handle: ConsoleHandleData<CountingClient> = ConsoleHandleData::new(0, 0);
        assert!(
            handle
                .initialize(
                    crate::object_handle::HandleType::Input,
                    CountingClient(Rc::clone(&drops))
                )
                .is_ok()
        );
        let raw = handle.into_raw();
        let id = device.put_handle(raw.cast::<c_void>());

        let mut message = ApiMessage::new(device);
        message.packet.descriptor.object = id;

        let _ = IoDispatchers::console_close_object::<CountingClient>(&mut message);

        assert_eq!(drops.get(), 1);
        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
    }

    #[test]
    fn closing_a_null_handle_succeeds() {
        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.object = 0;

        let _ = IoDispatchers::console_close_object::<()>(&mut message);

        assert_eq!(message.reply_status(), NtStatus::SUCCESS);
    }

    #[test]
    fn a_user_io_is_dispatched_by_the_api_sorter() {
        use crate::api_sorter::ConsoleApiRoutine;
        use types::HResult;

        struct NoRoutines;
        impl ApiRoutines for NoRoutines {
            fn call(&self, _: ConsoleApiRoutine, _: &mut ApiMessage) -> (HResult, bool) {
                (HResult::S_OK, false)
            }
        }

        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.packet.descriptor = CdIoDescriptor::default();
        message.header_mut().api_number = 0;

        let reply = IoDispatchers::console_dispatch_request(&NoRoutines, &mut message);

        assert!(reply.is_some());
        assert_eq!(message.reply_status(), NtStatus::ILLEGAL_FUNCTION);
    }
}
