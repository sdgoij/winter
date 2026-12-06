//! A shell on a pseudo terminal, and the bytes it emits.
//!
//! `server` owns the pty and `term` owns the parser; this module is the
//! composition that gives the pty layer its consumer (ADR 017). It is
//! toolkit-free: the window layer asks for bytes and hands bytes back.
//!
//! Reading blocks, so it happens on one thread that forwards chunks into a
//! channel. The UI thread never blocks; it drains the channel once per frame.

use std::io::{self, Read, Write};
use std::process::ExitStatus;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;

use server::pty::Pty;
#[cfg(unix)]
pub use server::pty::SignalMask;
pub use server::pty::{PtyCommand, PtySize};

/// The output stream of a session.
struct Output {
    chunks: Receiver<Vec<u8>>,
    ended: bool,
}

impl Output {
    /// Appends everything received since the last call.
    ///
    /// Returns whether the stream has ended. Once it has, later calls keep
    /// returning `true` and append nothing.
    fn drain_into(&mut self, out: &mut Vec<u8>) -> bool {
        loop {
            match self.chunks.try_recv() {
                Ok(chunk) => out.extend_from_slice(&chunk),
                Err(TryRecvError::Empty) => return self.ended,
                Err(TryRecvError::Disconnected) => {
                    self.ended = true;
                    return true;
                }
            }
        }
    }
}

/// A callback the pump and the exit watcher share.
///
/// Both run on their own threads and both need to call it, so it is shared by an
/// `Arc`; the mutex keeps the `F: Fn` bound from having to become `Fn + Sync`.
struct Waker<F>(Mutex<F>);

impl<F: Fn()> Waker<F> {
    fn call(&self) {
        let wake = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        wake();
    }
}

/// A shell attached to a pseudo terminal.
pub struct Session {
    pty: Pty,
    output: Output,
}

impl Session {
    /// Spawns `command` at `size` and starts forwarding its output.
    pub fn spawn(command: &PtyCommand, size: PtySize) -> io::Result<Self> {
        Self::spawn_with(command, size, || {})
    }

    /// Spawns `command` and calls `wake` whenever output arrives, ends, or the
    /// client exits.
    ///
    /// The window passes a closure that asks for a repaint, so the frame loop
    /// does not have to poll. The exit is reported separately from the output
    /// because a ConPTY keeps its pipe open after the client is gone, leaving
    /// the process as the only witness.
    pub fn spawn_with<F>(command: &PtyCommand, size: PtySize, wake: F) -> io::Result<Self>
    where
        F: Fn() + Send + 'static,
    {
        let pty = Pty::spawn(command, size)?;
        let reader = pty.try_clone_reader()?;

        let wake = Arc::new(Waker(Mutex::new(wake)));

        #[cfg(windows)]
        {
            let handle = pty.duplicate_process_handle()?;
            let exit_wake = Arc::clone(&wake);
            thread::Builder::new()
                .name("winter session exit".into())
                .spawn(move || {
                    server::pty::wait_for_exit(handle);
                    exit_wake.call();
                })?;
        }

        let pump_wake = Arc::clone(&wake);
        Ok(Self {
            pty,
            output: Output {
                chunks: spawn_pump_with(reader, move || pump_wake.call()),
                ended: false,
            },
        })
    }

    /// Appends everything the client wrote since the last call.
    ///
    /// Returns whether the output has ended.
    pub fn drain_into(&mut self, out: &mut Vec<u8>) -> bool {
        self.output.drain_into(out)
    }

    /// Writes bytes to the client, as if the user had typed them.
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.pty.write_all(bytes)
    }

    /// Sends one reply the terminal owes the client.
    ///
    /// A query answer is not typed input: on Windows the pty spells a kitty
    /// APC as Win32 input records so it reaches the client (ADR 095), while
    /// ordinary input stays verbatim.
    pub fn write_reply(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.pty.write_reply(bytes)
    }

    /// Resizes the terminal the client sees.
    pub fn resize(&mut self, size: PtySize) -> io::Result<()> {
        self.pty.resize(size)
    }

    /// The client's process id.
    pub fn process_id(&self) -> u32 {
        self.pty.process_id()
    }

    /// The master file descriptor, which `tcgetpgrp` needs to find the
    /// foreground process group.
    #[cfg(unix)]
    pub fn master_fd(&self) -> i32 {
        self.pty.master_fd()
    }

    /// The client's process handle, for process queries.
    #[cfg(windows)]
    pub fn process_handle(&self) -> isize {
        self.pty.process_handle()
    }

    /// Whether the client has exited, without blocking.
    ///
    /// The output stream is not enough on Windows: the pseudoconsole keeps the
    /// pipe open after the client exits, so the process is the only witness.
    pub fn exited(&mut self) -> bool {
        self.pty.try_wait().ok().flatten().is_some()
    }

    /// The client's exit code, when it has exited and the platform reports one.
    pub fn exit_status(&mut self) -> Option<i32> {
        self.pty.try_wait().ok().flatten().and_then(|status| status.code())
    }

    /// Waits for the client to exit.
    ///
    /// On Windows the pseudoconsole keeps the output pipe open after the
    /// client exits, so [`close`](Self::close) must run before the stream
    /// ends.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.pty.wait()
    }

    /// Ends the terminal and releases the output pipe.
    pub fn close(&mut self) {
        self.pty.close();
    }

    /// Terminates the client.
    pub fn kill(&mut self) -> io::Result<()> {
        self.pty.kill()
    }
}

/// Forwards everything `reader` yields into a channel, then closes it.
///
/// The thread stops at end of input, on an error, or when the receiver is
/// dropped. Interrupted reads are retried, as a signal delivering no data is
/// not the end of the stream.
pub fn spawn_pump<R>(reader: R) -> Receiver<Vec<u8>>
where
    R: Read + Send + 'static,
{
    spawn_pump_with(reader, || {})
}

/// How much one read takes off the pty.
///
/// A Windows ConPTY hands over at most one buffer at a time and its throughput
/// scales with the size: over a paced kitty frame stream, 8 KiB reads delivered
/// roughly half of what 64 KiB reads did, and 64 KiB sat a few percent below
/// the 128–512 KiB plateau. The client blocks in `write_all` until this thread
/// drains what it wrote, so the buffer is the difference between a smooth frame
/// and a stalled writer.
const READ_CHUNK: usize = 128 * 1024;

/// Like [`spawn_pump`], but calls `wake` after each chunk and at the end.
///
/// The final call matters as much as the others: it is how the window learns
/// that the stream ended, without a timer.
pub fn spawn_pump_with<R, F>(mut reader: R, wake: F) -> Receiver<Vec<u8>>
where
    R: Read + Send + 'static,
    F: Fn() + Send + 'static,
{
    crate::trace::line(format_args!("pump: {READ_CHUNK}-byte reads"));
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut buffer = vec![0u8; READ_CHUNK];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    if sender.send(buffer[..count].to_vec()).is_err() {
                        break;
                    }
                    wake();
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        wake();
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn a_drain_appends_queued_chunks_and_reports_the_end() {
        let (sender, receiver) = mpsc::channel();
        sender.send(b"one".to_vec()).expect("send");
        sender.send(b"two".to_vec()).expect("send");
        drop(sender);

        let mut output = Output {
            chunks: receiver,
            ended: false,
        };
        let mut drained = Vec::new();
        assert!(output.drain_into(&mut drained));
        assert_eq!(drained, b"onetwo");

        // The end is sticky and does not repeat bytes.
        assert!(output.drain_into(&mut drained));
        assert_eq!(drained, b"onetwo");
    }

    #[test]
    fn a_drain_with_an_open_live_stream_reports_no_end() {
        let (sender, receiver) = mpsc::channel();
        sender.send(b"hi".to_vec()).expect("send");

        let mut output = Output {
            chunks: receiver,
            ended: false,
        };
        let mut drained = Vec::new();
        assert!(!output.drain_into(&mut drained));
        assert_eq!(drained, b"hi");
        drop(sender);
    }

    #[test]
    fn the_pump_forwards_every_byte_and_then_closes() {
        let chunks = spawn_pump(Cursor::new(b"one two".to_vec()));
        let mut received = Vec::new();
        while let Ok(chunk) = chunks.recv() {
            received.extend_from_slice(&chunk);
        }
        assert_eq!(received, b"one two");
    }

    #[test]
    fn a_read_error_ends_the_stream_and_keeps_what_came_before() {
        struct HalfBroken {
            sent: bool,
        }

        impl Read for HalfBroken {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                if self.sent {
                    return Err(io::Error::other("broken"));
                }
                self.sent = true;
                buffer[..4].copy_from_slice(b"kept");
                Ok(4)
            }
        }

        let chunks = spawn_pump(HalfBroken { sent: false });
        let mut received = Vec::new();
        while let Ok(chunk) = chunks.recv() {
            received.extend_from_slice(&chunk);
        }
        assert_eq!(received, b"kept");
    }

    #[test]
    fn the_pump_wakes_the_window_for_output_and_for_the_end() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let chunks = spawn_pump_with(Cursor::new(b"hi".to_vec()), move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });

        let mut received = Vec::new();
        while let Ok(chunk) = chunks.recv() {
            received.extend_from_slice(&chunk);
        }

        assert_eq!(received, b"hi");
        // One wake for the chunk, one for the end of the stream.
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn an_empty_stream_still_wakes_the_window() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let chunks = spawn_pump_with(Cursor::new(Vec::new()), move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });

        while chunks.recv().is_ok() {}
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
    }

    #[cfg(windows)]
    fn shell() -> std::ffi::OsString {
        std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into())
    }

    #[cfg(unix)]
    fn shell() -> std::ffi::OsString {
        "/bin/sh".into()
    }

    #[test]
    fn a_running_client_has_not_exited() {
        #[cfg(windows)]
        let command = PtyCommand::new(shell()).args(["/d", "/c", "pause"]);
        #[cfg(unix)]
        let command = PtyCommand::new(shell()).args(["-c", "sleep 5"]);

        let mut session = Session::spawn(&command, PtySize::default()).expect("spawn");
        assert!(!session.exited(), "the client is still running");

        let _ = session.kill();
    }

    #[test]
    fn a_session_runs_the_client_and_forwards_its_output() {
        #[cfg(windows)]
        let command = PtyCommand::new(shell()).args(["/d", "/c", "echo session-ok"]);
        #[cfg(unix)]
        let command = PtyCommand::new(shell()).args(["-c", "printf session-ok"]);

        let mut session = Session::spawn(&command, PtySize::default()).expect("spawn");
        let status = session.wait().expect("wait");
        session.close();

        let mut output = Vec::new();
        while let Ok(chunk) = session.output.chunks.recv() {
            output.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&output);

        assert!(status.success());
        assert!(text.contains("session-ok"), "output was {text:?}");
    }

    /// A client that produces no output still has to wake the host: ConPTY keeps
    /// its pipe open, so without the exit watcher nothing would ever say the
    /// client is gone.
    #[cfg(windows)]
    #[test]
    fn an_exit_without_output_wakes_the_host() {
        let (sender, receiver) = mpsc::channel();
        let command = PtyCommand::new(shell()).args(["/d", "/c", "exit"]);
        let session = Session::spawn_with(&command, PtySize::default(), move || {
            sender.send(()).ok();
        })
        .expect("spawn");

        receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("a wake for the exit");
        drop(session);
    }
}
