//! The console host's terminal output engine.
//!
//! Ported from `src/renderer/vt/VtEngine.cpp` and `XtermEngine.cpp`. Upstream is
//! a render-thread engine fed by an invalid map and a render data snapshot; the
//! in-process host paints from the screen it already owns, so this is the same
//! state machine with a direct caller: move the cursor, track the last
//! attributes, emit the text, and flush one byte frame to the pty.
//!
//! The diff map and the image pass-through are the next slices; a caller today
//! paints whole rows. The sequences themselves are in
//! [`VtSequences`](crate::vt_sequences::VtSequences).

use types::{TextAttribute, Viewport};
use utils::Point;

use crate::vt_sequences::VtSequences;

/// Upstream's `ERASE_CHARACTER_STRING_LENGTH`: an erase-character plus a
/// cursor-forward costs about eight bytes, so a shorter run of spaces is
/// cheaper to print.
const ERASE_CHARACTER_STRING_LENGTH: usize = 8;

/// Tracks what the terminal has already been told and emits the minimum
/// sequence needed to bring it up to date.
#[derive(Debug, Clone)]
pub struct VtEngine {
    sequences: VtSequences,
    /// Where the terminal's cursor is, in console coordinates.
    last_text: Point,
    /// The attributes the terminal is drawing with.
    last_attributes: TextAttribute,
    /// The viewport the terminal was last told about.
    last_viewport: Viewport,
    /// Whether the next viewport change must not be reported.
    suppress_resize_repaint: bool,
    /// A cursor position to move to at the end of the frame.
    deferred_cursor: Option<Point>,
    /// Whether the terminal currently shows the cursor.
    cursor_visible: bool,
    /// Whether the terminal is on the alternate buffer.
    using_alternate_buffer: bool,
    /// The row whose last cell was written, so the terminal is in a soft wrap.
    wrapped_row: Option<i32>,
    /// Whether the last cell written was the last column, so the terminal's
    /// wrap is pending.
    delayed_eol_wrap: bool,
}

impl VtEngine {
    /// Creates an engine for a terminal whose viewport is `viewport`.
    ///
    /// The first [`update_viewport`](Self::update_viewport) never emits a
    /// resize, as upstream suppresses the size of the first frame.
    pub fn new(viewport: Viewport) -> Self {
        Self {
            sequences: VtSequences::new(),
            last_text: Point::new(0, 0),
            last_attributes: TextAttribute::new(),
            last_viewport: viewport,
            suppress_resize_repaint: true,
            deferred_cursor: None,
            cursor_visible: true,
            using_alternate_buffer: false,
            wrapped_row: None,
            delayed_eol_wrap: false,
        }
    }

    /// Returns the frame written so far.
    pub fn frame(&self) -> &[u8] {
        self.sequences.as_bytes()
    }

    /// Returns whether nothing has been written this frame.
    pub fn is_empty(&self) -> bool {
        self.sequences.is_empty()
    }

    /// Tracks the viewport, emitting a window resize when its size changed.
    ///
    /// The first call after construction never reports a resize; the host
    /// starts with a viewport it has not painted yet.
    pub fn update_viewport(&mut self, viewport: Viewport) {
        if viewport.size() != self.last_viewport.size() && !self.suppress_resize_repaint {
            self.sequences.resize_window(viewport.width(), viewport.height());
        }
        self.suppress_resize_repaint = false;
        self.last_viewport = viewport;
    }

    /// Emits the drawing attributes that differ from the terminal's current
    /// ones.
    ///
    /// Colours are sent as the 16-colour table, which is what the default
    /// engine uses; the true-colour variant lands with the diff map.
    pub fn set_attributes(&mut self, attributes: TextAttribute) {
        let foreground = attributes.get_foreground();
        let background = attributes.get_background();
        let mut last_foreground = self.last_attributes.get_foreground();
        let mut last_background = self.last_attributes.get_background();

        // A reset clears every attribute at once, so it is only worth it when
        // both colours return to their defaults.
        if foreground.is_default()
            && background.is_default()
            && !(last_foreground.is_default() && last_background.is_default())
        {
            self.sequences.set_graphics_default();
            self.last_attributes = TextAttribute::new();
            last_foreground = types::TextColor::new();
            last_background = types::TextColor::new();
        }

        if foreground != last_foreground {
            if foreground.is_default() {
                self.sequences.set_graphics_rendition_default_color(true);
            } else if foreground.is_index16() {
                self.sequences
                    .set_graphics_rendition_16_color(foreground.get_index(), true);
            } else if foreground.is_index256() {
                self.sequences
                    .set_graphics_rendition_256_color(foreground.get_index(), true);
            } else if foreground.is_rgb() {
                self.sequences.set_graphics_rendition_rgb_color(
                    foreground.get_r(),
                    foreground.get_g(),
                    foreground.get_b(),
                    true,
                );
            }
            self.last_attributes.set_foreground(foreground);
        }

        if background != last_background {
            if background.is_default() {
                self.sequences.set_graphics_rendition_default_color(false);
            } else if background.is_index16() {
                self.sequences
                    .set_graphics_rendition_16_color(background.get_index(), false);
            } else if background.is_index256() {
                self.sequences
                    .set_graphics_rendition_256_color(background.get_index(), false);
            } else if background.is_rgb() {
                self.sequences.set_graphics_rendition_rgb_color(
                    background.get_r(),
                    background.get_g(),
                    background.get_b(),
                    false,
                );
            }
            self.last_attributes.set_background(background);
        }

        let attrs = attributes.get_attrs();
        let last = self.last_attributes.get_attrs();
        if attrs.contains(types::CharacterAttributes::Intense) != last.contains(types::CharacterAttributes::Intense) {
            self.sequences
                .set_intense(attrs.contains(types::CharacterAttributes::Intense));
        }
        if attrs.contains(types::CharacterAttributes::Faint) != last.contains(types::CharacterAttributes::Faint) {
            self.sequences
                .set_faint(attrs.contains(types::CharacterAttributes::Faint));
        }
        if attrs.contains(types::CharacterAttributes::Italics) != last.contains(types::CharacterAttributes::Italics) {
            self.sequences
                .set_italic(attrs.contains(types::CharacterAttributes::Italics));
        }
        if attrs.contains(types::CharacterAttributes::Blinking) != last.contains(types::CharacterAttributes::Blinking) {
            self.sequences
                .set_blinking(attrs.contains(types::CharacterAttributes::Blinking));
        }
        if attrs.contains(types::CharacterAttributes::Invisible) != last.contains(types::CharacterAttributes::Invisible)
        {
            self.sequences
                .set_invisible(attrs.contains(types::CharacterAttributes::Invisible));
        }
        if attrs.contains(types::CharacterAttributes::CrossedOut)
            != last.contains(types::CharacterAttributes::CrossedOut)
        {
            self.sequences
                .set_crossed_out(attrs.contains(types::CharacterAttributes::CrossedOut));
        }
        if attrs.contains(types::CharacterAttributes::ReverseVideo)
            != last.contains(types::CharacterAttributes::ReverseVideo)
        {
            self.sequences
                .set_reverse_video(attrs.contains(types::CharacterAttributes::ReverseVideo));
        }

        // Every underline style is drawn as a single underline except the
        // doubly-underlined one; a style change re-emits the right toggle.
        let underline = attributes.get_underline_style();
        let last_underline = self.last_attributes.get_underline_style();
        if underline != last_underline {
            match underline {
                types::UnderlineStyle::NoUnderline => self.sequences.set_underlined(false),
                types::UnderlineStyle::DoublyUnderlined => self.sequences.set_doubly_underlined(true),
                _ => self.sequences.set_underlined(true),
            }
        }

        let overlined = attrs.contains(types::CharacterAttributes::TopGridline);
        if overlined != last.contains(types::CharacterAttributes::TopGridline) {
            self.sequences.set_overlined(overlined);
        }

        let underline_color = attributes.get_underline_color();
        if underline_color != self.last_attributes.get_underline_color() {
            if underline_color.is_default() {
                self.sequences.set_underline_color_default();
            } else if underline_color.is_index256() || underline_color.is_index16() {
                self.sequences.set_underline_color_indexed(underline_color.get_index());
            } else if underline_color.is_rgb() {
                self.sequences.set_underline_color_rgb(
                    underline_color.get_r(),
                    underline_color.get_g(),
                    underline_color.get_b(),
                );
            }
        }

        self.last_attributes = attributes;
    }

    /// Moves the terminal's cursor to `position` with the shortest sequence.
    ///
    /// Ported from `XtermEngine::_MoveCursor`: home, a carriage return, a line
    /// feed, a backspace and a forward run are all cheaper than a full
    /// position, and a terminal must accept every one of them.
    pub fn move_cursor(&mut self, position: Point) {
        if position != self.last_text {
            if position == Point::new(0, 0) {
                self.sequences.cursor_home();
            } else if position.x() == 0 && position.y() == self.last_text.y() + 1 {
                // A wrapped previous row already leaves the terminal here, so
                // emitting a newline would break the wrap.
                if self.wrapped_row != Some(position.y() - 1) {
                    self.sequences.write("\r\n");
                }
            } else if self.delayed_eol_wrap {
                // A terminal in a pending wrap handles backspace and carriage
                // return differently, so a full position is the only safe move.
                self.sequences.cursor_position(position);
            } else if position.x() == 0 && position.y() == self.last_text.y() {
                self.sequences.write("\r");
            } else if position.x() == self.last_text.x() && position.y() == self.last_text.y() + 1 {
                self.sequences.write("\n");
            } else if position.x() + 1 == self.last_text.x() && position.y() == self.last_text.y() {
                self.sequences.write("\x08");
            } else if position.y() == self.last_text.y() && position.x() > self.last_text.x() {
                self.sequences.cursor_forward(position.x() - self.last_text.x());
            } else {
                self.sequences.cursor_position(position);
            }
            self.last_text = position;
        }

        self.deferred_cursor = None;
        self.wrapped_row = None;
        self.delayed_eol_wrap = false;
    }

    /// Paints one row of text, moving the cursor first.
    ///
    /// `columns` is the display width of `text`; a wide glyph counts two, which
    /// is why it is passed rather than measured from the string. `line_wrapped`
    /// records that the row ends in a soft wrap, which a later cursor move must
    /// not break.
    ///
    /// Ported from `_PaintUtf8BufferLine`: trailing spaces are erased with
    /// `ECH` when that is cheaper than printing them, unless the row wrapped or
    /// carries a visible attribute that `ECH` would not paint.
    pub fn paint_line(&mut self, text: &str, columns: i32, position: Point, line_wrapped: bool) {
        self.paint_text_run(text, columns, position, line_wrapped, true);
    }

    /// Paints one attribute run of a row.
    ///
    /// `allow_erase` is false for a run that is not the last of its row: the
    /// trailing-space `ECH` optimisation assumes nothing follows the text, and a
    /// later run would have to paint over what it erased.
    pub fn paint_text_run(&mut self, text: &str, columns: i32, position: Point, line_wrapped: bool, allow_erase: bool) {
        let characters: Vec<char> = text.chars().collect();
        let non_space_length = characters
            .iter()
            .rposition(|character| *character != ' ')
            .map_or(0, |index| index + 1);
        let num_spaces = characters.len() - non_space_length;

        let use_erase_char = allow_erase && num_spaces > ERASE_CHARACTER_STRING_LENGTH && !self.has_visual_attributes();
        let remove_spaces = !line_wrapped && use_erase_char;
        let text_length = if remove_spaces {
            non_space_length
        } else {
            characters.len()
        };
        let columns_actual = if remove_spaces {
            columns - i32::try_from(num_spaces).unwrap_or(i32::MAX)
        } else {
            columns
        };

        if text_length == 0 {
            self.wrapped_row = None;
        }

        self.move_cursor(position);

        let visible: String = characters[..text_length].iter().collect();
        self.sequences.write(&visible);

        if line_wrapped {
            self.wrapped_row = Some(position.y());
        }

        if self.last_text.x() < self.last_viewport.right_exclusive() {
            self.last_text = Point::new(self.last_text.x() + columns_actual, self.last_text.y());
        }
        if self.last_text.x() >= self.last_viewport.right_inclusive() {
            self.delayed_eol_wrap = true;
        }

        if use_erase_char {
            self.deferred_cursor = Some(Point::new(self.last_text.x() + num_spaces as i32, self.last_text.y()));
            if self
                .deferred_cursor
                .is_some_and(|cursor| cursor.x() <= self.last_viewport.right_inclusive())
            {
                self.sequences.erase_character(num_spaces as i32);
            } else if self.last_text.x() <= self.last_viewport.right_inclusive() {
                self.sequences.erase_line();
            }
        }
    }

    /// Whether the attributes the terminal is drawing with would make an
    /// `ECH` count as a change (it paints spaces, not decorations).
    fn has_visual_attributes(&self) -> bool {
        let attrs = self.last_attributes.get_attrs();
        self.last_attributes.get_underline_style() != types::UnderlineStyle::NoUnderline
            || attrs.contains(types::CharacterAttributes::ReverseVideo)
            || attrs.contains(types::CharacterAttributes::CrossedOut)
            || attrs.contains(types::CharacterAttributes::Invisible)
    }

    /// Paints one row of ASCII text, replacing anything above `0x7f` with `?`.
    ///
    /// This is `VtEngine::_PaintAsciiBufferLine`; the modern caller uses
    /// [`paint_line`](Self::paint_line), which writes UTF-8.
    pub fn paint_ascii_line(&mut self, text: &str, columns: i32, position: Point, line_wrapped: bool) {
        let ascii: String = text
            .chars()
            .map(|character| if character.is_ascii() { character } else { '?' })
            .collect();
        self.paint_line(&ascii, columns, position, line_wrapped);
    }

    /// Defers the cursor move until [`end_frame`](Self::end_frame).
    pub fn paint_cursor(&mut self, position: Point) {
        // A pending wrap already leaves the terminal's cursor here; moving it
        // would break the wrap the row relies on.
        let cursor_in_deferred_wrap = position.x() + 1 == self.last_text.x() && position.y() == self.last_text.y();
        if cursor_in_deferred_wrap && self.delayed_eol_wrap && self.wrapped_row.is_some() {
            return;
        }
        self.deferred_cursor = Some(position);
    }

    /// Shows or hides the cursor, emitting the sequence only when it changed.
    pub fn set_cursor_visible(&mut self, visible: bool) {
        if visible != self.cursor_visible {
            if visible {
                self.sequences.show_cursor();
            } else {
                self.sequences.hide_cursor();
            }
            self.cursor_visible = visible;
        }
    }

    /// Switches the terminal between the main and alternate buffers.
    pub fn switch_screen_buffer(&mut self, alternate: bool) {
        if alternate != self.using_alternate_buffer {
            self.sequences.switch_screen_buffer(alternate);
            self.using_alternate_buffer = alternate;
        }
    }

    /// Erases from the cursor to the end of the line.
    pub fn erase_line(&mut self) {
        self.sequences.erase_line();
    }

    /// Erases `cells` cells by overwriting them with spaces.
    pub fn erase_character(&mut self, cells: i32) {
        self.sequences.erase_character(cells);
    }

    /// Clears the screen.
    pub fn clear_screen(&mut self) {
        self.sequences.clear_screen();
    }

    /// Clears the scrollback.
    pub fn clear_scrollback(&mut self) {
        self.sequences.clear_scrollback();
    }

    /// Inserts lines at the cursor.
    pub fn insert_line(&mut self, lines: i32) {
        self.sequences.insert_line(lines);
    }

    /// Deletes lines at the cursor.
    pub fn delete_line(&mut self, lines: i32) {
        self.sequences.delete_line(lines);
    }

    /// Scrolls the screen up, moving the top rows into the host's scrollback.
    pub fn scroll_up(&mut self, lines: i32) {
        self.sequences.scroll_up(lines);
    }

    /// Moves the cursor right by `cells`.
    pub fn cursor_forward(&mut self, cells: i32) {
        self.sequences.cursor_forward(cells);
    }

    /// Asks the terminal to report the cursor position.
    pub fn request_cursor(&mut self) {
        self.sequences.request_cursor();
    }

    /// Sets the window title.
    pub fn change_title(&mut self, title: &str) {
        self.sequences.change_title(title);
    }

    /// Opens a hyperlink.
    pub fn set_hyperlink(&mut self, session_id: u32, custom_id: Option<&str>, number_id: u16, uri: &str) {
        self.sequences.set_hyperlink(session_id, custom_id, number_id, uri);
    }

    /// Closes a hyperlink.
    pub fn end_hyperlink(&mut self) {
        self.sequences.end_hyperlink();
    }

    /// Finishes the frame: move to the deferred cursor and take the bytes.
    pub fn end_frame(&mut self) -> Vec<u8> {
        if let Some(position) = self.deferred_cursor.take() {
            self.move_cursor(position);
        }
        self.sequences.take()
    }
}

/// The frame's dirty set, ported from `src/renderer/vt/invalidate.cpp`.
///
/// Upstream receives `Invalidate(region)` calls from the buffer and keeps a
/// bitmap of the cells that changed. The port tracks a row at a time — enough
/// for a line-oriented console — and a single cursor flag; a paint emits only
/// the rows this map names.
#[derive(Debug, Clone, Default)]
pub struct InvalidMap {
    rows: Vec<bool>,
    cursor: bool,
}

impl InvalidMap {
    /// Creates a map with `height` rows, all clean.
    pub fn new(height: usize) -> Self {
        Self {
            rows: vec![false; height],
            cursor: false,
        }
    }

    /// `Invalidate`: marks one row dirty.
    pub fn invalidate(&mut self, row: usize) {
        if let Some(dirty) = self.rows.get_mut(row) {
            *dirty = true;
        }
    }

    /// `InvalidateAll`: marks every row dirty.
    pub fn invalidate_all(&mut self) {
        self.rows.fill(true);
    }

    /// `InvalidateCursor`: marks the cursor as moved.
    pub fn invalidate_cursor(&mut self) {
        self.cursor = true;
    }

    /// Changes the row count; new rows start dirty so they are painted once.
    pub fn resize(&mut self, height: usize) {
        self.rows.resize(height, true);
    }

    /// Whether `row` is dirty.
    pub fn is_invalid(&self, row: usize) -> bool {
        self.rows.get(row).copied().unwrap_or(false)
    }

    /// Whether the cursor moved.
    pub fn cursor_invalid(&self) -> bool {
        self.cursor
    }

    /// Whether any row is dirty.
    pub fn rows_invalid(&self) -> bool {
        self.rows.iter().any(|dirty| *dirty)
    }

    /// Whether anything needs painting.
    pub fn any(&self) -> bool {
        self.cursor || self.rows_invalid()
    }

    /// `reset_all`: clears every row and the cursor.
    pub fn reset(&mut self) {
        self.rows.fill(false);
        self.cursor = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use utils::Size;

    fn viewport(width: i32, height: i32) -> Viewport {
        Viewport::new(Size::new(width, height))
    }

    fn frame(engine: &mut VtEngine) -> String {
        String::from_utf8(engine.end_frame()).expect("the frame is UTF-8")
    }

    #[test]
    fn the_first_viewport_is_not_reported() {
        let mut engine = VtEngine::new(viewport(80, 25));
        engine.update_viewport(viewport(120, 30));
        assert!(engine.is_empty());

        engine.update_viewport(viewport(121, 30));
        assert_eq!(frame(&mut engine), "\x1b[8;30;121t");
    }

    #[test]
    fn a_line_below_the_last_moves_with_a_newline() {
        let mut engine = VtEngine::new(viewport(80, 25));
        engine.paint_line("hi", 2, Point::new(0, 0), false);
        engine.paint_line("hi", 2, Point::new(0, 1), false);

        assert_eq!(frame(&mut engine), "hi\r\nhi");
    }

    #[test]
    fn a_forward_run_uses_cursor_forward() {
        let mut engine = VtEngine::new(viewport(80, 25));
        engine.paint_line("a", 1, Point::new(0, 0), false);
        engine.paint_line("b", 1, Point::new(5, 0), false);

        assert_eq!(frame(&mut engine), "a\x1b[4Cb");
    }

    #[test]
    fn a_step_back_uses_backspace() {
        let mut engine = VtEngine::new(viewport(80, 25));
        engine.paint_line("ab", 2, Point::new(0, 0), false);
        engine.paint_line("x", 1, Point::new(1, 0), false);

        assert_eq!(frame(&mut engine), "ab\x08x");
    }

    #[test]
    fn attributes_are_emitted_only_when_they_change() {
        let mut engine = VtEngine::new(viewport(80, 25));
        let red = TextAttribute::from_legacy_word(0x0004);

        engine.set_attributes(red);
        assert_eq!(engine.frame(), b"\x1b[31m");

        engine.set_attributes(red);
        assert_eq!(engine.frame(), b"\x1b[31m");

        engine.set_attributes(TextAttribute::new());
        assert_eq!(engine.frame(), b"\x1b[31m\x1b[m");
    }

    #[test]
    fn overline_and_underline_colour_are_painted() {
        let mut engine = VtEngine::new(viewport(80, 25));
        let mut attributes = TextAttribute::new();
        attributes.set_overlined(true);
        attributes.set_underline_color(types::TextColor::index256(196));

        engine.set_attributes(attributes);
        let frame = String::from_utf8_lossy(engine.frame()).to_string();
        assert!(frame.contains("\x1b[53m"), "overline: {frame:?}");
        assert!(frame.contains("\x1b[58;5;196m"), "underline colour: {frame:?}");

        engine.set_attributes(TextAttribute::new());
        let frame = String::from_utf8_lossy(engine.frame()).to_string();
        assert!(frame.contains("\x1b[55m"), "no overline: {frame:?}");
        assert!(frame.contains("\x1b[59m"), "default underline colour: {frame:?}");
    }

    #[test]
    fn cursor_visibility_and_the_buffer_toggle_once() {
        let mut engine = VtEngine::new(viewport(80, 25));

        engine.set_cursor_visible(false);
        engine.set_cursor_visible(false);
        engine.switch_screen_buffer(true);
        engine.switch_screen_buffer(true);

        assert_eq!(frame(&mut engine), "\x1b[?25l\x1b[?1049h");

        engine.set_cursor_visible(true);
        engine.switch_screen_buffer(false);
        assert_eq!(frame(&mut engine), "\x1b[?25h\x1b[?1049l");
    }

    #[test]
    fn the_deferred_cursor_is_written_at_the_end() {
        let mut engine = VtEngine::new(viewport(80, 25));
        engine.paint_cursor(Point::new(5, 2));
        assert!(engine.is_empty());

        assert_eq!(frame(&mut engine), "\x1b[3;6H");
    }

    #[test]
    fn an_ascii_line_replaces_wide_text() {
        let mut engine = VtEngine::new(viewport(80, 25));
        engine.paint_ascii_line("a\u{4E2D}b", 4, Point::new(0, 0), false);

        assert_eq!(frame(&mut engine), "a?b");
    }

    #[test]
    fn a_wrapped_row_does_not_emit_a_newline() {
        let mut engine = VtEngine::new(viewport(10, 25));
        engine.paint_line("abc", 3, Point::new(0, 0), true);
        engine.paint_line("def", 3, Point::new(0, 1), false);

        assert_eq!(frame(&mut engine), "abcdef");
    }

    #[test]
    fn a_cheap_trailing_space_run_is_erased() {
        let mut engine = VtEngine::new(viewport(40, 25));
        engine.paint_line("abc               ", 18, Point::new(0, 0), false);
        assert_eq!(engine.frame(), b"abc\x1b[15X");

        // The deferred cursor lands after the erased run.
        assert_eq!(frame(&mut engine), "abc\x1b[15X\x1b[15C");
    }

    #[test]
    fn a_short_trailing_space_run_is_printed() {
        let mut engine = VtEngine::new(viewport(40, 25));
        engine.paint_line("abc   ", 6, Point::new(0, 0), false);

        assert_eq!(frame(&mut engine), "abc   ");
    }

    #[test]
    fn a_non_final_run_prints_its_trailing_spaces() {
        let mut engine = VtEngine::new(viewport(40, 25));
        engine.paint_text_run("abc               ", 18, Point::new(0, 0), false, false);

        // A later run paints over these cells, so erasing them would race it.
        assert_eq!(frame(&mut engine), "abc               ");
    }

    #[test]
    fn each_run_can_carry_its_own_attributes() {
        let mut engine = VtEngine::new(viewport(20, 25));
        let mut coloured = TextAttribute::new();
        coloured.set_indexed_foreground(2);
        engine.set_attributes(coloured);
        engine.paint_text_run("ab", 2, Point::new(0, 0), false, false);
        engine.set_attributes(TextAttribute::new());
        engine.paint_text_run("cd", 2, Point::new(2, 0), false, true);

        let frame = frame(&mut engine);
        assert!(frame.starts_with("\x1b[32m"), "frame was {frame:?}");
        assert!(frame.contains("ab"), "frame was {frame:?}");
        assert!(frame.ends_with("cd"), "frame was {frame:?}");
    }

    #[test]
    fn an_invalid_map_starts_clean_and_names_what_changed() {
        let mut map = InvalidMap::new(3);
        assert!(!map.any());

        map.invalidate(1);
        assert!(map.is_invalid(1));
        assert!(!map.is_invalid(0));
        assert!(map.rows_invalid());

        map.invalidate_cursor();
        assert!(map.cursor_invalid());

        map.reset();
        assert!(!map.any());
    }

    #[test]
    fn invalidating_all_marks_every_row() {
        let mut map = InvalidMap::new(2);
        map.invalidate_all();

        assert!(map.is_invalid(0));
        assert!(map.is_invalid(1));
    }

    #[test]
    fn a_new_row_after_a_resize_starts_dirty() {
        let mut map = InvalidMap::new(1);
        map.reset();

        map.resize(3);

        assert!(!map.is_invalid(0), "an existing row keeps its state");
        assert!(map.is_invalid(1));
        assert!(map.is_invalid(2));
    }
}
