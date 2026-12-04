//! Paints the console's screen to the terminal's pty pipe.
//!
//! The in-process host owns both halves of the session. This is the output
//! half: after each served request, [`VtPaint`] looks at the console's current
//! screen and writes a VT frame to the pty output pipe when the screen or the
//! cursor changed.
//!
//! Upstream renders on a thread of its own, driven by an invalidation map. The
//! host thread already blocks on the driver, so painting there after each
//! request needs no second thread and no lock.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use std::io::Write;

use host::screen_info::ScreenInformation;
use host::vt_engine::VtEngine;
use types::Viewport;
use utils::{Point, Size};

use crate::console_io::ConsoleIo;
use crate::console_loop::PaintSink;

/// Paints the current console screen to the terminal.
pub struct VtPaint {
    engine: VtEngine,
    /// The screen's mutation the last frame covered.
    last_mutation: Option<u64>,
    /// The cursor the last frame left.
    last_cursor: Option<(i32, i32)>,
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
            last_mutation: None,
            last_cursor: None,
            output: Box::new(output),
        }
    }

    /// Paints a whole screen into one frame.
    ///
    /// Every row is emitted with the console's current write attribute; a
    /// per-cell attribute run is the next slice. A row's trailing spaces take
    /// the engine's erase-character optimisation.
    fn render(&mut self, screen: &ScreenInformation) -> Vec<u8> {
        let buffer = screen.text_buffer();
        let width = buffer.screen_width();
        let height = buffer.screen_height();

        self.engine.update_viewport(Viewport::new(Size::new(width, height)));
        self.engine.set_attributes(screen.attributes());

        for row in 0..height {
            let Some(line) = buffer.get_row_at_screen_line(row) else {
                continue;
            };

            let mut text = String::with_capacity(width.max(0) as usize);
            for column in 0..width {
                // The trailing half of a wide glyph is not a character of its
                // own; the lead already occupies both columns.
                if line.is_trailing_half(column) {
                    continue;
                }
                let character = line.get_cell(column).chars().chars().next().unwrap_or(' ');
                text.push(if character == '\0' { ' ' } else { character });
            }

            self.engine.paint_line(&text, width, Point::new(0, row), line.is_wrap());
        }

        let (row, column) = buffer.cursor().position();
        self.engine.paint_cursor(Point::new(column, row));

        self.engine.end_frame()
    }
}

impl PaintSink for VtPaint {
    fn paint(&mut self, io: &ConsoleIo<'_>) {
        let Some(output) = io.current_output.as_ref() else {
            return;
        };
        let screen = output.screen().borrow();

        let (mutation, cursor) = {
            let buffer = screen.text_buffer();
            (buffer.mutation_id(), buffer.cursor().position())
        };
        if self.last_mutation == Some(mutation) && self.last_cursor == Some(cursor) {
            return;
        }
        self.last_mutation = Some(mutation);
        self.last_cursor = Some(cursor);

        let frame = self.render(&screen);
        if !frame.is_empty() {
            // A closed pipe ends the session; the driver read will report it.
            let _ = self.output.write_all(&frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::TextAttribute;

    #[test]
    fn a_screen_is_rendered_as_rows_and_a_cursor() {
        let mut screen = ScreenInformation::new(10, 2, 0, TextAttribute::new(), TextAttribute::new());
        screen.text_buffer_mut().write_string("hi");

        let mut paint = VtPaint::new(std::io::sink());
        let frame = paint.render(&screen);
        let text = String::from_utf8(frame).expect("the frame is UTF-8");

        // The first row carries the text; the cursor follows it at column 2.
        assert!(text.starts_with("hi        "), "frame was {text:?}");
        assert!(!text.is_empty());
    }

    #[test]
    fn an_empty_row_is_erased_rather_than_printed() {
        let screen = ScreenInformation::new(20, 1, 0, TextAttribute::new(), TextAttribute::new());

        let mut paint = VtPaint::new(std::io::sink());
        let frame = paint.render(&screen);
        let text = String::from_utf8(frame).expect("the frame is UTF-8");

        assert!(text.starts_with("\x1b[K"), "frame was {text:?}");
    }
}
