//! Console-host helper modules for the shell.
//!
//! The console host itself is Winter: the pty serves `server::console_loop`
//! inside the application process (ADR 097). This crate keeps the two pieces a
//! running host needs that the library deliberately leaves out — reading the
//! delegation pair from the registry and raising accessibility events — for the
//! shell to use.
//!
//! Windows only. On other targets the crate is empty.

#[cfg(windows)]
#[allow(unsafe_code)]
pub mod accessibility;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod registry;
