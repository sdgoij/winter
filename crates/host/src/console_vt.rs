//! VT output processing for the console host.
//!
//! Ported from the console side of `src/terminal/adapter/adaptDispatch.cpp`.
//! Upstream's console `AdaptDispatch` reaches the screen through
//! `ITerminalApi` (`ConhostInternalGetSet`); this port implements the
//! `ITermDispatch` callbacks directly against [`ScreenInformation`], which is
//! the object `WriteConsole` already owns.
//!
//! The port starts with the sequences ordinary programs emit — printing,
//! cursor movement, erasure, insertion, scrolling, SGR, scroll margins and the
//! alternate buffer. A family that is not ported yet falls through to the trait
//! default, which records it through `unhandled` so a test can tell "handled"
//! from "silently ignored".
//!
//! This is the host's own emulator, distinct from the terminal app's
//! [`term::Terminal`]; the host re-emits the resulting screen through
//! `server::paint_loop`.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use adapter::dispatch_types::{
    EraseType, LineFeedType, ModeParams, ReportingPermission, StatusType, VTID, VTParameter, VTParameters,
};
use adapter::{AdaptDispatch, ITermDispatch, TerminalOutput};
use buffer::{OutputCell, TextBuffer};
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

/// A vertical cursor move: either absolute (one-based VT coordinates) or a
/// relative offset.
#[derive(Debug, Clone, Copy)]
struct Offset {
    value: i32,
    absolute: bool,
}

impl Offset {
    fn absolute(value: i32) -> Self {
        Self {
            value: value - 1,
            absolute: true,
        }
    }

    fn forward(value: i32) -> Self {
        Self { value, absolute: false }
    }

    fn backward(value: i32) -> Self {
        Self {
            value: -value,
            absolute: false,
        }
    }

    fn unchanged() -> Self {
        Self::forward(0)
    }
}

/// The main screen set aside while the alternate buffer is active.
#[derive(Debug)]
struct Alternate {
    main: TextBuffer,
    attributes: TextAttribute,
    top_margin: i32,
    bottom_margin: i32,
    origin_mode: bool,
}

/// The VT output state machine bound to a console screen.
///
/// The machine is persistent: a sequence split across two `WriteConsole` calls
/// resumes where it left off. The screen is attached only for the duration of a
/// write, because the console can switch output buffers between calls.
pub struct ConsoleVt {
    machine: StateMachine<OutputStateMachineEngine<ConsoleVtDispatch>>,
    replies: Rc<RefCell<Vec<String>>>,
}

impl ConsoleVt {
    /// Creates a parser writing into whichever screen a later call attaches.
    pub fn new() -> Self {
        Self::with_replies(Rc::new(RefCell::new(Vec::new())))
    }

    /// Creates a parser whose responses are appended to `replies`.
    pub fn with_replies(replies: Rc<RefCell<Vec<String>>>) -> Self {
        Self {
            machine: StateMachine::new(OutputStateMachineEngine::new(ConsoleVtDispatch::new(Rc::clone(
                &replies,
            )))),
            replies,
        }
    }

    /// The response queue the terminal owes the client.
    pub fn replies(&self) -> Rc<RefCell<Vec<String>>> {
        Rc::clone(&self.replies)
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
    /// Responses (DSR/DA/DECRQSS) queued for the client's input stream.
    replies: Rc<RefCell<Vec<String>>>,
    /// DECAWM: wrap when the last column is filled.
    auto_wrap: bool,
    /// IRM: shift text right on insert.
    insert_mode: bool,
    /// LNM: a line feed also returns the cursor.
    line_feed_newline: bool,
    /// DECOM: cursor coordinates are relative to the top margin.
    origin_mode: bool,
    /// The top scrolling margin, 0-based inclusive; empty means the full page.
    top_margin: i32,
    /// The bottom scrolling margin, 0-based inclusive; empty means the full page.
    bottom_margin: i32,
    /// The cursor DECSC saved.
    saved_cursor: Option<SavedCursor>,
    /// The designated character sets (G0-G3) and the active GL/GR shifts.
    term_output: TerminalOutput,
    /// The main screen, set aside while `?1049` has the alternate buffer up.
    alternate: Option<Alternate>,
    /// How many callbacks reached an unported family.
    unhandled: usize,
}

impl ConsoleVtDispatch {
    /// Creates a dispatch with a terminal's initial modes: wrapping on.
    pub fn new(replies: Rc<RefCell<Vec<String>>>) -> Self {
        Self {
            screen: None,
            replies,
            auto_wrap: true,
            insert_mode: false,
            line_feed_newline: false,
            origin_mode: false,
            top_margin: 0,
            bottom_margin: 0,
            saved_cursor: None,
            term_output: TerminalOutput::new(false),
            alternate: None,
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

    /// The effective scrolling margins for a page `height` tall, 0-based
    /// inclusive. An unset or out-of-range pair means the full page.
    fn vertical_margins(&self, height: i32) -> (i32, i32) {
        let bottommost = height - 1;
        if self.top_margin < self.bottom_margin && self.bottom_margin < height && self.top_margin >= 0 {
            (self.top_margin, self.bottom_margin)
        } else {
            (0, bottommost)
        }
    }

    /// Ported from `_SetVerticalScrollingMargins`.
    fn set_vertical_margins(&mut self, top: i32, bottom: i32, home_cursor: bool) {
        let Some(screen) = self.screen() else {
            return;
        };
        let height = screen.borrow().text_buffer().screen_height();

        let actual_top = if top == 0 { 1 } else { top };
        let actual_bottom = if bottom == 0 { height } else { bottom };
        if actual_top >= actual_bottom || actual_bottom > height {
            return;
        }

        if actual_top == 1 && actual_bottom == height {
            self.top_margin = 0;
            self.bottom_margin = 0;
        } else {
            self.top_margin = actual_top - 1;
            self.bottom_margin = actual_bottom - 1;
        }
        if home_cursor {
            self.move_cursor(Offset::absolute(1), Offset::absolute(1), false);
        }
    }

    /// Ported from `_MoveCursor`: absolute or relative, with origin mode and
    /// margins applied.
    fn move_cursor(&self, row: Offset, column: Offset, clamp_in_margins: bool) {
        let Some(screen) = self.screen() else {
            return;
        };
        let mut screen = screen.borrow_mut();
        let width = screen.text_buffer().screen_width();
        let height = screen.text_buffer().screen_height();
        if width <= 0 || height <= 0 {
            return;
        }
        let (top, bottom) = self.vertical_margins(height);
        let (current_row, current_column) = screen.text_buffer().cursor().position();

        let mut new_row = if row.absolute {
            if self.origin_mode { top } else { 0 }
        } else {
            current_row
        };
        let mut new_column = if column.absolute { 0 } else { current_column };

        new_row = (new_row + row.value).clamp(0, height - 1);
        new_column = (new_column + column.value).clamp(0, width - 1);

        if clamp_in_margins || self.origin_mode {
            new_row = new_row.clamp(top, bottom);
        }

        screen.text_buffer_mut().cursor_mut().set_position(new_row, new_column);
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
        let (_, bottom) = self.vertical_margins(height);

        // A full previous row wraps before this character is drawn.
        if let Some(delayed) = screen.text_buffer().cursor().delayed_eol_wrap() {
            screen.text_buffer_mut().cursor_mut().reset_delayed_eol_wrap();
            if self.auto_wrap && delayed == (row, column) {
                line_feed(screen, true, self.vertical_margins(height).0, bottom);
                (row, column) = screen.text_buffer().cursor().position();
            }
        }

        let mut cell = OutputCell::from_char(ch);
        cell.set_attributes(attributes);
        let glyph_width = i32::from(cell.column_width()).max(1);

        if column + glyph_width > width {
            if self.auto_wrap {
                line_feed(screen, true, self.vertical_margins(height).0, bottom);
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

    /// Queues one response for the client's input stream.
    fn respond(&self, response: String) {
        self.replies.borrow_mut().push(response);
    }

    /// Queues a `CSI` response such as `CSI 3;4 R`.
    fn respond_csi(&self, body: &str) {
        self.respond(format!("\x1b[{body}"));
    }

    /// Queues a `DCS` response such as `DCS !|00000000 ST`.
    fn respond_dcs(&self, body: &str) {
        self.respond(format!("\x1bP{body}\x1b\\"));
    }

    /// The CPR body: the cursor's 1-based page coordinates, or the extended
    /// form that also names the page.
    fn cursor_report(&self, extended: bool) -> String {
        let Some(screen) = self.screen() else {
            return String::new();
        };
        let screen = screen.borrow();
        let height = screen.text_buffer().screen_height();
        let (row, column) = screen.text_buffer().cursor().position();
        let (top, _) = self.vertical_margins(height);

        let mut line = row + 1;
        let column = column + 1;
        if self.origin_mode {
            // The report is relative to the top margin in origin mode.
            line -= top;
        }

        if extended {
            format!("?{line};{column};1R")
        } else {
            format!("{line};{column}R")
        }
    }

    /// A blank cell carrying the current attributes, as an erase uses.
    fn blank(screen: &ScreenInformation) -> OutputCell {
        let mut blank = OutputCell::new();
        blank.set_attributes(Self::attributes(screen));
        blank
    }

    fn apply_mode(&mut self, param: ModeParams, enabled: bool) {
        match param {
            ModeParams::DecAwm => {
                self.auto_wrap = enabled;
                if !enabled {
                    self.with_screen(|screen| screen.text_buffer_mut().cursor_mut().reset_delayed_eol_wrap());
                }
            }
            ModeParams::Irm => self.insert_mode = enabled,
            ModeParams::Lnm => self.line_feed_newline = enabled,
            ModeParams::DecOm => {
                self.origin_mode = enabled;
                // Setting or clearing origin mode homes the cursor.
                self.move_cursor(Offset::absolute(1), Offset::absolute(1), false);
            }
            ModeParams::DecTcem => {
                self.with_screen(|screen| screen.text_buffer_mut().cursor_mut().set_visible(enabled));
            }
            ModeParams::AlternateScreenBuffer => self.set_alternate(enabled),
            _ => {}
        }
    }

    fn reset_modes(&mut self) {
        self.auto_wrap = true;
        self.insert_mode = false;
        self.line_feed_newline = false;
        self.origin_mode = false;
        self.top_margin = 0;
        self.bottom_margin = 0;
    }

    /// `?1049`: set the main screen aside and run on a fresh alternate buffer,
    /// or put it back.
    ///
    /// The buffer swap carries its own cursor, so the cursor returns where it
    /// was when the alternate buffer is left, as a real terminal's does.
    fn set_alternate(&mut self, enable: bool) {
        let Some(screen) = self.screen() else {
            return;
        };
        let mut screen = screen.borrow_mut();

        if enable {
            if self.alternate.is_some() {
                return;
            }
            let width = screen.text_buffer().screen_width();
            let height = screen.text_buffer().screen_height();
            let main = std::mem::replace(screen.text_buffer_mut(), TextBuffer::new_alternate(width, height));
            self.alternate = Some(Alternate {
                main,
                attributes: screen.attributes(),
                top_margin: self.top_margin,
                bottom_margin: self.bottom_margin,
                origin_mode: self.origin_mode,
            });
            screen.set_attributes(TextAttribute::new());
            self.top_margin = 0;
            self.bottom_margin = 0;
            self.origin_mode = false;
        } else {
            let Some(alternate) = self.alternate.take() else {
                return;
            };
            let _alt = std::mem::replace(screen.text_buffer_mut(), alternate.main);
            screen.set_attributes(alternate.attributes);
            self.top_margin = alternate.top_margin;
            self.bottom_margin = alternate.bottom_margin;
            self.origin_mode = alternate.origin_mode;
        }
    }
}

impl fmt::Debug for ConsoleVtDispatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleVtDispatch")
            .field("auto_wrap", &self.auto_wrap)
            .field("insert_mode", &self.insert_mode)
            .field("origin_mode", &self.origin_mode)
            .field("alternate", &self.alternate.is_some())
            .field("unhandled", &self.unhandled)
            .finish_non_exhaustive()
    }
}

/// `IND`/`NEL`/`LF`: move down a row, scrolling inside the margins at the
/// bottom.
fn line_feed(screen: &mut ScreenInformation, with_return: bool, top: i32, bottom: i32) {
    let height = screen.text_buffer().screen_height();
    let width = screen.text_buffer().screen_width();
    if height <= 0 || width <= 0 {
        return;
    }

    let (row, column) = screen.text_buffer().cursor().position();
    let column = if with_return { 0 } else { column.clamp(0, width - 1) };

    if row == bottom {
        screen.text_buffer_mut().scroll_region_up(top, bottom);
        screen.text_buffer_mut().cursor_mut().set_position(bottom, column);
    } else {
        screen
            .text_buffer_mut()
            .cursor_mut()
            .set_position((row + 1).min(height - 1), column);
    }
}

impl ITermDispatch for ConsoleVtDispatch {
    fn unhandled(&mut self, _sequence: &'static str) {
        self.unhandled += 1;
    }

    fn print(&mut self, ch: char) {
        let ch = self.term_output.translate_key(ch);
        let Some(screen) = self.screen() else {
            return;
        };
        self.write_char(&mut screen.borrow_mut(), ch);
    }

    fn print_string(&mut self, string: &str) {
        let translated = if self.term_output.needs_translation() {
            Some(
                string
                    .chars()
                    .map(|ch| self.term_output.translate_key(ch))
                    .collect::<String>(),
            )
        } else {
            None
        };

        let Some(screen) = self.screen() else {
            return;
        };
        let mut screen = screen.borrow_mut();
        match translated {
            Some(text) => {
                for ch in text.chars() {
                    self.write_char(&mut screen, ch);
                }
            }
            None => {
                for ch in string.chars() {
                    self.write_char(&mut screen, ch);
                }
            }
        }
    }

    fn carriage_return(&mut self) {
        self.move_cursor(Offset::unchanged(), Offset::absolute(1), true);
    }

    fn line_feed(&mut self, line_feed_type: LineFeedType) {
        let with_return = match line_feed_type {
            LineFeedType::DependsOnMode => self.line_feed_newline,
            LineFeedType::WithReturn => true,
            LineFeedType::WithoutReturn => false,
        };
        self.with_screen(|screen| {
            let height = screen.text_buffer().screen_height();
            let (top, bottom) = self.vertical_margins(height);
            line_feed(screen, with_return, top, bottom);
        });
    }

    fn reverse_line_feed(&mut self) {
        self.with_screen(|screen| {
            let height = screen.text_buffer().screen_height();
            let (top, bottom) = self.vertical_margins(height);
            let (row, column) = screen.text_buffer().cursor().position();
            if row == top {
                screen.text_buffer_mut().scroll_region_down(top, bottom);
            } else if row > 0 {
                screen.text_buffer_mut().cursor_mut().set_position(row - 1, column);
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
        self.move_cursor(Offset::backward(distance), Offset::unchanged(), true);
    }

    fn cursor_down(&mut self, distance: i32) {
        self.move_cursor(Offset::forward(distance), Offset::unchanged(), true);
    }

    fn cursor_forward(&mut self, distance: i32) {
        self.move_cursor(Offset::unchanged(), Offset::forward(distance), false);
    }

    fn cursor_backward(&mut self, distance: i32) {
        self.move_cursor(Offset::unchanged(), Offset::backward(distance), false);
    }

    fn cursor_next_line(&mut self, distance: i32) {
        self.move_cursor(Offset::forward(distance), Offset::absolute(1), true);
    }

    fn cursor_prev_line(&mut self, distance: i32) {
        self.move_cursor(Offset::backward(distance), Offset::absolute(1), true);
    }

    fn cursor_horizontal_position_absolute(&mut self, column: i32) {
        self.move_cursor(Offset::unchanged(), Offset::absolute(column), false);
    }

    fn vertical_line_position_absolute(&mut self, line: i32) {
        self.move_cursor(Offset::absolute(line), Offset::unchanged(), false);
    }

    fn horizontal_position_relative(&mut self, distance: i32) {
        self.move_cursor(Offset::unchanged(), Offset::forward(distance), false);
    }

    fn vertical_position_relative(&mut self, distance: i32) {
        self.move_cursor(Offset::forward(distance), Offset::unchanged(), false);
    }

    fn cursor_position(&mut self, line: i32, column: i32) {
        self.move_cursor(Offset::absolute(line), Offset::absolute(column), false);
    }

    fn set_top_bottom_scrolling_margins(&mut self, top_margin: i32, bottom_margin: i32) {
        self.set_vertical_margins(top_margin, bottom_margin, true);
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
            let (top, bottom) = self.vertical_margins(height);
            for _ in 0..distance.max(0) {
                screen.text_buffer_mut().scroll_region_up(top, bottom);
            }
        });
    }

    fn scroll_down(&mut self, distance: i32) {
        self.with_screen(|screen| {
            let height = screen.text_buffer().screen_height();
            let (top, bottom) = self.vertical_margins(height);
            for _ in 0..distance.max(0) {
                screen.text_buffer_mut().scroll_region_down(top, bottom);
            }
        });
    }

    fn insert_line(&mut self, distance: i32) {
        self.with_screen(|screen| {
            let width = screen.text_buffer().screen_width();
            let height = screen.text_buffer().screen_height();
            let (top, bottom) = self.vertical_margins(height);
            let (row, _) = screen.text_buffer().cursor().position();
            let region_bottom = if row >= top && row <= bottom {
                bottom
            } else {
                height - 1
            };
            let blank = Self::blank(screen);
            for _ in 0..distance.max(0) {
                if row < region_bottom {
                    screen.text_buffer_mut().scroll_region_down(row, region_bottom);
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
            let (top, bottom) = self.vertical_margins(height);
            let (row, _) = screen.text_buffer().cursor().position();
            let region_bottom = if row >= top && row <= bottom {
                bottom
            } else {
                height - 1
            };
            let blank = Self::blank(screen);
            for _ in 0..distance.max(0) {
                if row < region_bottom {
                    screen.text_buffer_mut().scroll_region_up(row, region_bottom);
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

    fn device_status_report(&mut self, status_type: StatusType, _id: VTParameter) {
        use StatusType::*;
        match status_type {
            OperatingStatus => self.respond_csi("0n"),
            CursorPositionReport => {
                let body = self.cursor_report(false);
                self.respond_csi(&body);
            }
            ExtendedCursorPositionReport => {
                let body = self.cursor_report(true);
                self.respond_csi(&body);
            }
            PrinterStatus => self.respond_csi("?13n"),
            UserDefinedKeys => self.respond_csi("?23n"),
            KeyboardStatus => self.respond_csi("?27;0;0;5n"),
            LocatorStatus => self.respond_csi("?53n"),
            LocatorIdentity => self.respond_csi("?57;0n"),
            DataIntegrity => self.respond_csi("?70n"),
            MultipleSessionStatus => self.respond_csi("?83n"),
            // The macro buffer is not modelled, so neither report has data.
            MacroSpaceReport | MemoryChecksum => {}
        }
    }

    fn device_attributes(&mut self) {
        // A conformance level of 1 plus the extensions the console emulates:
        // sixel, selective erase, soft fonts, 8-bit, horizontal scrolling,
        // colour, Greek/Turkish sets, rectangular operations and macros.
        self.respond_csi("?61;4;6;7;14;21;22;23;24;28;32;42c");
    }

    fn secondary_device_attributes(&mut self) {
        self.respond_csi(">0;10;1c");
    }

    fn tertiary_device_attributes(&mut self) {
        self.respond_dcs("!|00000000");
    }

    fn vt52_device_attributes(&mut self) {
        self.respond("\x1b/Z".to_owned());
    }

    fn request_terminal_parameters(&mut self, permission: ReportingPermission) {
        match permission {
            ReportingPermission::Unsolicited => self.respond_csi("2;1;1;128;128;1;0x"),
            ReportingPermission::Solicited => self.respond_csi("3;1;1;128;128;1;0x"),
        }
    }

    fn set_mode(&mut self, param: &ModeParams) {
        self.apply_mode(*param, true);
    }

    fn reset_mode(&mut self, param: &ModeParams) {
        self.apply_mode(*param, false);
    }

    fn designate_94_charset(&mut self, gset_number: i32, charset: VTID) {
        self.term_output
            .designate_94_charset(gset_number.max(0) as usize, charset);
    }

    fn designate_96_charset(&mut self, gset_number: i32, charset: VTID) {
        self.term_output
            .designate_96_charset(gset_number.max(0) as usize, charset);
    }

    fn locking_shift(&mut self, gset_number: i32) {
        self.term_output.locking_shift(gset_number.max(0) as usize);
    }

    fn locking_shift_right(&mut self, gset_number: i32) {
        self.term_output.locking_shift_right(gset_number.max(0) as usize);
    }

    fn single_shift(&mut self, gset_number: i32) {
        self.term_output.single_shift(gset_number.max(0) as usize);
    }

    fn soft_reset(&mut self) {
        self.reset_modes();
        self.term_output.soft_reset();
        self.with_screen(|screen| screen.set_attributes(TextAttribute::new()));
    }

    fn hard_reset(&mut self, erase: bool) {
        self.reset_modes();
        self.term_output.soft_reset();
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
        Self::new(Rc::new(RefCell::new(Vec::new())))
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
    fn a_cursor_report_reaches_the_reply_queue() {
        let screen = screen(10, 5);
        let replies = Rc::new(RefCell::new(Vec::new()));
        let mut vt = ConsoleVt::with_replies(Rc::clone(&replies));

        vt.process(Rc::clone(&screen), "\x1b[3;4H\x1b[6n");

        assert_eq!(&*replies.borrow(), &["\x1b[3;4R".to_string()]);
    }

    #[test]
    fn an_origin_relative_cursor_report_subtracts_the_margin() {
        let screen = screen(10, 6);
        let replies = Rc::new(RefCell::new(Vec::new()));
        let mut vt = ConsoleVt::with_replies(Rc::clone(&replies));

        // Margins start at row 2, origin mode on, cursor on the margin.
        vt.process(Rc::clone(&screen), "\x1b[2;5r\x1b[?6h\x1b[1;1H\x1b[6n");

        assert_eq!(&*replies.borrow(), &["\x1b[1;1R".to_string()]);
    }

    #[test]
    fn device_attributes_and_secondary_attributes_are_reported() {
        let screen = screen(10, 2);
        let replies = Rc::new(RefCell::new(Vec::new()));
        let mut vt = ConsoleVt::with_replies(Rc::clone(&replies));

        vt.process(Rc::clone(&screen), "\x1b[c\x1b[>c");

        let replies = replies.borrow();
        assert!(replies[0].starts_with("\x1b[?61;"), "was {:?}", replies[0]);
        assert_eq!(replies[1], "\x1b[>0;10;1c");
    }

    #[test]
    fn dec_special_graphics_are_translated() {
        let screen = screen(10, 2);

        run(&screen, "\x1b(0lqk");

        assert_eq!(row_text(&screen, 0).trim_end(), "┌─┐");
    }

    #[test]
    fn a_locking_shift_selects_the_designated_set() {
        let screen = screen(10, 2);

        // G1 is the graphics set; SO selects it, SI returns to G0 (ASCII).
        run(&screen, "\x1b)0\x0eq\x0fq");

        assert_eq!(row_text(&screen, 0).trim_end(), "─q");
    }

    #[test]
    fn a_single_shift_applies_to_one_character() {
        let screen = screen(10, 2);

        // G2 is graphics; SS2 (`ESC N`) shifts it in for the next glyph only.
        run(&screen, "\x1b*0\x1bNqq");

        assert_eq!(row_text(&screen, 0).trim_end(), "─q");
    }

    #[test]
    fn save_and_restore_round_trip_the_cursor() {
        let screen = screen(10, 4);

        run(&screen, "\x1b[2;3H\x1b7\x1b[4;1H\x1b8X");

        assert_eq!(screen.borrow().text_buffer().get_text_data_at(1, 2), Some("X"));
    }

    #[test]
    fn a_scroll_region_keeps_the_rows_outside_it() {
        let screen = screen(6, 5);
        // Lines inside the region scroll; the header stays put.
        run(&screen, "\x1b[1;1Hhead\r\n\x1b[2;5r\x1b[5;1H\r\nline");

        assert_eq!(row_text(&screen, 0).trim_end(), "head");
        // The region scrolled: "line" lands on the last region row.
        assert_eq!(row_text(&screen, 4).trim_end(), "line");
    }

    #[test]
    fn origin_mode_puts_the_cursor_at_the_top_margin() {
        let screen = screen(6, 5);
        run(&screen, "\x1b[2;4r\x1b[?6h\x1b[1;1Hx");

        assert_eq!(row_text(&screen, 1).trim_end(), "x");
    }

    #[test]
    fn the_alternate_buffer_is_separate_and_restores_the_main_screen() {
        let screen = screen(6, 3);
        let mut vt = ConsoleVt::new();

        vt.process(Rc::clone(&screen), "main");
        vt.process(Rc::clone(&screen), "\x1b[?1049h");
        vt.process(Rc::clone(&screen), "alt");
        assert_eq!(row_text(&screen, 0).trim_end(), "alt");

        vt.process(Rc::clone(&screen), "\x1b[?1049l");
        assert_eq!(row_text(&screen, 0).trim_end(), "main");
    }
}
