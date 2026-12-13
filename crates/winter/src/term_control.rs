//! The terminal a pane controls, ported from `ControlCore`.
//!
//! `ControlCore` is the part of a Windows Terminal control that has no XAML: the
//! terminal, its connection, the events it raises and the state the widget asks
//! about. `TermControl` is the XAML half. This port's control is each shell's
//! pane: it translates its toolkit's events and paints, and it owns the viewport
//! and the selection, which ADR 019 keeps in the application (ADR 036).
//!
//! The connection is a trait object, so a test drives a whole terminal from a
//! byte buffer with no pty in sight.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use term::Terminal;
use term::input::{KeyEvent, MouseEvent};
use types::color_table::{ColorAlias, ColorTable};
use types::{CursorStyle, CursorType, InputModes};

use crate::term_connection::Connection;
use crate::term_events::TerminalEvent;
use crate::view::Selection;
use crate::visual_bell::VisualBell;
use crate::{grid, view::View};

/// A handle to the active page's buffer, so a search can run off the host
/// thread.
///
/// The handle is `Send + Sync`, keeps the buffer alive after the control is
/// dropped, and reads under the buffer's own lock.
#[derive(Clone)]
pub struct SearchHandle {
    buffer: Arc<std::sync::RwLock<buffer::TextBuffer>>,
}

impl SearchHandle {
    /// Finds `query` in the document, history included.
    pub fn find(&self, query: &str) -> Vec<buffer::TextMatch> {
        let buffer = self.buffer.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        buffer.find_text(query)
    }

    /// Finds the matches `find` reports in the document, history included.
    ///
    /// `find` owns the search syntax; the handle only supplies the text and
    /// maps the result back to document coordinates.
    pub fn find_with<F>(&self, find: F) -> Vec<buffer::TextMatch>
    where
        F: FnMut(&str, usize) -> Option<(usize, usize)>,
    {
        let buffer = self.buffer.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        buffer.find_text_with(find)
    }
}

/// The cells that end a word for semantic selection, matching alacritty's
/// default; a host may add its own (Zed adds `─`).
const DEFAULT_SEMANTIC_ESCAPE_CHARS: &str = ",│`|:\"' ()[]{}<>\t";

/// A terminal and the shell behind it.
pub struct Control {
    terminal: Terminal,
    connection: Box<dyn Connection>,
    /// The flash a bell started, until it fades.
    bell: VisualBell,
    /// Events found but not yet taken.
    events: Vec<TerminalEvent>,
    /// The title the program set with OSC 0/2.
    title: Option<String>,
    /// The working directory the program reported, when it named one.
    working_directory: Option<String>,
    /// The native path the program reported with ConEmu's OSC 9;9, when it did.
    ///
    /// Unlike [`working_directory`](Self::working_directory), which may be an
    /// OSC 7 URI, this is a path a new tab can be started in (ADR 108).
    native_working_directory: Option<String>,
    /// The cursor blink state last observed, so a change is one event.
    last_cursor_blinking: Option<bool>,
    /// The grid size the terminal and the connection were last told about.
    size: (i32, i32),
    /// The shape the cursor is drawn with until the program picks one.
    default_cursor_style: CursorType,
    /// The output stream ended.
    exited: bool,
    /// The exit code the backend reported, when it did.
    exit_code: Option<i32>,
    /// Whether the end has already been reported as an event.
    exit_reported: bool,
    /// Whether the terminal answers the program's queries.
    answer_queries: bool,
    /// The cells that end a word for semantic selection.
    semantic_escape_chars: String,
}

impl Control {
    /// Wraps `connection` in a terminal of `size` cells.
    pub fn new(connection: Box<dyn Connection>, size: (i32, i32)) -> Self {
        Self::new_with_scrollback(connection, size, buffer::DEFAULT_SCROLLBACK_HEIGHT)
    }

    /// Wraps `connection` in a terminal of `size` cells with `scrollback_height`
    /// rows of history.
    ///
    /// The limit is the host's configuration; the terminal's own reset keeps
    /// it. It applies to pages created from this point on.
    pub fn new_with_scrollback(connection: Box<dyn Connection>, size: (i32, i32), scrollback_height: i32) -> Self {
        let mut terminal = Terminal::new();
        terminal
            .dispatch_mut()
            .page_manager_mut()
            .set_scrollback_height(scrollback_height);
        terminal.resize(size.0, size.1);
        // OSC 777 and OSC 52 are ignored unless the application asks for them,
        // which is upstream's `DesktopNotification` and `ClipboardWrite`
        // optional features.
        terminal.set_optional_features(std::collections::HashSet::from([
            term::OptionalFeature::DesktopNotification,
            term::OptionalFeature::ClipboardWrite,
        ]));

        Self {
            terminal,
            connection,
            bell: VisualBell::default(),
            events: Vec::new(),
            title: None,
            working_directory: None,
            native_working_directory: None,
            last_cursor_blinking: None,
            size,
            default_cursor_style: CursorType::Legacy,
            exited: false,
            exit_code: None,
            exit_reported: false,
            answer_queries: true,
            semantic_escape_chars: DEFAULT_SEMANTIC_ESCAPE_CHARS.to_owned(),
        }
    }

    /// Makes the palette the built-in table with `scheme` on top.
    ///
    /// At creation the scheme fills the table before the shell can write to it,
    /// so a program's OSC 10/11 arrives later and wins. On a reload the file is
    /// the later word, so the table is rebuilt and a program's OSC colours go.
    #[cfg(feature = "settings")]
    pub fn apply_scheme(&mut self, scheme: Option<&settings::Scheme>) {
        let handle = self.color_table();
        let Ok(mut table) = handle.lock() else {
            return;
        };
        match scheme {
            Some(scheme) => scheme.apply(&mut table),
            None => table.reset(),
        }
    }

    /// The palette the pane paints with.
    pub fn color_table(&self) -> Arc<Mutex<ColorTable>> {
        self.terminal.dispatch().color_table()
    }

    /// The palette's default background and foreground, as `COLORREF`s.
    ///
    /// The scheme was already applied to the table, so reading it is the one
    /// place both shells agree on what the pane's colours are.
    pub fn default_colors(&self) -> (u32, u32) {
        let handle = self.color_table();
        let Ok(table) = handle.lock() else {
            return (0x000C_0C0C, 0x00CC_CCCC);
        };
        let entry = |alias: ColorAlias| {
            table
                .get(table.alias_index(alias))
                .map_or(0, |color| color.get_colorref())
        };
        (
            entry(ColorAlias::DefaultBackground),
            entry(ColorAlias::DefaultForeground),
        )
    }

    /// Ends the program and the connection behind it.
    ///
    /// A host that owns the pty — an embedding (ADR 082), an addon (ADR 084) —
    /// has to be able to end it, or a pane closed in the editor leaves a shell
    /// behind. The connection releases what it holds; the surface then reports
    /// the exit like any other.
    pub fn close(&mut self) {
        self.connection.close();
        self.exited = true;
    }

    /// Moves bytes from the connection into the parser and answers the program.
    ///
    /// Returns whether any bytes arrived, which is what tells a host that the
    /// screen may have changed since its last frame.
    pub fn pump(&mut self) -> bool {
        let mut bytes = Vec::new();
        if self.connection.drain_into(&mut bytes) {
            self.exited = true;
        }
        // The stream does not always end when the shell does: a ConPTY keeps
        // its pipe open, so the backend's process is asked too.
        if let Some(code) = self.connection.exit_status() {
            self.exited = true;
            self.exit_code = Some(code);
        } else if self.connection.exited() {
            self.exited = true;
        }
        if bytes.is_empty() {
            return false;
        }

        self.process(&bytes);
        true
    }

    /// Feeds bytes into the parser as if the program had written them.
    ///
    /// A host that read the output itself, or that injects it, uses this
    /// instead of [`pump`](Self::pump), which drains the connection.
    pub fn process(&mut self, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return false;
        }

        crate::trace::bytes("in", bytes);
        self.terminal.process_bytes(bytes);
        let responses = self.terminal.take_responses();
        if self.answer_queries {
            for response in responses {
                self.write_reply(&response);
            }
        }

        self.note_title();
        self.note_working_directory();
        self.note_clipboard();
        self.note_cursor_blinking();

        true
    }

    /// Records a title change as one event.
    fn note_title(&mut self) {
        let title = self.terminal.window_title().map(str::to_string);
        if let Some(title) = title
            && self.title.as_deref() != Some(title.as_str())
        {
            self.title = Some(title.clone());
            self.events.push(TerminalEvent::TitleChanged(title));
        }
    }

    /// Records the working directory the program reported, when it changed.
    fn note_working_directory(&mut self) {
        let native = self.terminal.take_conemu_working_directory();
        if native.is_some() {
            self.native_working_directory = native.clone();
        }
        let directory = native.or_else(|| self.terminal.current_working_directory().map(str::to_string));
        if directory != self.working_directory {
            self.working_directory = directory.clone();
            self.events.push(TerminalEvent::WorkingDirectoryChanged(directory));
        }
    }

    /// Takes any clipboard text the program asked the host to store.
    fn note_clipboard(&mut self) {
        if let Some(text) = self.terminal.take_clipboard_content() {
            self.events.push(TerminalEvent::ClipboardStore(text));
        }
    }

    /// Records a change in whether the program wants the cursor to blink.
    fn note_cursor_blinking(&mut self) {
        let blinking = {
            let buffer = self.terminal.page_manager_mut().active_page().buffer();
            let buffer = buffer.read().unwrap_or_else(|poisoned| poisoned.into_inner());
            buffer.cursor().is_blinking()
        };
        if let Some(previous) = self.last_cursor_blinking
            && previous != blinking
        {
            self.events.push(TerminalEvent::CursorBlinkingChanged(blinking));
        }
        self.last_cursor_blinking = Some(blinking);
    }

    /// Sends text to the program, as if it had been typed.
    pub fn write(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        crate::trace::text("out", text);
        if self.connection.write(text.as_bytes()).is_err() {
            self.exited = true;
        }
    }

    /// Sends one answer the program asked for.
    ///
    /// The reply goes through the backend's reply path, not its typing path:
    /// a ConPTY needs a kitty APC re-encoded to reach the program (ADR 095).
    fn write_reply(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        crate::trace::text("out", text);
        if self.connection.write_reply(text.as_bytes()).is_err() {
            self.exited = true;
        }
    }

    /// Encodes a key with the terminal's input modes and sends it.
    pub fn send_key(&mut self, event: &KeyEvent) {
        if let Some(bytes) = self.terminal.handle_key(event) {
            self.write(&bytes);
        }
    }

    /// Sends bytes to the program, as the terminal's own encoding would.
    ///
    /// A host that translated a key itself, or that feeds a program reading raw
    /// input, has bytes rather than text; they take the same path to the pty
    /// that typed text does.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        crate::trace::bytes("out", bytes);
        if self.connection.write(bytes).is_err() {
            self.exited = true;
        }
    }

    /// Tells the program whether the pane has focus.
    ///
    /// Only a program that asked for focus reporting (DECSET 1004) gets a
    /// report, and only on a change: a repeat of the state the terminal already
    /// sent produces nothing, which is upstream's `Terminal::FocusChanged`.
    pub fn focus(&mut self, focused: bool) -> Option<String> {
        let bytes = self.terminal.handle_focus(focused)?;
        self.write(&bytes);
        Some(bytes)
    }

    /// Sets the shape the cursor is drawn with until the program picks one.
    ///
    /// A program that never sends DECSCUSR leaves the choice to the host, and
    /// the [`grid::Screen`] snapshot says which of the two is in force.
    pub fn set_default_cursor_style(&mut self, shape: CursorType) {
        self.default_cursor_style = shape;
    }

    /// Turns the alternate screen's wheel into cursor keys, or off.
    ///
    /// DECSET 1007 is the host's setting in this port, so a shell can turn it
    /// off when the user asked the wheel to reach the program instead.
    pub fn set_alternate_scroll(&mut self, enabled: bool) {
        self.terminal.set_alternate_scroll(enabled);
    }

    /// Tells the terminal whether the host paints the images the kitty graphics
    /// protocol carries.
    ///
    /// With this off the protocol is ignored, including its capability query, so
    /// a client falls back to characters rather than painting into a terminal
    /// that would never show it (ADR 095).
    pub fn set_graphics_supported(&mut self, supported: bool) {
        self.terminal.set_graphics_supported(supported);
    }

    /// Drops the history and lifts the cursor's line to the top of the screen.
    pub fn clear_saved_screen(&mut self) {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let mut buffer = buffer.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        buffer.clear_saved_screen();
    }

    /// Drops the blank history rows a finished program left behind.
    pub fn shrink_to_used(&mut self) {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let mut buffer = buffer.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        buffer.shrink_to_used();
    }

    /// The terminal's input modes.
    ///
    /// The shell asks whether the pty wants Win32 input records, because that
    /// decides whether a printable key is sent as a key or left to its
    /// character event (ADR 056).
    pub fn input_modes(&self) -> InputModes {
        self.terminal.dispatch().input_modes()
    }

    /// The cursor's cell and whether it is drawn at `scroll`.
    ///
    /// The cursor belongs to the live screen, so a view scrolled into the
    /// history hides it, matching [`grid::snapshot_at`].
    pub fn cursor_at(&mut self, scroll: i32) -> (i32, i32, bool) {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let Ok(buffer) = buffer.read() else {
            return (0, 0, false);
        };
        let cursor = buffer.cursor();
        let (row, column) = cursor.position();
        (column, row, cursor.is_visible() && scroll == 0)
    }

    /// Whether the program asked for bracketed paste.
    pub fn bracketed_paste(&self) -> bool {
        self.terminal.dispatch().is_bracketed_paste()
    }

    /// Encodes a mouse event with the terminal's tracking mode and sends it.
    ///
    /// Returns whether the terminal wanted the event; a terminal that is not
    /// tracking the mouse owns the wheel and the clicks for itself.
    pub fn send_mouse(&mut self, event: &MouseEvent) -> bool {
        match self.terminal.handle_mouse(event) {
            Some(bytes) => {
                self.write(&bytes);
                true
            }
            None => false,
        }
    }

    /// Pastes text through the terminal's bracketed-paste filter.
    pub fn paste(&mut self, text: &str) -> String {
        let bytes = self.terminal.paste(text);
        self.write(&bytes);
        bytes
    }

    /// Tells the terminal and the program how large the grid is.
    pub fn resize(&mut self, columns: i32, rows: i32) {
        self.size = (columns, rows);
        self.terminal.resize(columns, rows);
        let _ = self.connection.resize(columns, rows);
    }

    /// The grid size in cells.
    pub fn size(&self) -> (i32, i32) {
        self.size
    }

    /// Whether the terminal answers the program's queries.
    ///
    /// A remoting viewer turns this off: the host is the one attached to the
    /// pty, so it is the only terminal that should answer (ADR 094). The
    /// responses are still drained, so they cannot accumulate.
    pub fn set_answer_queries(&mut self, enabled: bool) {
        self.answer_queries = enabled;
    }

    /// Whether the parser is between sequences and holds no partial character.
    ///
    /// A remoting keyframe may only be taken here (ADR 094).
    #[cfg(feature = "rehydrate")]
    pub fn is_at_boundary(&self) -> bool {
        self.terminal.is_at_boundary()
    }

    /// Serialises the terminal for a remoting keyframe.
    ///
    /// The bytes reconstruct the visible screen, modes, margins, cursor, title,
    /// colour table and charsets when fed to a fresh terminal of the same size.
    /// Call it only when [`is_at_boundary`](Self::is_at_boundary) is true.
    #[cfg(feature = "rehydrate")]
    pub fn rehydration(&mut self) -> Vec<u8> {
        term::rehydrate::keyframe(&mut self.terminal)
    }

    /// The title the program set, if it set one.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The working directory the program reported, if it reported one.
    pub fn working_directory(&self) -> Option<&str> {
        self.working_directory.as_deref()
    }

    /// The native directory the program reported with OSC 9;9, if it did.
    ///
    /// This is the value a new tab starts in; an OSC 7 URI is deliberately not
    /// returned, because it is not necessarily a path the host can enter
    /// (ADR 108).
    pub fn working_directory_path(&self) -> Option<&str> {
        self.native_working_directory.as_deref()
    }

    /// Records that the application's selection changed.
    pub(crate) fn selections_changed(&mut self) {
        self.events.push(TerminalEvent::SelectionsChanged);
    }

    /// Whether the program is tracking the mouse.
    pub fn is_tracking_mouse(&self) -> bool {
        self.terminal.is_tracking_mouse_input()
    }

    /// Takes what happened since the last call.
    ///
    /// A bell is reported once per flash, because the light ignores a bell that
    /// arrives while it is fading; an exit is reported once, because the stream
    /// stays ended.
    pub fn take_events(&mut self, now: Instant) -> Vec<TerminalEvent> {
        let mut events = std::mem::take(&mut self.events);

        if self.terminal.take_bell_requests() > 0 && self.bell.flash(now) {
            events.push(TerminalEvent::Bell);
        }
        for (title, body) in self.terminal.take_notifications() {
            events.push(TerminalEvent::Notification { title, body });
        }
        if self.exited && !self.exit_reported {
            self.exit_reported = true;
            events.push(TerminalEvent::Exited { code: self.exit_code });
        }

        events
    }

    /// Takes the DECPS notes the program asked for.
    pub fn take_sounds(&mut self) -> Vec<audio::Note> {
        self.terminal
            .take_sound_requests()
            .into_iter()
            .map(|note| audio::Note {
                number: note.note,
                velocity: note.velocity,
                duration: Duration::from_micros(u64::from(note.duration_micros)),
            })
            .collect()
    }

    /// The bell flash's opacity at `now`.
    pub fn bell_alpha(&self, now: Instant) -> Option<f32> {
        self.bell.alpha(now)
    }

    /// When a running bell flash needs its next frame.
    pub fn bell_repaint(&self, now: Instant) -> Option<Duration> {
        self.bell.next_repaint(now)
    }

    /// The visible rows, with their marks, for painting and scrolling.
    pub fn snapshot(&mut self, view: &View) -> grid::Screen {
        let scroll = view.scroll();
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let mut screen = match buffer.read() {
            Ok(buffer) => grid::snapshot_at(&buffer, scroll),
            Err(_) => grid::Screen::default(),
        };

        // DECSCUSR is the only cursor shape the terminal keeps; the host's
        // configured default stands in until the program picks one.
        let explicit = cursor_type(self.terminal.dispatch().cursor_style());
        screen.cursor_shape = explicit.unwrap_or(self.default_cursor_style);
        screen.cursor_shape_explicit = explicit.is_some();
        screen
    }

    /// Copies the visible rows, history included, into `target`.
    ///
    /// The renderer needs a `TextBuffer`, but the terminal's lives behind a
    /// lock. Copying the screen-sized view into the shell's own buffer lets a
    /// frame borrow it without holding the lock (ADR 040).
    pub fn copy_visible_into(&mut self, target: &mut buffer::TextBuffer, scroll: i32) {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let Ok(buffer) = buffer.read() else {
            return;
        };

        let total = buffer.document_height();
        let height = buffer.screen_height();
        let scroll = scroll.clamp(0, (total - height).max(0));
        let first = (total - height - scroll).max(0);

        for row in 0..height {
            let source = buffer.get_row_by_document_line(first + row);
            let destination = target.get_row_at_screen_line_mut(row);
            if let (Some(source), Some(destination)) = (source, destination) {
                destination.copy_from(source);
                // `copy_from` carries the cells and the row's flags, not the
                // image band; a frame paints the band as well.
                destination.copy_image_from(source);
            }
        }
    }

    /// The selected cells, using the buffer's copy path.
    pub fn selection_text(&mut self, selection: &Selection) -> Option<String> {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().ok()?;
        let text = selection.text(&buffer);
        (!text.is_empty()).then_some(text)
    }

    /// The matches for `query` and the document height they were found in.
    pub fn find_matches(&mut self, query: &str) -> (Vec<buffer::TextMatch>, i32) {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        (buffer.find_text(query), buffer.document_height())
    }

    /// The matches `find` reports and the document height they were found in.
    pub fn find_matches_with<F>(&mut self, find: F) -> (Vec<buffer::TextMatch>, i32)
    where
        F: FnMut(&str, usize) -> Option<(usize, usize)>,
    {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        (buffer.find_text_with(find), buffer.document_height())
    }

    /// A handle to the active page's buffer, for a search on another thread.
    ///
    /// The handle keeps the buffer alive after the control is dropped; `find`
    /// reads under the buffer's own lock. Call it only when the terminal is at
    /// a consistent point — a byte stream may be mid-sequence — which a host
    /// that pumps between frames already is.
    pub fn search_handle(&mut self) -> SearchHandle {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        SearchHandle { buffer }
    }

    /// The document rows of the logical line that contains `document_row`.
    ///
    /// Wrapped rows are joined, so a caller that selects or copies a line can
    /// span an autowrap instead of stopping at the first row.
    pub fn logical_line_bounds(&mut self, document_row: i32) -> (i32, i32) {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        match buffer.read() {
            Ok(buffer) => buffer
                .logical_line_bounds(document_row)
                .unwrap_or((document_row, document_row)),
            Err(_) => (document_row, document_row),
        }
    }

    /// The cells that end a word for semantic selection.
    pub fn semantic_escape_chars(&self) -> &str {
        &self.semantic_escape_chars
    }

    /// Replaces the cells that end a word for semantic selection.
    pub fn set_semantic_escape_chars(&mut self, chars: &str) {
        self.semantic_escape_chars = chars.to_owned();
    }

    /// The inclusive `(row, column)` bounds of the word around a document cell.
    pub fn word_bounds(&mut self, document_row: i32, column: i32) -> ((i32, i32), (i32, i32)) {
        let escape = self.semantic_escape_chars.clone();
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        match buffer.read() {
            Ok(buffer) => buffer.word_bounds(document_row, column, &escape),
            Err(_) => ((document_row, column), (document_row, column)),
        }
    }

    /// The document cell of the bracket matching the one at `(document_row, column)`.
    pub fn bracket_match(&mut self, document_row: i32, column: i32) -> Option<(i32, i32)> {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        match buffer.read() {
            Ok(buffer) => buffer.bracket_match(document_row, column),
            Err(_) => None,
        }
    }

    /// Whether a document row is blank, for paragraph motions.
    pub fn row_is_blank(&mut self, document_row: i32) -> bool {
        self.row_text(document_row).is_empty()
    }

    /// The cell a vi whitespace-word motion moves to.
    pub fn vi_word(&mut self, document_row: i32, column: i32, forward: bool, same_side: bool) -> (i32, i32) {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        match buffer.read() {
            Ok(buffer) => buffer.vi_word(document_row, column, forward, same_side),
            Err(_) => (document_row, column),
        }
    }

    /// The text of one document row, for word selection.
    pub fn row_text(&mut self, document_row: i32) -> String {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        match buffer.read() {
            Ok(buffer) => buffer
                .get_row_by_document_line(document_row)
                .map(buffer::Row::get_text)
                .unwrap_or_default(),
            Err(_) => String::new(),
        }
    }

    /// The link under a document cell, for ctrl+click.
    ///
    /// A cell's OSC 8 hyperlink wins over text detection: the program said
    /// exactly what the cells point at, and its URI may use any scheme. A cell
    /// with no hyperlink falls back to [`crate::links`]'s detection, which finds
    /// the URLs a program printed as ordinary text.
    ///
    /// The row is a document row, so a link in the scrollback is found the same
    /// way as one on the visible screen.
    pub fn link_at(&mut self, document_row: i32, column: i32) -> Option<crate::links::Link> {
        if column < 0 {
            return None;
        }
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().ok()?;
        if let Some(link) = hyperlink_at(&buffer, document_row, column) {
            return Some(link);
        }
        let row = buffer.get_row_by_document_line(document_row)?;
        crate::links::at(&row.get_text(), column)
    }

    /// The link at `(document_row, column)`, with `find` resolving anything
    /// that is not an OSC 8 hyperlink.
    ///
    /// `find` receives the logical line's cell-accurate text and the hovered
    /// character offset, and returns the character range of the link, the text
    /// to open and whether it is a URL. Wrapped rows are joined, so the host can
    /// reproduce its own URL and path detection without alacritty.
    pub fn link_at_with<F>(&mut self, document_row: i32, column: i32, find: F) -> Option<buffer::LinkMatch>
    where
        F: FnMut(&str, usize) -> Option<(usize, usize, String, bool)>,
    {
        if column < 0 {
            return None;
        }
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().ok()?;
        if let Some(link) = hyperlink_at(&buffer, document_row, column) {
            return Some(buffer::LinkMatch {
                url: link.url,
                is_url: true,
                start_row: document_row,
                start_column: link.start,
                end_row: document_row,
                end_column: link.end,
            });
        }
        buffer.link_at_with(document_row, column, find)
    }

    /// The text of up to `lines` document rows ending just before `end`.
    ///
    /// `end` is the document row at the top of the on-screen area, so the walk
    /// stops where the user's view starts; one lock covers the whole walk
    /// rather than one per row. Rows are joined with a newline and trailing
    /// blanks are dropped, as [`row_text`](Self::row_text) drops them.
    pub fn history_text(&mut self, end: i32, lines: usize) -> String {
        if lines == 0 || end <= 0 {
            return String::new();
        }
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        let start = end.saturating_sub(lines as i32).max(0);
        let mut rows = Vec::with_capacity((end - start) as usize);
        for row in start..end {
            rows.push(
                buffer
                    .get_row_by_document_line(row)
                    .map(buffer::Row::get_text)
                    .unwrap_or_default(),
            );
        }
        rows.join("\n")
    }

    /// How wide the buffer is, in cells.
    pub fn screen_width(&mut self) -> i32 {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        buffer.read().map(|buffer| buffer.screen_width()).unwrap_or(0)
    }

    /// How many rows of history the buffer holds.
    pub fn max_scroll(&mut self) -> i32 {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        buffer.read().map(|buffer| buffer.scrollback_len() as i32).unwrap_or(0)
    }

    /// The document height and its prompt ticks, read under one lock.
    /// The document height in rows, history included.
    pub fn document_height(&mut self) -> i32 {
        self.scroll_facts().0
    }

    pub fn scroll_facts(&mut self) -> (i32, Vec<grid::MarkTick>) {
        let buffer = self.terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        (buffer.document_height(), grid::mark_ticks(&buffer))
    }
}

/// The shape DECSCUSR named, or `None` when it named the user's default.
fn cursor_type(style: CursorStyle) -> Option<CursorType> {
    match style {
        CursorStyle::UserDefault => None,
        CursorStyle::BlinkingBlock | CursorStyle::SteadyBlock => Some(CursorType::FullBox),
        CursorStyle::BlinkingUnderline | CursorStyle::SteadyUnderline => Some(CursorType::Underscore),
        CursorStyle::BlinkingBar | CursorStyle::SteadyBar => Some(CursorType::VerticalBar),
    }
}

/// The OSC 8 hyperlink the cells around `column` carry, as one span.
///
/// A hyperlink can cover a whole row, so the span is widened in both directions
/// while the cell keeps the same id. A cell with id zero carries no link, which
/// is also the id an ended hyperlink leaves behind.
fn hyperlink_at(buffer: &buffer::TextBuffer, document_row: i32, column: i32) -> Option<crate::links::Link> {
    let row = buffer.get_row_by_document_line(document_row)?;
    if column >= row.width() {
        return None;
    }

    let id = row.get_cell(column).get_attributes().get_hyperlink_id();
    if id == 0 {
        return None;
    }
    let url = buffer.get_hyperlink_uri(id)?.to_string();

    let mut start = column;
    while start > 0 && row.get_cell(start - 1).get_attributes().get_hyperlink_id() == id {
        start -= 1;
    }
    let mut end = column;
    while end + 1 < row.width() && row.get_cell(end + 1).get_attributes().get_hyperlink_id() == id {
        end += 1;
    }

    Some(crate::links::Link { start, end, url })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term_connection::Queue;
    use term::input::WheelAxis;

    #[test]
    fn a_cursor_appears_on_the_live_screen_only() {
        let (mut control, _connection) = control_with(b"hi");
        control.pump();

        let (column, row, visible) = control.cursor_at(0);
        assert_eq!((column, row), (2, 0));
        assert!(visible);
        // A scrolled view hides the cursor, as the painter does.
        assert!(!control.cursor_at(1).2);
    }

    #[test]
    fn bracketed_paste_follows_the_program() {
        let (mut control, _connection) = control_with(b"\x1b[?2004h");
        assert!(!control.bracketed_paste());
        control.pump();
        assert!(control.bracketed_paste());
    }

    /// A control whose connection produces `output`, and a handle to that
    /// connection so the test can see what was sent.
    fn control_with(output: &[u8]) -> (Control, Queue) {
        let connection = Queue::with_output(output);
        (Control::new(Box::new(connection.clone()), (80, 24)), connection)
    }

    fn screen_text(control: &mut Control) -> String {
        let view = View::new();
        control
            .snapshot(&view)
            .rows
            .iter()
            .flat_map(|row| row.runs.iter())
            .map(|run| run.text.as_str())
            .collect()
    }

    #[test]
    fn a_pump_feeds_the_parser_and_the_snapshot_shows_it() {
        let (mut control, _) = control_with(b"hello");

        control.pump();
        assert!(screen_text(&mut control).contains("hello"));
    }

    #[cfg(feature = "rehydrate")]
    #[test]
    fn a_rehydration_starts_from_a_reset_between_sequences() {
        let (mut control, _) = control_with(b"\x1b[1mbold\x1b[0m plain");
        control.pump();

        assert!(control.is_at_boundary());
        let bytes = control.rehydration();
        assert!(bytes.starts_with(b"\x1bc"), "a keyframe resets first");
    }

    #[test]
    fn a_silent_control_answers_no_queries() {
        let (mut control, connection) = control_with(b"\x1b[c");
        control.pump();
        assert!(!connection.written().is_empty(), "the query is answered by default");

        let (mut silent, silent_connection) = control_with(b"\x1b[c");
        silent.set_answer_queries(false);
        silent.pump();
        assert!(silent_connection.written().is_empty(), "a viewer stays silent");
    }

    #[test]
    fn history_walks_the_rows_above_the_screen() {
        let output: Vec<u8> = (0..30)
            .flat_map(|line| format!("line {line}\r\n").into_bytes())
            .collect();
        let (mut control, _) = control_with(&output);
        control.pump();

        let (document, _) = control.scroll_facts();
        let end = document - control.size().1;
        assert!(end > 2, "the output should have scrolled: {end}");

        let expected = format!("{}\n{}", control.row_text(end - 2), control.row_text(end - 1));
        assert_eq!(control.history_text(end, 2), expected);
        assert!(expected.starts_with("line "), "{expected:?}");

        // More than there is returns every row above the screen, and a walk at
        // the top of the document returns nothing rather than failing.
        let everything = control.history_text(end, 1_000);
        assert_eq!(everything.split('\n').count(), end as usize);
        assert_eq!(control.history_text(0, 10), "");
        assert_eq!(control.history_text(end, 0), "");
    }

    #[test]
    fn a_bell_is_one_event_per_flash() {
        let now = Instant::now();
        let (mut control, _) = control_with(b"\x07\x07");

        control.pump();
        assert_eq!(control.take_events(now), [TerminalEvent::Bell]);
        assert!(control.bell_alpha(now).is_some(), "the flash started");

        // A second bell during the flash is ignored, so the window is not asked
        // to beep again.
        control.pump();
        assert_eq!(control.take_events(now + Duration::from_millis(100)), []);
    }

    #[test]
    fn a_bell_after_the_flash_is_a_new_event() {
        let now = Instant::now();
        let (mut control, connection) = control_with(b"\x07");
        control.pump();
        assert_eq!(control.take_events(now), [TerminalEvent::Bell]);

        // The fake produces output once; a second bell arrives as new bytes.
        connection.feed(b"\x07");
        control.pump();
        assert_eq!(
            control.take_events(now + crate::visual_bell::FLASH + Duration::from_millis(1)),
            [TerminalEvent::Bell]
        );
    }

    #[test]
    fn a_notification_names_its_title_and_body() {
        let (mut control, _) = control_with(b"\x1b]777;notify;build;failed\x07");

        control.pump();
        assert_eq!(
            control.take_events(Instant::now()),
            [TerminalEvent::Notification {
                title: "build".to_string(),
                body: "failed".to_string(),
            }]
        );
    }

    #[test]
    fn an_exit_is_reported_once() {
        let connection = Queue::ended();
        let mut control = Control::new(Box::new(connection), (80, 24));

        control.pump();
        assert_eq!(
            control.take_events(Instant::now()),
            [TerminalEvent::Exited { code: None }]
        );

        control.pump();
        assert_eq!(control.take_events(Instant::now()), []);
    }

    #[test]
    fn an_exit_reports_the_code_the_queue_ended_with() {
        let connection = Queue::ended_with_code(7);
        let mut control = Control::new(Box::new(connection), (80, 24));

        control.pump();
        assert_eq!(
            control.take_events(Instant::now()),
            [TerminalEvent::Exited { code: Some(7) }]
        );
    }

    #[test]
    fn a_title_is_reported_once_when_it_changes() {
        let (mut control, _) = control_with(b"\x1b]0;a title\x07");
        let now = Instant::now();

        control.pump();
        assert_eq!(
            control.take_events(now),
            [TerminalEvent::TitleChanged("a title".to_string())]
        );

        control.pump();
        assert!(control.take_events(now).is_empty());
    }

    #[test]
    fn osc7_reports_the_working_directory() {
        let (mut control, _) = control_with(b"\x1b]7;file:///tmp\x07");

        control.pump();
        assert_eq!(
            control.take_events(Instant::now()),
            [TerminalEvent::WorkingDirectoryChanged(Some("file:///tmp".to_string()))]
        );
    }

    #[test]
    fn conemu_reports_a_native_working_directory() {
        let (mut control, _) = control_with(b"\x1b]9;9;\"C:\\work\"\x07");

        control.pump();
        assert_eq!(control.working_directory_path(), Some("C:\\work"));
        assert_eq!(control.working_directory(), Some("C:\\work"));
    }

    #[test]
    fn osc52_stores_clipboard_content_once() {
        let (mut control, _) = control_with(b"\x1b]52;c;aGVsbG8=\x07");
        let now = Instant::now();

        control.pump();
        assert_eq!(
            control.take_events(now),
            [TerminalEvent::ClipboardStore("hello".to_string())]
        );
        assert!(control.take_events(now).is_empty());
    }

    #[test]
    fn a_selection_change_is_reported() {
        let (mut control, _) = control_with(b"");

        control.selections_changed();

        assert_eq!(control.take_events(Instant::now()), [TerminalEvent::SelectionsChanged]);
    }

    #[test]
    fn typed_text_and_pastes_reach_the_connection() {
        let (mut control, connection) = control_with(b"");

        control.write("ls\r");
        let pasted = control.paste("pasted");

        let written = String::from_utf8_lossy(&connection.written()).to_string();
        assert_eq!(pasted, "pasted");
        assert!(written.starts_with("ls\r"), "{written:?}");
        assert!(written.ends_with("pasted"), "{written:?}");
    }

    #[test]
    fn a_focus_change_reaches_a_program_that_asked_for_it() {
        let (mut control, connection) = control_with(b"\x1b[?1004h");
        control.pump();
        let written = || String::from_utf8_lossy(&connection.written()).to_string();

        assert_eq!(control.focus(true).as_deref(), Some("\x1b[I"));
        assert_eq!(written(), "\x1b[I");

        // A repeat of the state the program already heard is not an event.
        assert_eq!(control.focus(true), None);
        assert_eq!(written(), "\x1b[I");

        assert_eq!(control.focus(false).as_deref(), Some("\x1b[O"));
        assert_eq!(written(), "\x1b[I\x1b[O");
    }

    #[test]
    fn a_focus_change_is_not_sent_unless_the_program_asked() {
        let (mut control, connection) = control_with(b"");

        control.focus(true);

        assert!(connection.written().is_empty());
    }

    #[test]
    fn alternate_scroll_is_a_host_setting() {
        let (mut control, _) = control_with(b"");
        assert!(control.input_modes().alternate_scroll);

        control.set_alternate_scroll(false);
        assert!(!control.input_modes().alternate_scroll);

        control.set_alternate_scroll(true);
        assert!(control.input_modes().alternate_scroll);
    }

    #[test]
    fn alternate_scroll_off_leaves_the_wheel_to_the_host() {
        let (mut control, connection) = control_with(b"\x1b[?1049h");
        control.pump();
        let wheel = MouseEvent::wheel((3, 2), WheelAxis::Vertical, 120);

        assert!(control.send_mouse(&wheel));
        assert!(!connection.written().is_empty());

        control.set_alternate_scroll(false);
        assert!(!control.send_mouse(&wheel));
    }

    #[test]
    fn a_default_cursor_style_is_reported_until_the_program_sets_one() {
        let (mut control, connection) = control_with(b"");
        let view = View::new();
        control.set_default_cursor_style(CursorType::VerticalBar);

        let screen = control.snapshot(&view);
        assert_eq!(screen.cursor_shape, CursorType::VerticalBar);
        assert!(!screen.cursor_shape_explicit);

        connection.feed(b"\x1b[2 q");
        control.pump();

        let screen = control.snapshot(&view);
        assert_eq!(screen.cursor_shape, CursorType::FullBox);
        assert!(screen.cursor_shape_explicit);
    }

    #[test]
    fn a_cleared_screen_keeps_the_current_line_at_the_top() {
        let output = (0..6)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\r\n");
        let connection = Queue::with_output(output.as_bytes());
        let mut control = Control::new(Box::new(connection), (10, 2));
        control.pump();
        assert!(control.max_scroll() > 0);

        control.clear_saved_screen();

        let screen = control.snapshot(&View::new());
        assert_eq!(control.max_scroll(), 0);
        assert_eq!(screen.cursor.1, 0);
        let first: String = screen.rows[0].runs.iter().map(|run| run.text.as_str()).collect();
        assert!(first.starts_with("line 5"), "{first:?}");
        let second: String = screen.rows[1].runs.iter().map(|run| run.text.as_str()).collect();
        assert!(second.trim().is_empty(), "{second:?}");
    }

    #[test]
    fn shrinking_drops_only_the_unused_rows() {
        let connection = Queue::with_output(b"one\r\ntwo\r\n\r\n\r\n\r\n");
        let mut control = Control::new(Box::new(connection), (10, 2));
        control.pump();
        let before = control.scroll_facts().0;

        control.shrink_to_used();

        let after = control.scroll_facts().0;
        assert!(after < before, "{before} -> {after}");
        assert_eq!(control.row_text(0).trim_end(), "one");
    }

    #[test]
    fn the_scrollback_limit_is_a_construction_option() {
        let output: Vec<u8> = (0..100)
            .flat_map(|line| format!("line {line}\r\n").into_bytes())
            .collect();
        let connection = Queue::with_output(&output);
        let mut control = Control::new_with_scrollback(Box::new(connection), (10, 2), 40);

        control.pump();

        assert_eq!(control.max_scroll(), 40);
        assert_eq!(control.scroll_facts().0, 42);
    }

    #[test]
    fn a_small_document_is_not_evicted() {
        let output: Vec<u8> = (0..10)
            .flat_map(|line| format!("line {line}\r\n").into_bytes())
            .collect();
        let connection = Queue::with_output(&output);
        let mut control = Control::new_with_scrollback(Box::new(connection), (10, 2), 40);

        control.pump();

        assert_eq!(control.max_scroll(), 9);
        assert_eq!(control.scroll_facts().0, 11);
    }

    #[test]
    fn a_resize_reaches_the_terminal_and_the_connection() {
        let (mut control, connection) = control_with(b"");
        control.resize(100, 30);

        assert_eq!(control.size(), (100, 30));
        assert_eq!(connection.resized(), [(100, 30)]);

        let view = View::new();
        assert_eq!(control.snapshot(&view).width, 100);
    }

    #[test]
    fn a_title_is_kept_until_the_program_sets_another() {
        let (mut control, _) = control_with(b"\x1b]2;first\x07");
        control.pump();
        assert_eq!(control.title(), Some("first"));

        control.pump();
        assert_eq!(control.title(), Some("first"));
    }

    #[test]
    fn a_response_goes_back_to_the_program() {
        // DA1 is answered by the terminal itself, so the connection is written
        // to without any input from the window.
        let (mut control, connection) = control_with(b"\x1b[c");
        control.pump();

        let written = connection.written();
        assert!(written.starts_with(b"\x1b["), "{written:?}");
        assert!(written.ends_with(b"c"), "{written:?}");
    }

    /// A connection that keeps the program's answers apart from typed input.
    #[derive(Default)]
    struct SplitChannels {
        output: Vec<u8>,
        typed: Vec<u8>,
        replied: Vec<u8>,
    }

    #[derive(Clone, Default)]
    struct Split(Arc<std::sync::Mutex<SplitChannels>>);

    impl Split {
        fn with_output(output: &[u8]) -> Self {
            let split = Self::default();
            split.0.lock().unwrap().output = output.to_vec();
            split
        }
    }

    impl crate::term_connection::Connection for Split {
        fn drain_into(&mut self, out: &mut Vec<u8>) -> bool {
            let mut channels = self.0.lock().unwrap();
            out.extend_from_slice(&std::mem::take(&mut channels.output));
            false
        }

        fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            self.0.lock().unwrap().typed.extend_from_slice(bytes);
            Ok(())
        }

        fn write_reply(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            self.0.lock().unwrap().replied.extend_from_slice(bytes);
            Ok(())
        }

        fn resize(&mut self, _columns: i32, _rows: i32) -> std::io::Result<()> {
            Ok(())
        }

        fn exited(&mut self) -> bool {
            false
        }

        fn close(&mut self) {}
    }

    #[test]
    fn query_answers_take_the_reply_path_not_the_typing_path() {
        let connection = Split::with_output(b"\x1b[c\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\");
        let mut control = Control::new(Box::new(connection.clone()), (80, 24));
        control.pump();

        let channels = connection.0.lock().unwrap();
        assert!(channels.typed.is_empty(), "nothing was typed: {:?}", channels.typed);
        let replied = String::from_utf8_lossy(&channels.replied);
        assert!(replied.contains("\x1b_Gi=31;OK\x1b\\"), "{replied:?}");
        assert!(
            replied.contains("\x1b[?"),
            "the device attributes answer is a reply too: {replied:?}"
        );
    }

    #[test]
    fn a_kitty_probe_is_answered_in_the_order_tmplay_requires() {
        // The exact conversation tmplay's probe writes: the support query, the
        // feature queries, the three size queries, and device attributes. The
        // protocol is confirmed only if a kitty reply precedes the DA reply.
        let probe = b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\
                      \x1b_Ga=q,i=32,e=T,U=1,C=1\x1b\\\
                      \x1b[14t\x1b[16t\x1b[18t\x1b[c";
        let (mut control, connection) = control_with(probe);
        control.pump();

        let written = String::from_utf8_lossy(&connection.written()).into_owned();
        let support = written
            .find("\x1b_Gi=31;OK\x1b\\")
            .expect("the support query is answered");
        let device_attributes = written.find("\x1b[?61;").expect("device attributes are answered");
        assert!(support < device_attributes, "{written:?}");
        assert!(written.contains("\x1b_Gi=32,e=T,C=1;OK\x1b\\"), "{written:?}");
        assert!(written.contains("\x1b[4;480;800t"), "{written:?}");
        assert!(written.contains("\x1b[6;20;10t"), "{written:?}");
        assert!(written.contains("\x1b[8;24;80t"), "{written:?}");
    }

    #[test]
    fn only_a_tracking_program_receives_the_wheel() {
        let (mut control, connection) = control_with(b"");
        control.pump();

        // A terminal that is not tracking the mouse leaves the wheel to the
        // viewport, so `send_mouse` reports the event was not taken.
        assert!(!control.send_mouse(&MouseEvent::wheel((3, 2), WheelAxis::Vertical, 120)));
        assert!(connection.written().is_empty());

        // DECSET 1000 turns the same event into an X10 report at the pointer.
        connection.feed(b"\x1b[?1000h");
        control.pump();
        assert!(control.is_tracking_mouse());
        assert!(control.send_mouse(&MouseEvent::wheel((3, 2), WheelAxis::Vertical, 120)));
        assert!(connection.written().ends_with(b"\x1b[M`$#"));
    }

    #[test]
    fn a_search_handle_finds_matches_after_the_control_is_dropped() {
        let (mut control, _) = control_with(b"abc abc");
        control.pump();
        let handle = control.search_handle();
        drop(control);

        assert_eq!(handle.find("abc").len(), 2);
    }

    #[test]
    fn a_search_handle_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<SearchHandle>();
    }

    #[test]
    fn a_url_printed_as_text_is_a_link_at_its_cells() {
        let (mut control, _) = control_with(b"see https://example.com\r\n");
        control.pump();

        let link = control.link_at(0, 5).expect("the URL covers column 5");
        assert_eq!(link.url, "https://example.com");
        assert_eq!((link.start, link.end), (4, 22));
        assert!(control.link_at(0, 3).is_none());
        assert!(control.link_at(0, 23).is_none());
    }

    #[test]
    fn an_osc_8_hyperlink_is_a_link_at_every_cell_it_covers() {
        let (mut control, _) = control_with(b"\x1b]8;;https://example.com/custom\x07click\x1b]8;;\x07\r\n");
        control.pump();

        let link = control.link_at(0, 2).expect("the hyperlink covers column 2");
        assert_eq!(link.url, "https://example.com/custom");
        assert_eq!((link.start, link.end), (0, 4));
        // Past the hyperlink's last cell, the row's own text is the only thing
        // that can still name a link, and it names none.
        assert!(control.link_at(0, 5).is_none());
    }
}
