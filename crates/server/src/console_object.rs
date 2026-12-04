//! The console objects a client handle names.
//!
//! Upstream, `SCREEN_INFORMATION` and the input buffer both derive from
//! `ConsoleObjectHeader`, and a `ConsoleHandleData` stores a `PVOID` cast to
//! whichever the handle names. ADR 001 puts this crate above `host`, and ADR 012
//! keeps `ScreenInformation` free of the server's object list, so the port pairs
//! each host object with the header that counts its handles and the wait queue
//! that serves it:
//!
//! - [`ConsoleInputObject`] — the host input buffer, its header and its queue;
//! - [`ConsoleOutputObject`] — one screen buffer, its header and its queue.
//!
//! Upstream keeps one output queue for the whole console and marks that with a
//! TODO (`MSFT 9405322`: "shouldn't the output queue be per output object
//! target, not global?"); the port gives each output object its own queue, which
//! is what that TODO asks for.
//!
//! [`ScreenBufferFactory`] is the seam for `ConsoleCreateScreenBuffer`: creating
//! a new screen buffer is host work (`handle.cpp`), and the dispatcher that
//! serves a create request takes the factory rather than assuming one.

use core::cell::RefCell;
use std::rc::Rc;

use host::input_buffer::InputBuffer;
use host::screen_info::ScreenInformation;
use types::{HResult, NtStatus};

use crate::api_message::ApiMessage;
use crate::console_abi::condrv::CdCreateObjectInformation;
use crate::console_abi::conmsgl2::ConsoleCreateScreenBufferMsg;
use crate::object_handle::{ConsoleHandleData, HandleType};
use crate::object_header::ConsoleObjectHeader;
use crate::wait_queue::ConsoleWaitQueue;

/// The console's input object: the buffer, its header and its wait queue.
pub struct ConsoleInputObject {
    buffer: Rc<RefCell<InputBuffer>>,
    header: Rc<RefCell<ConsoleObjectHeader>>,
    wait_queue: Rc<RefCell<ConsoleWaitQueue>>,
}

impl ConsoleInputObject {
    /// Wraps the host input buffer in a fresh header and queue.
    pub fn create(buffer: Rc<RefCell<InputBuffer>>) -> Rc<Self> {
        Rc::new(Self {
            buffer,
            header: Rc::new(RefCell::new(ConsoleObjectHeader::new())),
            wait_queue: ConsoleWaitQueue::create(),
        })
    }

    /// The host input buffer.
    pub const fn buffer(&self) -> &Rc<RefCell<InputBuffer>> {
        &self.buffer
    }

    /// The handle count and sharing rules.
    pub const fn header(&self) -> &Rc<RefCell<ConsoleObjectHeader>> {
        &self.header
    }

    /// The queue the binds on this object wait in.
    pub fn wait_queue(&self) -> Rc<RefCell<ConsoleWaitQueue>> {
        Rc::clone(&self.wait_queue)
    }

    /// `AllocateIoHandle` for an input object.
    pub fn allocate_io_handle(
        self: &Rc<Self>,
        access: u32,
        share_access: u32,
    ) -> Result<ConsoleHandleData<ClientObject>, HResult> {
        self.header.borrow_mut().allocate_io_handle(
            HandleType::Input,
            access,
            share_access,
            ClientObject::Input(Rc::clone(self)),
        )
    }
}

/// One console output object: a screen buffer, its header and its wait queue.
pub struct ConsoleOutputObject {
    screen: Rc<RefCell<ScreenInformation>>,
    header: Rc<RefCell<ConsoleObjectHeader>>,
    wait_queue: Rc<RefCell<ConsoleWaitQueue>>,
}

impl ConsoleOutputObject {
    /// Wraps a host screen buffer in a fresh header and queue.
    pub fn create(screen: Rc<RefCell<ScreenInformation>>) -> Rc<Self> {
        Rc::new(Self {
            screen,
            header: Rc::new(RefCell::new(ConsoleObjectHeader::new())),
            wait_queue: ConsoleWaitQueue::create(),
        })
    }

    /// The host screen buffer.
    pub const fn screen(&self) -> &Rc<RefCell<ScreenInformation>> {
        &self.screen
    }

    /// The handle count and sharing rules.
    pub const fn header(&self) -> &Rc<RefCell<ConsoleObjectHeader>> {
        &self.header
    }

    /// The queue the binds on this object wait in.
    pub fn wait_queue(&self) -> Rc<RefCell<ConsoleWaitQueue>> {
        Rc::clone(&self.wait_queue)
    }

    /// `AllocateIoHandle` for an output object.
    pub fn allocate_io_handle(
        self: &Rc<Self>,
        access: u32,
        share_access: u32,
    ) -> Result<ConsoleHandleData<ClientObject>, HResult> {
        self.header.borrow_mut().allocate_io_handle(
            HandleType::Output,
            access,
            share_access,
            ClientObject::Output(Rc::clone(self)),
        )
    }
}

/// The object a console handle names.
#[derive(Clone)]
pub enum ClientObject {
    /// The console's input object.
    Input(Rc<ConsoleInputObject>),
    /// One of the console's output objects.
    Output(Rc<ConsoleOutputObject>),
}

impl ClientObject {
    /// Allocates a handle of `handle_type` for the object it names. A handle
    /// type the object cannot serve is `E_INVALIDARG`.
    pub fn allocate_io_handle(
        &self,
        handle_type: HandleType,
        access: u32,
        share_access: u32,
    ) -> Result<ConsoleHandleData<Self>, HResult> {
        match (handle_type, self) {
            (HandleType::Input, Self::Input(object)) => object.allocate_io_handle(access, share_access),
            (HandleType::Output, Self::Output(object)) => object.allocate_io_handle(access, share_access),
            _ => Err(HResult::E_INVALIDARG),
        }
    }
}

impl ConsoleHandleData<ClientObject> {
    /// `GetInputBuffer`. Checks the requested access, then that the handle names
    /// the input object.
    pub fn get_input_buffer(&self, requested: u32) -> Result<&ConsoleInputObject, HResult> {
        if !self.allows(requested) {
            return Err(HResult::E_ACCESSDENIED);
        }

        match self.client() {
            Some(ClientObject::Input(object)) => Ok(object.as_ref()),
            _ => Err(HResult::E_HANDLE),
        }
    }

    /// `GetScreenBuffer`. Checks the requested access, then that the handle names
    /// an output object.
    pub fn get_screen_buffer(&self, requested: u32) -> Result<&ConsoleOutputObject, HResult> {
        if !self.allows(requested) {
            return Err(HResult::E_ACCESSDENIED);
        }

        match self.client() {
            Some(ClientObject::Output(object)) => Ok(object.as_ref()),
            _ => Err(HResult::E_HANDLE),
        }
    }

    /// `GetWaitQueue`. The queue of the object the handle names.
    pub fn get_wait_queue(&self) -> Result<Rc<RefCell<ConsoleWaitQueue>>, HResult> {
        match self.client() {
            Some(ClientObject::Input(object)) => Ok(object.wait_queue()),
            Some(ClientObject::Output(object)) => Ok(object.wait_queue()),
            None => Err(HResult::E_UNEXPECTED),
        }
    }

    /// The input object, shared. Unlike [`get_input_buffer`](Self::get_input_buffer)
    /// this returns the owning handle, so a caller can keep using the handle's
    /// mutable state at the same time.
    pub fn input_object(&self) -> Result<Rc<ConsoleInputObject>, HResult> {
        match self.client() {
            Some(ClientObject::Input(object)) => Ok(Rc::clone(object)),
            _ => Err(HResult::E_HANDLE),
        }
    }

    /// The output object, shared, with the same purpose as
    /// [`input_object`](Self::input_object).
    pub fn output_object(&self) -> Result<Rc<ConsoleOutputObject>, HResult> {
        match self.client() {
            Some(ClientObject::Output(object)) => Ok(Rc::clone(object)),
            _ => Err(HResult::E_HANDLE),
        }
    }

    /// The accounting half of a close: releases the object's handle count.
    ///
    /// Upstream's destructor does this on the way out; Rust cannot specialize
    /// `Drop` for one client type, so the close routine calls this before it
    /// drops the handle. The buffer teardown that follows upstream needs the
    /// host, so it stays with its caller.
    pub fn release_object_count(&self) {
        match self.client() {
            Some(ClientObject::Input(object)) => {
                let _ = object.header().borrow_mut().free_io_handle(self);
            }
            Some(ClientObject::Output(object)) => {
                let _ = object.header().borrow_mut().free_io_handle(self);
            }
            None => {}
        }
    }
}

/// `ConsoleCreateScreenBuffer`, the host's factory for a new output object.
pub trait ScreenBufferFactory {
    /// Creates a screen buffer for a `NEW_OUTPUT` create request.
    fn create_screen_buffer(
        &mut self,
        message: &mut ApiMessage,
        create_information: &CdCreateObjectInformation,
        screen_buffer: &ConsoleCreateScreenBufferMsg,
    ) -> Result<Rc<ConsoleOutputObject>, NtStatus>;
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::object_handle::{FILE_SHARE_READ, GENERIC_READ, GENERIC_WRITE};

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

    #[test]
    fn an_input_handle_names_the_input_object() {
        let object = input();

        let handle = object.allocate_io_handle(GENERIC_READ, FILE_SHARE_READ);
        let Ok(handle) = handle else {
            panic!("the object has no other handles");
        };

        assert!(handle.is_input());
        let buffer = handle.get_input_buffer(GENERIC_READ);
        assert!(matches!(buffer, Ok(found) if std::ptr::eq(found, object.as_ref())));
        assert_eq!(object.header().borrow().open_count(), 1);
    }

    #[test]
    fn an_access_the_handle_lacks_is_denied() {
        let object = input();
        let Ok(handle) = object.allocate_io_handle(GENERIC_READ, FILE_SHARE_READ) else {
            panic!("the object has no other handles");
        };

        assert!(matches!(
            handle.get_input_buffer(GENERIC_WRITE),
            Err(HResult::E_ACCESSDENIED)
        ));
    }

    #[test]
    fn the_wrong_object_kind_is_a_handle_error() {
        let object = input();
        let Ok(handle) = object.allocate_io_handle(GENERIC_READ, FILE_SHARE_READ) else {
            panic!("the object has no other handles");
        };

        assert!(matches!(handle.get_screen_buffer(GENERIC_READ), Err(HResult::E_HANDLE)));
    }

    #[test]
    fn an_output_handle_names_the_screen_buffer() {
        let object = output();

        let handle = object.allocate_io_handle(GENERIC_WRITE, 0);
        let Ok(handle) = handle else {
            panic!("the object has no other handles");
        };

        assert!(handle.is_output());
        let screen = handle.get_screen_buffer(GENERIC_WRITE);
        assert!(matches!(screen, Ok(found) if std::ptr::eq(found, object.as_ref())));
    }

    #[test]
    fn the_wait_queue_belongs_to_the_named_object() {
        let object = input();
        let Ok(handle) = object.allocate_io_handle(GENERIC_READ, FILE_SHARE_READ) else {
            panic!("the object has no other handles");
        };

        let Ok(queue) = handle.get_wait_queue() else {
            panic!("the handle names an object");
        };
        assert!(Rc::ptr_eq(&queue, &object.wait_queue()));
    }

    #[test]
    fn a_handle_type_the_object_cannot_serve_is_invalid() {
        let object = ClientObject::Input(input());

        assert_eq!(
            object.allocate_io_handle(HandleType::Output, GENERIC_WRITE, 0).err(),
            Some(HResult::E_INVALIDARG)
        );
    }
}
