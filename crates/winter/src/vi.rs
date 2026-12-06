//! The vi-mode cursor and its motions.
//!
//! Ported from alacritty's `vi_mode.rs`, but addressed in document cells so the
//! cursor survives scrolling; the buffer's text is what the motions read. The
//! motion set is split across changes: navigation first, then word, bracket and
//! paragraph motions.

/// A vi-mode motion, as the host's key map reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViMotion {
    Up,
    Down,
    Left,
    Right,
    First,
    Last,
    FirstOccupied,
    High,
    Middle,
    Low,
    WordLeft,
    WordRight,
    WordLeftEnd,
    WordRightEnd,
    Bracket,
    ParagraphUp,
    ParagraphDown,
}

/// The vi-mode cursor, in document cells `(column, row)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViCursor {
    point: (i32, i32),
}

impl ViCursor {
    /// Places the cursor at a document cell.
    pub const fn new(point: (i32, i32)) -> Self {
        Self { point }
    }

    /// The document cell the cursor is on.
    pub const fn point(self) -> (i32, i32) {
        self.point
    }
}
