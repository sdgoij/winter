//! `ReadIo` on a thread of its own.
//!
//! Upstream's IO loop blocks in `ConDrvDeviceComm::ReadIo` and the terminal's
//! input arrives on `VtInputThread`. The in-process host runs one thread, so a
//! loop that blocks in the driver while a read is queued cannot also pump the
//! pty — and a client with one thread in `ReadConsole` and another writing (a
//! player drawing frames) would deadlock its own writer.
//!
//! This module moves only the driver read to a thread. It owns a duplicate of
//! the server handle and sends each request packet back. The host loop keeps all
//! console state, so nothing else crosses the thread boundary.
//!
//! The reader waits for a permit before asking the driver for the next request,
//! so a read is never outstanding while the loop is serving or completing the
//! previous one — the ordering the single-threaded loop had. Windows only, and
//! behind the `conhost` feature (ADR 097).

use std::os::windows::io::OwnedHandle;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use types::HResult;
use windows_sys::Win32::Foundation::ERROR_PIPE_NOT_CONNECTED;

use crate::condrv_device_comm::read_io_packet;
use crate::console_loop::{DriverEvent, DriverSource};

// SAFETY: `ApiMessagePacket` is plain old data copied out of the driver. Its raw
// pointers are opaque handle values, not memory owned by the thread that read
// them, so moving the packet to the host thread is sound.
#[allow(unsafe_code)]
unsafe impl Send for crate::api_message::ApiMessagePacket {}

/// A driver reader backed by its own thread.
pub struct DriverReader {
    events: Receiver<DriverEvent>,
    permits: Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl DriverReader {
    /// Starts reading requests from `server`.
    pub fn spawn(server: OwnedHandle) -> Result<Self, HResult> {
        let (events, receiver) = mpsc::channel();
        let (permits, permit_receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("console-driver".to_owned())
            .spawn(move || {
                loop {
                    let event = match read_io_packet(&server, None) {
                        Ok(packet) => DriverEvent::Packet(packet),
                        Err(status) if status == HResult::from_win32(ERROR_PIPE_NOT_CONNECTED) => {
                            DriverEvent::Disconnected
                        }
                        Err(status) => DriverEvent::Failed(status),
                    };
                    let packet = matches!(event, DriverEvent::Packet(_));
                    if events.send(event).is_err() {
                        return;
                    }
                    if !packet {
                        return;
                    }
                    // The loop releases the permit once the request is fully
                    // served, so no read is outstanding during `CompleteIo`.
                    if permit_receiver.recv().is_err() {
                        return;
                    }
                }
            })
            .map_err(|_| HResult::E_FAIL)?;

        Ok(Self {
            events: receiver,
            permits,
            thread: Some(thread),
        })
    }
}

impl DriverSource for DriverReader {
    fn receive(&mut self, timeout: Option<Duration>) -> DriverEvent {
        match timeout {
            // `None` blocks; the reader thread is already waiting on the driver.
            None => self.events.recv().unwrap_or(DriverEvent::Disconnected),
            Some(timeout) => match self.events.recv_timeout(timeout) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => DriverEvent::Timeout,
                Err(RecvTimeoutError::Disconnected) => DriverEvent::Disconnected,
            },
        }
    }

    fn release(&mut self) {
        let _ = self.permits.send(());
    }
}

impl Drop for DriverReader {
    fn drop(&mut self) {
        // Detach: a thread blocked in the driver ends when the session's server
        // breaks, and joining here could block a tab close on it.
        let _ = self.thread.take();
    }
}
