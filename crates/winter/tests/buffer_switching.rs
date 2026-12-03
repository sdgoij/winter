//! Alternate-screen switching through a whole control.
//!
//! A `Queue` connection feeds the bytes a program would write with no pty in
//! sight; the control parses them into its terminal and the snapshot reads the
//! active page back (plan Phase 6, `buffer_switching`).

use winter::term_connection::Queue;
use winter::term_control::Control;
use winter::view::View;

fn start() -> (Queue, Control) {
    let queue = Queue::default();
    let control = Control::new(Box::new(queue.clone()), (20, 4));
    (queue, control)
}

/// The text of one screen row, trailing blanks trimmed.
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
fn the_alternate_screen_is_discarded_and_the_main_screen_returns() {
    let (queue, mut control) = start();

    queue.feed(b"main");
    control.pump();
    assert_eq!(row(&mut control, 0), "main");

    queue.feed(b"\x1b[?1049h");
    control.pump();
    // Entering the alternate screen starts it blank.
    assert_eq!(row(&mut control, 0), "");

    queue.feed(b"alt");
    control.pump();
    assert_eq!(row(&mut control, 0), "alt");

    queue.feed(b"\x1b[?1049l");
    control.pump();
    assert_eq!(row(&mut control, 0), "main");
}

#[test]
fn repeated_round_trips_keep_the_main_screen() {
    let (queue, mut control) = start();
    queue.feed(b"kept");
    control.pump();

    for _ in 0..3 {
        queue.feed(b"\x1b[?1049h\x1b[2J\x1b[Hwritten in the alternate screen");
        control.pump();
        assert!(row(&mut control, 0).starts_with("written"));

        queue.feed(b"\x1b[?1049l");
        control.pump();
        assert_eq!(row(&mut control, 0), "kept");
    }
}
