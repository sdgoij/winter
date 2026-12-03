//! # winter-types
//!
//! Core terminal types — color, character attributes, rendering metadata, and viewport.
//! Ported from Microsoft's Windows Terminal C++ types and buffer modules.
//!
//! ## Modules
//!
//! - [`text_color`] — `TextColor` enum for default/indexed/RGB color states
//! - [`cursor_type`] — `CursorType` enum for cursor shapes
//! - [`character_attrs`] — `CharacterAttributes` bitflags
//! - [`underline_style`] — `UnderlineStyle` enum
//! - [`mark_kind`] — `MarkKind` enum for cell marking
//! - [`text_attribute`] — `TextAttribute` for character rendering attributes
//! - [`charsets`] — 94/96-character translation tables
//! - [`dispatch_types`] — VT parameter types, dispatch enums, and mode flags
//! - [`input_modes`] — the snapshot of input-affecting modes an input engine reads
//! - [`input_record`] — console input records and their control-key state
//! - [`paste`] — filtering clipboard text before it reaches the pty
//! - [`sgr_stack`] — `SgrStack` for XTPUSHSGR / XTPOPSGR
//! - [`viewport`] — `Viewport` screen dimension type
//! - [`line_rendition`] — `LineRendition` for DECDHL/DECSWL/DECDWL
//! - [`codepoint_width`] — Unicode width detection
//! - [`color_fix`] — Oklab perceptual colour nudging
//! - [`theme_utils`] — Light/dark theme detection
//! - [`color_table`] — 16-color palette management
//! - [`virtual_key`] — the virtual-key codes a console input record carries
//! - [`device_attributes`] — the DA1 attribute ids a response carries
//! - [`wait_termination`] — `WaitTerminationReason`, why a console wait woke
//! - [`reply_data_type`] — `ReplyDataType`, what a queued wait will reply with
//! - [`hresult`] — `HResult`, the status a console API routine returns
//! - [`ntstatus`] — `NtStatus`, the status a completed console request carries

pub mod character_attrs;
pub mod charsets;
pub mod codepoint_width;
pub mod color_fix;
pub mod color_table;
pub mod cursor_type;
pub mod device_attributes;
pub mod dispatch_types;
pub mod hresult;
pub mod input_modes;
pub mod input_record;
pub mod line_rendition;
pub mod mark_kind;
pub mod ntstatus;
pub mod paste;
pub mod reply_data_type;
pub mod sgr_stack;
pub mod text_attribute;
pub mod text_color;
pub mod theme_utils;
pub mod underline_style;
pub mod viewport;
pub mod virtual_key;
pub mod wait_termination;

// Re-export key types.
pub use character_attrs::CharacterAttributes;
pub use codepoint_width::codepoint_width;
pub use color_table::ColorTable;
pub use cursor_type::CursorType;
pub use device_attributes::DeviceAttributes;
pub use dispatch_types::*;
pub use hresult::HResult;
pub use input_modes::InputModes;
pub use input_record::{
    ControlKeyState, FocusEventRecord, InputRecord, KeyEventRecord, MenuEventRecord, MouseEventFlags, MouseEventRecord,
    WindowSizeEventRecord,
};
pub use line_rendition::LineRendition;
pub use mark_kind::MarkKind;
pub use ntstatus::NtStatus;
pub use paste::{FilterOption, filter_string_for_paste};
pub use reply_data_type::ReplyDataType;
pub use sgr_stack::SgrStack;
pub use text_attribute::TextAttribute;
pub use text_color::{ColorType, TextColor};
pub use underline_style::UnderlineStyle;
pub use viewport::Viewport;
pub use wait_termination::WaitTerminationReason;
