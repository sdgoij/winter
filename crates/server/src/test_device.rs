//! A test double for [`IDeviceComm`].
//!
//! Test builds only. It records the operations a message submits and answers a
//! read with a fixed byte, so the buffer and dispatch tests can assert on the
//! offsets and sizes without a driver.

use core::ffi::c_void;
use core::ptr;
use std::cell::RefCell;

use types::HResult;

use crate::api_message::ApiMessage;
use crate::console_abi::condrv::{CdIoComplete, CdIoOperation, CdIoServerInformation};
use crate::device_comm::IDeviceComm;

/// One recorded read or write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    /// Where in the payload the operation starts.
    pub offset: u32,
    /// How many bytes it moves.
    pub size: u32,
    /// The bytes it moved.
    pub data: Vec<u8>,
}

/// A byte-answering [`IDeviceComm`].
#[derive(Default)]
pub struct TestDevice {
    /// Every read the message made, in order.
    pub reads: RefCell<Vec<Operation>>,
    /// Every write the message made, in order.
    pub writes: RefCell<Vec<Operation>>,
    /// The byte a read fills its buffer with when `payload` is empty.
    pub fill: u8,
    /// Bytes a read returns, indexed by the operation's offset.
    pub payload: Vec<u8>,
}

impl IDeviceComm for TestDevice {
    fn set_server_information(&self, _: &CdIoServerInformation) -> HResult {
        HResult::S_OK
    }

    fn read_io(&self, _: Option<&ApiMessage>, _: &mut ApiMessage) -> HResult {
        HResult::S_OK
    }

    fn complete_io(&self, _: &CdIoComplete) -> HResult {
        HResult::S_OK
    }

    fn read_input(&self, operation: &CdIoOperation) -> HResult {
        let size = operation.buffer.size as usize;
        let offset = operation.buffer.offset as usize;
        let mut data = vec![self.fill; size];

        if !self.payload.is_empty() && offset < self.payload.len() {
            let available = (self.payload.len() - offset).min(size);
            data[..available].copy_from_slice(&self.payload[offset..offset + available]);
        }

        // SAFETY: the caller handed us a buffer of `size` bytes to fill.
        unsafe {
            ptr::copy_nonoverlapping(data.as_ptr(), operation.buffer.data.cast::<u8>(), size);
        }
        self.reads.borrow_mut().push(Operation {
            offset: operation.buffer.offset,
            size: operation.buffer.size,
            data,
        });
        HResult::S_OK
    }

    fn write_output(&self, operation: &CdIoOperation) -> HResult {
        let size = operation.buffer.size as usize;
        // SAFETY: the caller named a buffer of `size` initialized bytes.
        let data = unsafe { std::slice::from_raw_parts(operation.buffer.data.cast::<u8>(), size) }.to_vec();
        self.writes.borrow_mut().push(Operation {
            offset: operation.buffer.offset,
            size: operation.buffer.size,
            data,
        });
        HResult::S_OK
    }

    fn allow_ui_access(&self) -> HResult {
        HResult::S_OK
    }

    fn put_handle(&self, handle: *const c_void) -> usize {
        // ConDrv passes the pointer value through as the handle number.
        handle as usize
    }

    fn get_handle(&self, id: usize) -> *mut c_void {
        // ConDrv hands the value back as the pointer it was given.
        id as *mut c_void
    }

    fn get_server_handle(&self) -> Result<*mut c_void, HResult> {
        Ok(ptr::null_mut())
    }
}
