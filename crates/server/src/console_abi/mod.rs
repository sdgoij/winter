//! The console driver's message ABI.
//!
//! Ported from the DDK headers the Windows Terminal repo vendors under
//! `dep/Console/`: `condrv.h` (the driver's IO structures and control codes) and
//! `conmsgl1.h` (the layer-1 request messages). These layouts are the contract
//! between the driver and the server; the tests pin their sizes to the C
//! `sizeof`s. The FFI that submits them is the future `conhost` backend
//! (ADR 097).

pub mod condrv;
pub mod conmsgl1;
pub mod conmsgl2;
pub mod conmsgl3;
pub mod ntcon;
pub mod wincon;
