//! VT output processing for the console host.
//!
//! Ported from the console side of `src/terminal/adapter/adaptDispatch.cpp`.
//! Upstream's console `AdaptDispatch` reaches the screen through
//! `ITerminalApi` (`ConhostInternalGetSet`); this port implements the
//! `ITermDispatch` callbacks directly against [`ScreenInformation`], which is
//! the object `WriteConsole` already owns.
//!
//! The port covers the sequences ordinary programs emit — printing, cursor
//! movement, erasure, insertion, scrolling, SGR, character sets, scroll
//! margins, the alternate buffer, device reports and DECRQSS. A family that is
//! not ported yet falls through to the trait default, which records it through
//! `unhandled` so a test can tell "handled" from "silently ignored".
//!
//! This is the host's own emulator, distinct from the terminal app's
//! [`term::Terminal`]; the host re-emits the resulting screen through
//! `server::paint_loop`.

use std::cell::RefCell;
use std::fmt::{self, Write as _};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use adapter::dispatch_types::{
    EraseType, LineFeedType, ModeParams, ReportingPermission, StatusType, VTID, VTParameter, VTParameters,
};
use adapter::{AdaptDispatch, ITermDispatch, TerminalOutput};
use buffer::{OutputCell, TextBuffer};
use term::OutputStateMachineEngine;
use types::{CharacterAttributes, TextAttribute, TextColor, UnderlineStyle};
use vt::StateMachine;

use crate::screen_info::{MouseEncoding, MouseTracking, OutputMode, ScreenInformation, TerminalModes};

/// The screen a write targets.
type Screen = Rc<RefCell<ScreenInformation>>;

/// The response queue: a `DCS`/`CSI` string per report. It is shared with a
/// `Send` DECRQSS handler, hence the `Arc<Mutex>` rather than `Rc<RefCell>`.
type Replies = Arc<Mutex<Vec<String>>>;

/// A saved cursor for DECSC/DECRC.
#[derive(Debug, Clone, Copy)]
struct SavedCursor {
    row: i32,
    column: i32,
    attributes: TextAttribute,
}

/// A cursor move: either absolute (one-based VT coordinates) or a relative
/// offset.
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
    left_margin: i32,
    right_margin: i32,
    decslrm_allowed: bool,
    origin_mode: bool,
}

/// The VT output state machine bound to a console screen.
///
/// The machine is persistent: a sequence split across two `WriteConsole` calls
/// resumes where it left off. The screen is attached only for the duration of a
/// write, because the console can switch output buffers between calls.
pub struct ConsoleVt {
    machine: StateMachine<OutputStateMachineEngine<ConsoleVtDispatch>>,
    replies: Replies,
}

impl ConsoleVt {
    /// Creates a parser writing into whichever screen a later call attaches.
    pub fn new() -> Self {
        Self::with_replies(Arc::new(Mutex::new(Vec::new())))
    }

    /// Creates a parser whose responses are appended to `replies`.
    pub fn with_replies(replies: Replies) -> Self {
        Self::build(replies, true)
    }

    /// Creates a parser for the console host, which does not answer requests.
    ///
    /// Upstream's `ConhostInternalGetSet::ReturnResponse` does nothing in VtIo
    /// mode: a request such as a device-attributes or cursor-position report is
    /// the connected terminal's to answer, and a host answer would arrive ahead
    /// of the terminal's and break the ordering a client keys on.
    pub fn with_replies_in_pty(replies: Replies) -> Self {
        Self::build(replies, false)
    }

    fn build(replies: Replies, responds: bool) -> Self {
        Self {
            machine: StateMachine::new(OutputStateMachineEngine::new(ConsoleVtDispatch::with_responses(
                Arc::clone(&replies),
                responds,
            ))),
            replies,
        }
    }

    /// The response queue the terminal owes the client.
    pub fn replies(&self) -> Replies {
        Arc::clone(&self.replies)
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
pub struct ConsoleVtDispatch {
    screen: Option<Screen>,
    /// Responses (DSR/DA/DECRQSS) queued for the client's input stream.
    replies: Replies,
    /// Whether this parser answers requests. The console host does not.
    responds: bool,
    /// DECAWM: wrap when the line limit is reached.
    auto_wrap: bool,
    /// IRM: shift text right on insert.
    insert_mode: bool,
    /// DECOM: cursor coordinates are relative to the top margin.
    origin_mode: bool,
    /// DECLRMM: `CSI s` sets the horizontal margins rather than saving.
    decslrm_allowed: bool,
    /// S8C1T/S7C1T: send C1 controls as one codepoint.
    send_c1: bool,
    /// The top scrolling margin, 0-based inclusive; empty means the full page.
    top_margin: i32,
    /// The bottom scrolling margin, 0-based inclusive.
    bottom_margin: i32,
    /// The left scrolling margin, 0-based inclusive; empty means the full page.
    left_margin: i32,
    /// The right scrolling margin, 0-based inclusive.
    right_margin: i32,
    /// The cursor DECSC saved.
    saved_cursor: Option<SavedCursor>,
    /// The designated character sets (G0-G3) and the active GL/GR shifts.
    term_output: TerminalOutput,
    /// The main screen, set aside while `?1049` has the alternate buffer up.
    alternate: Option<Alternate>,
    /// The kitty keyboard protocol flags and their push stack.
    kitty_flags: u8,
    kitty_stack: Vec<u8>,
    /// How many callbacks reached an unported family.
    unhandled: usize,
}

impl ConsoleVtDispatch {
    /// Creates a dispatch with a terminal's initial modes: wrapping on.
    pub fn new(replies: Replies) -> Self {
        Self::with_responses(replies, true)
    }

    /// Creates a dispatch that queues responses only when `responds` is set.
    pub fn with_responses(replies: Replies, responds: bool) -> Self {
        Self {
            screen: None,
            replies,
            responds,
            auto_wrap: true,
            insert_mode: false,
            origin_mode: false,
            decslrm_allowed: false,
            send_c1: false,
            top_margin: 0,
            bottom_margin: 0,
            left_margin: 0,
            right_margin: 0,
            saved_cursor: None,
            term_output: TerminalOutput::new(false),
            alternate: None,
            kitty_flags: 0,
            kitty_stack: Vec::new(),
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

    /// The effective vertical margins for a page `height` tall, 0-based
    /// inclusive. An unset or out-of-range pair means the full page.
    fn vertical_margins(&self, height: i32) -> (i32, i32) {
        let bottommost = height - 1;
        if self.top_margin < self.bottom_margin && self.bottom_margin < height && self.top_margin >= 0 {
            (self.top_margin, self.bottom_margin)
        } else {
            (0, bottommost)
        }
    }

    /// The effective horizontal margins for a page `width` wide.
    fn horizontal_margins(&self, width: i32) -> (i32, i32) {
        let rightmost = width - 1;
        if self.left_margin < self.right_margin && self.right_margin < width && self.left_margin >= 0 {
            (self.left_margin, self.right_margin)
        } else {
            (0, rightmost)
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

    /// Ported from `_SetLeftRightScrollingMargins`.
    fn set_horizontal_margins(&mut self, left: i32, right: i32, home_cursor: bool) {
        if !self.decslrm_allowed {
            // Without DECLRMM, `CSI s` is ANSISYSSC: save the cursor.
            self.cursor_save_state();
            return;
        }
        let Some(screen) = self.screen() else {
            return;
        };
        let width = screen.borrow().text_buffer().screen_width();

        let actual_left = if left == 0 { 1 } else { left };
        let actual_right = if right == 0 { width } else { right };
        if actual_left >= actual_right || actual_right > width {
            return;
        }

        if actual_left == 1 && actual_right == width {
            self.left_margin = 0;
            self.right_margin = 0;
        } else {
            self.left_margin = actual_left - 1;
            self.right_margin = actual_right - 1;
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
        let (left, right) = self.horizontal_margins(width);
        let (current_row, current_column) = screen.text_buffer().cursor().position();

        let mut new_row = if row.absolute {
            if self.origin_mode { top } else { 0 }
        } else {
            current_row
        };
        let mut new_column = if column.absolute {
            if self.origin_mode { left } else { 0 }
        } else {
            current_column
        };

        new_row = (new_row + row.value).clamp(0, height - 1);
        new_column = (new_column + column.value).clamp(0, width - 1);

        if clamp_in_margins || self.origin_mode {
            new_row = new_row.clamp(top, bottom);
            if current_column >= left && current_column <= right {
                new_column = new_column.clamp(left, right);
            }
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

        let (top, bottom) = self.vertical_margins(height);
        let (left, right) = self.horizontal_margins(width);
        let (mut row, mut column) = screen.text_buffer().cursor().position();

        // A full previous row wraps before this character is drawn.
        if let Some(delayed) = screen.text_buffer().cursor().delayed_eol_wrap() {
            screen.text_buffer_mut().cursor_mut().reset_delayed_eol_wrap();
            if self.auto_wrap && delayed == (row, column) {
                // The row is full and this character continues it, so the two
                // rows are one logical line. Without the flag a reflow treats
                // them as separate lines and a widened pane cannot rejoin them.
                if let Some(line) = screen.text_buffer_mut().get_row_at_screen_line_mut(row) {
                    line.set_wrap(true);
                }
                line_feed(screen, true, top, bottom, left, right);
                (row, column) = screen.text_buffer().cursor().position();
            }
        }

        let mut cell = OutputCell::from_char(ch);
        cell.set_attributes(Self::attributes(screen));
        let glyph_width = i32::from(cell.column_width());

        // A combining mark has no width of its own: it is appended to the glyph
        // before the cursor, which keeps its own width. At the start of a line
        // there is no glyph to attach to, so it is drawn as a one-cell glyph.
        if glyph_width == 0 && column > 0 {
            if let Some(line) = screen.text_buffer_mut().get_row_at_screen_line_mut(row) {
                let lead = line.adjust_to_glyph_start(column - 1);
                let mut target = *line.get_cell(lead);
                if target.push_char(ch) {
                    line.write_printed_cell(lead, target, false, true);
                }
            }
            return;
        }
        let glyph_width = glyph_width.max(1);
        let mut limit = line_limit(row, column, top, bottom, right, width);

        if column + glyph_width > limit {
            if self.auto_wrap {
                // A glyph that does not fit wraps to the next line first.
                if let Some(line) = screen.text_buffer_mut().get_row_at_screen_line_mut(row) {
                    line.set_wrap(true);
                }
                line_feed(screen, true, top, bottom, left, right);
                (row, column) = screen.text_buffer().cursor().position();
                limit = line_limit(row, column, top, bottom, right, width);
                if column + glyph_width > limit {
                    return;
                }
            } else {
                return;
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
        // The limit the write used still applies after the glyph; recomputing it
        // from the advanced column would fall back to the page edge at the right
        // margin and lose the pending wrap.
        if column >= limit {
            column = limit - 1;
            screen.text_buffer_mut().cursor_mut().set_position(row, column);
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

    fn apply_mode(&mut self, param: ModeParams, enabled: bool) {
        match param {
            ModeParams::DecAwm => {
                self.auto_wrap = enabled;
                if !enabled {
                    self.with_screen(|screen| screen.text_buffer_mut().cursor_mut().reset_delayed_eol_wrap());
                }
            }
            ModeParams::Irm => self.insert_mode = enabled,
            ModeParams::Lnm => {
                // Upstream keeps LNM and the output mode's auto-return in one
                // place: the system line-feed mode *is* the absence of
                // `DISABLE_NEWLINE_AUTO_RETURN`.
                self.with_screen(|screen| {
                    let mut mode = screen.output_mode();
                    mode.set(OutputMode::DISABLE_NEWLINE_AUTO_RETURN, !enabled);
                    screen.set_output_mode(mode);
                });
            }
            ModeParams::DecOm => {
                self.origin_mode = enabled;
                // Setting or clearing origin mode homes the cursor.
                self.move_cursor(Offset::absolute(1), Offset::absolute(1), false);
            }
            ModeParams::DecLrmm => {
                self.decslrm_allowed = enabled;
                // Enabling or disabling left/right margins resets them.
                self.left_margin = 0;
                self.right_margin = 0;
            }
            ModeParams::DecTcem => {
                self.with_screen(|screen| screen.text_buffer_mut().cursor_mut().set_visible(enabled));
            }
            ModeParams::AlternateScreenBuffer => self.set_alternate(enabled),
            ModeParams::BracketedPasteMode => self.set_terminal_mode(|modes| modes.bracketed_paste = enabled),
            ModeParams::FocusEventMode => self.set_terminal_mode(|modes| modes.focus_events = enabled),
            ModeParams::Win32InputMode => self.set_terminal_mode(|modes| modes.win32_input = enabled),
            ModeParams::SynchronizedOutput => self.set_terminal_mode(|modes| modes.synchronized_output = enabled),
            ModeParams::AlternateScroll => self.set_terminal_mode(|modes| modes.alternate_scroll = enabled),
            ModeParams::Vt200MouseMode => self.set_mouse_tracking(MouseTracking::Vt200, enabled),
            ModeParams::ButtonEventMouseMode => self.set_mouse_tracking(MouseTracking::Button, enabled),
            ModeParams::AnyEventMouseMode => self.set_mouse_tracking(MouseTracking::Any, enabled),
            ModeParams::Utf8ExtendedMode => self.set_mouse_encoding(MouseEncoding::Utf8, enabled),
            ModeParams::SgrExtendedMode => self.set_mouse_encoding(MouseEncoding::Sgr, enabled),
            _ => {}
        }
    }

    /// Records a terminal-facing mode on the attached screen.
    fn set_terminal_mode(&self, change: impl FnOnce(&mut TerminalModes)) {
        self.with_screen(|screen| change(screen.terminal_modes_mut()));
    }

    /// Enables or disables one mouse-tracking mode. The three modes are mutually
    /// exclusive, so enabling one replaces whatever was active.
    fn set_mouse_tracking(&self, tracking: MouseTracking, enabled: bool) {
        self.set_terminal_mode(|modes| {
            if enabled {
                modes.mouse_tracking = tracking;
            } else if modes.mouse_tracking == tracking {
                modes.mouse_tracking = MouseTracking::None;
            }
        });
    }

    /// Enables or disables one mouse-encoding mode.
    fn set_mouse_encoding(&self, encoding: MouseEncoding, enabled: bool) {
        self.set_terminal_mode(|modes| {
            if enabled {
                modes.mouse_encoding = encoding;
            } else if modes.mouse_encoding == encoding {
                modes.mouse_encoding = MouseEncoding::Default;
            }
        });
    }

    /// Publishes the kitty keyboard flags so the painter can forward them.
    fn sync_kitty_flags(&self) {
        let flags = self.kitty_flags;
        self.set_terminal_mode(|modes| modes.kitty_flags = flags);
    }

    fn reset_modes(&mut self) {
        self.auto_wrap = true;
        self.insert_mode = false;
        self.origin_mode = false;
        self.decslrm_allowed = false;
        self.send_c1 = false;
        self.top_margin = 0;
        self.bottom_margin = 0;
        self.left_margin = 0;
        self.right_margin = 0;
    }

    /// `?1049`: set the main screen aside and run on a fresh alternate buffer,
    /// or put it back. The buffer swap carries its own cursor.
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
                left_margin: self.left_margin,
                right_margin: self.right_margin,
                decslrm_allowed: self.decslrm_allowed,
                origin_mode: self.origin_mode,
            });
            screen.set_attributes(TextAttribute::new());
            self.top_margin = 0;
            self.bottom_margin = 0;
            self.left_margin = 0;
            self.right_margin = 0;
            self.origin_mode = false;
        } else {
            let Some(alternate) = self.alternate.take() else {
                return;
            };
            let _alt = std::mem::replace(screen.text_buffer_mut(), alternate.main);
            screen.set_attributes(alternate.attributes);
            self.top_margin = alternate.top_margin;
            self.bottom_margin = alternate.bottom_margin;
            self.left_margin = alternate.left_margin;
            self.right_margin = alternate.right_margin;
            self.decslrm_allowed = alternate.decslrm_allowed;
            self.origin_mode = alternate.origin_mode;
        }
    }

    /// Queues one response for the client's input stream.
    fn push(&self, response: String) {
        if !self.responds {
            return;
        }
        self.replies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(response);
    }

    /// Queues a `CSI` response, in `SendC1` form when that mode is set.
    fn respond_csi(&self, body: &str) {
        let prefix = if self.send_c1 { "\u{9b}" } else { "\x1b[" };
        self.push(format!("{prefix}{body}"));
    }

    /// Queues a `DCS` response, in `SendC1` form when that mode is set.
    fn respond_dcs(&self, body: &str) {
        if self.responds {
            push_dcs(&self.replies, self.send_c1, body);
        }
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
            line -= top;
        }

        if extended {
            format!("?{line};{column};1R")
        } else {
            format!("{line};{column}R")
        }
    }
}

impl fmt::Debug for ConsoleVtDispatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleVtDispatch")
            .field("auto_wrap", &self.auto_wrap)
            .field("insert_mode", &self.insert_mode)
            .field("origin_mode", &self.origin_mode)
            .field("decslrm_allowed", &self.decslrm_allowed)
            .field("send_c1", &self.send_c1)
            .field("alternate", &self.alternate.is_some())
            .field("unhandled", &self.unhandled)
            .finish_non_exhaustive()
    }
}

/// The column limit for the current line: the right margin inside the scroll
/// region, otherwise the page edge.
fn line_limit(row: i32, column: i32, top: i32, bottom: i32, right: i32, width: i32) -> i32 {
    if row >= top && row <= bottom && column <= right {
        right + 1
    } else {
        width
    }
}

/// Appends a `DCS` response, honouring `SendC1`.
fn push_dcs(replies: &Mutex<Vec<String>>, send_c1: bool, body: &str) {
    let (prefix, terminator) = if send_c1 {
        ("\u{90}", "\u{9c}")
    } else {
        ("\x1bP", "\x1b\\")
    };
    replies
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(format!("{prefix}{body}{terminator}"));
}

/// `IND`/`NEL`/`LF`: move down a row, scrolling the region at the bottom margin.
fn line_feed(screen: &mut ScreenInformation, with_return: bool, top: i32, bottom: i32, left: i32, right: i32) {
    let height = screen.text_buffer().screen_height();
    let width = screen.text_buffer().screen_width();
    if height <= 0 || width <= 0 {
        return;
    }

    let (row, column) = screen.text_buffer().cursor().position();
    let column = if with_return {
        if row >= top && row <= bottom && column >= left {
            left
        } else {
            0
        }
    } else {
        column.clamp(0, width - 1)
    };

    if row != bottom || column < left || column > right {
        screen
            .text_buffer_mut()
            .cursor_mut()
            .set_position((row + 1).min(height - 1), column);
    } else {
        scroll_region_up(screen, top, bottom, left, right);
        screen.text_buffer_mut().cursor_mut().set_position(row, column);
    }
}

/// A blank cell carrying the screen's current attribute.
fn region_blank(screen: &ScreenInformation) -> OutputCell {
    let mut blank = OutputCell::new();
    blank.set_attributes(screen.attributes());
    blank
}

/// Scrolls the region up one row, keeping rows outside it in place.
fn scroll_region_up(screen: &mut ScreenInformation, top: i32, bottom: i32, left: i32, right: i32) {
    let width = screen.text_buffer().screen_width();
    if left <= 0 && right >= width - 1 {
        screen.text_buffer_mut().scroll_region_up(top, bottom);
    } else {
        let blank = region_blank(screen);
        screen
            .text_buffer_mut()
            .scroll_rect_vertically(top, bottom, left, right, -1, &blank);
    }
}

/// Scrolls the region down one row, keeping rows outside it in place.
fn scroll_region_down(screen: &mut ScreenInformation, top: i32, bottom: i32, left: i32, right: i32) {
    let width = screen.text_buffer().screen_width();
    if left <= 0 && right >= width - 1 {
        screen.text_buffer_mut().scroll_region_down(top, bottom);
    } else {
        let blank = region_blank(screen);
        screen
            .text_buffer_mut()
            .scroll_rect_vertically(top, bottom, left, right, 1, &blank);
    }
}

/// Builds the body of a DECRQSS SGR report (`1$r0;…m`).
fn sgr_report(attributes: TextAttribute) -> String {
    let mut body = String::from("1$r0");

    if attributes.is_intense() {
        body.push_str(";1");
    }
    if attributes.is_faint() {
        body.push_str(";2");
    }
    if attributes.is_italic() {
        body.push_str(";3");
    }
    match attributes.get_underline_style() {
        UnderlineStyle::SinglyUnderlined => body.push_str(";4"),
        UnderlineStyle::CurlyUnderlined => body.push_str(";4:3"),
        UnderlineStyle::DottedUnderlined => body.push_str(";4:4"),
        UnderlineStyle::DashedUnderlined => body.push_str(";4:5"),
        UnderlineStyle::DoublyUnderlined => body.push_str(";21"),
        UnderlineStyle::NoUnderline => {}
    }
    if attributes.is_blinking() {
        body.push_str(";5");
    }
    if attributes.is_reverse_video() {
        body.push_str(";7");
    }
    if attributes.is_invisible() {
        body.push_str(";8");
    }
    if attributes.is_crossed_out() {
        body.push_str(";9");
    }
    if attributes.get_attrs().contains(CharacterAttributes::TopGridline) {
        body.push_str(";53");
    }

    add_sgr_color(&mut body, 30, attributes.get_foreground());
    add_sgr_color(&mut body, 40, attributes.get_background());
    add_sgr_color(&mut body, 50, attributes.get_underline_color());

    body.push('m');
    body
}

/// Appends one colour to a DECRQSS SGR report.
fn add_sgr_color(body: &mut String, base: i32, color: TextColor) {
    if color.is_index16() {
        let index = i32::from(color.get_index());
        let value = base + if index >= 8 { 60 } else { 0 } + index % 8;
        let _ = write!(body, ";{value}");
    } else if color.is_index256() {
        let _ = write!(body, ";{}:5:{}", base + 8, color.get_index());
    } else if color.is_rgb() {
        let _ = write!(
            body,
            ";{}:2::{}:{}:{}",
            base + 8,
            color.get_r(),
            color.get_g(),
            color.get_b()
        );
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
        let explicit = match line_feed_type {
            LineFeedType::DependsOnMode => None,
            LineFeedType::WithReturn => Some(true),
            LineFeedType::WithoutReturn => Some(false),
        };
        self.with_screen(|screen| {
            // As in conhost, `DependsOnMode` follows the output mode's
            // `DISABLE_NEWLINE_AUTO_RETURN`, which is clear by default, so a
            // line feed returns to column zero unless the client opted out.
            let with_return =
                explicit.unwrap_or_else(|| !screen.output_mode().contains(OutputMode::DISABLE_NEWLINE_AUTO_RETURN));
            let height = screen.text_buffer().screen_height();
            let width = screen.text_buffer().screen_width();
            let (top, bottom) = self.vertical_margins(height);
            let (left, right) = self.horizontal_margins(width);
            line_feed(screen, with_return, top, bottom, left, right);
        });
    }

    fn reverse_line_feed(&mut self) {
        self.with_screen(|screen| {
            let height = screen.text_buffer().screen_height();
            let width = screen.text_buffer().screen_width();
            let (top, bottom) = self.vertical_margins(height);
            let (left, right) = self.horizontal_margins(width);
            let (row, column) = screen.text_buffer().cursor().position();
            if row == top {
                scroll_region_down(screen, top, bottom, left, right);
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

    fn set_left_right_scrolling_margins(&mut self, left_margin: i32, right_margin: i32) {
        self.set_horizontal_margins(left_margin, right_margin, true);
    }

    fn send_c1_controls(&mut self, enabled: bool) {
        // Upstream also requires an input code page that can encode C1; the
        // host's replies are re-encoded by `write_text` either way, and a
        // client asking for 8-bit controls has the encoding for it.
        self.send_c1 = enabled;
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
            let width = screen.text_buffer().screen_width();
            let (top, bottom) = self.vertical_margins(height);
            let (left, right) = self.horizontal_margins(width);
            for _ in 0..distance.max(0) {
                scroll_region_up(screen, top, bottom, left, right);
            }
        });
    }

    fn scroll_down(&mut self, distance: i32) {
        self.with_screen(|screen| {
            let height = screen.text_buffer().screen_height();
            let width = screen.text_buffer().screen_width();
            let (top, bottom) = self.vertical_margins(height);
            let (left, right) = self.horizontal_margins(width);
            for _ in 0..distance.max(0) {
                scroll_region_down(screen, top, bottom, left, right);
            }
        });
    }

    fn insert_line(&mut self, distance: i32) {
        self.with_screen(|screen| {
            let width = screen.text_buffer().screen_width();
            let height = screen.text_buffer().screen_height();
            let (top, bottom) = self.vertical_margins(height);
            let (left, right) = self.horizontal_margins(width);
            let (row, _) = screen.text_buffer().cursor().position();
            let region_bottom = if row >= top && row <= bottom {
                bottom
            } else {
                height - 1
            };
            let blank = Self::blank(screen);
            for _ in 0..distance.max(0) {
                if row < region_bottom {
                    scroll_region_down(screen, row, region_bottom, left, right);
                } else {
                    screen.text_buffer_mut().fill_rect(row, left, row, right, &blank);
                }
            }
        });
    }

    fn delete_line(&mut self, distance: i32) {
        self.with_screen(|screen| {
            let width = screen.text_buffer().screen_width();
            let height = screen.text_buffer().screen_height();
            let (top, bottom) = self.vertical_margins(height);
            let (left, right) = self.horizontal_margins(width);
            let (row, _) = screen.text_buffer().cursor().position();
            let region_bottom = if row >= top && row <= bottom {
                bottom
            } else {
                height - 1
            };
            let blank = Self::blank(screen);
            for _ in 0..distance.max(0) {
                if row < region_bottom {
                    scroll_region_up(screen, row, region_bottom, left, right);
                } else {
                    screen.text_buffer_mut().fill_rect(row, left, row, right, &blank);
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
                EraseType::Scrollback => {
                    screen.text_buffer_mut().clear_scrollback();
                    // The terminal's history is its own; the painter forwards
                    // one `CSI 3 J` so it is cleared there too (ADR 112).
                    screen.note_scrollback_cleared();
                }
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

    fn set_kitty_keyboard_protocol(&mut self, flags: VTParameter, mode: VTParameter) {
        let flags = flags.value_or(0).clamp(0, 255) as u8;
        match mode.value_or(1) {
            1 => self.kitty_flags = flags,
            2 => self.kitty_flags |= flags,
            3 => self.kitty_flags &= !flags,
            _ => {}
        }
        self.sync_kitty_flags();
    }

    fn query_kitty_keyboard_protocol(&mut self) {
        self.respond_csi(&format!("?{}u", self.kitty_flags));
    }

    fn push_kitty_keyboard_protocol(&mut self, flags: VTParameter) {
        self.kitty_stack.push(self.kitty_flags);
        self.kitty_flags = flags.value_or(0).clamp(0, 255) as u8;
        self.sync_kitty_flags();
    }

    fn pop_kitty_keyboard_protocol(&mut self, count: VTParameter) {
        let count = count.value_or(1).max(1) as usize;
        for _ in 0..count {
            let Some(flags) = self.kitty_stack.pop() else {
                break;
            };
            self.kitty_flags = flags;
        }
        self.sync_kitty_flags();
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
        self.respond_csi("?61;4;6;7;14;21;22;23;24;28;32;42c");
    }

    fn secondary_device_attributes(&mut self) {
        self.respond_csi(">0;10;1c");
    }

    fn tertiary_device_attributes(&mut self) {
        self.respond_dcs("!|00000000");
    }

    fn vt52_device_attributes(&mut self) {
        self.push(if self.send_c1 {
            "\u{9b}Z".to_owned()
        } else {
            "\x1b/Z".to_owned()
        });
    }

    fn request_terminal_parameters(&mut self, permission: ReportingPermission) {
        match permission {
            ReportingPermission::Unsolicited => self.respond_csi("2;1;1;128;128;1;0x"),
            ReportingPermission::Solicited => self.respond_csi("3;1;1;128;128;1;0x"),
        }
    }

    fn request_setting(&mut self) -> Option<Box<dyn FnMut(char) -> bool + Send>> {
        // Snapshot everything a report needs; the handler runs after this
        // returns and cannot borrow the screen.
        let Some(screen) = self.screen() else {
            return Some(Box::new(|_| true));
        };
        let (attributes, width, height) = {
            let screen = screen.borrow();
            (
                screen.attributes(),
                screen.text_buffer().screen_width(),
                screen.text_buffer().screen_height(),
            )
        };
        let (top, bottom) = self.vertical_margins(height);
        let (left, right) = self.horizontal_margins(width);
        let replies = Arc::clone(&self.replies);
        let send_c1 = self.send_c1;
        let responds = self.responds;

        let mut intermediates: Vec<char> = Vec::new();
        let mut has_parameter = false;

        Some(Box::new(move |ch: char| {
            let code = ch as u32;
            if (0x40..=0x7e).contains(&code) {
                let body = if has_parameter {
                    "0$r".to_owned()
                } else if intermediates.is_empty() && ch == 'm' {
                    sgr_report(attributes)
                } else if intermediates.is_empty() && ch == 'r' {
                    format!("1$r{};{}r", top + 1, bottom + 1)
                } else if intermediates.is_empty() && ch == 's' {
                    format!("1$r{};{}s", left + 1, right + 1)
                } else if intermediates == ['"'] && ch == 'q' {
                    if attributes.is_protected() {
                        "1$r1\"q".to_owned()
                    } else {
                        "1$r0\"q".to_owned()
                    }
                } else {
                    "0$r".to_owned()
                };
                if responds {
                    push_dcs(&replies, send_c1, &body);
                }
                return false;
            }

            if (0x30..=0x39).contains(&code) {
                has_parameter = true;
                return true;
            }
            if (0x20..=0x2f).contains(&code) || (0x3c..=0x3f).contains(&code) {
                intermediates.push(ch);
                return true;
            }
            false
        }))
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
        Self::new(Arc::new(Mutex::new(Vec::new())))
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

    fn reply_list(replies: &Replies) -> Vec<String> {
        replies.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    #[test]
    fn printing_writes_characters_and_advances() {
        let screen = screen(10, 3);

        run(&screen, "hello");

        assert_eq!(row_text(&screen, 0).trim_end(), "hello");
        assert_eq!(screen.borrow().text_buffer().cursor().position(), (0, 5));
    }

    #[test]
    fn a_combining_mark_joins_the_previous_glyph() {
        let screen = screen(10, 3);

        run(&screen, "e\u{0301}x");

        let borrow = screen.borrow();
        let row = borrow.text_buffer().get_row_at_screen_line(0).expect("row 0");
        // The mark shares `e`'s cell, so `x` starts at column 1 and the cursor
        // rests after it at column 2.
        assert_eq!(row.get_cell(0).chars(), "e\u{0301}");
        assert_eq!(row.get_cell(1).chars(), "x");
        assert_eq!(borrow.text_buffer().cursor().position(), (0, 2));
    }

    #[test]
    fn program_modes_are_recorded_for_the_terminal() {
        use crate::screen_info::{MouseEncoding, MouseTracking};

        let screen = screen(10, 3);

        run(
            &screen,
            "\x1b[?2004h\x1b[?1004h\x1b[?9001h\x1b[?1000h\x1b[?1006h\x1b[?2026h",
        );

        let modes = screen.borrow().terminal_modes();
        assert!(modes.bracketed_paste);
        assert!(modes.focus_events);
        assert!(modes.win32_input);
        assert!(modes.synchronized_output);
        assert_eq!(modes.mouse_tracking, MouseTracking::Vt200);
        assert_eq!(modes.mouse_encoding, MouseEncoding::Sgr);

        run(&screen, "\x1b[?2004l\x1b[?1000l");
        let modes = screen.borrow().terminal_modes();
        assert!(!modes.bracketed_paste);
        assert_eq!(modes.mouse_tracking, MouseTracking::None);
    }

    #[test]
    fn kitty_keyboard_flags_are_recorded_and_stacked() {
        let screen = screen(10, 3);
        // The stack lives on the parser, so one session serves every step.
        let mut vt = ConsoleVt::new();

        vt.process(Rc::clone(&screen), "\x1b[=3u");
        assert_eq!(screen.borrow().terminal_modes().kitty_flags, 3);

        vt.process(Rc::clone(&screen), "\x1b[>5u");
        assert_eq!(screen.borrow().terminal_modes().kitty_flags, 5);

        vt.process(Rc::clone(&screen), "\x1b[<u");
        assert_eq!(screen.borrow().terminal_modes().kitty_flags, 3);
    }

    #[test]
    fn a_line_feed_scrolls_at_the_bottom() {
        let screen = screen(6, 2);

        run(&screen, "one\r\ntwo\r\nthree");

        assert_eq!(row_text(&screen, 0).trim_end(), "two");
        assert_eq!(row_text(&screen, 1).trim_end(), "three");
    }

    #[test]
    fn a_line_feed_returns_to_column_zero_unless_disabled() {
        // The default output mode auto-returns, as conhost does, so a client
        // that enables VT processing but never touches LNM still gets CR+LF
        // behaviour from a bare LF.
        let wrapping = screen(10, 3);
        run(&wrapping, "ab\ncd");
        assert_eq!(row_text(&wrapping, 0).trim_end(), "ab");
        assert_eq!(row_text(&wrapping, 1).trim_end(), "cd");

        // `DISABLE_NEWLINE_AUTO_RETURN` keeps the column.
        let keeping = screen(10, 3);
        let mut mode = keeping.borrow().output_mode();
        mode.insert(OutputMode::DISABLE_NEWLINE_AUTO_RETURN);
        keeping.borrow_mut().set_output_mode(mode);
        run(&keeping, "ab\ncd");
        assert_eq!(row_text(&keeping, 1).trim_end(), "  cd");
    }

    #[test]
    fn lnm_updates_the_output_modes_auto_return() {
        let screen = screen(10, 3);

        // LNM reset disables the auto-return, which sets the disable bit.
        run(&screen, "\x1b[20l");
        assert!(
            screen
                .borrow()
                .output_mode()
                .contains(OutputMode::DISABLE_NEWLINE_AUTO_RETURN)
        );

        // LNM set (newline mode) turns the auto-return back on.
        run(&screen, "\x1b[20h");
        assert!(
            !screen
                .borrow()
                .output_mode()
                .contains(OutputMode::DISABLE_NEWLINE_AUTO_RETURN)
        );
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
    fn a_delayed_wrap_marks_the_row_so_a_reflow_can_join_it() {
        let screen = screen(4, 3);
        run(&screen, "abcde");

        // The fifth character wrapped out of the first row, so that row is the
        // first half of one logical line, not a complete line of its own.
        let wrapped = screen
            .borrow()
            .text_buffer()
            .get_row_at_screen_line(0)
            .is_some_and(|row| row.is_wrap());
        assert!(wrapped, "the row the character wrapped from is not marked wrapped");

        // Widening the pane rejoins the two rows into the line that was written.
        screen.borrow_mut().text_buffer_mut().resize(8, 3);
        assert_eq!(row_text(&screen, 0).trim_end(), "abcde");
        assert_eq!(row_text(&screen, 1).trim_end(), "");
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
    fn clearing_the_scrollback_is_noted_for_the_painter() {
        let screen = screen(10, 2);
        let mut vt = ConsoleVt::new();

        vt.process(Rc::clone(&screen), "\x1b[3J");

        let mut screen = screen.borrow_mut();
        assert!(screen.take_scrollback_cleared());
        assert!(!screen.take_scrollback_cleared(), "the painter takes it once");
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

    #[test]
    fn a_scroll_region_keeps_the_rows_outside_it() {
        let screen = screen(6, 5);
        run(&screen, "\x1b[1;1Hhead\r\n\x1b[2;5r\x1b[5;1H\r\nline");

        assert_eq!(row_text(&screen, 0).trim_end(), "head");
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

    #[test]
    fn horizontal_margins_bound_the_written_line() {
        let screen = screen(10, 3);
        // DECLRMM on, then margins 3..=6; writing wraps at the right margin.
        run(&screen, "\x1b[?69h\x1b[3;6s\x1b[1;3Habcdef");

        assert_eq!(row_text(&screen, 0).trim_end(), "  abcd");
        assert_eq!(row_text(&screen, 1).trim_end(), "  ef");
    }

    #[test]
    fn csi_s_saves_the_cursor_without_declrmm() {
        let screen = screen(10, 3);
        // No DECLRMM, so `CSI 3 s` is a cursor save; move away and restore.
        run(&screen, "\x1b[1;5H\x1b[3s\x1b[3;1H\x1b8X");

        assert_eq!(screen.borrow().text_buffer().get_text_data_at(0, 4), Some("X"));
    }

    #[test]
    fn a_decslrm_report_returns_the_margins() {
        let screen = screen(10, 3);
        let replies = Arc::new(Mutex::new(Vec::new()));
        let mut vt = ConsoleVt::with_replies(Arc::clone(&replies));

        vt.process(Rc::clone(&screen), "\x1b[?69h\x1b[3;6s\x1bP$qs\x1b\\");

        assert_eq!(reply_list(&replies), vec!["\x1bP1$r3;6s\x1b\\".to_string()]);
    }

    #[test]
    fn a_decrqss_sgr_report_lists_the_attributes() {
        let screen = screen(10, 3);
        let replies = Arc::new(Mutex::new(Vec::new()));
        let mut vt = ConsoleVt::with_replies(Arc::clone(&replies));

        vt.process(Rc::clone(&screen), "\x1b[1;31;44m\x1bP$qm\x1b\\");

        let replies = reply_list(&replies);
        assert!(replies[0].starts_with("\x1bP1$r0;1;31;44"), "was {:?}", replies[0]);
    }

    #[test]
    fn an_unknown_decrqss_setting_reports_the_error_form() {
        let screen = screen(10, 3);
        let replies = Arc::new(Mutex::new(Vec::new()));
        let mut vt = ConsoleVt::with_replies(Arc::clone(&replies));

        vt.process(Rc::clone(&screen), "\x1bP$qzz\x1b\\");

        assert_eq!(reply_list(&replies), vec!["\x1bP0$r\x1b\\".to_string()]);
    }

    #[test]
    fn send_c1_uses_eight_bit_controls() {
        let screen = screen(10, 3);
        let replies = Arc::new(Mutex::new(Vec::new()));
        let mut vt = ConsoleVt::with_replies(Arc::clone(&replies));

        // S8C1T (`ESC SP G`) then a cursor report.
        vt.process(Rc::clone(&screen), "\x1b G\x1b[3;4H\x1b[6n");

        assert_eq!(reply_list(&replies), vec!["\u{9b}3;4R".to_string()]);
    }

    #[test]
    fn a_conpty_parser_leaves_requests_unanswered() {
        let screen = screen(10, 3);
        let replies = Arc::new(Mutex::new(Vec::new()));
        let mut vt = ConsoleVt::with_replies_in_pty(Arc::clone(&replies));

        // A DSR, a DA1 and a DECRQSS are all the terminal's to answer.
        vt.process(Rc::clone(&screen), "\x1b[3;4H\x1b[6n\x1b[c\x1bP$qm\x1b\\");

        assert!(reply_list(&replies).is_empty(), "a ConPTY host must not answer");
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

        run(&screen, "\x1b)0\x0eq\x0fq");

        assert_eq!(row_text(&screen, 0).trim_end(), "─q");
    }

    #[test]
    fn a_single_shift_applies_to_one_character() {
        let screen = screen(10, 2);

        run(&screen, "\x1b*0\x1bNqq");

        assert_eq!(row_text(&screen, 0).trim_end(), "─q");
    }
}
