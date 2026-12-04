//! Reads the pty's out-of-band signal pipe.
//!
//! Ported from `src/host/PtySignalInputThread.cpp`. The terminal writes a
//! `u16` signal id and its payload: `8` (resize) followed by the new columns and
//! rows, `2` (clear buffer) with a keep-cursor flag, and the show/hide and
//! set-parent messages a window host would use. A pty has no window, so only
//! resize and clear do anything.
//!
//! Upstream runs this on a thread of its own. The in-process host reads what is
//! available at the top of each driver-loop iteration, which is enough because
//! a resize is followed by new output.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use std::fs::File;
use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::ptr;

use types::Viewport;
use types::{InputRecord, WindowSizeEventRecord};
use utils::Size;
use windows_sys::Win32::System::Pipes::PeekNamedPipe;

use crate::console_io::ConsoleIo;
use crate::console_loop::SignalSource;

/// `PtySignal::ResizeWindow`.
const SIGNAL_RESIZE_WINDOW: u16 = 8;
/// `PtySignal::ClearBuffer`.
const SIGNAL_CLEAR_BUFFER: u16 = 2;

/// Reads and applies the terminal's signal messages.
pub struct SignalPump {
    signal: File,
    /// Bytes of a message that has not arrived yet.
    pending: Vec<u8>,
}

impl SignalPump {
    /// Creates a pump reading `signal`.
    pub fn new(signal: File) -> Self {
        Self {
            signal,
            pending: Vec::new(),
        }
    }

    /// Reads whatever the pipe holds and applies every complete message.
    ///
    /// Returns `false` once the pipe has closed.
    fn pump_available(&mut self, io: &mut ConsoleIo<'_>) -> bool {
        let mut available = 0u32;
        // SAFETY: the handle is live for the pump's life, and only the available
        // byte count is requested.
        let peeked = unsafe {
            PeekNamedPipe(
                self.signal.as_raw_handle(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &mut available,
                ptr::null_mut(),
            )
        };
        if peeked == 0 {
            return false;
        }

        if available > 0 {
            let mut buffer = vec![0u8; available as usize];
            match self.signal.read(&mut buffer) {
                Ok(0) | Err(_) => return false,
                Ok(read) => self.pending.extend_from_slice(&buffer[..read]),
            }
        }

        while let Some((signal, payload)) = self.next_message() {
            match signal {
                SIGNAL_RESIZE_WINDOW => {
                    let columns = u16::from_le_bytes([payload[0], payload[1]]);
                    let rows = u16::from_le_bytes([payload[2], payload[3]]);
                    resize(io, columns, rows);
                }
                SIGNAL_CLEAR_BUFFER => {
                    let keep_cursor_row = u16::from_le_bytes([payload[0], payload[1]]) != 0;
                    clear_buffer(io, keep_cursor_row);
                }
                _ => {}
            }
        }

        true
    }

    /// Takes one complete message, or `None` when the buffer is short.
    fn next_message(&mut self) -> Option<(u16, Vec<u8>)> {
        next_message(&mut self.pending)
    }
}

/// Frames one message from the signal pipe's bytes.
///
/// A signal id names its payload's length, so a partial message stays buffered
/// until the rest arrives. An unknown id cannot be framed; the buffer is dropped
/// rather than guessed at.
fn next_message(pending: &mut Vec<u8>) -> Option<(u16, Vec<u8>)> {
    if pending.len() < 2 {
        return None;
    }
    let signal = u16::from_le_bytes([pending[0], pending[1]]);
    let payload_length = match signal {
        // ShowHideWindow and ClearBuffer carry one u16.
        1 | SIGNAL_CLEAR_BUFFER => 2,
        // SetParent carries a u64 handle.
        3 => 8,
        // ResizeWindow carries the new columns and rows.
        SIGNAL_RESIZE_WINDOW => 4,
        // An unknown message cannot be framed; drop what is buffered.
        _ => {
            pending.clear();
            return None;
        }
    };
    let total = 2 + payload_length;
    if pending.len() < total {
        return None;
    }

    let payload = pending[2..total].to_vec();
    pending.drain(..total);
    Some((signal, payload))
}

impl SignalSource for SignalPump {
    fn pump(&mut self, io: &mut ConsoleIo<'_>) -> bool {
        self.pump_available(io)
    }
}

/// Resizes the console's screen and tells the input buffer.
fn resize(io: &mut ConsoleIo<'_>, columns: u16, rows: u16) {
    if columns == 0 || rows == 0 {
        return;
    }
    let width = i32::from(columns);
    let height = i32::from(rows);

    if let Some(output) = io.current_output.as_ref() {
        let screen = output.screen();
        let mut screen = screen.borrow_mut();
        screen.text_buffer_mut().resize(width, height);
        screen.set_viewport(Viewport::new(Size::new(width, height)), true);
    }

    if let Some(input) = io.current_input.as_ref() {
        input
            .buffer()
            .borrow_mut()
            .write(InputRecord::WindowSize(WindowSizeEventRecord {
                size: (columns as i16, rows as i16),
            }));
        input.wait_queue().borrow_mut().notify_waiters(false);
    }
}

/// Clears the screen, keeping the cursor's row when asked.
fn clear_buffer(io: &mut ConsoleIo<'_>, keep_cursor_row: bool) {
    let Some(output) = io.current_output.as_ref() else {
        return;
    };
    let screen = output.screen();
    let mut screen = screen.borrow_mut();
    let (row, column) = screen.text_buffer().cursor().position();
    screen.clear_text_data();
    if keep_cursor_row {
        let _ = screen.set_cursor_position(utils::Point::new(column, row));
    } else {
        let _ = screen.set_cursor_position(utils::Point::new(0, 0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resize_message_carries_its_columns_and_rows() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&SIGNAL_RESIZE_WINDOW.to_le_bytes());
        bytes.extend_from_slice(&120u16.to_le_bytes());
        bytes.extend_from_slice(&40u16.to_le_bytes());

        let (signal, payload) = next_message(&mut bytes).unwrap();

        assert_eq!(signal, SIGNAL_RESIZE_WINDOW);
        assert_eq!(u16::from_le_bytes([payload[0], payload[1]]), 120);
        assert_eq!(u16::from_le_bytes([payload[2], payload[3]]), 40);
        assert!(bytes.is_empty());
    }

    #[test]
    fn a_partial_message_stays_buffered() {
        let mut bytes = SIGNAL_RESIZE_WINDOW.to_le_bytes().to_vec();
        bytes.extend_from_slice(&120u16.to_le_bytes());

        assert!(next_message(&mut bytes).is_none());
        assert_eq!(bytes.len(), 4, "nothing is consumed until it is complete");
    }

    #[test]
    fn messages_are_framed_in_order() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&SIGNAL_CLEAR_BUFFER.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&SIGNAL_RESIZE_WINDOW.to_le_bytes());
        bytes.extend_from_slice(&80u16.to_le_bytes());
        bytes.extend_from_slice(&24u16.to_le_bytes());

        assert_eq!(next_message(&mut bytes).unwrap().0, SIGNAL_CLEAR_BUFFER);
        assert_eq!(next_message(&mut bytes).unwrap().0, SIGNAL_RESIZE_WINDOW);
        assert!(bytes.is_empty());
    }

    #[test]
    fn an_unknown_signal_drops_the_buffer() {
        let mut bytes = 0xffffu16.to_le_bytes().to_vec();
        bytes.extend_from_slice(&[1, 2, 3, 4]);

        assert!(next_message(&mut bytes).is_none());
        assert!(bytes.is_empty(), "an unframeable message cannot be kept");
    }
}
