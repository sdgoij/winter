//! The Winter console host.
//!
//! This crate is the host application around `server`'s ported console host: the
//! pieces a running `conhost` needs that the library deliberately leaves out —
//! reading the delegation pair from the registry and raising accessibility
//! events. The binary in `main.rs` wires them to `server::console_loop`.
//!
//! Windows only. On other targets the crate is empty.

#[cfg(windows)]
#[allow(unsafe_code)]
pub mod accessibility;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod registry;
