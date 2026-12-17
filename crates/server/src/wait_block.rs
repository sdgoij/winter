//! `ConsoleWaitBlock` — one queued console request.
//!
//! Ported from `src/server/WaitBlock.h` and `WaitBlock.cpp`. A block copies the
//! message it could not serve, keeps the caller's wait routine, and is a member
//! of two queues: the client process's and the object's. Whichever queue
//! notifies it first removes it from both.
//!
//! Upstream's block holds the two queues as raw pointers and erases its own
//! iterators in the destructor. The port has the queues own their blocks
//! strongly (`Rc`) and gives each block a weak handle to each queue plus the
//! queue id, so the notifying queue can remove the block from itself and from
//! the other queue without a self-reference.

use core::cell::RefCell;
use std::rc::{Rc, Weak};

use types::WaitTerminationReason;

#[cfg(all(windows, feature = "conhost"))]
use types::HResult;

use crate::api_message::ApiMessage;
use crate::api_sorter::{API_NUMBER_GETCONSOLEINPUT, API_NUMBER_READCONSOLE, API_NUMBER_WRITECONSOLE};
#[cfg(all(windows, feature = "conhost"))]
use crate::console_object::ClientObject;
use crate::input_record_wire;
use crate::wait_queue::ConsoleWaitQueue;
use crate::wait_routine::IWaitRoutine;

/// `CTRL_Z`, which a raw read treats as end of file.
const CTRL_Z: u8 = 0x1a;

/// `ConsoleWaitBlock`.
pub struct ConsoleWaitBlock {
    message: ApiMessage,
    waiter: Box<dyn IWaitRoutine>,
    /// The queues this block is in: their ids and weak handles.
    queues: [(u64, Weak<RefCell<ConsoleWaitQueue>>); 2],
}

impl ConsoleWaitBlock {
    /// Creates a block and queues it in both the process and the object queue.
    /// The two queues must be distinct.
    pub fn create(
        process_queue: &Rc<RefCell<ConsoleWaitQueue>>,
        object_queue: &Rc<RefCell<ConsoleWaitQueue>>,
        message: ApiMessage,
        waiter: Box<dyn IWaitRoutine>,
    ) -> Rc<RefCell<Self>> {
        debug_assert!(
            !Rc::ptr_eq(process_queue, object_queue),
            "a wait block belongs to two distinct queues"
        );

        let queues = [
            (process_queue.borrow().id(), Rc::downgrade(process_queue)),
            (object_queue.borrow().id(), Rc::downgrade(object_queue)),
        ];
        let block = Rc::new(RefCell::new(Self {
            message,
            waiter,
            queues,
        }));

        process_queue.borrow_mut().insert(Rc::clone(&block));
        object_queue.borrow_mut().insert(Rc::clone(&block));
        block
    }

    /// The queues holding this block, for the notifying queue to clear the
    /// other one.
    pub(crate) fn queues(&self) -> &[(u64, Weak<RefCell<ConsoleWaitQueue>>)] {
        &self.queues
    }

    /// `s_CreateWait`. Finds the client process's queue and the object's queue
    /// from the message's driver handles and queues a new block on both.
    ///
    /// Upstream derives both queues through `GetProcessHandle` and
    /// `GetObjectHandle`; here the same pointers arrive through the device
    /// comm's handle exchange.
    #[cfg(all(windows, feature = "conhost"))]
    pub fn create_wait(message: &ApiMessage, waiter: Box<dyn IWaitRoutine>) -> HResult {
        let Some(process) = message.get_process_handle::<ClientObject>() else {
            return HResult::E_HANDLE;
        };
        let Some(object) = message.get_object_handle::<ClientObject>() else {
            return HResult::E_HANDLE;
        };

        // SAFETY: both pointers name objects this process created and handed to
        // the driver, which returns them until the object is closed or the
        // client disconnects.
        let object_queue = match unsafe { &*object.as_ptr() }.get_wait_queue() {
            Ok(queue) => queue,
            Err(status) => return status,
        };
        let process_queue = unsafe { (*process.as_ptr()).wait_block_queue.clone() };

        Self::create(&process_queue, &object_queue, message.clone(), waiter);
        HResult::S_OK
    }

    /// The message this block will reply to.
    pub const fn message(&self) -> &ApiMessage {
        &self.message
    }

    /// Whether the queued request is a raw character read.
    pub(crate) fn is_raw_read(&self) -> bool {
        self.waiter.is_raw_read()
    }

    /// `Notify`. Asks the wait routine to finish the request and, when it can,
    /// fills the reply and completes it.
    ///
    /// Returns whether the block was completed; `false` means it stays queued.
    pub fn notify(&mut self, reason: WaitTerminationReason) -> bool {
        let header = self.message.header();
        let is_unicode = match header.api_number {
            API_NUMBER_GETCONSOLEINPUT => self.message.get_console_input().unicode != 0,
            API_NUMBER_READCONSOLE => self.message.read_console().unicode != 0,
            API_NUMBER_WRITECONSOLE => self.message.write_console().unicode != 0,
            other => panic!("a wait cannot be registered on API number {other:#010x}"),
        };

        let mut num_bytes = 0usize;
        let mut control_key_state = 0u32;
        let mut output_events = Vec::new();

        let Some(status) = self.waiter.notify(
            &mut self.message,
            reason,
            is_unicode,
            &mut num_bytes,
            &mut control_key_state,
            &mut output_events,
        ) else {
            debug_assert!(
                !reason.contains(WaitTerminationReason::THREAD_DYING),
                "a dying process must complete its waits"
            );
            return false;
        };

        self.message.set_reply_status(status);
        self.message.set_reply_information(num_bytes);

        match header.api_number {
            API_NUMBER_GETCONSOLEINPUT => {
                let Ok(buffer) = self.message.get_output_buffer() else {
                    return false;
                };
                input_record_wire::write_records(&output_events, buffer);
                self.message.get_console_input_mut().num_records =
                    u32::try_from(output_events.len()).unwrap_or(u32::MAX);
            }
            API_NUMBER_READCONSOLE => {
                let process_control_z = self.message.read_console().process_control_z != 0;
                let first_byte = self.message.output_buffer().and_then(|buffer| buffer.first().copied());

                let mut reset_information = false;
                {
                    let body = self.message.read_console_mut();
                    body.control_key_state = control_key_state;
                    body.num_bytes = u32::try_from(num_bytes).unwrap_or(u32::MAX);

                    // A CTRL+Z in the output of a raw read with process-control-z
                    // enabled ends the stream: zero bytes and the reply length.
                    if process_control_z && body.num_bytes > 0 && first_byte == Some(CTRL_Z) {
                        body.num_bytes = 0;
                        reset_information = true;
                    }
                }
                if reset_information {
                    self.message.set_reply_information(0);
                }
            }
            API_NUMBER_WRITECONSOLE => {
                self.message.write_console_mut().num_bytes = u32::try_from(num_bytes).unwrap_or(u32::MAX);
            }
            _ => unreachable!("the wait's API number was checked above"),
        }

        self.message.release_message_buffers();

        // Upstream ignores this: the pipe may be closed under us.
        let _ = self.message.complete_io();
        true
    }
}

#[cfg(all(test, windows, feature = "conhost"))]
mod tests {
    use super::*;

    use std::cell::RefCell;
    use std::rc::Rc;

    use host::input_buffer::InputBuffer;
    use types::{InputRecord, NtStatus, ReplyDataType};

    use crate::api_sorter::API_NUMBER_READCONSOLE;
    use crate::console_object::{ClientObject, ConsoleInputObject};
    use crate::device_comm::IDeviceComm;
    use crate::object_handle::{ConsoleHandleData, FILE_SHARE_READ, GENERIC_READ};
    use crate::process_handle::ConsoleProcessHandle;
    use crate::test_device::TestDevice;

    struct FinishingWaiter;

    impl IWaitRoutine for FinishingWaiter {
        fn reply_type(&self) -> ReplyDataType {
            ReplyDataType::Read
        }

        fn notify(
            &mut self,
            _: &mut ApiMessage,
            _: WaitTerminationReason,
            _: bool,
            num_bytes: &mut usize,
            _: &mut u32,
            _: &mut Vec<InputRecord>,
        ) -> Option<NtStatus> {
            *num_bytes = 0;
            Some(NtStatus::SUCCESS)
        }
    }

    struct Setup {
        device: Rc<TestDevice>,
        input: Rc<ConsoleInputObject>,
        process_pointer: *mut ConsoleProcessHandle<ClientObject>,
        object_id: usize,
        message: ApiMessage,
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            // SAFETY: the process box was leaked into the device in `setup` and
            // is reclaimed exactly once here.
            drop(unsafe { Box::from_raw(self.process_pointer) });

            let pointer = self.device.get_handle(self.object_id) as *mut ConsoleHandleData<ClientObject>;
            // SAFETY: the object handle was leaked into the device in `setup`
            // and is reclaimed exactly once here.
            let handle = unsafe { ConsoleHandleData::from_raw(pointer) };
            handle.release_object_count();
            drop(handle);
        }
    }

    fn setup() -> Setup {
        let device = Rc::new(TestDevice::default());
        let input = ConsoleInputObject::create(Rc::new(RefCell::new(InputBuffer::new())));
        let Ok(handle) = input.allocate_io_handle(GENERIC_READ, FILE_SHARE_READ) else {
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
        message.header_mut().api_number = API_NUMBER_READCONSOLE;
        message.read_console_mut().process_control_z = 0;

        Setup {
            device,
            input,
            process_pointer,
            object_id,
            message,
        }
    }

    #[test]
    fn a_wait_joins_the_process_and_object_queues() {
        let setup = setup();

        let status = ConsoleWaitBlock::create_wait(&setup.message, Box::new(FinishingWaiter));

        assert_eq!(status, HResult::S_OK);
        assert_eq!(setup.input.wait_queue().borrow().len(), 1);
        // SAFETY: the process pointer is live until this test's `Setup` drops.
        let process_queue = unsafe { (*setup.process_pointer).wait_block_queue.clone() };
        assert_eq!(process_queue.borrow().len(), 1);

        assert!(setup.input.wait_queue().borrow_mut().notify_waiters(false));
        assert!(setup.input.wait_queue().borrow().is_empty());
        assert!(process_queue.borrow().is_empty());
    }

    #[test]
    fn a_missing_object_handle_fails() {
        let mut setup = setup();
        setup.message.packet.descriptor.object = 0;

        let status = ConsoleWaitBlock::create_wait(&setup.message, Box::new(FinishingWaiter));

        assert_eq!(status, HResult::E_HANDLE);
    }

    #[test]
    fn a_missing_process_handle_fails() {
        let mut setup = setup();
        setup.message.packet.descriptor.process = 0;

        let status = ConsoleWaitBlock::create_wait(&setup.message, Box::new(FinishingWaiter));

        assert_eq!(status, HResult::E_HANDLE);
    }
}
