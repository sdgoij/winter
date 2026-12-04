//! VT output processing for the console host.
//!
//! Ported from the console side of `src/terminal/adapter/adaptDispatch.cpp`.
//! Upstream's console `AdaptDispatch` reaches the screen through
//! `ITerminalApi` (`ConhostInternalGetSet`); this port implements the
//! `ITermDispatch` callbacks directly against [`ScreenInformation`], which is
//! the object `WriteConsole` already owns.
//!
//! The port starts with the sequences ordinary programs emit — printing,
//! cursor movement, erasure, insertion, scrolling and SGR. A family that is not
//! ported yet falls through to the trait default, which records it through
//! `unhandled` so a test can tell "handled" from "silently ignored".
//!
//! This is the host's own emulator, distinct from the terminal app's
//! [`term::Terminal`]; the host re-emits the resulting screen through
//! `server::paint_loop`.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use adapter::dispatch_types::{EraseType, LineFeedType, ModeParams, VTParameters};
use adapter::{AdaptDispatch, ITermDispatch};
use buffer::OutputCell;
use term::OutputStateMachineEngine;
use types::TextAttribute;
use vt::StateMachine;

use crate::screen_info::ScreenInformation;

/// The screen a write targets.
type Screen = Rc<RefCell<ScreenInformation>>;

/// A saved cursor for DECSC/DECRC.
#[derive(Debug, Clone, Copy)]
struct SavedCursor {
    row: i32,
    column: i32,
    attributes: TextAttribute,
}

/// The VT output state machine bound to a console screen.
///
/// The machine is persistent: a sequence split across two `WriteConsole` calls
/// resumes where it left off. The screen is attached only for the duration of a
/// write, because the console can switch output buffers between calls.
pub struct ConsoleVt {
    machine: StateMachine<OutputStateMachineEngine<ConsoleVtDispatch>>,
}

impl ConsoleVt {
    /// Creates a parser writing into whichever screen a later call attaches.
    pub fn new() -> Self {
        Self {
            machine: StateMachine::new(OutputStateMachineEngine::new(ConsoleVtDispatch::new())),
        }
    }

    /// Parses `text` and applies it to `screen`.
    pub fn process(&mut self, screen: Screen, text: &str) {
        self.machine.engine_mut().dispatch_mut().screen = Some(screen);
        self.machine.process_string(text.as_bytes());
        self.machine.engine_mut().dispatch_mut().screen = None;
    }

    /// How many callbacks reached a family that is not ported yet.
    pub fn unhandled(&self) -> usize {
        self.machine.engine().dispatch().unhandled
    }
}

impl Default for ConsoleVt {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for ConsoleVt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleVt").finish_non_exhaustive()
    }
}

/// `ITermDispatch` against a console screen.
///
/// The mode flags mirror what the console cares about; everything else is the
/// screen's own state.
pub struct ConsoleVtDispatch {
    screen: Option<Screen>,
    /// DECAWM: wrap when the last column is filled.
    auto_wrap: bool,
    /// IRM: shift text right on insert.
    insert_mode: bool,
    /// LNM: a line feed also returns the cursor.
    line_feed_newline: bool,
    /// The cursor DECSC saved.
    saved_cursor: Option<SavedCursor>,
    /// How many callbacks reached an unported family.
    unhandled: usize,
}

impl ConsoleVtDispatch {
    /// Creates a dispatch with a terminal's initial modes: wrapping on.
    pub fn new() -> Self {
        Self {
            screen: None,
            auto_wrap: true,
            insert_mode: false,
            line_feed_newline: false,
            saved_cursor: None,
            unhandled: 0,
        }
    }

    /// The attached screen, or `None` outside a write.
    fn screen(&self) -> Option<Screen> {
        self.screen.clone()
    }

    /// Runs `f` against the attached screen, if there is one.
    fn with_screen(&self, f: impl FnOnce(&mut ScreenInformation)) {
        if let Some(screen) = self.screen() {
            f(&mut screen.borrow_mut());
        }
    }

    /// The current write attributes.
    fn attributes(screen: &ScreenInformation) -> TextAttribute {
        screen.attributes()
    }

    /// Writes one decoded character, applying delayed wrap and insert mode.
    fn write_char(&self, screen: &mut ScreenInformation, ch: char) {
        let width = screen.text_buffer().screen_width();
        let height = screen.text_buffer().screen_height();
        if width <= 0 || height <= 0 {
            return;
        }

        let attributes = Self::attributes(screen);
        let (mut row, mut column) = screen.text_buffer().cursor().position();

        // A full previous row wraps before this character is drawn.
        if let Some(delayed) = screen.text_buffer().cursor().delayed_eol_wrap() {
            screen.text_buffer_mut().cursor_mut().reset_delayed_eol_wrap();
            if self.auto_wrap && delayed == (row, column) {
                line_feed(screen, true);
                (row, column) = screen.text_buffer().cursor().position();
            }
        }

        let mut cell = OutputCell::from_char(ch);
        cell.set_attributes(attributes);
        let glyph_width = i32::from(cell.column_width()).max(1);

        if column + glyph_width > width {
            if self.auto_wrap {
                line_feed(screen, true);
                (row, column) = screen.text_buffer().cursor().position();
            } else {
                column = (width - glyph_width).max(0);
            }
        }

        if let Some(line) = screen.text_buffer_mut().get_row_at_screen_line_mut(row) {
            if self.insert_mode {
                line.write_cells(column, std::slice::from_ref(&cell), true);
            } else {
                line.write_printed_cell(column, cell, false, !ch.is_whitespace());
                // The trailing half of a wide glyph belongs to the lead.
                for extra in 1..glyph_width {
                    let trailer = column + extra;
                    if trailer < width {
                        line.write_printed_cell(trailer, OutputCell::new(), false, false);
                    }
                }
            }
        }

        column += glyph_width;
        if column >= width {
            let last = width - 1;
            screen.text_buffer_mut().cursor_mut().set_position(row, last);
            if self.auto_wrap {
                screen.text_buffer_mut().cursor_mut().delay_eol_wrap();
            }
        } else {
            screen.text_buffer_mut().cursor_mut().set_position(row, column);
        }
    }

    /// A blank cell carrying the current attributes, as an erase uses.
    fn blank(screen: &ScreenInformation) -> OutputCell {
        let mut blank = OutputCell::new();
        blank.set_attributes(Self::attributes(screen));
        blank
    }

    /// Applies `f` to the cursor with the result clamped inside the page.
    fn move_cursor(&self, f: impl FnOnce(i32, i32, i32, i32) -> (i32, i32)) {
        self.with_screen(|screen| {
            let width = screen.text_buffer().screen_width();
            let height = screen.text_buffer().screen_height();
            let (row, column) = screen.text_buffer().cursor().position();
            let (row, column) = f(row, column, width, height);
            let row = row.clamp(0, (height - 1).max(0));
            let column = column.clamp(0, (width - 1).max(0));
            screen.text_buffer_mut().cursor_mut().set_position(row, column);
        });
    }

    fn apply_mode(&mut self, param: ModeParams, enabled: bool) {
        match param {
            ModeParams::DecAwm => self.auto_wrap = enabled,
            ModeParams::Irm => self.insert_mode = enabled,
            ModeParams::Lnm => self.line_feed_newline = enabled,
            _ => {}
        }
    }

    fn reset_modes(&mut self) {
        self.auto_wrap = true;
        self.insert_mode = false;
        self.line_feed_newline = false;
    }
}

impl fmt::Debug for ConsoleVtDispatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleVtDispatch")
            .field("auto_wrap", &self.auto_wrap)
            .field("insert_mode", &self.insert_mode)
            .field("unhandled", &self.unhandled)
            .finish_non_exhaustive()
    }
}

/// `IND`/`NEL`/`LF`: move down a row, scrolling at the bottom of the page.
fn line_feed(screen: &mut ScreenInformation, with_return: bool) {
    let height = screen.text_buffer().screen_height();
    let width = screen.text_buffer().screen_width();
    if height <= 0 || width <= 0 {
        return;
    }

    let (row, column) = screen.text_buffer().cursor().position();
    let column = if with_return { 0 } else { column.clamp(0, width - 1) };

    if row + 1 < height {
        screen.text_buffer_mut().cursor_mut().set_position(row + 1, column);
    } else {
        screen.text_buffer_mut().scroll_rows_up(1);
        screen.text_buffer_mut().cursor_mut().set_position(height - 1, column);
    }
}

impl ITermDispatch for ConsoleVtDispatch {
    fn unhandled(&mut self, _sequence: &'static str) {
        self.unhandled += 1;
    }

    fn print(&mut self, ch: char) {
        let Some(screen) = self.screen() else {
            return;
        };
        self.write_char(&mut screen.borrow_mut(), ch);
    }

    fn print_string(&mut self, string: &str) {
        let Some(screen) = self.screen() else {
            return;
        };
        let mut screen = screen.borrow_mut();
        for ch in string.chars() {
            self.write_char(&mut screen, ch);
        }
    }

    fn carriage_return(&mut self) {
        self.move_cursor(|row, _, _, _| (row, 0));
    }

    fn line_feed(&mut self, line_feed_type: LineFeedType) {
        let with_return = match line_feed_type {
            LineFeedType::DependsOnMode => self.line_feed_newline,
            LineFeedType::WithReturn => true,
            LineFeedType::WithoutReturn => false,
        };
        self.with_screen(|screen| line_feed(screen, with_return));
    }

    fn reverse_line_feed(&mut self) {
        self.with_screen(|screen| {
            let height = screen.text_buffer().screen_height();
            let (row, column) = screen.text_buffer().cursor().position();
            if row > 0 {
                screen.text_buffer_mut().cursor_mut().set_position(row - 1, column);
            } else {
                screen.text_buffer_mut().scroll_region_down(0, height - 1);
            }
        });
    }

    fn forward_tab(&mut self, num_tabs: i32) {
        self.with_screen(|screen| {
            let width = screen.text_buffer().screen_width();
            let (row, mut column) = screen.text_buffer().cursor().position();
            for _ in 0..num_tabs.max(0) {
                column = (((column / 8) + 1) * 8).min(width - 1);
            }
            screen.text_buffer_mut().cursor_mut().set_position(row, column);
        });
    }

    fn warning_bell(&mut self) {
        // The app rings the bell from its own parser; the host has no device.
    }

    fn cursor_up(&mut self, distance: i32) {
        self.move_cursor(move |row, column, _, _| (row - distance, column));
    }

    fn cursor_down(&mut self, distance: i32) {
        self.move_cursor(move |row, column, _, _| (row + distance, column));
    }

    fn cursor_forward(&mut self, distance: i32) {
        self.move_cursor(move |row, column, _, _| (row, column + distance));
    }

    fn cursor_backward(&mut self, distance: i32) {
        self.move_cursor(move |row, column, _, _| (row, column - distance));
    }

    fn cursor_next_line(&mut self, distance: i32) {
        self.move_cursor(move |row, _, _, _| (row + distance, 0));
    }

    fn cursor_prev_line(&mut self, distance: i32) {
        self.move_cursor(move |row, _, _, _| (row - distance, 0));
    }

    fn cursor_horizontal_position_absolute(&mut self, column: i32) {
        self.move_cursor(move |row, _, _, _| (row, column - 1));
    }

    fn vertical_line_position_absolute(&mut self, line: i32) {
        self.move_cursor(move |_, _, _, _| (line - 1, 0));
    }

    fn horizontal_position_relative(&mut self, distance: i32) {
        self.move_cursor(move |row, column, _, _| (row, column + distance));
    }

    fn vertical_position_relative(&mut self, distance: i32) {
        self.move_cursor(move |row, column, _, _| (row + distance, column));
    }

    fn cursor_position(&mut self, line: i32, column: i32) {
        self.move_cursor(move |_, _, _, _| (line - 1, column - 1));
    }

    fn cursor_save_state(&mut self) {
        let saved = self.screen().map(|screen| {
            let screen = screen.borrow();
            let (row, column) = screen.text_buffer().cursor().position();
            SavedCursor {
                row,
                column,
                attributes: Self::attributes(&screen),
            }
        });
        if let Some(saved) = saved {
            self.saved_cursor = Some(saved);
        }
    }

    fn cursor_restore_state(&mut self) {
        let Some(saved) = self.saved_cursor else {
            return;
        };
        self.with_screen(|screen| {
            screen
                .text_buffer_mut()
                .cursor_mut()
                .set_position(saved.row, saved.column);
            screen.set_attributes(saved.attributes);
        });
    }

    fn insert_character(&mut self, count: i32) {
        self.with_screen(|screen| {
            let (row, column) = screen.text_buffer().cursor().position();
            let count = count.max(0);
            let blank = Self::blank(screen);
            if let Some(line) = screen.text_buffer_mut().get_row_at_screen_line_mut(row) {
                let blanks = vec![blank; count as usize];
                line.write_cells(column, &blanks, true);
            }
        });
    }

    fn delete_character(&mut self, count: i32) {
        self.with_screen(|screen| {
            let width = screen.text_buffer().screen_width();
            let (row, column) = screen.text_buffer().cursor().position();
            let count = count.max(0).min(width - column);
            let blank = Self::blank(screen);
            if let Some(line) = screen.text_buffer_mut().get_row_at_screen_line_mut(row) {
                let cells: Vec<OutputCell> = (column + count..width).map(|c| *line.get_cell(c)).collect();
                line.write_cells(column, &cells, false);
                for c in (width - count)..width {
                    line.write_printed_cell(c, blank, false, false);
                }
            }
        });
    }

    fn scroll_up(&mut self, distance: i32) {
        self.with_screen(|screen| {
            let height = screen.text_buffer().screen_height();
            for _ in 0..distance.max(0) {
                screen.text_buffer_mut().scroll_region_up(0, height - 1);
            }
        });
    }

    fn scroll_down(&mut self, distance: i32) {
        self.with_screen(|screen| {
            let height = screen.text_buffer().screen_height();
            for _ in 0..distance.max(0) {
                screen.text_buffer_mut().scroll_region_down(0, height - 1);
            }
        });
    }

    fn insert_line(&mut self, distance: i32) {
        self.with_screen(|screen| {
            let width = screen.text_buffer().screen_width();
            let height = screen.text_buffer().screen_height();
            let (row, _) = screen.text_buffer().cursor().position();
            let blank = Self::blank(screen);
            for _ in 0..distance.max(0) {
                if row + 1 < height {
                    screen.text_buffer_mut().scroll_region_down(row, height - 1);
                } else {
                    screen.text_buffer_mut().fill_rect(row, 0, row, width - 1, &blank);
                }
            }
        });
    }

    fn delete_line(&mut self, distance: i32) {
        self.with_screen(|screen| {
            let width = screen.text_buffer().screen_width();
            let height = screen.text_buffer().screen_height();
            let (row, _) = screen.text_buffer().cursor().position();
            let blank = Self::blank(screen);
            for _ in 0..distance.max(0) {
                if row + 1 < height {
                    screen.text_buffer_mut().scroll_region_up(row, height - 1);
                } else {
                    screen.text_buffer_mut().fill_rect(row, 0, row, width - 1, &blank);
                }
            }
        });
    }

    fn erase_in_display(&mut self, erase_type: EraseType) {
        self.with_screen(|screen| {
            let width = screen.text_buffer().screen_width();
            let height = screen.text_buffer().screen_height();
            let (row, column) = screen.text_buffer().cursor().position();
            let blank = Self::blank(screen);
            match erase_type {
                EraseType::ToEnd => {
                    screen.text_buffer_mut().fill_rect(row, column, row, width - 1, &blank);
                    if row + 1 < height {
                        screen
                            .text_buffer_mut()
                            .fill_rect(row + 1, 0, height - 1, width - 1, &blank);
                    }
                }
                EraseType::FromBeginning => {
                    if row > 0 {
                        screen.text_buffer_mut().fill_rect(0, 0, row - 1, width - 1, &blank);
                    }
                    screen.text_buffer_mut().fill_rect(row, 0, row, column, &blank);
                }
                EraseType::All => screen.text_buffer_mut().fill_rect(0, 0, height - 1, width - 1, &blank),
                EraseType::Scrollback => screen.text_buffer_mut().clear_scrollback(),
            }
        });
    }

    fn erase_in_line(&mut self, erase_type: EraseType) {
        self.with_screen(|screen| {
            let width = screen.text_buffer().screen_width();
            let (row, column) = screen.text_buffer().cursor().position();
            let blank = Self::blank(screen);
            let (start, end) = match erase_type {
                EraseType::ToEnd => (column, width - 1),
                EraseType::FromBeginning => (0, column),
                EraseType::All => (0, width - 1),
                EraseType::Scrollback => return,
            };
            screen.text_buffer_mut().fill_rect(row, start, row, end, &blank);
        });
    }

    fn erase_characters(&mut self, num_chars: i32) {
        self.with_screen(|screen| {
            let width = screen.text_buffer().screen_width();
            let (row, column) = screen.text_buffer().cursor().position();
            let end = (column + num_chars.max(0)).min(width) - 1;
            if end >= column {
                let blank = Self::blank(screen);
                screen.text_buffer_mut().fill_rect(row, column, row, end, &blank);
            }
        });
    }

    fn set_graphics_rendition(&mut self, options: &VTParameters) {
        self.with_screen(|screen| {
            let mut attributes = Self::attributes(screen);
            AdaptDispatch::apply_graphics_options(options, &mut attributes);
            screen.set_attributes(attributes);
        });
    }

    fn set_mode(&mut self, param: &ModeParams) {
        self.apply_mode(*param, true);
    }

    fn reset_mode(&mut self, param: &ModeParams) {
        self.apply_mode(*param, false);
    }

    fn soft_reset(&mut self) {
        self.reset_modes();
        self.with_screen(|screen| screen.set_attributes(TextAttribute::new()));
    }

    fn hard_reset(&mut self, erase: bool) {
        self.reset_modes();
        self.saved_cursor = None;
        self.with_screen(|screen| {
            screen.set_attributes(TextAttribute::new());
            if erase {
                let width = screen.text_buffer().screen_width();
                let height = screen.text_buffer().screen_height();
                let blank = OutputCell::from_char(' ');
                screen.text_buffer_mut().fill_rect(0, 0, height - 1, width - 1, &blank);
                screen.text_buffer_mut().cursor_mut().set_position(0, 0);
            }
        });
    }
}

impl Default for ConsoleVtDispatch {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(width: i32, height: i32) -> Screen {
        Rc::new(RefCell::new(ScreenInformation::new(
            width,
            height,
            0,
            TextAttribute::new(),
            TextAttribute::new(),
        )))
    }

    fn run(screen: &Screen, text: &str) {
        let mut vt = ConsoleVt::new();
        vt.process(Rc::clone(screen), text);
    }

    fn row_text(screen: &Screen, row: i32) -> String {
        let screen = screen.borrow();
        screen
            .text_buffer()
            .get_row_at_screen_line(row)
            .map(|line| line.get_text_range(0, screen.text_buffer().screen_width()))
            .unwrap_or_default()
    }

    #[test]
    fn printing_writes_characters_and_advances() {
        let screen = screen(10, 3);

        run(&screen, "hello");

        assert_eq!(row_text(&screen, 0).trim_end(), "hello");
        assert_eq!(screen.borrow().text_buffer().cursor().position(), (0, 5));
    }

    #[test]
    fn a_line_feed_scrolls_at_the_bottom() {
        let screen = screen(6, 2);

        run(&screen, "one\r\ntwo\r\nthree");

        // The first line scrolled away; the last two remain.
        assert_eq!(row_text(&screen, 0).trim_end(), "two");
        assert_eq!(row_text(&screen, 1).trim_end(), "three");
    }

    #[test]
    fn sgr_changes_the_write_attribute() {
        let screen = screen(10, 2);

        run(&screen, "\x1b[31mred");

        let screen = screen.borrow();
        assert_eq!(screen.attributes().get_foreground().get_index(), 1);
        assert_eq!(screen.text_buffer().get_text_data_at(0, 0), Some("r"));
    }

    #[test]
    fn cursor_position_moves_to_one_based_coordinates() {
        let screen = screen(10, 5);

        run(&screen, "\x1b[3;4Hx");

        assert_eq!(screen.borrow().text_buffer().get_text_data_at(2, 3), Some("x"));
    }

    #[test]
    fn erase_in_line_clears_to_the_end() {
        let screen = screen(8, 2);
        run(&screen, "abcdef");
        run(&screen, "\x1b[1;3H\x1b[K");

        assert_eq!(row_text(&screen, 0).trim_end(), "ab");
    }

    #[test]
    fn erase_in_display_clears_everything_and_keeps_the_cursor() {
        let screen = screen(8, 3);
        run(&screen, "abc\x1b[2J");

        assert_eq!(row_text(&screen, 0).trim_end(), "");
        assert_eq!(screen.borrow().text_buffer().cursor().position(), (0, 3));
    }

    #[test]
    fn a_wrapped_row_continues_on_the_next_line() {
        let screen = screen(4, 3);

        run(&screen, "abcde");

        assert_eq!(row_text(&screen, 0).trim_end(), "abcd");
        assert_eq!(row_text(&screen, 1).trim_end(), "e");
    }

    #[test]
    fn a_sequence_split_between_writes_resumes() {
        let screen = screen(10, 2);
        let mut vt = ConsoleVt::new();

        vt.process(Rc::clone(&screen), "\x1b[3");
        vt.process(Rc::clone(&screen), "1mred");

        assert_eq!(screen.borrow().attributes().get_foreground().get_index(), 1);
        assert_eq!(row_text(&screen, 0).trim_end(), "red");
    }

    #[test]
    fn insert_and_delete_characters_shift_the_row() {
        let screen = screen(6, 2);
        run(&screen, "abcdef");
        run(&screen, "\x1b[1;1H\x1b[2@");
        assert_eq!(row_text(&screen, 0).trim_end(), "  abcd");

        run(&screen, "\x1b[1;1H\x1b[2P");
        assert_eq!(row_text(&screen, 0).trim_end(), "abcd");
    }

    #[test]
    fn save_and_restore_round_trip_the_cursor() {
        let screen = screen(10, 4);

        run(&screen, "\x1b[2;3H\x1b7\x1b[4;1H\x1b8X");

        assert_eq!(screen.borrow().text_buffer().get_text_data_at(1, 2), Some("X"));
    }
}
