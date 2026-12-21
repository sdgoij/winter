//! Paints the console's screen to the terminal's pty pipe.
//!
//! The in-process host owns both halves of the session. This is the output
//! half: after each served request, [`VtPaint`] looks at the console's current
//! screen and writes a VT frame to the pty output pipe, emitting only the rows
//! that changed.
//!
//! Upstream renders on a thread of its own, driven by an invalidation map. The
//! host thread already blocks on the driver, so painting there after each
//! request needs no second thread and no lock.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use std::io::Write;

use buffer::Row;
use host::console_information::ConsoleInformation;
use host::screen_info::{ScreenInformation, TerminalModes};
use host::vt_engine::{InvalidMap, VtEngine};
use types::{TextAttribute, Viewport};
use utils::{Point, Size};

use crate::console_io::ConsoleIo;
use crate::console_loop::PaintSink;

/// One run of cells sharing an attribute, as the terminal will be told.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Run {
    attributes: TextAttribute,
    /// The characters of the run; a wide glyph's trailing half adds none.
    text: String,
    /// The run's display width, which can exceed `text.chars().count()`.
    columns: i32,
}

/// What the terminal was last told a row contains.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct RowSnapshot {
    runs: Vec<Run>,
    wrapped: bool,
}

/// Builds the runs of one row, grouping consecutive cells by attribute.
fn row_snapshot(line: &Row, width: i32) -> RowSnapshot {
    let mut runs: Vec<Run> = Vec::new();
    let mut column = 0;

    while column < width {
        let attributes = *line.get_cell(line.adjust_to_glyph_start(column)).get_attributes();
        let start = column;
        let mut text = String::new();

        while column < width && *line.get_cell(line.adjust_to_glyph_start(column)).get_attributes() == attributes {
            // The trailing half of a wide glyph is not a character of its own;
            // the lead already occupies both columns.
            if !line.is_trailing_half(column) {
                let character = line.get_cell(column).chars().chars().next().unwrap_or(' ');
                text.push(if character == '\0' { ' ' } else { character });
            }
            column += 1;
        }

        runs.push(Run {
            attributes,
            text,
            columns: column - start,
        });
    }

    RowSnapshot {
        runs,
        wrapped: line.is_wrap(),
    }
}

/// Paints the current console screen to the terminal.
pub struct VtPaint {
    engine: VtEngine,
    /// The rows and cursor a frame must cover.
    invalid: InvalidMap,
    /// What the terminal currently shows, for the row diff.
    rows: Vec<RowSnapshot>,
    /// The screen size and which buffer the last frame covered. The alternate
    /// buffer is a different buffer object, so a swap must force a repaint even
    /// when its mutation count happens to match the main buffer's.
    last_key: Option<(i32, i32, bool)>,
    /// The cursor the last frame left.
    last_cursor: Option<(i32, i32)>,
    /// The buffer mutation the last frame covered.
    last_mutation: Option<u64>,
    /// The terminal modes the last frame sent.
    last_modes: Option<TerminalModes>,
    /// The title the last frame sent.
    last_title: Option<String>,
    /// The pty output pipe.
    output: Box<dyn Write>,
}

impl VtPaint {
    /// Creates a painter writing to `output`.
    ///
    /// The viewport starts empty; the first paint learns the real one without
    /// reporting a resize.
    pub fn new(output: impl Write + 'static) -> Self {
        Self {
            engine: VtEngine::new(Viewport::new(Size::new(0, 0))),
            invalid: InvalidMap::new(0),
            rows: Vec::new(),
            last_key: None,
            last_cursor: None,
            last_mutation: None,
            last_modes: None,
            last_title: None,
            output: Box::new(output),
        }
    }

    /// Paints the dirty rows of `screen` into one frame.
    ///
    /// Each row is emitted as its attribute runs; a row's trailing spaces take
    /// the engine's erase-character optimisation only on the row's last run.
    /// Rows whose text and attributes match the last frame are skipped, so a
    /// cursor move or a single changed line no longer repaints the screen.
    fn render(&mut self, screen: &mut ScreenInformation) -> Vec<u8> {
        // The rows that left the screen since the last frame are this frame's
        // history, drained before they can be evicted again.
        let scrollback_cleared = screen.take_scrollback_cleared();
        let evicted = screen.text_buffer_mut().take_scrolled_rows();
        let buffer = screen.text_buffer();
        let width = buffer.screen_width();
        let height = buffer.screen_height();

        self.engine.update_viewport(Viewport::new(Size::new(width, height)));

        let key = (width, height, buffer.is_alternate());
        let size_changed = self
            .last_key
            .is_none_or(|(old_width, old_height, _)| (old_width, old_height) != (width, height));
        let buffer_changed = self.last_key.is_some_and(|(_, _, alternate)| alternate != key.2);
        if self.last_key != Some(key) {
            if size_changed {
                self.invalid.resize(height.max(0) as usize);
            }
            // Tell the real terminal to switch buffers too, so the alternate
            // screen does not land in its scrollback.
            self.engine.switch_screen_buffer(key.2);
            self.invalid.invalidate_all();
            self.rows.clear();
            // A resize or buffer swap may not bump the mutation, so force the
            // row diff.
            self.last_mutation = None;
            self.last_key = Some(key);
        }

        // A program's `ED 3` clears the console's history; the terminal keeps
        // its own, so tell it once (ADR 112).
        if scrollback_cleared {
            self.engine.clear_scrollback();
        }

        // A row that left the console's screen belongs in the terminal's
        // scrollback. When the terminal already shows it (the last frame put it
        // at the top), a scroll moves it there. A burst can scroll rows the last
        // frame never painted, though: a plain scroll would then move the
        // previous frame's rows into history and leave the written rows as
        // blanks. The buffer keeps the evicted rows until this frame, so replay
        // them in that case (ADR 111).
        if !evicted.is_empty() {
            let count = i32::try_from(evicted.len()).unwrap_or(i32::MAX);
            if buffer_changed {
                // The other buffer has its own history.
            } else if size_changed {
                // The rows wrap at the old width; the terminal is already the
                // new width, so only their count can be kept.
                self.engine.scroll_up(count.min(height.max(0)));
            } else if self.evicted_rows_were_painted(&evicted, width, height) {
                self.engine.scroll_up(count);
            } else {
                self.replay_evicted(&evicted, width, height);
                // The screen no longer holds the previous frame's rows; repaint
                // it all rather than diffing against a picture the terminal lost.
                self.invalid.invalidate_all();
                self.last_mutation = None;
            }
        }

        if self.last_mutation != Some(buffer.mutation_id()) {
            let mut current = Vec::with_capacity(height.max(0) as usize);
            for row in 0..height {
                let snapshot = buffer
                    .get_row_at_screen_line(row)
                    .map_or_else(RowSnapshot::default, |line| row_snapshot(line, width));
                if self.rows.get(row as usize) != Some(&snapshot) {
                    self.invalid.invalidate(row as usize);
                }
                current.push(snapshot);
            }
            self.rows = current;
        }

        let (row, column) = buffer.cursor().position();
        if self.last_cursor != Some((column, row)) {
            self.invalid.invalidate_cursor();
        }

        // A wrapped row is only a line's first half because the row below
        // continues it, and the terminal learns the wrap from the character that
        // wraps out of this row. When the row diff paints the first half but
        // skips the continuation, the auto-wrap never happens and the row loses
        // its flag, so a later resize cannot rejoin the halves. Paint the
        // continuation with it, and follow a chain of wrapped rows.
        for row in 0..height.saturating_sub(1) {
            if self.invalid.is_invalid(row as usize)
                && self.rows.get(row as usize).is_some_and(|snapshot| snapshot.wrapped)
            {
                self.invalid.invalidate((row + 1) as usize);
            }
        }

        let painted_rows = self.invalid.rows_invalid();
        if painted_rows {
            for row in 0..height {
                if !self.invalid.is_invalid(row as usize) {
                    continue;
                }
                if let Some(snapshot) = self.rows.get(row as usize) {
                    Self::paint_row(&mut self.engine, snapshot, row);
                }
            }
        }

        // Painting a row leaves the terminal's cursor at its end; restore the
        // real one (or move to a cursor that changed on its own).
        if painted_rows || self.invalid.cursor_invalid() {
            self.engine.paint_cursor(Point::new(column, row));
        }

        // DECTCEM is the console's state, not the terminal's. Forward it, or a
        // program that hides the cursor (a full-screen video player) keeps the
        // terminal's blinking cursor on top of its output while this frame moves
        // the cursor at the same time.
        self.engine.set_cursor_visible(buffer.cursor().is_visible());

        self.last_cursor = Some((column, row));
        self.last_mutation = Some(buffer.mutation_id());
        self.invalid.reset();

        self.engine.end_frame()
    }

    /// Emits the terminal-mode changes since the last frame.
    ///
    /// The console tracks what the program asked the terminal to honour; this
    /// forwards a change once, as the sequences a VT terminal understands.
    fn render_modes(&mut self, screen: &ScreenInformation) -> Vec<u8> {
        let modes = screen.terminal_modes();
        if self.last_modes == Some(modes) {
            return Vec::new();
        }

        let mut sequences = host::vt_sequences::VtSequences::new();
        sequences.set_bracketed_paste(modes.bracketed_paste);
        sequences.set_focus_event_mode(modes.focus_events);
        sequences.set_win32_input_mode(modes.win32_input);
        sequences.set_synchronized_output(modes.synchronized_output);
        sequences.set_mouse_modes(modes.mouse_tracking, modes.mouse_encoding, modes.alternate_scroll);
        sequences.set_kitty_keyboard(modes.kitty_flags);

        self.last_modes = Some(modes);
        sequences.as_bytes().to_vec()
    }

    /// Sends the title the program set, once per change.
    ///
    /// The launch title is not sent: it is the client's executable path, and the
    /// tab already has the profile's title. Upstream writes the title in
    /// `SetConsoleTitleWImpl` through the Vt writer, so only a title the program
    /// chose reaches the terminal (ADR 107).
    fn write_title(&mut self, console: &ConsoleInformation) {
        if !console.has_client_title() {
            return;
        }
        let title = console.title();
        if self.last_title.as_deref() == Some(title) {
            return;
        }
        let mut sequences = host::vt_sequences::VtSequences::new();
        sequences.change_title(title);
        let _ = self.output.write_all(sequences.as_bytes());
        self.last_title = Some(title.to_string());
    }

    /// Paints one row's runs, letting only the last erase its trailing spaces.
    fn paint_row(engine: &mut VtEngine, snapshot: &RowSnapshot, row: i32) {
        let last = snapshot.runs.len().saturating_sub(1);
        let mut column = 0;

        for (index, run) in snapshot.runs.iter().enumerate() {
            engine.set_attributes(run.attributes);
            let wrapped = index == last && snapshot.wrapped;
            engine.paint_text_run(&run.text, run.columns, Point::new(column, row), wrapped, index == last);
            column += run.columns;
        }
    }

    /// Whether the last frame painted the rows that have scrolled off since.
    ///
    /// The terminal still shows that frame, so scrolling it by the same count
    /// moves exactly those rows into its history; anything else would move the
    /// wrong rows there.
    fn evicted_rows_were_painted(&self, evicted: &std::collections::VecDeque<Row>, width: i32, height: i32) -> bool {
        if evicted.len() > height.max(0) as usize || evicted.len() > self.rows.len() {
            return false;
        }
        evicted
            .iter()
            .zip(&self.rows)
            .all(|(row, snapshot)| row_snapshot(row, width) == *snapshot)
    }

    /// Paints the rows that left the screen into the terminal's top rows and
    /// scrolls them into its history, in screen-sized chunks.
    ///
    /// The caller repaints the whole screen afterwards, so the terminal's screen
    /// may hold stale rows here.
    fn replay_evicted(&mut self, evicted: &std::collections::VecDeque<Row>, width: i32, height: i32) {
        if height <= 0 {
            return;
        }
        let mut painted = 0;
        while painted < evicted.len() {
            let chunk = (evicted.len() - painted).min(height as usize);
            for (offset, row) in evicted.iter().skip(painted).take(chunk).enumerate() {
                let snapshot = row_snapshot(row, width);
                Self::paint_row(&mut self.engine, &snapshot, offset as i32);
            }
            self.engine.scroll_up(i32::try_from(chunk).unwrap_or(i32::MAX));
            painted += chunk;
        }
    }
}

impl PaintSink for VtPaint {
    fn paint(&mut self, io: &ConsoleIo<'_>) {
        let Some(output) = io.current_output.as_ref() else {
            return;
        };
        let mut screen = output.screen().borrow_mut();

        let modes = self.render_modes(&screen);
        if !modes.is_empty() {
            // A closed pipe ends the session; the driver read will report it.
            let _ = self.output.write_all(&modes);
        }

        let title = io.console.borrow();
        self.write_title(&title);

        let frame = self.render(&mut screen);
        if !frame.is_empty() {
            // A closed pipe ends the session; the driver read will report it.
            let _ = self.output.write_all(&frame);
        }

        // Image sequences and queries go after the frame. Kitty and sixel draw
        // at the cursor, which the frame may have left on the last cell it
        // touched (a frame with no new text moves nothing), so put it back
        // where the console's cursor is before the sequence is read.
        if io.images.borrow().is_empty() {
            return;
        }
        let mut sequences = host::vt_sequences::VtSequences::new();
        let (row, column) = screen.text_buffer().cursor().position();
        sequences.cursor_position(Point::new(column, row));
        let _ = self.output.write_all(sequences.as_bytes());
        self.write_forwarded(&io.images);
    }
}

impl VtPaint {
    /// Forwards the queued sequences (images, queries and the working-directory
    /// report) verbatim, draining the queue.
    fn write_forwarded(&mut self, forwarded: &std::cell::RefCell<Vec<u8>>) {
        let mut forwarded = forwarded.borrow_mut();
        if forwarded.is_empty() {
            return;
        }
        let _ = self.output.write_all(&forwarded);
        forwarded.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::TextAttribute;

    #[test]
    fn a_scrolled_screen_scrolls_the_terminal() {
        let mut screen = ScreenInformation::new(10, 2, 4, TextAttribute::new(), TextAttribute::new());
        screen.text_buffer_mut().write_string("one");

        let mut paint = VtPaint::new(std::io::sink());
        let _ = paint.render(&mut screen);

        // A scroll moves the bottom row's text up and reveals a blank row, so
        // the row that left the screen must reach the terminal's scrollback as
        // a scroll, not a repaint.
        screen.text_buffer_mut().cursor_mut().set_position(1, 0);
        screen.text_buffer_mut().write_string("two");
        screen.text_buffer_mut().scroll_region_up(0, 1);
        let frame = paint.render(&mut screen);
        let text = String::from_utf8(frame).expect("the frame is UTF-8");

        assert!(text.contains("\x1b[1S"), "frame was {text:?}");
    }

    #[test]
    fn a_burst_replays_rows_it_scrolled_before_painting_them() {
        use std::cell::RefCell;
        use std::rc::Rc;

        #[derive(Clone)]
        struct Record(Rc<RefCell<Vec<u8>>>);
        impl Write for Record {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let sink = Rc::new(RefCell::new(Vec::new()));
        let mut paint = VtPaint::new(Record(Rc::clone(&sink)));
        let mut screen = ScreenInformation::new(10, 4, 0, TextAttribute::new(), TextAttribute::new());

        let mut terminal = term::Terminal::new();
        terminal.dispatch_mut().page_manager_mut().set_scrollback_height(10);
        terminal.resize(10, 4);

        // The first frame: a banner and a prompt, with the cursor below them.
        {
            let buffer = screen.text_buffer_mut();
            buffer.cursor_mut().set_position(0, 0);
            buffer.write_string("banner");
            buffer.cursor_mut().set_position(1, 0);
            buffer.write_string("prompt");
            buffer.cursor_mut().set_position(2, 0);
        }
        let frame = paint.render(&mut screen);
        terminal.process_bytes(&frame);

        // A burst writes six lines in one paint interval. Four rows scroll off,
        // but only the two that were on screen before the burst were painted;
        // the terminal would otherwise move its two blank rows into history.
        {
            let buffer = screen.text_buffer_mut();
            buffer.cursor_mut().set_position(2, 0);
            buffer.write_string("alpha");
            buffer.cursor_mut().set_position(3, 0);
            buffer.write_string("beta");
            for line in ["gamma", "delta", "epsilon", "zeta"] {
                buffer.scroll_region_up(0, 3);
                buffer.cursor_mut().set_position(3, 0);
                buffer.write_string(line);
            }
        }
        let frame = paint.render(&mut screen);
        terminal.process_bytes(&frame);

        let page = terminal.page_manager_mut().active_page();
        let buffer = page.buffer();
        let buffer = buffer.read().expect("the terminal buffer");
        let history: Vec<String> = (0..buffer.scrollback_len())
            .filter_map(|index| buffer.scrollback_row_text(index))
            .map(|text| text.trim().to_string())
            .collect();
        assert_eq!(history, ["banner", "prompt", "alpha", "beta"]);

        let screen_text: Vec<String> = (0..4)
            .filter_map(|line| buffer.get_row_at_screen_line(line))
            .map(|row| row.get_text().trim().to_string())
            .collect();
        assert_eq!(screen_text, ["gamma", "delta", "epsilon", "zeta"]);
    }

    #[test]
    fn a_program_scrollback_clear_reaches_the_terminal_once() {
        use std::cell::RefCell;
        use std::rc::Rc;

        #[derive(Clone)]
        struct Record(Rc<RefCell<Vec<u8>>>);
        impl Write for Record {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut terminal = term::Terminal::new();
        terminal.dispatch_mut().page_manager_mut().set_scrollback_height(10);
        terminal.resize(10, 2);
        let history_len = |terminal: &mut term::Terminal| {
            let buffer = terminal.page_manager_mut().active_page().buffer();
            buffer.read().expect("lock").scrollback_len()
        };

        let sink = Rc::new(RefCell::new(Vec::new()));
        let mut paint = VtPaint::new(Record(Rc::clone(&sink)));
        let mut screen = ScreenInformation::new(10, 2, 0, TextAttribute::new(), TextAttribute::new());

        // Two lines on the screen, then a scroll with a third: the terminal
        // gains a row of history exactly as in a session.
        {
            let buffer = screen.text_buffer_mut();
            buffer.write_string("one");
            buffer.cursor_mut().set_position(1, 0);
            buffer.write_string("two");
        }
        let frame = paint.render(&mut screen);
        terminal.process_bytes(&frame);
        assert_eq!(history_len(&mut terminal), 0);

        {
            let buffer = screen.text_buffer_mut();
            buffer.scroll_region_up(0, 1);
            buffer.cursor_mut().set_position(1, 0);
            buffer.write_string("three");
        }
        let frame = paint.render(&mut screen);
        terminal.process_bytes(&frame);
        assert_eq!(history_len(&mut terminal), 1, "a row scrolled into history");

        // The program's ED 3 already cleared the console's history.
        screen.text_buffer_mut().clear_scrollback();
        screen.note_scrollback_cleared();
        let frame = paint.render(&mut screen);
        assert!(
            String::from_utf8_lossy(&frame).contains("\x1b[3J"),
            "the clear reaches the terminal"
        );
        terminal.process_bytes(&frame);
        assert_eq!(history_len(&mut terminal), 0);

        let frame = paint.render(&mut screen);
        assert!(
            !String::from_utf8_lossy(&frame).contains("\x1b[3J"),
            "one clear is forwarded once"
        );
    }

    #[test]
    fn a_screen_is_rendered_as_rows_and_a_cursor() {
        let mut screen = ScreenInformation::new(10, 2, 0, TextAttribute::new(), TextAttribute::new());
        screen.text_buffer_mut().write_string("hi");

        let mut paint = VtPaint::new(std::io::sink());
        let frame = paint.render(&mut screen);
        let text = String::from_utf8(frame).expect("the frame is UTF-8");

        // The size reaches the terminal first, so its rows are the ones painted.
        assert!(text.starts_with("\x1b[8;2;10t"), "frame was {text:?}");
        // The first row carries the text; the cursor follows it at column 2.
        assert!(text.contains("hi        "), "frame was {text:?}");
    }

    #[test]
    fn an_empty_row_is_erased_rather_than_printed() {
        let mut screen = ScreenInformation::new(20, 1, 0, TextAttribute::new(), TextAttribute::new());

        let mut paint = VtPaint::new(std::io::sink());
        let frame = paint.render(&mut screen);
        let text = String::from_utf8(frame).expect("the frame is UTF-8");

        assert!(text.starts_with("\x1b[8;1;20t"), "frame was {text:?}");
        assert!(text.contains("\x1b[K"), "frame was {text:?}");
    }

    #[test]
    fn a_second_unchanged_frame_is_empty() {
        let mut screen = ScreenInformation::new(10, 2, 0, TextAttribute::new(), TextAttribute::new());
        screen.text_buffer_mut().write_string("hi");

        let mut paint = VtPaint::new(std::io::sink());
        let _ = paint.render(&mut screen);
        let frame = paint.render(&mut screen);

        assert!(frame.is_empty(), "nothing changed, so nothing is painted");
    }

    #[test]
    fn only_the_changed_row_is_repainted() {
        let mut screen = ScreenInformation::new(10, 3, 0, TextAttribute::new(), TextAttribute::new());
        {
            let buffer = screen.text_buffer_mut();
            buffer.cursor_mut().set_position(0, 0);
            buffer.write_string("one");
            buffer.cursor_mut().set_position(1, 0);
            buffer.write_string("two");
            buffer.cursor_mut().set_position(2, 0);
            buffer.write_string("six");
        }

        let mut paint = VtPaint::new(std::io::sink());
        let _ = paint.render(&mut screen);

        // Replace the middle row only.
        screen.text_buffer_mut().cursor_mut().set_position(1, 0);
        screen.text_buffer_mut().write_string("TWO");

        let frame = paint.render(&mut screen);
        let text = String::from_utf8(frame).expect("the frame is UTF-8");

        assert!(text.contains("TWO"), "frame was {text:?}");
        assert!(!text.contains("one"), "the first row did not change: {text:?}");
        assert!(!text.contains("six"), "the last row did not change: {text:?}");
    }

    #[test]
    fn a_cursor_move_emits_only_the_move() {
        let mut screen = ScreenInformation::new(10, 2, 0, TextAttribute::new(), TextAttribute::new());
        screen.text_buffer_mut().write_string("hi");

        let mut paint = VtPaint::new(std::io::sink());
        let _ = paint.render(&mut screen);

        screen.text_buffer_mut().cursor_mut().set_position(1, 0);
        let frame = paint.render(&mut screen);
        let text = String::from_utf8(frame).expect("the frame is UTF-8");

        assert!(!text.is_empty(), "the cursor still moved");
        assert!(!text.contains('h'), "no row was repainted: {text:?}");
    }

    #[test]
    fn a_mode_change_is_forwarded_once() {
        use host::screen_info::{MouseEncoding, MouseTracking};

        let mut screen = ScreenInformation::new(10, 2, 0, TextAttribute::new(), TextAttribute::new());
        let mut paint = VtPaint::new(std::io::sink());

        // The first frame establishes the terminal's state.
        let first = String::from_utf8(paint.render_modes(&screen)).expect("UTF-8");
        assert!(first.contains("\x1b[?2004l"), "the initial state is sent: {first:?}");

        {
            let modes = screen.terminal_modes_mut();
            modes.bracketed_paste = true;
            modes.focus_events = true;
            modes.mouse_tracking = MouseTracking::Button;
            modes.mouse_encoding = MouseEncoding::Sgr;
            modes.kitty_flags = 5;
        }
        let changed = String::from_utf8(paint.render_modes(&screen)).expect("UTF-8");
        assert!(changed.contains("\x1b[?2004h"), "bracketed paste: {changed:?}");
        assert!(changed.contains("\x1b[?1004h"), "focus: {changed:?}");
        assert!(changed.contains("\x1b[?1002h"), "mouse tracking: {changed:?}");
        assert!(changed.contains("\x1b[?1006h"), "mouse encoding: {changed:?}");
        assert!(changed.contains("\x1b[=5u"), "kitty flags: {changed:?}");

        assert!(paint.render_modes(&screen).is_empty(), "an unchanged frame is silent");
    }

    #[test]
    fn hiding_the_cursor_reaches_the_terminal() {
        use host::console_vt::ConsoleVt;
        use std::cell::RefCell;
        use std::rc::Rc;

        let screen = Rc::new(RefCell::new(ScreenInformation::new(
            10,
            2,
            0,
            TextAttribute::new(),
            TextAttribute::new(),
        )));
        let mut vt = ConsoleVt::new();
        let mut paint = VtPaint::new(std::io::sink());

        // The first frame establishes the terminal's state.
        vt.process(Rc::clone(&screen), "main");
        let _ = paint.render(&mut screen.borrow_mut());

        // A program that owns the screen hides the cursor for its whole run; the
        // console buffer records it, and the frame must carry it to the terminal.
        vt.process(Rc::clone(&screen), "\x1b[?25l");
        let hidden = String::from_utf8(paint.render(&mut screen.borrow_mut())).expect("UTF-8");
        assert!(
            hidden.contains("\x1b[?25l"),
            "the client's hide must reach the terminal: {hidden:?}"
        );

        vt.process(Rc::clone(&screen), "\x1b[?25h");
        let shown = String::from_utf8(paint.render(&mut screen.borrow_mut())).expect("UTF-8");
        assert!(
            shown.contains("\x1b[?25h"),
            "the client's show must reach the terminal: {shown:?}"
        );

        assert!(
            paint.render(&mut screen.borrow_mut()).is_empty(),
            "an unchanged cursor state is silent"
        );
    }

    #[test]
    fn a_run_of_one_attribute_paints_the_whole_row() {
        let screen = ScreenInformation::new(4, 1, 0, TextAttribute::new(), TextAttribute::new());
        let line = screen.text_buffer().get_row_at_screen_line(0).unwrap();

        let snapshot = row_snapshot(line, 4);

        assert_eq!(snapshot.runs.len(), 1);
        assert_eq!(snapshot.runs[0].columns, 4);
    }

    #[test]
    fn switching_to_the_alternate_buffer_reaches_the_terminal() {
        use host::console_vt::ConsoleVt;
        use std::cell::RefCell;
        use std::rc::Rc;

        let screen = Rc::new(RefCell::new(ScreenInformation::new(
            10,
            2,
            0,
            TextAttribute::new(),
            TextAttribute::new(),
        )));
        let mut vt = ConsoleVt::new();
        let mut paint = VtPaint::new(std::io::sink());

        vt.process(Rc::clone(&screen), "main");
        let _ = paint.render(&mut screen.borrow_mut());

        vt.process(Rc::clone(&screen), "\x1b[?1049halt");
        let frame = paint.render(&mut screen.borrow_mut());
        let text = String::from_utf8_lossy(&frame);

        assert!(text.contains("\x1b[?1049h"), "frame was {text:?}");
        assert!(text.contains("alt"), "frame was {text:?}");
    }

    #[test]
    fn a_resize_frame_still_scrolls_the_terminal() {
        let mut screen = ScreenInformation::new(8, 2, 4, TextAttribute::new(), TextAttribute::new());
        {
            let buffer = screen.text_buffer_mut();
            buffer.cursor_mut().set_position(0, 0);
            buffer.write_string("one");
            buffer.cursor_mut().set_position(1, 0);
            buffer.write_string("two");
        }

        let mut paint = VtPaint::new(std::io::sink());
        let _ = paint.render(&mut screen);

        // A row leaves the screen, then the pane resizes before the next frame.
        screen.text_buffer_mut().scroll_region_up(0, 1);
        screen.text_buffer_mut().resize(6, 1);
        let frame = paint.render(&mut screen);
        let text = String::from_utf8(frame).expect("the frame is UTF-8");

        // The row that left must scroll into the terminal's history even though
        // this frame also reports the new size; the repaint alone would overwrite
        // it on the terminal's screen.
        assert!(text.contains("\x1b[1S"), "frame was {text:?}");
        assert!(text.contains("\x1b[8;1;6t"), "frame was {text:?}");
    }

    #[test]
    fn streaming_output_survives_repeated_resizes() {
        use host::console_vt::ConsoleVt;
        use std::cell::RefCell;
        use std::rc::Rc;
        use term::Terminal;

        let screen = Rc::new(RefCell::new(ScreenInformation::new(
            120,
            30,
            0,
            TextAttribute::new(),
            TextAttribute::new(),
        )));
        let mut vt = ConsoleVt::new();
        let mut client = Terminal::new();
        client.resize(120, 30);
        let mut paint = VtPaint::new(std::io::sink());

        let sizes = [
            (70, 12),
            (150, 40),
            (25, 6),
            (120, 30),
            (80, 18),
            (45, 9),
            (160, 42),
            (120, 30),
            (30, 7),
            (120, 30),
        ];

        for index in 0..2000i32 {
            vt.process(
                Rc::clone(&screen),
                &format!("line-{index}-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\r\n"),
            );
            // The host paints what the write produced at the current size, then
            // applies a resize before the next paint.
            let frame = paint.render(&mut screen.borrow_mut());
            client.process_bytes(&frame);
            if index % 7 == 0 {
                let (width, height) = sizes[(index as usize / 7) % sizes.len()];
                client.resize(width, height);
                screen.borrow_mut().text_buffer_mut().resize(width, height);
                let frame = paint.render(&mut screen.borrow_mut());
                client.process_bytes(&frame);
            }
        }
        client.resize(300, 50);
        screen.borrow_mut().text_buffer_mut().resize(300, 50);
        let frame = paint.render(&mut screen.borrow_mut());
        client.process_bytes(&frame);

        let handle = client.page_manager_mut().active_page().buffer();
        let buffer = handle.read().expect("lock");
        let mut text = String::new();
        for index in 0..buffer.document_height() {
            if let Some(row) = buffer.get_row_by_document_line(index) {
                for ch in row.get_text().chars() {
                    text.push(if ch == '\0' { ' ' } else { ch });
                }
            }
        }
        drop(buffer);
        drop(handle);

        // Every line the terminal kept must be whole and in order, with no gap
        // or repeat: a duplicated row is what a scroll applied twice looks like.
        let mut last: Option<i32> = None;
        let mut bad = Vec::new();
        let mut rest = text.as_str();
        while let Some(position) = rest.find("line-") {
            rest = &rest[position + 5..];
            let Some(dash) = rest.find('-') else {
                break;
            };
            let tail = &rest[dash + 1..];
            if let Ok(number) = rest[..dash].parse::<i32>() {
                let run = tail.chars().take_while(|&ch| ch == 'x').count();
                if run < 40 {
                    bad.push(format!("short tail ({run}) line-{number}"));
                }
                if let Some(previous) = last
                    && number != previous + 1
                {
                    bad.push(format!("expected {}, got line-{number}", previous + 1));
                }
                last = Some(number);
            }
            rest = tail;
        }
        assert!(
            bad.is_empty(),
            "bad lines:\n{}",
            bad.into_iter().take(20).collect::<Vec<_>>().join("\n")
        );
    }

    #[test]
    fn a_wrapped_row_repaints_its_continuation() {
        let mut screen = ScreenInformation::new(5, 2, 0, TextAttribute::new(), TextAttribute::new());
        {
            let buffer = screen.text_buffer_mut();
            buffer.cursor_mut().set_position(0, 0);
            buffer.write_string("abcde");
            buffer.cursor_mut().set_position(1, 0);
            buffer.write_string("ZZ");
            // The first row continues into the second.
            buffer.get_row_at_screen_line_mut(0).unwrap().set_wrap(true);
        }

        let mut paint = VtPaint::new(std::io::sink());
        let _ = paint.render(&mut screen);

        // Replace only the wrapped row; the continuation row is unchanged.
        {
            let buffer = screen.text_buffer_mut();
            buffer.cursor_mut().set_position(0, 0);
            buffer.write_string("ABCDE");
            buffer.get_row_at_screen_line_mut(0).unwrap().set_wrap(true);
        }

        let frame = paint.render(&mut screen);
        let text = String::from_utf8(frame).expect("the frame is UTF-8");

        // The continuation must be painted with the wrapped row: the terminal
        // only learns the wrap from the character that wraps out of the first
        // row, so a skipped continuation leaves the first row unwrapped and a
        // later resize cannot rejoin the halves.
        assert!(text.contains("ABCDE"), "frame was {text:?}");
        assert!(text.contains("ZZ"), "the continuation was skipped: {text:?}");
    }

    #[test]
    fn an_image_sequence_is_forwarded_verbatim() {
        use std::cell::RefCell;
        use std::rc::Rc;

        #[derive(Clone)]
        struct Record(Rc<RefCell<Vec<u8>>>);
        impl Write for Record {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let sink = Rc::new(RefCell::new(Vec::new()));
        let mut paint = VtPaint::new(Record(Rc::clone(&sink)));
        let images = RefCell::new(b"\x1bPq~~\x1b\\".to_vec());

        paint.write_forwarded(&images);

        assert_eq!(&*sink.borrow(), b"\x1bPq~~\x1b\\");
        assert!(images.borrow().is_empty(), "the queue is drained");
    }

    #[test]
    fn the_launch_title_is_not_forwarded_but_a_set_title_is() {
        use host::console_information::ConsoleInformation;
        use host::settings::Settings;
        use std::cell::RefCell;
        use std::rc::Rc;

        #[derive(Clone)]
        struct Record(Rc<RefCell<Vec<u8>>>);
        impl Write for Record {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let sink = Rc::new(RefCell::new(Vec::new()));
        let mut paint = VtPaint::new(Record(Rc::clone(&sink)));
        let mut console = ConsoleInformation::new();
        console.allocate_console("C:\\WINDOWS\\system32\\wsl.exe", &Settings::new());

        paint.write_title(&console);
        assert!(
            sink.borrow().is_empty(),
            "the launch title is the executable path, not the program's title"
        );

        // PowerShell reads the title and writes it back around a native
        // command; the path must not reach the terminal that way either.
        console.set_title("C:\\WINDOWS\\system32\\wsl.exe");
        paint.write_title(&console);
        assert!(sink.borrow().is_empty(), "writing back the launch title is not a title");

        console.set_title("FedoraLinux-45");
        paint.write_title(&console);
        assert_eq!(&*sink.borrow(), b"\x1b]0;FedoraLinux-45\x07");

        let sent = sink.borrow().len();
        paint.write_title(&console);
        assert_eq!(sink.borrow().len(), sent, "an unchanged title is sent once");
    }
}
