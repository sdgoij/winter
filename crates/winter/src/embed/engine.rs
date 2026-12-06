//! The terminal a host composes without a renderer.
//!
//! [`Engine`] is [`Control`] plus [`View`]: it feeds bytes, translates input,
//! owns the viewport and exposes the screen snapshot a host paints. [`Surface`]
//! (ADR 105) adds the renderer and the frame; a host that paints cells itself
//! uses this instead.
//!
//! The split is what lets an embedding start from a measured grid and no font:
//! a shell measures a face because it draws glyphs, while an editor panel
//! already has a text stack and only needs the cells.

use crate::grid;
use crate::term_connection::Connection;
use crate::term_control::Control;
use crate::term_events::TerminalEvent;
use crate::view::View;

/// A terminal and its viewport, without a renderer.
pub struct Engine {
    pub(crate) control: Control,
    pub(crate) view: View,
    size: (i32, i32),
}

impl Engine {
    /// Builds an engine over a connection the host owns.
    ///
    /// A host that spawned a process passes its session; one that owns the
    /// bytes passes a [`Queue`](crate::term_connection::Queue) it keeps a
    /// clone of, so it can feed the program's output and take the terminal's
    /// answers.
    pub fn new(connection: Box<dyn Connection>, columns: i32, rows: i32) -> Self {
        Self {
            control: Control::new(connection, (columns, rows)),
            view: View::new(),
            size: (columns, rows),
        }
    }

    /// Moves whatever the connection has produced into the terminal.
    ///
    /// Returns whether any bytes arrived, so a host knows the screen may have
    /// changed. [`snapshot`](Self::snapshot) does not pump; a host that asks
    /// about the screen before feeding calls this first.
    pub fn pump(&mut self) -> bool {
        self.control.pump()
    }

    /// Resizes the terminal to `columns` by `rows` cells.
    pub fn resize(&mut self, columns: i32, rows: i32) {
        self.control.resize(columns, rows);
        self.size = (columns, rows);
    }

    /// The grid size in cells.
    pub fn size(&self) -> (i32, i32) {
        self.size
    }

    /// The visible screen, history and cursor, at the current scroll.
    ///
    /// The rows are the buffer's own attribute runs, so a host that paints
    /// cells maps them without the terminal knowing anything about its font.
    pub fn snapshot(&mut self) -> grid::Screen {
        self.control.snapshot(&self.view)
    }

    /// The title the program set, if it set one.
    pub fn title(&self) -> Option<&str> {
        self.control.title()
    }

    /// What the terminal did since the last call: a bell, a notification, an exit.
    pub fn take_events(&mut self, now: std::time::Instant) -> Vec<TerminalEvent> {
        self.control.take_events(now)
    }
}

#[cfg(test)]
mod tests {
    use crate::term_connection::Queue;

    use super::*;

    fn engine(columns: i32, rows: i32) -> (Engine, Queue) {
        let queue = Queue::default();
        let engine = Engine::new(Box::new(queue.clone()), columns, rows);
        (engine, queue)
    }

    fn engine_with_output(columns: i32, rows: i32, output: &[u8]) -> (Engine, Queue) {
        let (mut engine, queue) = engine(columns, rows);
        queue.feed(output);
        assert!(engine.pump());
        (engine, queue)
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
    fn a_resize_changes_the_snapshot_size() {
        let (mut engine, _queue) = engine(4, 2);

        engine.resize(8, 3);
        let screen = engine.snapshot();

        assert_eq!((screen.width, screen.height), (8, 3));
        assert_eq!(engine.size(), (8, 3));
    }

    #[test]
    fn a_pump_with_no_bytes_reports_nothing() {
        let (mut engine, queue) = engine(4, 2);

        assert!(!engine.pump());
        queue.feed(b"hi");
        assert!(engine.pump());
        assert!(!engine.pump());
    }

}
