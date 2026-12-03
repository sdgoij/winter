//! The `ReadData` completion contract shared by a cooked, raw and direct read.
//!
//! Ported from `readData.hpp`. Upstream's base also owns the input buffer and
//! read-handle pointers and bumps the handle's read count on construction; here
//! the buffer is borrowed per call and the count lives in
//! [`InputReadHandleData`](crate::input_read_handle_data::InputReadHandleData).
//! What remains portable is the contract: `None` means the read must wait for
//! the client to write more input, upstream's `CONSOLE_STATUS_WAIT`.

use crate::input_buffer::InputBuffer;

/// One read's progress across wait cycles.
pub trait ReadData {
    /// The value a completed read returns.
    type Output;

    /// Drains `input` and returns the output once the read is complete.
    ///
    /// `None` means the read is waiting for more input.
    fn read(&mut self, input: &mut InputBuffer) -> Option<Self::Output>;
}
