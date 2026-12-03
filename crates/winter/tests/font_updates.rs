//! A cell-size change (what a font change produces) reaches the grid and the
//! program.
//!
//! The shell recomputes a pane's cells when the font changes and calls
//! `Control::resize`; the terminal reflows to the new width and the backend is
//! told the new size (plan Phase 6, `font_updates`).

use winter::term_connection::Queue;
use winter::term_control::Control;
use winter::view::View;

fn row(control: &mut Control, index: usize) -> String {
    let screen = control.snapshot(&View::new());
    screen
        .rows
        .get(index)
        .map(|row| row.runs.iter().map(|run| run.text.as_str()).collect::<String>())
        .unwrap_or_default()
        .trim_end()
        .to_string()
}

#[test]
fn a_font_cell_size_change_reaches_the_grid_and_the_backend() {
    let queue = Queue::default();
    let mut control = Control::new(Box::new(queue.clone()), (10, 4));
    // Creating the control sizes the terminal but does not talk to the backend.
    assert!(queue.resized().is_empty());

    // A larger face fits fewer cells across the same pane.
    control.resize(6, 4);
    assert_eq!(control.size(), (6, 4));
    assert_eq!(queue.resized(), vec![(6, 4)]);

    // Text written after the change wraps at the new width.
    queue.feed(b"abcdefgh");
    control.pump();
    assert_eq!(row(&mut control, 0), "abcdef");
    assert_eq!(row(&mut control, 1), "gh");
}

#[test]
fn a_size_change_while_text_is_present_keeps_the_text() {
    let queue = Queue::default();
    let mut control = Control::new(Box::new(queue.clone()), (10, 4));
    queue.feed(b"hello");
    control.pump();
    assert_eq!(row(&mut control, 0), "hello");

    control.resize(6, 4);
    assert_eq!(control.size(), (6, 4));

    // The characters survive the reflow, on whatever rows they land.
    let visible: String = (0..4)
        .map(|index| row(&mut control, index))
        .collect::<Vec<_>>()
        .join("|");
    assert!(visible.contains("hello"), "{visible:?}");
}
