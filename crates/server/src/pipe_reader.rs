//! Reads a pty pipe on a thread of its own, waking the IO loop with an event.
//!
//! The pty's input and signal pipes are anonymous synchronous pipes
//! (`CreatePipe`): their handles are not overlapped-capable and are not waitable
//! objects, so a loop cannot block on them. This reads the reader half of
//! upstream's `VtInputThread` and `PtySignalInputThread` on a thread of its own:
//! the thread blocks in `ReadFile`, queues each chunk and sets an auto-reset
//! event. Only raw bytes cross the thread boundary; the queue holds them until
//! the host thread drains it, and all console state stays on the host thread.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use std::fs::File;
use std::io::Read;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

/// How much one read takes from the pipe.
const READ_CHUNK: usize = 4096;

/// What one non-blocking drain of a [`PipeReader`] found.
pub enum PipeRead {
    /// Bytes the pipe delivered.
    Bytes(Vec<u8>),
    /// The pipe closed; no more bytes will come.
    Closed,
    /// Nothing is queued.
    Empty,
}

/// A pipe read on a thread, with an event that says it has bytes.
pub struct PipeReader {
    /// `None` is the close sentinel the thread queues after the last read.
    chunks: Receiver<Option<Vec<u8>>>,
    event: OwnedHandle,
    thread: Option<JoinHandle<()>>,
}

impl PipeReader {
    /// Starts reading `pipe` on a thread and returns its queue.
    ///
    /// The event is set after every chunk, so a loop can block on [`event`]
    /// instead of polling the pipe. A read error or end of file queues a close
    /// sentinel and sets the event one last time.
    ///
    /// [`event`]: PipeReader::event
    pub fn spawn(pipe: File) -> std::io::Result<Self> {
        // SAFETY: no attributes, an auto-reset event, initially unsignaled.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: a fresh handle this process owns.
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        let thread_event = event.try_clone()?;
        let (chunks, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("console-pipe".to_owned())
            .spawn(move || {
                let signaled = thread_event.as_raw_handle();
                let mut pipe = pipe;
                let mut buffer = vec![0u8; READ_CHUNK];
                loop {
                    let chunk = match pipe.read(&mut buffer) {
                        Ok(0) | Err(_) => None,
                        Ok(read) => Some(buffer[..read].to_vec()),
                    };
                    let closed = chunk.is_none();
                    if chunks.send(chunk).is_err() {
                        return;
                    }
                    // SAFETY: the event outlives the thread; an auto-reset event
                    // stays set until a wait consumes it, so no wake is lost.
                    unsafe { SetEvent(signaled) };
                    if closed {
                        return;
                    }
                }
            })
            .map_err(|_| std::io::Error::other("could not start the pipe reader"))?;
        Ok(Self {
            chunks: receiver,
            event,
            thread: Some(thread),
        })
    }

    /// The event the reader sets when it has queued a result.
    pub fn event(&self) -> HANDLE {
        self.event.as_raw_handle()
    }

    /// Takes the next queued result without blocking.
    pub fn poll(&mut self) -> PipeRead {
        match self.chunks.try_recv() {
            Ok(Some(bytes)) => PipeRead::Bytes(bytes),
            Ok(None) | Err(TryRecvError::Disconnected) => PipeRead::Closed,
            Err(TryRecvError::Empty) => PipeRead::Empty,
        }
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        // Detach: the thread ends when the pty closes the other end of the pipe,
        // and closing a session must not block on a read that is still waiting.
        let _ = self.thread.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::Write;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    fn pipe() -> (HANDLE, HANDLE) {
        let mut read: HANDLE = std::ptr::null_mut();
        let mut write: HANDLE = std::ptr::null_mut();
        // SAFETY: both handles are valid out-pointers.
        assert_ne!(
            unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) },
            0,
            "the pipe is created"
        );
        (read, write)
    }

    fn wait(reader: &PipeReader) {
        // SAFETY: the event is live for the reader's life.
        let waited = unsafe { WaitForSingleObject(reader.event(), 2000) };
        assert_eq!(waited, WAIT_OBJECT_0, "the reader must wake the loop");
    }

    #[test]
    fn a_reader_yields_its_bytes_then_reports_close() {
        let (read, write) = pipe();
        // SAFETY: both handles are fresh pipe ends owned here.
        let read = unsafe { File::from_raw_handle(read) };
        let mut write = unsafe { File::from_raw_handle(write) };
        let mut reader = PipeReader::spawn(read).expect("a reader");

        write.write_all(b"hello").expect("write");
        let mut received = Vec::new();
        while received.as_slice() != b"hello" {
            wait(&reader);
            match reader.poll() {
                PipeRead::Bytes(bytes) => received.extend_from_slice(&bytes),
                PipeRead::Closed => panic!("the pipe is still open"),
                PipeRead::Empty => {}
            }
        }

        drop(write);
        loop {
            wait(&reader);
            match reader.poll() {
                PipeRead::Bytes(bytes) => received.extend_from_slice(&bytes),
                PipeRead::Closed => break,
                PipeRead::Empty => {}
            }
        }
    }
}
