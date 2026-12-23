//! POSIX pty — the Unix pseudo terminal.
//!
//! This is the port's own backend (ADR 016); upstream has no pty. The master
//! side is a file descriptor; the slave side is opened for the client's
//! standard streams, and the child becomes a session leader on it so it has a
//! controlling terminal.
//!
//! `unsafe` is confined to this module by the allow on its declaration in
//! `lib.rs`.

use std::ffi::{CStr, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;

use crate::device_comm::DeviceComm;
use crate::pty::{PtyCommand, PtySize};

// Android's libc uses a 32-bit ioctl request; other Unix targets retain the
// existing c_ulong encoding.
#[cfg(target_os = "android")]
type IoctlRequest = libc::c_int;
#[cfg(not(target_os = "android"))]
type IoctlRequest = libc::c_ulong;

/// The terminal definition the client is told it is running under.
///
/// A shell asks terminfo what its terminal can do. With no `TERM` it sees a
/// dumb terminal, where zsh's line editor erases a character by overwriting it
/// and cannot move the cursor left, so every Backspace leaves the cursor one
/// cell further right. The inherited value is no better: it describes whichever
/// terminal started this process, not this pty.
const TERM: &str = "xterm-256color";

/// The value `COLORTERM` takes to advertise 24-bit colour.
///
/// The 256-colour `TERM` only promises the palette; programs ask this variable
/// whether they may send direct `38;2;r;g;b` colours, which the renderer draws.
const TRUE_COLOR: &str = "truecolor";

/// A thread's signal mask, captured so a client can start with it.
///
/// The pty forks from the calling thread, and a child inherits that thread's
/// mask. A host whose spawn runs on a worker thread — an executor that blocks
/// terminal signals, say — passes the mask it wants the client to have instead
/// of handing the client the worker's blocked set.
#[derive(Clone, Copy)]
pub struct SignalMask(libc::sigset_t);

impl std::fmt::Debug for SignalMask {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SignalMask")
    }
}

impl SignalMask {
    /// Captures the calling thread's current mask.
    pub fn current() -> io::Result<Self> {
        let mut mask = unsafe { std::mem::zeroed::<libc::sigset_t>() };
        // `pthread_sigmask` only writes the kernel-relevant part of `sigset_t`;
        // zero the padding first so the mask is deterministic.
        if unsafe { libc::sigemptyset(&mut mask) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let result = unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, std::ptr::null(), &mut mask) };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        Ok(Self(mask))
    }

    /// Installs this mask on the calling thread, returning the previous one.
    pub(crate) fn apply(&self) -> io::Result<Self> {
        let mut previous = unsafe { std::mem::zeroed::<libc::sigset_t>() };
        let result = unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, &mut previous) };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        Ok(Self(previous))
    }
}

/// Compares two masks by membership.
///
/// `sigset_t`'s bytes include padding that `pthread_sigmask` does not write, so
/// a byte comparison would be undefined and could differ spuriously.
impl PartialEq for SignalMask {
    fn eq(&self, other: &Self) -> bool {
        (1..=64).all(|signal| {
            // SAFETY: both sets are live; an out-of-range signal reports -1 for
            // both sides, which still compares equal.
            unsafe { libc::sigismember(&self.0, signal) == libc::sigismember(&other.0, signal) }
        })
    }
}

impl Eq for SignalMask {}

/// A running client attached to a pty.
pub struct Pty {
    /// The master side; reads are the client's output, writes its input.
    master: File,
    /// The client process.
    child: Child,
    /// Whether the client has been waited for.
    reaped: bool,
}

/// Serialises opening a master and naming its slave.
///
/// `ptsname` answers from a buffer shared by every thread in the process, so
/// two spawns at the same moment can read each other's terminal name. Both
/// children then claim one pty, and the second `TIOCSCTTY` fails with `EPERM`:
/// CI hit exactly that as a flake in `the_exit_status_is_reported`. The lock
/// covers only the naming; the child starts outside it.
static NAMING: Mutex<()> = Mutex::new(());

/// Restores the calling thread's signal mask when dropped.
///
/// The mask is installed around the fork so the client inherits it; the guard
/// puts the thread back however the spawn ends.
struct RestoredMask(Option<SignalMask>);

impl Drop for RestoredMask {
    fn drop(&mut self) {
        if let Some(mask) = self.0.take() {
            // The mask came from this thread, and the spawn result already
            // decides what the caller sees; a failure to restore cannot be
            // reported through it.
            let _ = mask.apply();
        }
    }
}

impl Pty {
    /// Starts `command` on a new pty of `size`.
    pub fn spawn(command: &PtyCommand, size: PtySize) -> io::Result<Self> {
        let naming = NAMING.lock().unwrap_or_else(|error| error.into_inner());

        // SAFETY: opens a new master descriptor that we own immediately.
        let master_fd = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) };
        if master_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor is fresh and owned by us.
        let master = unsafe { File::from_raw_fd(master_fd) };

        // SAFETY: the descriptor is a live pty master.
        if unsafe { libc::grantpt(master_fd) } == -1 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: as above.
        if unsafe { libc::unlockpt(master_fd) } == -1 {
            return Err(io::Error::last_os_error());
        }

        // `ptsname` writes to a static buffer; the path is copied out before
        // any other call can touch it.
        // SAFETY: the call returns a valid NUL-terminated string for a live
        // master, or null.
        let name = unsafe { libc::ptsname(master_fd) };
        if name.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the pointer was just checked and is NUL-terminated.
        let slave_path = PathBuf::from(OsStr::from_bytes(unsafe { CStr::from_ptr(name) }.to_bytes()));
        drop(naming);

        // A host that is a session leader (a desktop asked a systemd user
        // service to start it) would otherwise adopt this slave as its own
        // controlling terminal, and the child's `TIOCSCTTY` would then fail
        // with `EPERM`.
        let slave = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(&slave_path)?;
        let slave_fd = slave.as_raw_fd();

        // Set the size before the client starts: `stty size` runs as soon as it
        // can, and a size set after the fork can be observed as 0 by 0.
        set_window_size(master_fd, size)?;

        let mut child_command = Command::new(command.program());
        child_command.args(command.arguments());
        if let Some(directory) = command.working_directory() {
            child_command.current_dir(directory);
        }
        if !command.inherits_environment() {
            child_command.env_clear();
        }
        for key in command.removed_environment() {
            child_command.env_remove(key);
        }
        child_command.envs(command.environment());
        // The pty is the terminal the client draws for, so it names itself
        // rather than passing on whatever started this process.
        child_command.env("TERM", TERM);
        child_command.env("COLORTERM", TRUE_COLOR);
        child_command.stdin(Stdio::from(slave.try_clone()?));
        child_command.stdout(Stdio::from(slave.try_clone()?));
        child_command.stderr(Stdio::from(slave));

        // SAFETY: the closure only calls async-signal-safe functions between
        // fork and exec.
        unsafe {
            child_command.pre_exec(move || {
                // A new session makes the pty the controlling terminal.
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }

                // The slave descriptor may already have been replaced by fd 0
                // by the time this runs, so try both.
                let request = libc::TIOCSCTTY as IoctlRequest;
                if libc::ioctl(slave_fd, request, 0) == -1 && libc::ioctl(0, request, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }

        // The fork inherits the calling thread's mask, so install the command's
        // for the duration of the spawn and put the thread back afterwards.
        let _restore_mask = RestoredMask(command.child_signal_mask().map(SignalMask::apply).transpose()?);
        let child = child_command.spawn()?;
        Ok(Self {
            master,
            child,
            reaped: false,
        })
    }

    /// Returns an independent handle for reading the client's output.
    ///
    /// A terminal reads on its own thread while it waits for the client, so
    /// the master descriptor can be duplicated and moved out of the `Pty`.
    pub fn try_clone_reader(&self) -> io::Result<PtyReader> {
        Ok(PtyReader(self.master.try_clone()?))
    }

    /// Closes the read side.
    ///
    /// On Unix a cloned reader ends on its own when the client exits, so this
    /// only drops the `Pty`'s own descriptor.
    pub fn close(&mut self) {
        // Nothing to do: the client's exit closes the slave side.
    }

    /// Resizes the pty.
    pub fn resize(&mut self, size: PtySize) -> io::Result<()> {
        set_window_size(self.master.as_raw_fd(), size)
    }

    /// Waits for the client to exit and returns its status.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.reaped = true;
        self.child.wait()
    }

    /// Terminates the client.
    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()?;
        let _ = self.wait();
        Ok(())
    }

    /// Writes one reply the terminal owes the program.
    ///
    /// A Unix pty passes an APC unchanged; only the Windows console host needs
    /// the reply re-encoded (ADR 095).
    pub fn write_reply(&mut self, buf: &[u8]) -> io::Result<()> {
        self.master.write_all(buf)
    }

    /// Returns the client's exit status once it has exited, without blocking.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        if status.is_some() {
            self.reaped = true;
        }
        Ok(status)
    }

    /// Returns the client's process id.
    pub fn process_id(&self) -> u32 {
        self.child.id()
    }

    /// Returns the master file descriptor, which `tcgetpgrp` needs to find the
    /// foreground process group.
    pub fn master_fd(&self) -> i32 {
        self.master.as_raw_fd()
    }
}

/// Sets the terminal size of a pty.
fn set_window_size(master_fd: i32, size: PtySize) -> io::Result<()> {
    let window = libc::winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };

    // SAFETY: the descriptor is a live pty master and the window is a valid
    // `winsize`.
    let result = unsafe { libc::ioctl(master_fd, libc::TIOCSWINSZ as IoctlRequest, &window) };
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Read for Pty {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        read_master(&mut self.master, buf)
    }
}

/// The read half of a [`Pty`], safe to move to another thread.
pub struct PtyReader(File);

impl Read for PtyReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        read_master(&mut self.0, buf)
    }
}

/// Reads the master side, treating `EIO` as the pty's end of file.
fn read_master(master: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    match master.read(buf) {
        // Once every slave descriptor is closed the master reports EIO; that is
        // this pty's end of file.
        Err(error) if error.raw_os_error() == Some(libc::EIO) => Ok(0),
        other => other,
    }
}

impl Write for Pty {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.master.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.master.flush()
    }
}

impl DeviceComm for Pty {
    fn resize(&mut self, size: PtySize) -> io::Result<()> {
        Self::resize(self, size)
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell() -> &'static str {
        "/bin/sh"
    }

    fn read_to_string(pty: &mut Pty) -> String {
        let mut output = Vec::new();
        pty.read_to_end(&mut output).expect("read");
        String::from_utf8_lossy(&output).into_owned()
    }

    #[test]
    fn a_command_writes_to_its_output() {
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell()).args(["-c", "printf hello"]),
            PtySize::default(),
        )
        .expect("spawn");

        let text = read_to_string(&mut pty);
        assert!(text.contains("hello"), "output was {text:?}");
        assert!(pty.wait().expect("wait").success());
    }

    #[test]
    fn the_window_size_is_visible_to_the_client() {
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell()).args(["-c", "stty size"]),
            PtySize::new(80, 24),
        )
        .expect("spawn");

        let text = read_to_string(&mut pty);
        assert!(text.contains("24 80"), "output was {text:?}");
        assert!(pty.wait().expect("wait").success());
    }

    #[test]
    fn the_client_sees_the_terminals_own_environment() {
        // The parent's own environment can already be the right one, which
        // would let this pass without the pty setting anything. Rerun under
        // sentinels so the case can only pass if the pty replaced them.
        const CHILD: &str = "WINTER_PTY_TERM_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let mut command = Command::new(std::env::current_exe().expect("the test binary"));
            command
                .arg("the_client_sees_the_terminals_own_environment")
                .arg("--nocapture")
                .env(CHILD, "1")
                .env("TERM", "winter-sentinel")
                .env("COLORTERM", "winter-sentinel");
            let status = command.status().expect("rerun the test with a sentinel environment");
            assert!(status.success(), "the sentinel run failed: {status}");
            return;
        }

        let mut pty = Pty::spawn(
            &PtyCommand::new(shell()).args(["-c", "printf '%s %s' \"$TERM\" \"$COLORTERM\""]),
            PtySize::default(),
        )
        .expect("spawn");

        assert_eq!(read_to_string(&mut pty).trim(), "xterm-256color truecolor");
        assert!(pty.wait().expect("wait").success());
    }

    #[test]
    fn a_removed_variable_is_not_inherited() {
        const CHILD: &str = "WINTER_PTY_REMOVED_CHILD";
        const VARIABLE: &str = "WINTER_PTY_REMOVED_VARIABLE";
        if std::env::var_os(CHILD).is_none() {
            let mut command = Command::new(std::env::current_exe().expect("the test binary"));
            command
                .arg("a_removed_variable_is_not_inherited")
                .arg("--nocapture")
                .env(CHILD, "1")
                .env(VARIABLE, "present");
            let status = command.status().expect("rerun the test with the sentinel environment");
            assert!(status.success(), "the sentinel run failed: {status}");
            return;
        }

        let mut pty = Pty::spawn(
            &PtyCommand::new(shell())
                .args(["-c", &format!("printf '%s' \"${{{VARIABLE}-unset}}\"")])
                .env_remove(VARIABLE),
            PtySize::default(),
        )
        .expect("spawn");

        assert_eq!(read_to_string(&mut pty).trim(), "unset");
        assert!(pty.wait().expect("wait").success());
    }

    #[test]
    fn the_exit_status_is_reported() {
        let mut pty = Pty::spawn(&PtyCommand::new(shell()).args(["-c", "exit 3"]), PtySize::default()).expect("spawn");

        let _ = read_to_string(&mut pty);
        assert_eq!(pty.wait().expect("wait").code(), Some(3));
    }

    #[test]
    fn concurrent_spawns_each_get_their_own_terminal() {
        // CI hit `spawn` failing with EPERM while its sibling tests passed.
        // `ptsname` answers from a buffer shared by the whole process, so two
        // spawns at the same moment can name the same slave, and the second
        // child's `TIOCSCTTY` then fails because another session owns it.
        //
        // Each pty is held until every name is in. A thread that drops its own
        // gives the number back, and the next spawn is handed `/dev/pts/1`
        // again — three of the eight did on the arm runner — which is reuse,
        // not two clients on one terminal.
        let threads: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(|| {
                    let mut pty =
                        Pty::spawn(&PtyCommand::new(shell()).args(["-c", "tty"]), PtySize::default()).expect("spawn");
                    let name = read_to_string(&mut pty).trim().to_owned();
                    (pty, name)
                })
            })
            .collect();

        let spawned: Vec<(Pty, String)> = threads.into_iter().map(|handle| handle.join().expect("join")).collect();
        let names: Vec<String> = spawned.iter().map(|(_, name)| name.clone()).collect();
        let unique: std::collections::HashSet<&String> = names.iter().collect();
        assert_eq!(unique.len(), names.len(), "terminals: {names:?}");
    }

    #[test]
    fn a_session_leader_can_still_spawn_a_pty() {
        // A desktop can hand the shell to a systemd user service, which makes
        // this process a session leader before `main`. Opening the slave must
        // not adopt it as that session's controlling terminal, or the client's
        // `setsid`/`TIOCSCTTY` fails with EPERM.
        const CHILD: &str = "WINTER_PTY_SESSION_LEADER";
        if std::env::var_os(CHILD).is_some() {
            let mut pty = Pty::spawn(
                &PtyCommand::new(shell()).args(["-c", "printf ready"]),
                PtySize::default(),
            )
            .expect("a session leader can spawn a pty");
            let text = read_to_string(&mut pty);
            assert!(text.contains("ready"), "output was {text:?}");
            return;
        }

        let mut command = Command::new(std::env::current_exe().expect("the test binary"));
        command
            .arg("a_session_leader_can_still_spawn_a_pty")
            .arg("--nocapture")
            .env(CHILD, "1");
        // SAFETY: the closure only calls `setsid`, which is async-signal-safe.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let status = command.status().expect("rerun the test as a session leader");
        assert!(status.success(), "the session-leader run failed: {status}");
    }

    #[test]
    fn input_reaches_the_client() {
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell()).args(["-c", "read x; printf 'got:%s' \"$x\""]),
            PtySize::default(),
        )
        .expect("spawn");

        pty.write_all(b"abc\n").expect("write");
        let text = read_to_string(&mut pty);
        assert!(text.contains("got:abc"), "output was {text:?}");
        assert!(pty.wait().expect("wait").success());
    }

    #[test]
    fn a_command_sees_the_environment_it_was_given() {
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell())
                .args(["-c", "printf '%s' \"$WINTER_TEST_VALUE\""])
                .env("WINTER_TEST_VALUE", "present"),
            PtySize::default(),
        )
        .expect("spawn");

        assert_eq!(read_to_string(&mut pty).trim(), "present");
        assert!(pty.wait().expect("wait").success());
    }

    #[test]
    fn a_command_runs_in_the_directory_it_was_given() {
        let directory = std::env::temp_dir().canonicalize().expect("temp dir");
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell()).args(["-c", "pwd"]).current_dir(&directory),
            PtySize::default(),
        )
        .expect("spawn");

        let printed = std::path::PathBuf::from(read_to_string(&mut pty).trim());
        assert_eq!(printed.canonicalize().expect("printed dir"), directory);
        assert!(pty.wait().expect("wait").success());
    }

    #[test]
    fn resize_is_accepted_while_the_client_runs() {
        let mut pty = Pty::spawn(&PtyCommand::new(shell()).args(["-c", "read x"]), PtySize::default()).expect("spawn");

        pty.resize(PtySize::new(100, 30)).expect("resize");
        pty.write_all(b"\n").expect("write");
        let _ = read_to_string(&mut pty);
        pty.wait().expect("wait");
    }

    /// The client is forked from the spawning thread, so the mask given to the
    /// command is the one the direct child inherits — and the thread keeps its
    /// own. `grep` is the client itself rather than a child of a shell: Ubuntu's
    /// dash resets the mask before running a command, so a grandchild would not
    /// show what the pty handed over.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_client_inherits_the_signal_mask_it_was_given() {
        // Block SIGINT on this thread, capture that mask, then restore the
        // thread so the only way the client can have it is from the command.
        let mut blocked = unsafe { std::mem::zeroed::<libc::sigset_t>() };
        // SAFETY: the set is zeroed and both calls only touch it.
        unsafe {
            libc::sigemptyset(&mut blocked);
            libc::sigaddset(&mut blocked, libc::SIGINT);
        }
        let mut previous = unsafe { std::mem::zeroed::<libc::sigset_t>() };
        // SAFETY: both sets are valid out-pointers.
        assert_eq!(
            unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &blocked, &mut previous) },
            0
        );
        let mask = SignalMask::current().expect("a mask");
        // SAFETY: `previous` is the mask `pthread_sigmask` wrote.
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut()) };

        let before = SignalMask::current().expect("a mask");
        let mut pty = Pty::spawn(
            &PtyCommand::new("grep")
                .args(["^SigBlk:", "/proc/self/status"])
                .signal_mask(mask),
            PtySize::default(),
        )
        .expect("spawn");

        assert_eq!(
            SignalMask::current().expect("a mask"),
            before,
            "the spawning thread's mask is restored"
        );

        let status = read_to_string(&mut pty);
        let blocked = status
            .split_whitespace()
            .nth(1)
            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
            .unwrap_or_else(|| panic!("no SigBlk line in {status:?}"));
        // SIGINT is signal 2; its bit is the second.
        assert_ne!(blocked & (1 << 1), 0, "SigBlk was {status:?}");
        assert!(pty.wait().expect("wait").success());
    }
}
