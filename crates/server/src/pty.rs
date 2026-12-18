//! Pseudo terminal — spawn a client and talk to it through a pty.
//!
//! This is the port's own layer (ADR 016): upstream has no pty because conhost
//! *is* the console. The shared types live here; the two backends are
//! `conpty` (Windows) and `posix_pty` (Unix), and each supplies a `Pty` with
//! the same API.
//!
//! The API is blocking. An event loop splits the handle in the application
//! layer rather than here.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

pub use crate::device_comm::DeviceComm;

#[cfg(windows)]
pub use crate::conpty::{Pty, PtyReader, wait_for_exit};
#[cfg(unix)]
pub use crate::posix_pty::{Pty, PtyReader, SignalMask};

/// The size of a pseudo terminal, in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    /// The width in columns.
    pub cols: u16,
    /// The height in rows.
    pub rows: u16,
}

impl PtySize {
    /// The default terminal size.
    pub const DEFAULT: Self = Self { cols: 80, rows: 24 };

    /// Creates a size.
    pub const fn new(cols: u16, rows: u16) -> Self {
        Self { cols, rows }
    }
}

impl Default for PtySize {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The program and arguments to run in the pseudo terminal.
///
/// The working directory and the environment are inherited from this process
/// unless the caller sets them. `TERM` and `COLORTERM` are always set: the pty
/// describes the terminal the client is drawing for, since the inherited values
/// (or none at all) describe some other terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtyCommand {
    program: OsString,
    args: Vec<OsString>,
    current_dir: Option<PathBuf>,
    environment: Vec<(OsString, OsString)>,
    removed_environment: Vec<OsString>,
    clear_environment: bool,
    #[cfg(unix)]
    signal_mask: Option<SignalMask>,
}

impl PtyCommand {
    /// Creates a command for `program`.
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            current_dir: None,
            environment: Vec::new(),
            removed_environment: Vec::new(),
            clear_environment: false,
            #[cfg(unix)]
            signal_mask: None,
        }
    }

    /// Adds one argument.
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Adds several arguments.
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Runs the client in `directory` instead of the inherited one.
    pub fn current_dir(mut self, directory: impl Into<PathBuf>) -> Self {
        self.current_dir = Some(directory.into());
        self
    }

    /// Sets one environment variable for the client, overriding the inherited
    /// value if there is one.
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.environment.push((key.into(), value.into()));
        self
    }

    /// Adds several environment variables.
    pub fn envs<I, K, V>(mut self, environment: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<OsString>,
        V: Into<OsString>,
    {
        self.environment
            .extend(environment.into_iter().map(|(key, value)| (key.into(), value.into())));
        self
    }

    /// Removes one inherited environment variable from the client.
    ///
    /// Variables set with [`env`](Self::env) still take effect; the removal
    /// only suppresses what would otherwise be inherited from this process.
    pub fn env_remove(mut self, key: impl Into<OsString>) -> Self {
        self.removed_environment.push(key.into());
        self
    }

    /// Starts the client with only the variables set on this command, rather
    /// than inheriting this process's environment.
    pub fn env_clear(mut self) -> Self {
        self.clear_environment = true;
        self
    }

    /// Replaces the arguments while keeping the program, directory,
    /// environment and signal mask.
    pub fn with_arguments<I, S>(mut self, arguments: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args = arguments.into_iter().map(Into::into).collect();
        self
    }

    /// Starts the client with `mask` instead of the calling thread's mask.
    ///
    /// This is for a host that spawns on a worker thread but wants the client
    /// to have the signals the foreground thread has.
    #[cfg(unix)]
    pub fn signal_mask(mut self, mask: SignalMask) -> Self {
        self.signal_mask = Some(mask);
        self
    }

    /// Returns the mask the client should start with, if one was set.
    #[cfg(unix)]
    pub fn child_signal_mask(&self) -> Option<&SignalMask> {
        self.signal_mask.as_ref()
    }

    /// Returns the program.
    pub fn program(&self) -> &OsStr {
        &self.program
    }

    /// Returns the arguments.
    pub fn arguments(&self) -> impl Iterator<Item = &OsStr> {
        self.args.iter().map(OsString::as_os_str)
    }

    /// Returns the working directory, if one was set.
    pub fn working_directory(&self) -> Option<&Path> {
        self.current_dir.as_deref()
    }

    /// Returns the variables set on this command, in insertion order.
    pub fn environment(&self) -> impl Iterator<Item = (&OsStr, &OsStr)> {
        self.environment
            .iter()
            .map(|(key, value)| (key.as_os_str(), value.as_os_str()))
    }

    /// Returns the inherited variables removed from this command.
    pub fn removed_environment(&self) -> impl Iterator<Item = &OsStr> {
        self.removed_environment.iter().map(OsString::as_os_str)
    }

    /// Whether the client inherits this process's environment.
    pub fn inherits_environment(&self) -> bool {
        !self.clear_environment
    }

    /// Whether any variable was set on this command.
    pub fn has_environment(&self) -> bool {
        !self.environment.is_empty()
    }

    /// Whether any inherited variable was removed from this command.
    pub fn has_removed_environment(&self) -> bool {
        !self.removed_environment.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_keeps_its_program_and_arguments() {
        let command = PtyCommand::new("/bin/sh").args(["-c", "echo hi"]);
        assert_eq!(command.program(), OsStr::new("/bin/sh"));
        assert_eq!(
            command.arguments().collect::<Vec<_>>(),
            vec![OsStr::new("-c"), OsStr::new("echo hi")]
        );
    }

    #[test]
    fn a_command_carries_its_directory_and_environment() {
        let command = PtyCommand::new("sh")
            .current_dir("/tmp")
            .env("A", "1")
            .envs([("B", "2")]);

        assert_eq!(command.working_directory(), Some(std::path::Path::new("/tmp")));
        assert_eq!(
            command.environment().collect::<Vec<_>>(),
            vec![(OsStr::new("A"), OsStr::new("1")), (OsStr::new("B"), OsStr::new("2"))]
        );
        assert!(command.inherits_environment());
        assert!(command.has_environment());
    }

    #[test]
    fn a_command_can_remove_an_inherited_variable() {
        let command = PtyCommand::new("sh").env_remove("RUSTUP_TOOLCHAIN");

        assert_eq!(
            command.removed_environment().collect::<Vec<_>>(),
            vec![OsStr::new("RUSTUP_TOOLCHAIN")]
        );
        assert!(command.inherits_environment());
        assert!(!command.has_environment());
        assert!(command.has_removed_environment());
    }

    #[test]
    fn replacing_the_arguments_keeps_the_rest_of_the_command() {
        let command = PtyCommand::new("sh")
            .args(["-c", "old"])
            .current_dir("/tmp")
            .env("A", "1")
            .env_remove("B")
            .with_arguments(["-c", "new"]);

        assert_eq!(
            command.arguments().collect::<Vec<_>>(),
            vec![OsStr::new("-c"), OsStr::new("new")]
        );
        assert_eq!(command.working_directory(), Some(std::path::Path::new("/tmp")));
        assert_eq!(
            command.environment().collect::<Vec<_>>(),
            vec![(OsStr::new("A"), OsStr::new("1"))]
        );
        assert_eq!(command.removed_environment().collect::<Vec<_>>(), vec![OsStr::new("B")]);
    }

    #[test]
    fn a_cleared_command_does_not_inherit_the_environment() {
        let command = PtyCommand::new("sh").env_clear();
        assert!(!command.inherits_environment());
        assert!(!command.has_environment());
        assert_eq!(command.working_directory(), None);
    }

    #[test]
    fn the_default_size_is_eighty_by_twenty_four() {
        assert_eq!(PtySize::default(), PtySize::new(80, 24));
    }

    #[cfg(unix)]
    #[test]
    fn a_command_has_no_signal_mask_by_default() {
        assert!(PtyCommand::new("sh").child_signal_mask().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_command_carries_a_signal_mask() {
        let mask = SignalMask::current().expect("a mask");
        let command = PtyCommand::new("sh").signal_mask(mask);

        assert_eq!(command.child_signal_mask(), Some(&mask));
    }
}
