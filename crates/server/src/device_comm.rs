//! The device seams: the portable byte stream and the console driver endpoint.
//!
//! [`DeviceComm`] is the portable seam. Upstream's `server/DeviceComm.h`
//! abstracts the console driver's `ReadFile`/`WriteFile`/`CompleteIo` calls; a
//! portable terminal has a pty instead, so the trait keeps the shape a terminal
//! needs: read, write and resize. It is not an upstream file (ADR 016).
//!
//! [`IDeviceComm`] is that upstream interface itself, ported by ADR 097. The
//! console host backend implements it: [`ApiMessage`]
//! reads a request's input and writes its reply through it, and the dispatchers
//! complete I/O through it.

use core::ffi::c_void;
use std::io::{Read, Write};

use types::HResult;

use crate::api_message::ApiMessage;
use crate::console_abi::condrv::{CdIoComplete, CdIoOperation, CdIoServerInformation};
use crate::pty::PtySize;

/// A bidirectional byte stream to the client process.
pub trait DeviceComm: Read + Write {
    /// Resizes the pseudo terminal the client is attached to.
    fn resize(&mut self, size: PtySize) -> std::io::Result<()>;
}

/// `IDeviceComm`, the console driver endpoint the server serves requests from.
pub trait IDeviceComm {
    /// `SetServerInformation`. Tells the driver the event it signals when input
    /// is waiting.
    fn set_server_information(&self, server_information: &CdIoServerInformation) -> HResult;

    /// `ReadIo`. Blocks for the next client request, completing `reply` if it
    /// is still pending, and fills `message` with the request.
    fn read_io(&self, reply: Option<&ApiMessage<'_>>, message: &mut ApiMessage<'_>) -> HResult;

    /// `CompleteIo`. Returns a finished message to the driver.
    fn complete_io(&self, completion: &CdIoComplete) -> HResult;

    /// `ReadInput`. Reads the request payload the client wrote.
    fn read_input(&self, operation: &CdIoOperation) -> HResult;

    /// `WriteOutput`. Writes the reply payload back to the client.
    fn write_output(&self, operation: &CdIoOperation) -> HResult;

    /// `AllowUIAccess`. Gives the server access to a UI-access broker.
    fn allow_ui_access(&self) -> HResult;

    /// `PutHandle`. Stores a server handle under a number the client may name.
    fn put_handle(&self, handle: *const c_void) -> usize;

    /// `GetHandle`. Looks up the server handle a client-supplied number names.
    fn get_handle(&self, id: usize) -> *mut c_void;

    /// `GetServerHandle`. Returns the handle the server itself is identified by.
    fn get_server_handle(&self) -> Result<*mut c_void, HResult>;
}
