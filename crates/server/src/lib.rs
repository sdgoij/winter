//! # winter-server
//!
//! The console server: the API surface a client process talks to, and the
//! handles and wait queues behind it. Ported from `src/server`.
//!
//! Upstream's server is built around the console driver: `ConDrvDeviceComm`
//! talks to it, `Entrypoints` receives its messages, `WinNTControl` wraps the
//! NT object manager, and the API dispatchers are the routine table the driver
//! indexes. None of that exists for a portable terminal, which speaks to a
//! pty instead (ADRs 015 and 016). What this crate keeps is the portable
//! policy, bookkeeping, and the pty layer the application runs a shell on.
//!
//! ## Modules
//!
//! - [`console_shim_policy`] — `ConsoleShimPolicy`, the cmd and PowerShell
//!   compatibility shims
//! - [`api_message_state`] — `ApiMessageState`, where one console API message is
//!   in reading its request and writing its reply
//! - [`console_abi`] — the driver's message ABI, from the vendored DDK headers:
//!   `condrv` (IO structures and control codes) and `conmsgl1` (layer-1
//!   requests)
//! - [`pty`] — the pty façade: `PtySize`, `PtyCommand` and the platform `Pty`
//! - [`device_comm`] — `DeviceComm`, the byte stream to the client
//!
//! The two pty backends are the only modules allowed to use `unsafe` today
//! (ADR 016). ADR 097 brings the console host's own modules in behind a
//! `conhost` feature; each of those carries its own `#[allow(unsafe_code)]`.

#[cfg(windows)]
#[allow(unsafe_code)]
mod conpty;
#[cfg(unix)]
#[allow(unsafe_code)]
mod posix_pty;

pub mod api_message_state;
pub mod console_abi;
pub mod console_shim_policy;
pub mod device_comm;
pub mod pty;
