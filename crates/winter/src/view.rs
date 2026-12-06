//! The viewport and the terminal's selection.
//!
//! Upstream splits selection across two owners: the console host owns
//! `SCREEN_INFORMATION`'s selection (ADR 014), and the terminal application
//! owns its own in `ControlCore`/`ControlInteractivity` under `src/cascadia`.
//! This is the application's: cells in document coordinates, moved by the
//! mouse, and copied through the buffer's [`CopyRequest`] path.
//!
//! Document coordinates run through the history first and the visible screen
//! last, so a selection keeps its text when the view scrolls and can cross
//! into the scrollback.
//!
//! The module is toolkit-free (ADR 018). It knows about rows, columns and
//! time; it does not know about pixels, a window, or a toolkit.

use std::time::{Duration, Instant};

use buffer::{CopyRequest, TextBuffer};
use host::cmdline::is_word_delim;
use utils::Point;

/// The interval within which two clicks count as one multi-click.
const MULTI_CLICK: Duration = Duration::from_millis(500);
/// The highest click count a selection distinguishes.
const MAX_CLICK_COUNT: usize = 3;
/// The interval between rows while a drag holds the pointer off the screen.
const DRAG_SCROLL: Duration = Duration::from_millis(40);

/// What a mouse gesture selects.
///
/// A simple selection extends cell by cell, a word selection re-expands to
/// whole words on every drag step, and a line selection re-expands to whole
/// logical lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionKind {
    Simple,
    Word,
    Line,
}

/// Which half of a cell a selection endpoint falls on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionSide {
    Left,
    Right,
}

/// A selection in document cells, `(column, document row)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    /// Where the drag started.
    pub anchor: (i32, i32),
    /// Where the drag currently ends.
    pub end: (i32, i32),
    /// Whether the selection keeps its columns on every row.
    pub block: bool,
}

impl Selection {
    /// Returns the start and end ordered by row, then column.
    fn bounds(&self) -> ((i32, i32), (i32, i32)) {
        let anchor = (self.anchor.1, self.anchor.0);
        let end = (self.end.1, self.end.0);
        if anchor <= end {
            (self.anchor, self.end)
        } else {
            (self.end, self.anchor)
        }
    }

    /// Returns the inclusive column span this selection covers on `row`.
    ///
    /// A line-wise selection that spans rows runs to the end of the first row,
    /// covers whole intermediate rows and stops at the last row's end column.
    /// `i32::MAX` means "to the end" and is clamped by the painter.
    pub fn row_span(&self, row: i32) -> Option<(i32, i32)> {
        let ((start_column, start_row), (end_column, end_row)) = self.bounds();
        if row < start_row || row > end_row {
            return None;
        }

        if self.block {
            return Some((start_column.min(end_column), start_column.max(end_column)));
        }

        if start_row == end_row {
            return Some((start_column, end_column));
        }

        if row == start_row {
            Some((start_column, i32::MAX))
        } else if row == end_row {
            Some((0, end_column))
        } else {
            Some((0, i32::MAX))
        }
    }

    /// Returns the selected text, as the buffer's copy path formats it.
    ///
    /// The selection's end is the cell under the pointer, but `CopyRequest`
    /// takes an exclusive end column, so the end is moved one cell right. The
    /// request is built literally because `CopyRequest::new` clamps the end to
    /// the last column, which would drop a selection that reaches it.
    pub fn text(&self, buffer: &TextBuffer) -> String {
        let ((start_column, start_row), (end_column, end_row)) = self.bounds();
        let request = CopyRequest {
            begin: Point::new(start_column, start_row),
            end: Point::new(end_column + 1, end_row),
            min_x: start_column.min(end_column),
            max_x: start_column.max(end_column) + 1,
            block_selection: self.block,
            // A line-wise copy ends at the last character a row holds, so its
            // padding is discarded. A block copy keeps its columns: trimming
            // would eat the rectangle's right edge.
            trim_trailing_whitespace: !self.block,
            include_line_break: true,
            // A wrapped row continues the row above it unless the selection is
            // a rectangle, where every row is copied on its own.
            format_wrapped_rows: self.block,
            buffer_coordinates: true,
        };
        buffer.get_plain_text(&request)
    }
}

/// The cells a word occupies, for a double-click.
///
/// A run of delimiters is its own word, which is what makes double-clicking
/// whitespace select the whitespace rather than the text beside it.
pub fn word_span(text: &str, column: i32) -> (i32, i32) {
    let characters: Vec<char> = text.chars().collect();
    if characters.is_empty() {
        return (0, 0);
    }

    let index = (column.max(0) as usize).min(characters.len() - 1);
    let delimiter = is_word_delim(characters[index]);

    let mut start = index;
    while start > 0 && is_word_delim(characters[start - 1]) == delimiter {
        start -= 1;
    }

    let mut end = index;
    while end + 1 < characters.len() && is_word_delim(characters[end + 1]) == delimiter {
        end += 1;
    }

    (start as i32, end as i32)
}

/// The screen's scroll and selection state.
#[derive(Debug, Default)]
pub struct View {
    scroll: i32,
    selection: Option<Selection>,
    clicks: ClickTracker,
    /// When the drag last scrolled, so a fast pointer does not outrun the
    /// screen.
    last_drag_scroll: Option<Instant>,
}

impl View {
    /// Creates a view at the bottom of the buffer with no selection.
    pub const fn new() -> Self {
        Self {
            scroll: 0,
            selection: None,
            clicks: ClickTracker::new(),
            last_drag_scroll: None,
        }
    }

    /// Returns how many rows the view is scrolled up from the bottom.
    pub const fn scroll(&self) -> i32 {
        self.scroll
    }

    /// The selection, when there is one.
    pub const fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }

    /// Replaces the selection, as a search jump or a host-set selection does.
    pub fn set_selection(&mut self, selection: Option<Selection>) {
        self.selection = selection;
    }

    /// Scrolls by `lines`, positive towards the history.
    ///
    /// The selection is in document coordinates, so it survives a scroll and
    /// can be extended across the boundary between history and screen.
    pub fn scroll_by(&mut self, lines: i32, max: i32) {
        self.scroll = (self.scroll + lines).clamp(0, max.max(0));
    }

    /// Scrolls one row towards a drag that has left the screen.
    ///
    /// `outside` is negative above the screen and positive below it; zero
    /// means the pointer is back inside and only re-arms the next drag. A drag
    /// held outside scrolls at most once per `DRAG_SCROLL`, however often the
    /// pointer reports a position.
    pub fn drag_scroll(&mut self, outside: i32, max: i32, now: Instant) {
        if outside == 0 {
            self.last_drag_scroll = None;
            return;
        }

        let last = self.last_drag_scroll;
        if last.is_some_and(|last| now.saturating_duration_since(last) < DRAG_SCROLL) {
            return;
        }

        self.last_drag_scroll = Some(now);
        self.scroll_by(if outside < 0 { 1 } else { -1 }, max);
    }

    /// Returns to the live screen.
    pub fn scroll_to_bottom(&mut self) {
        self.scroll = 0;
    }

    /// Moves the view to `scroll` rows above the live screen.
    pub fn set_scroll(&mut self, scroll: i32, max: i32) {
        self.scroll = scroll.clamp(0, max.max(0));
    }

    /// Scrolls so `row` sits in the middle of the screen, as far as the ends
    /// allow.
    ///
    /// `row` is a document row; `height` and `document_height` are the screen's
    /// rows and the history plus the screen. A row the view cannot centre — one
    /// near either end — stops at the nearest edge.
    pub fn scroll_to_row(&mut self, row: i32, height: i32, document_height: i32) {
        let max_scroll = (document_height - height).max(0);
        let top = row - height / 2;
        self.scroll = (document_height - height - top).clamp(0, max_scroll);
    }

    /// Starts a selection at `anchor`.
    pub fn select(&mut self, anchor: (i32, i32), block: bool) {
        self.selection = Some(Selection {
            anchor,
            end: anchor,
            block,
        });
    }

    /// Moves the selection's end to `end`.
    pub fn extend(&mut self, end: (i32, i32)) {
        if let Some(selection) = self.selection.as_mut() {
            selection.end = end;
        }
    }

    /// Drops the selection.
    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    /// Selects the word under `position` in `row_text`.
    pub fn select_word(&mut self, row_text: &str, position: (i32, i32)) {
        let (start, end) = word_span(row_text, position.0);
        self.selection = Some(Selection {
            anchor: (start, position.1),
            end: (end, position.1),
            block: false,
        });
    }

    /// Selects every row from `first` to `last`, inclusive.
    ///
    /// A wrapped logical line spans several document rows, so a line selection
    /// is a row range rather than one row.
    pub fn select_rows(&mut self, first: i32, last: i32, width: i32) {
        self.selection = Some(Selection {
            anchor: (0, first),
            end: ((width - 1).max(0), last),
            block: false,
        });
    }

    /// Selects from `start` to `end`, both `(column, document row)` cells.
    pub fn set_range(&mut self, start: (i32, i32), end: (i32, i32)) {
        self.select(start, false);
        self.extend(end);
    }

    /// Selects one document row.
    ///
    /// A shell that has the wrapped bounds should call [`select_rows`] instead;
    /// this keeps a single row selectable.
    pub fn select_line(&mut self, row: i32, width: i32) {
        self.select_rows(row, row, width);
    }

    /// Registers a click at `position` and returns its count.
    ///
    /// Counts cycle one, two, three, one: a fourth click is a single-click
    /// again, which is upstream's `MAX_CLICK_COUNT` behaviour.
    pub fn click(&mut self, position: (i32, i32), now: Instant) -> usize {
        self.clicks.click(position, now)
    }
}

#[derive(Debug, Default)]
struct ClickTracker {
    position: (i32, i32),
    last: Option<Instant>,
    count: usize,
}

impl ClickTracker {
    const fn new() -> Self {
        Self {
            position: (0, 0),
            last: None,
            count: 0,
        }
    }

    fn click(&mut self, position: (i32, i32), now: Instant) -> usize {
        let repeated =
            position == self.position && self.last.is_some_and(|last| now.duration_since(last) <= MULTI_CLICK);

        if repeated {
            self.count = self.count % MAX_CLICK_COUNT + 1;
        } else {
            self.count = 1;
        }

        self.position = position;
        self.last = Some(now);
        self.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_scroll_clamps_to_the_history() {
        let mut view = View::new();

        view.set_scroll(4, 3);
        assert_eq!(view.scroll(), 3);
        view.set_scroll(-2, 3);
        assert_eq!(view.scroll(), 0);
    }

    #[test]
    fn a_set_selection_replaces_the_current_one() {
        let mut view = View::new();
        let selection = Selection {
            anchor: (0, 0),
            end: (2, 1),
            block: false,
        };

        view.set_selection(Some(selection));
        assert_eq!(view.selection(), Some(&selection));

        view.set_selection(None);
        assert!(view.selection().is_none());
    }

    #[test]
    fn a_scrolled_to_row_lands_in_the_middle_of_the_screen() {
        let mut view = View::new();

        // 20 document rows on a 5-row screen: row 10 sits two rows down.
        view.scroll_to_row(10, 5, 20);
        assert_eq!(view.scroll(), 7);

        // A row near the top stops at the oldest row, and one on the live
        // screen returns to the bottom.
        view.scroll_to_row(0, 5, 20);
        assert_eq!(view.scroll(), 15);
        view.scroll_to_row(19, 5, 20);
        assert_eq!(view.scroll(), 0);
    }

    #[test]
    fn scrolling_clamps_and_keeps_the_selection() {
        let mut view = View::new();
        view.select((1, 1), false);

        view.scroll_by(2, 3);
        assert_eq!(view.scroll(), 2);
        assert!(view.selection().is_some());

        view.scroll_by(5, 3);
        assert_eq!(view.scroll(), 3);

        view.scroll_by(-10, 3);
        assert_eq!(view.scroll(), 0);
    }

    #[test]
    fn a_drag_off_the_screen_scrolls_at_a_bounded_rate() {
        let base = Instant::now();
        let mut view = View::new();
        view.drag_scroll(-1, 5, base);
        assert_eq!(view.scroll(), 1, "above the screen scrolls into history");

        // A pointer that reports faster than the interval does not outrun it.
        view.drag_scroll(-1, 5, base + Duration::from_millis(10));
        assert_eq!(view.scroll(), 1);
        view.drag_scroll(-1, 5, base + DRAG_SCROLL);
        assert_eq!(view.scroll(), 2);

        // Below the screen scrolls back towards the live rows.
        view.drag_scroll(1, 5, base + DRAG_SCROLL * 2);
        assert_eq!(view.scroll(), 1);

        // Back inside re-arms the interval: the next exit scrolls at once, even
        // at the instant the last one happened.
        let now = base + DRAG_SCROLL * 2;
        view.drag_scroll(0, 5, now);
        view.drag_scroll(-1, 5, now);
        assert_eq!(view.scroll(), 2);
    }

    #[test]
    fn a_drag_scroll_stops_at_both_ends() {
        let base = Instant::now();
        let mut view = View::new();

        view.drag_scroll(-1, 1, base);
        view.drag_scroll(-1, 1, base + DRAG_SCROLL);
        assert_eq!(view.scroll(), 1);

        view.drag_scroll(1, 1, base + DRAG_SCROLL * 2);
        view.drag_scroll(1, 1, base + DRAG_SCROLL * 3);
        assert_eq!(view.scroll(), 0);
    }

    #[test]
    fn a_selection_in_the_history_copies_the_history() {
        let mut buffer = TextBuffer::with_dimensions(6, 2, 4);
        buffer.write_string("one");
        buffer.scroll_region_up(0, 1);
        buffer.cursor_mut().set_position(1, 0);
        buffer.write_string("two");

        let mut view = View::new();
        view.select((0, 0), false);
        view.extend((2, 2));

        let selection = view.selection().expect("selection");
        assert_eq!(selection.text(&buffer), "one\r\n\r\ntwo");
    }

    #[test]
    fn a_line_selection_drops_each_rows_padding() {
        let mut buffer = TextBuffer::with_dimensions(10, 3, 0);
        buffer.write_string("hi");
        buffer.cursor_mut().set_position(2, 0);
        buffer.write_string("there");

        let mut view = View::new();
        view.select((0, 0), false);
        view.extend((9, 2));

        let selection = view.selection().expect("selection");
        assert_eq!(selection.text(&buffer), "hi\r\n\r\nthere");
    }

    #[test]
    fn a_line_selection_joins_wrapped_rows() {
        let mut buffer = TextBuffer::with_dimensions(5, 2, 0);
        for (row, text, wrap) in [(0, "abcde", true), (1, "fgh", false)] {
            let row = buffer.get_row_at_screen_line_mut(row).expect("row is within the page");
            row.set_wrap(wrap);
            for (column, character) in text.chars().enumerate() {
                row.write_char(column as i32, character, false);
            }
        }

        let mut view = View::new();
        view.select((0, 0), false);
        view.extend((2, 1));

        let selection = view.selection().expect("selection");
        assert_eq!(selection.text(&buffer), "abcdefgh");
    }

    #[test]
    fn clicks_cycle_through_the_selection_granularities() {
        let base = Instant::now();
        let mut view = View::new();

        assert_eq!(view.click((4, 2), base), 1);
        assert_eq!(view.click((4, 2), base + Duration::from_millis(10)), 2);
        assert_eq!(view.click((4, 2), base + Duration::from_millis(20)), 3);
        assert_eq!(view.click((4, 2), base + Duration::from_millis(30)), 1);

        // A different cell, or a pause, starts over.
        assert_eq!(view.click((5, 2), base + Duration::from_millis(40)), 1);
        assert_eq!(view.click((5, 2), base + Duration::from_millis(541)), 1);
        assert_eq!(view.click((5, 2), base + Duration::from_millis(542)), 2);
    }

    #[test]
    fn a_drag_selection_covers_the_rows_it_touches() {
        let mut view = View::new();
        view.select((6, 1), false);
        view.extend((2, 3));
        let selection = *view.selection().expect("selection");

        assert_eq!(selection.row_span(0), None);
        assert_eq!(selection.row_span(1), Some((6, i32::MAX)));
        assert_eq!(selection.row_span(2), Some((0, i32::MAX)));
        assert_eq!(selection.row_span(3), Some((0, 2)));
        assert_eq!(selection.row_span(4), None);
    }

    #[test]
    fn a_backwards_drag_covers_the_same_rows() {
        let mut view = View::new();
        view.select((8, 3), false);
        view.extend((1, 1));
        let selection = *view.selection().expect("selection");

        assert_eq!(selection.row_span(1), Some((1, i32::MAX)));
        assert_eq!(selection.row_span(2), Some((0, i32::MAX)));
        assert_eq!(selection.row_span(3), Some((0, 8)));
    }

    #[test]
    fn a_block_selection_keeps_its_columns_on_every_row() {
        let mut view = View::new();
        view.select((5, 1), true);
        view.extend((2, 3));
        let selection = *view.selection().expect("selection");

        assert_eq!(selection.row_span(1), Some((2, 5)));
        assert_eq!(selection.row_span(2), Some((2, 5)));
        assert_eq!(selection.row_span(3), Some((2, 5)));
        assert_eq!(selection.row_span(0), None);
    }

    #[test]
    fn the_selected_text_comes_from_the_buffer() {
        let mut buffer = TextBuffer::with_dimensions(12, 2, 0);
        buffer.write_string("hello world");

        let mut view = View::new();
        view.select((6, 0), false);
        view.extend((10, 0));

        let selection = view.selection().expect("selection");
        assert_eq!(selection.text(&buffer), "world");
    }

    #[test]
    fn a_block_selection_copies_its_columns() {
        let mut buffer = TextBuffer::with_dimensions(6, 2, 0);
        buffer.write_string("abc");
        buffer.cursor_mut().set_position(1, 0);
        buffer.write_string("def");

        let mut view = View::new();
        view.select((0, 0), true);
        view.extend((1, 1));

        let selection = view.selection().expect("selection");
        assert_eq!(selection.text(&buffer), "ab\r\nde");
    }

    #[test]
    fn a_double_click_selects_the_word_under_the_cursor() {
        let mut view = View::new();
        view.select_word("hello world", (7, 0));
        assert_eq!(view.selection().expect("selection").row_span(0), Some((6, 10)));

        // Delimiters are their own words, and they split the words around them.
        assert_eq!(word_span("foo/bar", 1), (0, 2));
        assert_eq!(word_span("foo/bar", 3), (3, 3));
        assert_eq!(word_span("foo/bar", 5), (4, 6));
        assert_eq!(word_span("", 4), (0, 0));
    }

    #[test]
    fn a_triple_click_selects_the_row() {
        let mut view = View::new();
        view.select_line(2, 80);
        assert_eq!(view.selection().expect("selection").row_span(2), Some((0, 79)));
        assert_eq!(view.selection().expect("selection").row_span(3), None);
    }
}
