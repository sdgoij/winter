//! The platform-neutral Rust boundary for a mobile terminal host.
//!
//! `TerminalHandle` owns no raw pointer and exposes no Android/JNI types. Its
//! worker serializes commands around Winter's `Send`-only `Engine`; snapshots,
//! selections, colours, input and events are copied into this crate's DTOs.
//! `Queue` is useful for host tests, but is not a shipped terminal backend.

mod dto;
mod error;
mod handle;
mod input;
mod owner;

// Android JNI glue has its own named exemption; this is not the Node addon's.
#[allow(unsafe_code)]
mod jni;

#[cfg(test)]
mod tests;

pub use dto::{
    Attribute, Cell, Color, ColorAliases, ColorTableDto, Cursor, CursorShape, Event, GraphemeSpan, ImageBand, Mark,
    Row, Run, Scroll, ScrollState, Selection, Snapshot, UnderlineStyle,
};
pub use error::HandleError;
pub use handle::TerminalHandle;
pub use input::{
    InputEvent, Key, KeyEvent, Modifiers, MouseButton, MouseButtons, MouseEvent, MouseEventKind, WheelAxis,
};
pub use jni::{JniError, create_handle, register_connection};
