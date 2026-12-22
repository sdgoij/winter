use std::io;
use std::sync::Arc;
use std::time::Instant;

use winter::term_connection::Connection;

use crate::dto::{Cell, ColorTableDto, Event, Scroll, ScrollState, Selection, Snapshot};
use crate::error::HandleError;
use crate::input::{InputEvent, KeyEvent, MouseEvent};
use crate::owner::{Command, Owner};

/// A handle to a terminal owned by its dedicated Engine thread.
///
/// Clones share the serialized command queue. The Engine itself remains on the
/// owner thread because it is `Send` but not `Sync`.
#[derive(Clone)]
pub struct TerminalHandle {
    owner: Arc<Owner>,
}

impl TerminalHandle {
    /// Creates a terminal over the connection the host owns.
    pub fn create(connection: Box<dyn Connection>, columns: i32, rows: i32) -> io::Result<Self> {
        let owner = Owner::spawn(connection, columns, rows)?;
        Ok(Self { owner: Arc::new(owner) })
    }

    /// Alias for [`create`](Self::create).
    pub fn new(connection: Box<dyn Connection>, columns: i32, rows: i32) -> io::Result<Self> {
        Self::create(connection, columns, rows)
    }

    /// Sends text, paste, raw bytes, or a portable key event.
    pub fn input(&self, event: InputEvent) -> Result<(), HandleError> {
        self.owner.request(move |response| Command::Input { event, response })
    }

    /// Sends a portable hardware key event.
    pub fn key(&self, event: KeyEvent) -> Result<(), HandleError> {
        self.input(InputEvent::Key(event))
    }

    /// Pastes text through Winter's bracketed-paste filter.
    pub fn paste(&self, text: &str) -> Result<String, HandleError> {
        let text = text.to_owned();
        self.owner.request(move |response| Command::Paste { text, response })
    }

    /// Sends raw input bytes to the connection.
    pub fn bytes(&self, bytes: &[u8]) -> Result<(), HandleError> {
        let bytes = bytes.to_vec();
        self.owner.request(move |response| Command::Bytes { bytes, response })
    }

    /// Reports host focus and returns any focus report requested by the program.
    pub fn focus(&self, focused: bool) -> Result<Option<String>, HandleError> {
        self.owner.request(move |response| Command::Focus { focused, response })
    }

    /// Resizes the terminal and its connection.
    pub fn resize(&self, columns: i32, rows: i32) -> Result<(), HandleError> {
        self.owner.request(move |response| Command::Resize {
            columns,
            rows,
            response,
        })
    }

    /// Moves the view and returns its resulting scroll state.
    pub fn scroll(&self, target: Scroll) -> Result<ScrollState, HandleError> {
        self.owner.request(move |response| Command::Scroll { target, response })
    }

    /// Reads the current scroll state.
    pub fn scroll_state(&self) -> Result<ScrollState, HandleError> {
        self.owner.request(|response| Command::ScrollState { response })
    }

    /// Starts a pointer selection at a screen cell and returns the click count.
    pub fn press(&self, cell: Cell, now: Instant) -> Result<usize, HandleError> {
        self.owner
            .request(move |response| Command::Press { cell, now, response })
    }

    /// Extends the current pointer selection to a screen cell.
    pub fn drag(&self, cell: Cell) -> Result<(), HandleError> {
        self.owner.request(move |response| Command::Drag { cell, response })
    }

    /// Moves a drag held outside the grid and returns the resulting scroll state.
    pub fn drag_scroll(&self, outside: i32, now: Instant) -> Result<ScrollState, HandleError> {
        self.owner
            .request(move |response| Command::DragScroll { outside, now, response })
    }

    /// Sends a mouse event to a program that tracks the mouse.
    pub fn mouse(&self, event: MouseEvent) -> Result<bool, HandleError> {
        self.owner.request(move |response| Command::Mouse { event, response })
    }

    /// Copies the selection separately from the visible rows.
    pub fn selection(&self) -> Result<Option<Selection>, HandleError> {
        self.owner.request(|response| Command::SelectionGet { response })
    }

    /// Replaces the selection in document coordinates.
    pub fn set_selection(&self, selection: Option<Selection>) -> Result<(), HandleError> {
        self.owner
            .request(move |response| Command::SelectionSet { selection, response })
    }

    /// Clears the selection.
    pub fn clear_selection(&self) -> Result<(), HandleError> {
        self.owner.request(|response| Command::ClearSelection { response })
    }

    /// Selects the whole document.
    pub fn select_all(&self) -> Result<(), HandleError> {
        self.owner.request(|response| Command::SelectAll { response })
    }

    /// Copies the selected text through Winter's buffer copy path.
    pub fn selection_text(&self) -> Result<Option<String>, HandleError> {
        self.owner.request(|response| Command::SelectionText { response })
    }

    /// Drains connection output into the terminal.
    pub fn pump(&self) -> Result<bool, HandleError> {
        self.owner.request(|response| Command::Pump { response })
    }

    /// Pumps before taking a copied snapshot; contiguous snapshot requests share
    /// one frame in the owner thread.
    pub fn snapshot(&self) -> Result<Snapshot, HandleError> {
        self.owner.request(|response| Command::Snapshot { response })
    }

    /// Takes terminal events, using the owner thread's current time for bells.
    pub fn events(&self) -> Result<Vec<Event>, HandleError> {
        self.owner.request(|response| Command::Events { response })
    }

    /// Copies the Engine's shared colour table into a neutral DTO.
    pub fn color_table(&self) -> Result<ColorTableDto, HandleError> {
        self.owner.request(|response| Command::ColorTable { response })
    }

    /// Closes the connection, pumps the exit, and returns pending events.
    /// Repeated close calls are idempotent; later commands report
    /// [`HandleError::Closed`].
    pub fn close(&self) -> Result<Vec<Event>, HandleError> {
        self.owner.close()
    }

    /// Whether close has been requested.
    pub fn is_closed(&self) -> bool {
        self.owner.is_closed()
    }
}
