//! The terminal a host composes without a renderer.
//!
//! [`Engine`] is [`Control`] plus [`View`]: it feeds bytes, translates input,
//! owns the viewport and exposes the screen snapshot a host paints. `Surface`
//! (ADR 105) adds the renderer and the frame; a host that paints cells itself
//! uses this instead.
//!
//! The split is what lets an embedding start from a measured grid and no font:
//! a shell measures a face because it draws glyphs, while an editor panel
//! already has a text stack and only needs the cells.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use term::input::MouseEvent;
use types::color_table::ColorTable;

use crate::grid;
use crate::input;
use crate::term_connection::Connection;
use crate::term_control::{Control, SearchHandle};
use crate::term_events::TerminalEvent;
use crate::vi::{ViCursor, ViMotion};
use crate::view::{Selection, SelectionKind, SelectionSide, View};

/// A terminal and its viewport, without a renderer.
pub struct Engine {
    pub(crate) control: Control,
    pub(crate) view: View,
    size: (i32, i32),
    /// The modifier sides the toolkit collapses but the encoder distinguishes.
    sides: input::ModifierSides,
    /// The seed of the selection gesture in progress, so a drag can re-expand
    /// it the way its kind requires.
    gesture: Option<Gesture>,
    /// The vi-mode cursor, when vi mode is on.
    vi_cursor: Option<ViCursor>,
}

/// A selection gesture's anchor and granularity.
#[derive(Clone, Copy)]
struct Gesture {
    anchor: (i32, i32),
    anchor_side: SelectionSide,
    kind: SelectionKind,
}

impl Engine {
    /// Builds an engine over a connection the host owns.
    ///
    /// A host that spawned a process passes its session; one that owns the
    /// bytes passes a [`Queue`](crate::term_connection::Queue) it keeps a
    /// clone of, so it can feed the program's output and take the terminal's
    /// answers.
    pub fn new(connection: Box<dyn Connection>, columns: i32, rows: i32) -> Self {
        Self::new_with_scrollback(connection, columns, rows, buffer::DEFAULT_SCROLLBACK_HEIGHT)
    }

    /// Builds an engine whose main screen keeps `scrollback_height` rows of
    /// history.
    pub fn new_with_scrollback(
        connection: Box<dyn Connection>,
        columns: i32,
        rows: i32,
        scrollback_height: i32,
    ) -> Self {
        let mut control = Control::new_with_scrollback(connection, (columns, rows), scrollback_height);
        // By default, a renderer-free engine declines kitty and sixel graphics,
        // including their capability queries, so clients fall back to characters.
        // Hosts whose snapshots carry image bands can opt in below.
        control.set_graphics_supported(false);
        Self {
            control,
            view: View::new(),
            size: (columns, rows),
            sides: input::ModifierSides::default(),
            gesture: None,
            vi_cursor: None,
        }
    }

    /// Enables kitty and sixel graphics for a host that can paint image bands.
    ///
    /// The default remains graphics-free so hosts without image-band snapshots
    /// keep the character fallback. This opt-in includes capability queries.
    pub fn enable_graphics(&mut self) {
        self.control.set_graphics_supported(true);
    }

    /// Moves whatever the connection has produced into the terminal.
    ///
    /// Returns whether any bytes arrived, so a host knows the screen may have
    /// changed. [`snapshot`](Self::snapshot) does not pump; a host that asks
    /// about the screen before feeding calls this first.
    pub fn pump(&mut self) -> bool {
        // Rows appended while the view is scrolled must not slide the text a
        // user is reading. Grow the scroll by the same amount, the way a shell
        // anchors the viewport; at the bottom the live screen keeps following
        // output.
        let before = self.control.scroll_facts().0;
        let pumped = self.control.pump();
        if pumped && self.view.scroll() > 0 {
            let growth = self.control.scroll_facts().0 - before;
            if growth > 0 {
                let max = self.control.max_scroll();
                self.view.scroll_by(growth, max);
            }
        }
        pumped
    }

    /// Feeds bytes into the emulator as if the program had written them.
    ///
    /// A host that read the output itself, or that injects it, uses this
    /// instead of [`pump`](Self::pump), which drains the connection. Returns
    /// whether the screen may have changed.
    pub fn write_output(&mut self, bytes: &[u8]) -> bool {
        let before = self.control.scroll_facts().0;
        let fed = self.control.process(bytes);
        if fed && self.view.scroll() > 0 {
            let growth = self.control.scroll_facts().0 - before;
            if growth > 0 {
                let max = self.control.max_scroll();
                self.view.scroll_by(growth, max);
            }
        }
        fed
    }

    /// Tells the program whether the pane has focus.
    ///
    /// The report goes to a program that asked for one (DECSET 1004), and only
    /// when the state changes.
    pub fn focus(&mut self, focused: bool) -> Option<String> {
        self.control.focus(focused)
    }

    /// Sends text to the program, as if the user had typed it.
    pub fn write(&mut self, text: &str) {
        self.control.write(text);
    }

    /// Sends bytes to the program, as the terminal's own encoding would.
    ///
    /// A host that translated a key itself, or that feeds a program reading raw
    /// input, has bytes rather than text.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.control.write_bytes(bytes);
    }

    /// Pastes text through the terminal's bracketed-paste filter, returning
    /// the bytes it sent so a host can log or forward them.
    pub fn paste(&mut self, text: &str) -> String {
        self.control.paste(text)
    }

    /// Translates one toolkit event and sends what it encodes.
    ///
    /// The rules — a printable key arriving twice, modifier sides, AltGr — are
    /// [`crate::input`]'s, so a host does not re-derive them (ADRs 009, 040).
    /// Typing returns the view to the live screen, as every shell does.
    pub fn key(&mut self, event: &input::Event) {
        let modes = self.control.input_modes();
        let outcome = input::translate(event, &mut self.sides, modes.win32_input, modes.reports_all_keys());

        if outcome.activity {
            self.view.scroll_to_bottom();
        }
        if let Some(text) = outcome.paste {
            self.control.paste(&text);
        }
        for key in outcome.keys {
            self.control.send_key(&key);
        }
    }

    /// Sends a mouse event to a program that tracks the mouse.
    ///
    /// Returns whether it was taken; a terminal that is not tracking owns the
    /// wheel and the clicks itself, so the host scrolls or selects instead.
    pub fn mouse(&mut self, event: &MouseEvent) -> bool {
        self.control.send_mouse(event)
    }

    /// Sets the shape the cursor is drawn with until the program picks one.
    pub fn set_default_cursor_style(&mut self, shape: types::CursorType) {
        self.control.set_default_cursor_style(shape);
    }

    /// Turns the alternate screen's wheel into cursor keys, or off.
    pub fn set_alternate_scroll(&mut self, enabled: bool) {
        self.control.set_alternate_scroll(enabled);
    }

    /// Drops the history and lifts the cursor's line to the top of the screen.
    pub fn clear_saved_screen(&mut self) {
        self.control.clear_saved_screen();
        self.view.scroll_to_bottom();
    }

    /// Drops the blank history rows a finished program left behind.
    pub fn shrink_to_used(&mut self) {
        self.control.shrink_to_used();
        self.view.scroll_to_bottom();
    }

    /// Resizes the terminal to `columns` by `rows` cells.
    pub fn resize(&mut self, columns: i32, rows: i32) {
        // Read what the host has already painted at the current size before the
        // grid changes; pumping first also keeps a scrolled view anchored to the
        // rows the user is reading.
        self.pump();
        self.control.resize(columns, rows);
        self.size = (columns, rows);
    }

    /// The grid size in cells.
    pub fn size(&self) -> (i32, i32) {
        self.size
    }

    /// The palette hosts use to resolve terminal colours.
    ///
    /// This is the terminal's shared table: host changes and OSC updates are
    /// visible through every handle.
    pub fn color_table(&self) -> Arc<Mutex<ColorTable>> {
        self.control.color_table()
    }

    /// The visible screen, history and cursor, at the current scroll.
    ///
    /// The rows are the buffer's own attribute runs, so a host that paints
    /// cells maps them without the terminal knowing anything about its font.
    pub fn snapshot(&mut self) -> grid::Screen {
        self.control.snapshot(&self.view)
    }

    /// How many rows the view is scrolled up from the live screen.
    pub fn scroll(&self) -> i32 {
        self.view.scroll()
    }

    /// How many rows of history the buffer holds.
    pub fn max_scroll(&mut self) -> i32 {
        self.control.max_scroll()
    }

    /// Scrolls to `scroll` rows above the live screen, clamped to the history.
    pub fn scroll_to(&mut self, scroll: i32) {
        let max = self.control.max_scroll();
        self.view.set_scroll(scroll, max);
    }

    /// Scrolls to the oldest row.
    pub fn scroll_to_top(&mut self) {
        let max = self.control.max_scroll();
        self.view.set_scroll(max, max);
    }

    /// Returns to the live screen.
    pub fn scroll_to_bottom(&mut self) {
        self.view.scroll_to_bottom();
    }

    /// Whether the cursor is drawn in the pane at the current scroll.
    pub fn cursor_visible(&mut self) -> bool {
        self.control.cursor_at(self.view.scroll()).2
    }

    /// The selection, when there is one.
    pub fn selection(&self) -> Option<&Selection> {
        self.view.selection()
    }

    /// Replaces the selection, as a search jump or a host-set selection does.
    pub fn set_selection(&mut self, selection: Option<Selection>) {
        self.gesture = None;
        self.view.set_selection(selection);
        self.control.selections_changed();
    }

    /// The selected text, copied through the buffer's own copy path.
    pub fn selection_text(&mut self) -> Option<String> {
        let selection = *self.view.selection()?;
        self.control.selection_text(&selection)
    }

    /// Drops the selection.
    pub fn clear_selection(&mut self) {
        self.gesture = None;
        self.view.clear_selection();
        self.control.selections_changed();
    }

    /// Selects the whole document, history included.
    pub fn select_all(&mut self) {
        self.gesture = None;
        let (document_height, _) = self.control.scroll_facts();
        let width = self.control.screen_width();
        self.view.select((0, 0), false);
        self.view.extend(((width - 1).max(0), (document_height - 1).max(0)));
        self.control.selections_changed();
    }

    /// Selects the word or bracket pair under a screen cell.
    pub fn select_word_at(&mut self, cell: (i32, i32)) {
        self.select_kind(SelectionKind::Word, cell, SelectionSide::Left);
    }

    /// Sets the cells that end a word for semantic selection.
    pub fn set_semantic_escape_chars(&mut self, chars: &str) {
        self.control.set_semantic_escape_chars(chars);
    }

    /// Replaces the selection with an explicit simple range, remembering the
    /// endpoints so a following drag extends it.
    pub fn set_simple_selection(
        &mut self,
        anchor: (i32, i32),
        anchor_side: SelectionSide,
        end: (i32, i32),
        end_side: SelectionSide,
    ) {
        let anchor = (anchor.0, self.document_row(anchor.1));
        let end = (end.0, self.document_row(end.1));
        self.gesture = Some(Gesture {
            anchor,
            anchor_side,
            kind: SelectionKind::Simple,
        });
        self.apply_gesture(end, end_side);
        self.control.selections_changed();
    }

    /// Starts a selection of `kind` at a screen cell.
    ///
    /// The kind is kept so [`drag_selection`](Self::drag_selection) can
    /// re-expand each step: a word drag stays word-wise and a line drag
    /// line-wise, as a shell's selection does.
    pub fn select_kind(&mut self, kind: SelectionKind, cell: (i32, i32), side: SelectionSide) {
        let document = (cell.0, self.document_row(cell.1));
        self.gesture = Some(Gesture {
            anchor: document,
            anchor_side: side,
            kind,
        });
        match kind {
            SelectionKind::Word => self.select_semantic(document.1, document.0),
            SelectionKind::Line => {
                let (first, last) = self.control.logical_line_bounds(document.1);
                self.view.select_rows(first, last, self.size.0.max(1));
            }
            SelectionKind::Simple => {
                // A press selects the cell it landed on; the drag expands from
                // the seed. Going through `apply_gesture` here would drop the
                // selection, because its anchor and end coincide.
                self.view.select(document, false);
            }
        }
        self.control.selections_changed();
    }

    /// Selects the bracket pair or word at a document cell.
    fn select_semantic(&mut self, document: i32, column: i32) {
        if let Some((row, bracket_column)) = self.control.bracket_match(document, column) {
            let here = (column, document);
            let matching = (bracket_column, row);
            let (start, end) = if here <= matching {
                (here, matching)
            } else {
                (matching, here)
            };
            self.view.set_range(start, end);
        } else {
            let ((start_row, start_column), (end_row, end_column)) = self.control.word_bounds(document, column);
            self.view.set_range((start_column, start_row), (end_column, end_row));
        }
    }

    /// Selects the whole logical line under a screen cell.
    pub fn select_row_at(&mut self, cell: (i32, i32)) {
        self.select_kind(SelectionKind::Line, cell, SelectionSide::Left);
    }

    /// Expands the current gesture to `end`, a document cell `(column, row)`.
    fn apply_gesture(&mut self, end: (i32, i32), end_side: SelectionSide) {
        let Some(gesture) = self.gesture else {
            self.view.extend(end);
            return;
        };
        let width = self.size.0.max(1);
        let (mut start, mut stop, start_side, stop_side) = if gesture.anchor <= end {
            (gesture.anchor, end, gesture.anchor_side, end_side)
        } else {
            (end, gesture.anchor, end_side, gesture.anchor_side)
        };

        match gesture.kind {
            SelectionKind::Simple => {
                if start == stop {
                    self.view.clear_selection();
                    return;
                }
                // A simple selection excludes a cell the pointer only half
                // covers, matching alacritty's `range_simple`.
                if stop_side == SelectionSide::Left {
                    if stop.0 == 0 {
                        stop = (width - 1, stop.1 - 1);
                    } else {
                        stop.0 -= 1;
                    }
                }
                if start_side == SelectionSide::Right {
                    if start.0 == width - 1 {
                        start = (0, start.1 + 1);
                    } else {
                        start.0 += 1;
                    }
                }
                self.view.set_range(start, stop);
            }
            SelectionKind::Word => {
                let ((start_row, start_column), _) = self.control.word_bounds(start.1, start.0);
                let (_, (end_row, end_column)) = self.control.word_bounds(stop.1, stop.0);
                self.view.set_range((start_column, start_row), (end_column, end_row));
            }
            SelectionKind::Line => {
                let (first, _) = self.control.logical_line_bounds(start.1);
                let (_, last) = self.control.logical_line_bounds(stop.1);
                self.view.set_range((0, first), (width - 1, last));
            }
        }
    }

    /// Starts a selection at a screen cell and returns how many clicks it was.
    ///
    /// The terminal has to have been pumped for this to name cells that exist:
    /// [`pump`](Self::pump) does that, and a host asks about the screen after
    /// feeding it.
    ///
    /// A double click selects the word under the cell and a triple click the
    /// whole row, which is the rule every shell applies (ADR 019). The host
    /// counts pixels; this decides what the click means.
    pub fn press(&mut self, cell: (i32, i32), now: Instant) -> usize {
        let (column, row) = cell;
        let document = self.document_row(row);
        let position = (column, document);
        let clicks = self.view.click(position, now);

        match clicks {
            2 => {
                // A link is one thing to double-click, even though its text is
                // split by the delimiters a word selection stops at.
                if let Some(link) = self.control.link_at(document, column) {
                    self.gesture = Some(Gesture {
                        anchor: (column, document),
                        anchor_side: SelectionSide::Left,
                        kind: SelectionKind::Word,
                    });
                    self.view.select((link.start, document), false);
                    self.view.extend((link.end, document));
                    self.control.selections_changed();
                } else {
                    self.select_kind(SelectionKind::Word, (column, row), SelectionSide::Left);
                }
            }
            3 => self.select_kind(SelectionKind::Line, (column, row), SelectionSide::Left),
            _ => self.select_kind(SelectionKind::Simple, (column, row), SelectionSide::Left),
        }
        clicks
    }

    /// Moves the selection's end to a screen cell, for a drag.
    pub fn drag(&mut self, cell: (i32, i32)) {
        self.drag_selection(cell, SelectionSide::Right);
    }

    /// Moves the current gesture's end to a screen cell, re-expanding by kind.
    pub fn drag_selection(&mut self, cell: (i32, i32), side: SelectionSide) {
        let end = (cell.0, self.document_row(cell.1));
        self.apply_gesture(end, side);
        self.control.selections_changed();
    }

    /// The vi-mode cursor's document cell, when vi mode is on.
    pub fn vi_cursor(&self) -> Option<(i32, i32)> {
        self.vi_cursor.map(ViCursor::point)
    }

    /// Turns vi mode on at the terminal cursor, or off.
    pub fn toggle_vi_mode(&mut self) {
        self.vi_cursor = match self.vi_cursor {
            Some(_) => None,
            None => {
                let (column, row, _) = self.control.cursor_at(self.view.scroll());
                Some(ViCursor::new((column, self.document_row(row))))
            }
        };
    }

    /// Moves the vi cursor to a screen cell, if vi mode is on.
    pub fn vi_goto_point(&mut self, cell: (i32, i32)) {
        if self.vi_cursor.is_some() {
            self.vi_cursor = Some(ViCursor::new((cell.0, self.document_row(cell.1))));
        }
    }

    /// Applies a motion to the vi cursor.
    pub fn vi_motion(&mut self, motion: ViMotion) {
        let Some(cursor) = self.vi_cursor else {
            return;
        };
        if let Some(point) = self.moved(cursor.point(), motion) {
            self.vi_cursor = Some(ViCursor::new(point));
        }
    }

    /// Starts a vi visual selection at the vi cursor.
    pub fn vi_start_selection(&mut self, kind: SelectionKind) {
        let Some(cursor) = self.vi_cursor else {
            return;
        };
        let point = cursor.point();
        self.gesture = Some(Gesture {
            anchor: point,
            anchor_side: SelectionSide::Left,
            kind,
        });
        self.apply_gesture(point, SelectionSide::Left);
        self.control.selections_changed();
    }

    /// Extends the current selection to the vi cursor, returning its cell.
    ///
    /// This is the bridge a host calls after a motion so the visual selection
    /// follows the cursor; it returns `None` when there is no selection to grow.
    pub fn vi_extend_selection(&mut self) -> Option<(i32, i32)> {
        let cursor = self.vi_cursor?.point();
        self.gesture?;
        self.apply_gesture(cursor, SelectionSide::Right);
        self.control.selections_changed();
        Some(cursor)
    }

    /// Moves the vi cursor `lines` rows up (positive) or down (negative).
    ///
    /// The column resets to the first occupied cell, as alacritty's vi scroll
    /// does; the view scroll is the host's to perform.
    pub fn vi_scroll(&mut self, lines: i32) {
        let Some(cursor) = self.vi_cursor else {
            return;
        };
        let height = self.control.document_height();
        if height <= 0 {
            return;
        }
        let row = (cursor.point().1 - lines).clamp(0, height - 1);
        let column = self.first_occupied(row);
        self.vi_cursor = Some(ViCursor::new((column, row)));
    }

    /// Moves the vi cursor to the first row of the document.
    pub fn vi_scroll_to_top(&mut self) {
        self.vi_set_row(0);
    }

    /// Moves the vi cursor to the last row of the document.
    pub fn vi_scroll_to_bottom(&mut self) {
        let height = self.control.document_height();
        if height > 0 {
            self.vi_set_row(height - 1);
        }
    }

    fn vi_set_row(&mut self, row: i32) {
        if self.vi_cursor.is_some() {
            self.vi_cursor = Some(ViCursor::new((0, row.max(0))));
        }
    }

    fn moved(&mut self, point: (i32, i32), motion: ViMotion) -> Option<(i32, i32)> {
        let height = self.control.document_height();
        if height <= 0 {
            return None;
        }
        let mut point = point;
        match motion {
            ViMotion::Up => point.1 = (point.1 - 1).max(0),
            ViMotion::Down => point.1 = (point.1 + 1).min(height - 1),
            ViMotion::Left => {
                if point.0 > 0 {
                    point.0 -= 1;
                } else if point.1 > 0 {
                    point.1 -= 1;
                    point.0 = (self.line_len(point.1) - 1).max(0);
                }
            }
            ViMotion::Right => {
                if point.0 + 1 < self.line_len(point.1) {
                    point.0 += 1;
                } else if point.1 + 1 < height {
                    point.1 += 1;
                    point.0 = 0;
                }
            }
            ViMotion::First => point.0 = 0,
            ViMotion::Last => point.0 = (self.line_len(point.1) - 1).max(0),
            ViMotion::FirstOccupied => point.0 = self.first_occupied(point.1),
            ViMotion::High => {
                let row = self.document_row(0);
                point = (self.first_occupied(row), row);
            }
            ViMotion::Middle => {
                let row = self.document_row((self.size.1 / 2 - 1).max(0));
                point = (self.first_occupied(row), row);
            }
            ViMotion::Low => {
                let row = self.document_row((self.size.1 - 1).max(0));
                point = (self.first_occupied(row), row);
            }
            ViMotion::WordLeft => {
                let (row, column) = self.control.vi_word(point.1, point.0, false, true);
                point = (column, row);
            }
            ViMotion::WordRight => {
                let (row, column) = self.control.vi_word(point.1, point.0, true, false);
                point = (column, row);
            }
            ViMotion::WordLeftEnd => {
                let (row, column) = self.control.vi_word(point.1, point.0, false, false);
                point = (column, row);
            }
            ViMotion::WordRightEnd => {
                let (row, column) = self.control.vi_word(point.1, point.0, true, true);
                point = (column, row);
            }
            ViMotion::Bracket => {
                if let Some((row, column)) = self.control.bracket_match(point.1, point.0) {
                    point = (column, row);
                }
            }
            ViMotion::ParagraphUp => {
                let mut row = point.1;
                while row > 0 && self.control.row_is_blank(row) {
                    row -= 1;
                }
                while row > 0 && !self.control.row_is_blank(row) {
                    row -= 1;
                }
                point = (0, row);
            }
            ViMotion::ParagraphDown => {
                let height = self.control.document_height();
                let mut row = point.1;
                while row + 1 < height && self.control.row_is_blank(row) {
                    row += 1;
                }
                while row + 1 < height && !self.control.row_is_blank(row) {
                    row += 1;
                }
                point = (0, row);
            }
        }
        Some(point)
    }

    fn line_len(&mut self, row: i32) -> i32 {
        self.control.row_text(row).chars().count() as i32
    }

    fn first_occupied(&mut self, row: i32) -> i32 {
        self.control
            .row_text(row)
            .chars()
            .position(|character| character != ' ')
            .map_or(0, |index| index as i32)
    }

    /// Scrolls while a drag holds the pointer outside the pane.
    ///
    /// `outside` is negative above the grid, positive below it and zero inside;
    /// the rate is the view's bound, so a fast pointer cannot outrun the screen.
    pub fn drag_scroll(&mut self, outside: i32, now: Instant) {
        let max = self.control.max_scroll();
        self.view.drag_scroll(outside, max, now);
    }

    /// Finds every match for `query`, in document order.
    pub fn find(&mut self, query: &str) -> Vec<buffer::TextMatch> {
        self.control.find_matches(query).0
    }

    /// Finds every match `find` reports, in document order.
    ///
    /// This is the extension point for a host that owns its search syntax — a
    /// regular expression, smart case, wildcards. `find` receives the joined
    /// document text and a byte offset to resume from, and returns the half-open
    /// byte range of the next match.
    pub fn find_with<F>(&mut self, find: F) -> Vec<buffer::TextMatch>
    where
        F: FnMut(&str, usize) -> Option<(usize, usize)>,
    {
        self.control.find_matches_with(find).0
    }

    /// A handle for searching the active page without holding the engine.
    ///
    /// The handle is `Send + Sync`, so a host can move a large search to another
    /// thread while the pane keeps painting.
    pub fn search_handle(&mut self) -> SearchHandle {
        self.control.search_handle()
    }

    /// The link under a screen cell, for ctrl+click.
    ///
    /// A cell's OSC 8 hyperlink wins over text detection, as it does in a shell
    /// (ADR 089).
    pub fn link_at(&mut self, cell: (i32, i32)) -> Option<crate::links::Link> {
        let document = self.document_row(cell.1);
        self.control.link_at(document, cell.0)
    }

    /// The link under a screen cell, with `find` resolving text links.
    ///
    /// An OSC 8 hyperlink still wins; otherwise `find` receives the logical
    /// line's text and the hovered character offset and returns the link's
    /// range, text and whether it is a URL.
    pub fn link_at_with<F>(&mut self, cell: (i32, i32), find: F) -> Option<buffer::LinkMatch>
    where
        F: FnMut(&str, usize) -> Option<(usize, usize, String, bool)>,
    {
        let document = self.document_row(cell.1);
        self.control.link_at_with(document, cell.0, find)
    }

    /// The text of one document row.
    pub fn row_text(&mut self, document_row: i32) -> String {
        self.control.row_text(document_row)
    }

    /// The text of up to `lines` document rows ending just before `end`.
    pub fn history_text(&mut self, end: i32, lines: usize) -> String {
        self.control.history_text(end, lines)
    }

    /// What the program has asked of the input path.
    pub fn input_modes(&self) -> types::InputModes {
        self.control.input_modes()
    }

    /// Whether the program asked for bracketed paste.
    pub fn bracketed_paste(&self) -> bool {
        self.control.bracketed_paste()
    }

    /// The title the program set, if it set one.
    pub fn title(&self) -> Option<&str> {
        self.control.title()
    }

    /// The working directory the program reported, if it reported one.
    pub fn working_directory(&self) -> Option<&str> {
        self.control.working_directory()
    }

    /// Takes what the terminal did since the last call.
    ///
    /// A bell, notification, title, working directory, clipboard store, blink
    /// change, selection change and exit are data; the host decides what each
    /// means (ADR 036).
    pub fn take_events(&mut self, now: std::time::Instant) -> Vec<TerminalEvent> {
        self.control.take_events(now)
    }

    /// The document row a screen row shows, history included.
    fn document_row(&mut self, screen_row: i32) -> i32 {
        let history = self.control.max_scroll();
        input::screen_to_document(history, self.view.scroll(), screen_row)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use crate::term_connection::Queue;
    use types::color_table::ColorAlias;
    use types::text_color::TextColor;

    use super::*;

    fn engine(columns: i32, rows: i32) -> (Engine, Queue) {
        let queue = Queue::default();
        let engine = Engine::new(Box::new(queue.clone()), columns, rows);
        (engine, queue)
    }

    fn engine_with_graphics(columns: i32, rows: i32) -> (Engine, Queue) {
        let (mut engine, queue) = engine(columns, rows);
        engine.enable_graphics();
        (engine, queue)
    }

    fn engine_with_output(columns: i32, rows: i32, output: &[u8]) -> (Engine, Queue) {
        let (mut engine, queue) = engine(columns, rows);
        queue.feed(output);
        assert!(engine.pump());
        (engine, queue)
    }

    #[test]
    fn an_engine_can_cross_threads() {
        fn assert_send<T: Send>() {}
        assert_send::<Engine>();
    }

    #[test]
    fn a_host_can_read_the_current_engine_palette() {
        let (engine, _queue) = engine(4, 2);
        let palette = engine.color_table();
        {
            let mut table = palette.lock().expect("lock");
            let index = table.alias_index(ColorAlias::DefaultBackground);
            table.set(index, TextColor::from_colorref(0x0000_00FF));
        }

        let current = engine.color_table();
        let table = current.lock().expect("lock");
        let index = table.alias_index(ColorAlias::DefaultBackground);
        assert_eq!(table.get(index), Some(TextColor::rgb(255, 0, 0)));
    }

    #[test]
    fn osc_color_updates_remain_visible_through_the_engine_palette() {
        let (mut engine, queue) = engine(4, 2);
        let palette = engine.color_table();
        queue
            .feed(b"\x1b]4;1;rgb:ffff/0000/0000\x1b\\\x1b]10;rgb:0000/ffff/0000\x1b\\\x1b]11;rgb:0000/0000/ffff\x1b\\");
        assert!(engine.pump());

        let table = palette.lock().expect("lock");
        assert_eq!(table.get(1), Some(TextColor::rgb(255, 0, 0)));
        let foreground = table.alias_index(ColorAlias::DefaultForeground);
        let background = table.alias_index(ColorAlias::DefaultBackground);
        assert_eq!(table.get(foreground), Some(TextColor::rgb(0, 255, 0)));
        assert_eq!(table.get(background), Some(TextColor::rgb(0, 0, 255)));
        assert_eq!(TextColor::new().get_color(&table, foreground, false), 0x0000_FF00);
        assert_eq!(TextColor::index256(1).get_color(&table, foreground, false), 0x0000_00FF);
        assert_eq!(
            TextColor::rgb(1, 2, 3).get_color(&table, foreground, false),
            0x0003_0201
        );
    }

    #[test]
    fn a_fed_frame_reaches_the_snapshot() {
        let (mut engine, _queue) = engine_with_output(4, 2, b"hi");

        let screen = engine.snapshot();
        let text: String = screen.rows[0].runs.iter().map(|run| run.text.as_str()).collect();

        assert_eq!(text, "hi  ");
    }

    #[test]
    fn a_snapshot_carries_the_cursor() {
        let (mut engine, _queue) = engine_with_output(4, 2, b"hi");

        let screen = engine.snapshot();

        assert_eq!(screen.cursor, (2, 0));
        assert!(screen.cursor_visible);
    }

    #[test]
    fn a_host_matcher_can_search_the_engine() {
        let (mut engine, _queue) = engine_with_output(20, 3, b"hello world\r\nworldly");

        let needle = "world";
        let matches = engine.find_with(|text, from| {
            text[from..]
                .find(needle)
                .map(|at| (from + at, from + at + needle.len()))
        });

        assert_eq!(matches.len(), 2);
        assert_eq!((matches[0].start_row, matches[0].start_column), (0, 6));
        assert_eq!((matches[1].start_row, matches[1].start_column), (1, 0));
    }

    #[test]
    fn a_line_selection_spans_an_autowrap() {
        let (mut engine, _queue) = engine_with_output(5, 3, b"abcdefgh");

        engine.select_row_at((0, 0));

        let selection = *engine.selection().expect("a line selection");
        assert_eq!(selection.anchor, (0, 0));
        assert_eq!(selection.end, (4, 1));
    }

    #[test]
    fn vi_mode_starts_at_the_cursor_and_moves() {
        let (mut engine, _queue) = engine_with_output(10, 3, b"abc\r\ndef\r\n");

        engine.toggle_vi_mode();
        assert!(engine.vi_cursor().is_some());

        engine.vi_goto_point((0, 0));
        engine.vi_motion(ViMotion::Right);
        assert_eq!(engine.vi_cursor(), Some((1, 0)));

        engine.vi_motion(ViMotion::Last);
        assert_eq!(engine.vi_cursor(), Some((2, 0)));

        engine.vi_motion(ViMotion::Down);
        assert_eq!(engine.vi_cursor(), Some((2, 1)));

        engine.toggle_vi_mode();
        assert_eq!(engine.vi_cursor(), None);
    }

    #[test]
    fn vi_word_motions_follow_whitespace() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"hello world");
        engine.toggle_vi_mode();

        engine.vi_goto_point((0, 0));
        engine.vi_motion(ViMotion::WordRight);
        assert_eq!(engine.vi_cursor(), Some((6, 0)));

        engine.vi_motion(ViMotion::WordLeft);
        assert_eq!(engine.vi_cursor(), Some((0, 0)));

        engine.vi_goto_point((0, 0));
        engine.vi_motion(ViMotion::WordRightEnd);
        assert_eq!(engine.vi_cursor(), Some((4, 0)));
    }

    #[test]
    fn vi_bracket_motion_jumps_to_the_match() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"a(b)c");
        engine.toggle_vi_mode();

        engine.vi_goto_point((1, 0));
        assert_eq!(engine.control.bracket_match(0, 1), Some((0, 3)));
        engine.vi_motion(ViMotion::Bracket);

        assert_eq!(engine.vi_cursor(), Some((3, 0)));
    }

    #[test]
    fn vi_paragraph_motion_finds_the_blank_line() {
        let (mut engine, _queue) = engine_with_output(10, 4, b"one\r\n\r\ntwo");
        engine.toggle_vi_mode();

        engine.vi_goto_point((0, 0));
        engine.vi_motion(ViMotion::ParagraphDown);

        assert_eq!(engine.vi_cursor().map(|(_, row)| row), Some(1));
    }

    #[test]
    fn a_vi_selection_extends_to_the_cursor() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"hello world");
        engine.toggle_vi_mode();

        engine.vi_goto_point((0, 0));
        engine.vi_start_selection(SelectionKind::Simple);
        engine.vi_motion(ViMotion::Right);
        engine.vi_motion(ViMotion::Right);

        assert_eq!(engine.vi_extend_selection(), Some((2, 0)));
        assert_eq!(engine.selection_text().as_deref(), Some("hel"));
    }

    #[test]
    fn a_vi_scroll_moves_the_cursor_to_the_first_occupied_cell() {
        let (mut engine, _queue) = engine_with_output(10, 3, b"one\r\n  two\r\nthree");
        engine.toggle_vi_mode();

        engine.vi_goto_point((0, 0));
        engine.vi_scroll(-1);

        assert_eq!(engine.vi_cursor(), Some((2, 1)));
    }

    #[test]
    fn output_keeps_a_scrolled_view_in_place() {
        let (mut engine, queue) = engine_with_output(10, 3, b"one\r\ntwo\r\nthree\r\nfour");
        engine.scroll_to(1);
        let top = engine.snapshot().top;

        queue.feed(b"five\r\n");
        assert!(engine.pump());

        assert_eq!(engine.scroll(), 2);
        assert_eq!(engine.snapshot().top, top);
    }

    #[test]
    fn a_resize_changes_the_snapshot_size() {
        let (mut engine, _queue) = engine(4, 2);

        engine.resize(8, 3);
        let screen = engine.snapshot();

        assert_eq!((screen.width, screen.height), (8, 3));
        assert_eq!(engine.size(), (8, 3));
    }

    #[test]
    fn growing_the_height_keeps_the_scrollback() {
        // The pane adds blank rows below the content when it grows; pulling
        // the scrollback onto the screen would empty it, and the next repaint
        // would lose what the user had scrolled past.
        let output: String = (0..100).map(|line| format!("line {line}\r\n")).collect();
        let (mut engine, _queue) = engine_with_output(20, 5, output.as_bytes());
        let history = engine.max_scroll();
        assert_eq!(history, 96);

        engine.resize(20, 8);

        assert_eq!(engine.max_scroll(), history, "the scrollback shrank on a height grow");
        assert_eq!(engine.snapshot().document_height, history + 8);

        // The oldest line is still reachable by scrolling to the top.
        engine.scroll_to_top();
        let top = engine.snapshot();
        assert_eq!(top.top, 0);
        let text: String = top.rows[0].runs.iter().map(|run| run.text.as_str()).collect();
        assert!(text.starts_with("line 0"), "{text:?}");
    }

    #[test]
    fn growing_the_height_pads_below_the_content() {
        let (mut engine, _queue) = engine_with_output(20, 5, b"one\r\ntwo");

        engine.resize(20, 8);

        let screen = engine.snapshot();
        assert_eq!(screen.top, 0);
        let rows: Vec<String> = screen
            .rows
            .iter()
            .map(|row| row.runs.iter().map(|run| run.text.as_str()).collect())
            .collect();
        assert!(rows[0].starts_with("one"), "{rows:?}");
        assert!(rows[1].starts_with("two"), "{rows:?}");
        assert!(rows[7].trim().is_empty(), "{rows:?}");
    }

    #[test]
    fn a_resize_reads_pending_output_first() {
        // Frames the host already painted were laid out for the old width; the
        // resize reads them before the grid changes, or they wrap into the new
        // width.
        let (mut engine, queue) = engine(20, 5);
        queue.feed(b"hello");

        engine.resize(10, 3);

        let screen = engine.snapshot();
        assert_eq!(screen.document_height, 3);
        let text: String = screen.rows[0].runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(text.trim_end(), "hello");
    }

    #[test]
    fn a_round_trip_through_a_narrow_pane_keeps_the_page() {
        // `ls`-style output: lines that fill the pane. A 5x5 pane wraps each
        // row into sixteen, the history cap drops the oldest, and widening
        // back must keep the retained rows on the page instead of dumping them
        // into the scrollback.
        let output: String = (0..30)
            .map(|index| format!("L{index:02}-{}\r\n", "x".repeat(75)))
            .collect();
        let (mut engine, _queue) = engine_with_output(80, 6, output.as_bytes());

        engine.resize(5, 5);
        engine.resize(80, 6);

        let screen = engine.snapshot();
        let text: String = screen
            .rows
            .iter()
            .map(|row| row.runs.iter().map(|run| run.text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("L29-"), "the newest line is not on the page: {text:?}");
        assert!(
            text.lines().next().is_some_and(|row| row.starts_with("L29-")),
            "the newest line is not at the top of the page: {text:?}"
        );
        assert!(engine.max_scroll() > 0, "the scrollback is empty");
    }

    #[test]
    fn a_pump_with_no_bytes_reports_nothing() {
        let (mut engine, queue) = engine(4, 2);

        assert!(!engine.pump());
        queue.feed(b"hi");
        assert!(engine.pump());
        assert!(!engine.pump());
    }

    #[test]
    fn the_scrollback_limit_is_a_construction_option() {
        let output: String = (0..100).map(|line| format!("line {line}\r\n")).collect();
        let queue = Queue::with_output(output.as_bytes());
        let mut engine = Engine::new_with_scrollback(Box::new(queue), 10, 2, 40);

        engine.pump();

        assert_eq!(engine.max_scroll(), 40);
        assert_eq!(engine.snapshot().document_height, 42);
    }

    #[test]
    fn a_focus_change_reaches_the_program() {
        let (mut engine, queue) = engine_with_output(20, 2, b"\x1b[?1004h");

        engine.focus(true);

        assert_eq!(String::from_utf8_lossy(&queue.written()), "\x1b[I");
    }

    #[test]
    fn written_input_reaches_the_connection() {
        let (mut engine, queue) = engine(4, 2);

        engine.write("ls\r");
        engine.write_bytes(b"\x1b[A");

        assert_eq!(String::from_utf8_lossy(&queue.written()), "ls\r\x1b[A");
    }

    #[test]
    fn a_key_event_is_encoded_and_sent() {
        let (mut engine, queue) = engine(8, 2);

        engine.key(&input::Event::Text("a".to_string()));

        assert_eq!(String::from_utf8_lossy(&queue.written()), "a");
    }

    #[test]
    fn the_wheel_belongs_to_the_host_until_the_program_tracks_the_mouse() {
        use term::input::{MouseEvent, WheelAxis};

        let (mut engine, queue) = engine(8, 2);
        let wheel = MouseEvent::wheel((0, 0), WheelAxis::Vertical, 120);
        assert!(!engine.mouse(&wheel));

        queue.feed(b"\x1b[?1000h");
        engine.pump();

        assert!(engine.mouse(&wheel));
    }

    #[test]
    fn a_default_cursor_style_reaches_the_snapshot() {
        let (mut engine, queue) = engine(4, 2);
        engine.set_default_cursor_style(types::CursorType::Underscore);
        assert_eq!(engine.snapshot().cursor_shape, types::CursorType::Underscore);
        assert!(!engine.snapshot().cursor_shape_explicit);

        queue.feed(b"\x1b[5 q");
        engine.pump();

        assert_eq!(engine.snapshot().cursor_shape, types::CursorType::VerticalBar);
        assert!(engine.snapshot().cursor_shape_explicit);
    }

    #[test]
    fn a_scroll_moves_the_snapshot_and_clamps_at_both_ends() {
        let output: String = (0..12).map(|line| format!("line {line}\r\n")).collect();
        let (mut engine, _queue) = engine_with_output(10, 3, output.as_bytes());
        assert!(engine.max_scroll() > 0);

        engine.scroll_to_top();
        assert_eq!(engine.snapshot().top, 0);

        engine.scroll_to_bottom();
        assert_eq!(engine.scroll(), 0);
        assert!(engine.snapshot().top > 0);
    }

    #[test]
    fn the_selection_is_kept_in_document_coordinates_across_a_scroll() {
        let (mut engine, _queue) = engine_with_output(8, 2, b"one\r\ntwo\r\nthree");
        engine.select_word_at((0, 0));
        assert_eq!(engine.selection_text().as_deref(), Some("two"));

        engine.scroll_to_top();

        assert!(engine.selection().is_some());
        assert_eq!(engine.selection_text().as_deref(), Some("two"));
    }

    #[test]
    fn a_search_returns_document_matches() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"abc abc");

        assert_eq!(engine.find("abc").len(), 2);
        assert!(engine.find("missing").is_empty());
    }

    #[test]
    fn a_search_handle_finds_after_the_engine_is_dropped() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"abc abc");
        let handle = engine.search_handle();
        drop(engine);

        assert_eq!(handle.find("abc").len(), 2);
    }

    #[test]
    fn a_url_printed_as_text_is_a_link_at_its_cells() {
        let (mut engine, _queue) = engine_with_output(40, 2, b"see https://example.com\r\n");

        let link = engine.link_at((4, 0)).expect("the URL covers column 4");
        assert_eq!(link.url, "https://example.com");
        assert_eq!((link.start, link.end), (4, 22));
        assert!(engine.link_at((3, 0)).is_none());
    }

    #[test]
    fn a_host_matcher_finds_a_link() {
        let (mut engine, _queue) = engine_with_output(30, 2, b"see https://example.com");
        let needle = "https://example.com";

        let link = engine
            .link_at_with((6, 0), |text, hovered| {
                let start = text.find(needle)?;
                let end = start + needle.chars().count();
                (start <= hovered && hovered < end).then(|| (start, end, needle.to_string(), true))
            })
            .expect("a link");

        assert_eq!(link.url, needle);
        assert!(link.is_url);
        assert_eq!((link.start_row, link.start_column), (0, 4));
        assert_eq!((link.end_row, link.end_column), (0, 22));
    }

    #[test]
    fn history_text_stops_where_the_visible_screen_starts() {
        let output: String = (0..30).map(|line| format!("line {line}\r\n")).collect();
        let (mut engine, _queue) = engine_with_output(10, 2, output.as_bytes());
        let end = engine.max_scroll();

        let text = engine.history_text(end, 2);

        assert!(text.starts_with("line "), "{text:?}");
        assert_eq!(text.split('\n').count(), 2);
    }

    #[test]
    fn a_word_and_a_row_can_be_selected_from_a_cell() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"hello world");
        engine.select_word_at((7, 0));
        assert_eq!(engine.selection_text().as_deref(), Some("world"));

        engine.select_row_at((0, 0));
        let text = engine.selection_text().expect("a row selection");
        assert!(text.starts_with("hello world"), "{text:?}");
    }

    #[test]
    fn a_press_selects_the_cell_it_landed_on() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"hello");

        engine.press((1, 0), Instant::now());

        assert_eq!(engine.selection_text().as_deref(), Some("e"));
    }

    #[test]
    fn a_bracket_selects_its_match() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"a(b[c]d)e");

        engine.select_word_at((1, 0));

        assert_eq!(engine.selection_text().as_deref(), Some("(b[c]d)"));
    }

    #[test]
    fn a_word_selection_honors_the_escape_characters() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"foo/bar");

        engine.select_word_at((1, 0));
        assert_eq!(engine.selection_text().as_deref(), Some("foo/bar"));

        engine.set_semantic_escape_chars("/");
        engine.select_word_at((1, 0));
        assert_eq!(engine.selection_text().as_deref(), Some("foo"));
    }

    #[test]
    fn a_simple_drag_respects_the_half_cell_side() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"abcdef");

        engine.set_simple_selection((0, 0), SelectionSide::Left, (2, 0), SelectionSide::Right);
        assert_eq!(engine.selection_text().as_deref(), Some("abc"));

        engine.set_simple_selection((0, 0), SelectionSide::Left, (2, 0), SelectionSide::Left);
        assert_eq!(engine.selection_text().as_deref(), Some("ab"));
    }

    #[test]
    fn a_word_drag_stays_word_wise() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"hello world");

        engine.select_kind(SelectionKind::Word, (0, 0), SelectionSide::Left);
        assert_eq!(engine.selection_text().as_deref(), Some("hello"));

        engine.drag_selection((7, 0), SelectionSide::Left);
        assert_eq!(engine.selection_text().as_deref(), Some("hello world"));
    }

    #[test]
    fn a_line_drag_stays_line_wise() {
        let (mut engine, _queue) = engine_with_output(20, 4, b"one\r\ntwo\r\nthree");

        engine.select_kind(SelectionKind::Line, (0, 0), SelectionSide::Left);
        assert_eq!(engine.selection_text().as_deref(), Some("one"));

        engine.drag_selection((0, 1), SelectionSide::Left);
        let text = engine.selection_text().expect("a selection");
        assert!(text.starts_with("one"), "{text:?}");
        assert!(text.contains("two"), "{text:?}");
    }

    #[test]
    fn select_all_covers_the_document() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"one\r\ntwo");
        engine.select_all();

        let text = engine.selection_text().expect("the document");
        assert!(text.contains("one"), "{text:?}");
        assert!(text.contains("two"), "{text:?}");
    }

    #[test]
    fn bracketed_paste_follows_the_program() {
        let (engine, _queue) = engine(8, 2);
        assert!(!engine.bracketed_paste());

        let (engine, _queue) = engine_with_output(8, 2, b"\x1b[?2004h");
        assert!(engine.bracketed_paste());
    }

    #[test]
    fn a_hidden_cursor_is_reported_as_hidden() {
        let (mut visible, _queue) = engine(4, 2);
        assert!(visible.cursor_visible());

        let (mut hidden, _queue) = engine_with_output(4, 2, b"\x1b[?25l");
        assert!(!hidden.cursor_visible());
    }

    #[test]
    fn a_title_is_reported_once_when_it_changes() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"\x1b]0;a title\x07");
        let now = Instant::now();

        assert_eq!(
            engine.take_events(now),
            [TerminalEvent::TitleChanged("a title".to_string())]
        );
        assert!(engine.take_events(now).is_empty());
    }

    #[test]
    fn osc7_reports_the_working_directory() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"\x1b]7;file:///tmp\x07");

        assert_eq!(
            engine.take_events(Instant::now()),
            [TerminalEvent::WorkingDirectoryChanged(Some("file:///tmp".to_string()))]
        );
    }

    #[test]
    fn osc52_stores_clipboard_content_once() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"\x1b]52;c;aGVsbG8=\x07");
        let now = Instant::now();

        assert_eq!(
            engine.take_events(now),
            [TerminalEvent::ClipboardStore("hello".to_string())]
        );
        assert!(engine.take_events(now).is_empty());
    }

    #[test]
    fn an_exit_reports_the_code_the_queue_ended_with() {
        let queue = Queue::ended_with_code(7);
        let mut engine = Engine::new(Box::new(queue.clone()), 80, 24);
        let now = Instant::now();

        assert!(!engine.pump());
        assert_eq!(engine.take_events(now), [TerminalEvent::Exited { code: Some(7) }]);
        assert!(engine.take_events(now).is_empty());
    }

    #[test]
    fn a_cursor_blink_change_is_reported() {
        let (mut engine, queue) = engine_with_output(4, 2, b"x");
        let now = Instant::now();
        assert!(engine.take_events(now).is_empty());

        queue.feed(b"\x1b[?12h");
        assert!(engine.pump());

        assert_eq!(engine.take_events(now), [TerminalEvent::CursorBlinkingChanged(true)]);
    }

    #[test]
    fn a_selection_change_is_reported() {
        let (mut engine, _queue) = engine_with_output(20, 2, b"hello");
        let now = Instant::now();

        engine.select_word_at((0, 0));

        assert_eq!(engine.take_events(now), [TerminalEvent::SelectionsChanged]);
    }

    #[test]
    fn an_engine_with_graphics_advertises_and_answers_sixel() {
        let (mut engine, queue) = engine_with_graphics(40, 10);
        queue.feed(b"\x1b[c\x1b[?1;1S");
        assert!(engine.pump());

        let written = String::from_utf8_lossy(&queue.written()).into_owned();
        assert!(written.contains("\x1b[?61;4;6;"), "written: {written:?}");
        assert!(written.contains("\x1b[?1;0;256S"), "written: {written:?}");
    }

    #[test]
    fn an_engine_with_graphics_accepts_sixel_and_exposes_an_image_band() {
        let (mut engine, queue) = engine_with_graphics(4, 2);
        queue.feed(b"\x1bP0;0;0q#1;2;0;100;0~\x1b\\");
        assert!(engine.pump());

        let screen = engine.snapshot();
        assert!(screen.rows[0].image.is_some(), "the sixel image reaches the snapshot");
    }

    #[test]
    fn an_engine_with_graphics_answers_the_kitty_support_query() {
        let (mut engine, queue) = engine_with_graphics(40, 10);
        queue.feed(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c");
        assert!(engine.pump());

        let written = String::from_utf8_lossy(&queue.written()).into_owned();
        assert!(written.contains("\x1b_Gi=31;OK\x1b\\"), "written: {written:?}");
        assert!(written.contains("\x1b[?61;4;6;"), "written: {written:?}");
    }

    #[test]
    fn an_engine_does_not_advertise_or_answer_sixel() {
        let (mut engine, queue) = engine(40, 10);
        queue.feed(b"\x1b[c\x1b[?1;1S");
        assert!(engine.pump());

        let written = String::from_utf8_lossy(&queue.written()).into_owned();
        assert_eq!(
            written, "\x1b[?61;4;7;14;21;22;23;24;28;32;42;52c",
            "written: {written:?}"
        );
    }

    #[test]
    fn an_engine_does_not_accept_sixel() {
        let (mut engine, _queue) = engine_with_output(4, 2, b"\x1bP0;0;0q#");
        assert!(
            engine.cursor_visible(),
            "a renderer-free engine leaves the cursor visible when it ignores sixel"
        );
    }

    #[test]
    fn an_engine_does_not_answer_the_kitty_support_query() {
        // The default remains graphics-free for hosts without image bands. A
        // client keys on the support reply before the device attributes, so the
        // query must go unanswered and it must fall back to characters.
        let (mut engine, queue) = engine(40, 10);
        queue.feed(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c");
        assert!(engine.pump());

        let written = String::from_utf8_lossy(&queue.written()).into_owned();
        assert!(!written.contains("OK"), "written: {written:?}");
        assert!(!written.contains("ENOTSUP"), "written: {written:?}");
        // The device-attributes reply still goes out, so the probe completes.
        assert!(written.starts_with("\x1b[?"), "written: {written:?}");
        assert!(written.ends_with('c'), "written: {written:?}");
    }
}
