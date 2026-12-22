use winter::embed::Engine;
use winter::grid::RunSnapshot;
use winter::term_connection::{Connection, Queue};

use crate::{
    Cell, Color, Event, GraphemeSpan, HandleError, InputEvent, Key, KeyEvent, Scroll, Selection, TerminalHandle,
};

fn create(columns: i32, rows: i32) -> (TerminalHandle, Queue) {
    let queue = Queue::default();
    let handle = TerminalHandle::create(Box::new(queue.clone()), columns, rows).expect("create");
    (handle, queue)
}

fn winter_run(input: &str) -> RunSnapshot {
    let mut engine = Engine::new(Box::new(Queue::default()), 4, 1);
    engine.write_output(input.as_bytes());
    let screen = engine.snapshot();
    screen.rows[0].runs[0].clone()
}

fn assert_spans(input: &str, expected: Vec<GraphemeSpan>) {
    let winter = winter_run(input);
    let (handle, queue) = create(4, 1);
    queue.feed(input.as_bytes());
    let snapshot = handle.snapshot().expect("snapshot");
    let run = &snapshot.rows[0].runs[0];

    assert_eq!(
        (run.column, run.cells, run.text.as_str()),
        (winter.column, winter.cells, winter.text.as_str())
    );
    assert_eq!(run.graphemes, expected);
}

#[test]
fn creation_starts_a_grid_and_the_handle_can_cross_threads() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<TerminalHandle>();

    let (handle, _queue) = create(4, 2);
    let snapshot = handle.snapshot().expect("snapshot");
    assert_eq!((snapshot.width, snapshot.height), (4, 2));
    assert_eq!(snapshot.rows.len(), 2);
}

#[test]
fn snapshot_pumps_output_and_copies_selection_separately() {
    let (handle, queue) = create(4, 2);
    queue.feed(b"hi");

    let snapshot = handle.snapshot().expect("snapshot");
    let text: String = snapshot.rows[0].runs.iter().map(|run| run.text.as_str()).collect();
    assert_eq!(text, "hi  ");
    assert_eq!((snapshot.cursor.column, snapshot.cursor.row), (2, 0));

    let selection = Selection {
        anchor: Cell { column: 0, row: 0 },
        end: Cell { column: 1, row: 0 },
        block: false,
    };
    handle.set_selection(Some(selection)).expect("selection");

    let snapshot = handle.snapshot().expect("snapshot");
    assert_eq!(snapshot.selection, Some(selection));
    assert!(snapshot.selected_text.is_some());
    assert_eq!(handle.selection().expect("selection"), Some(selection));
}

#[test]
fn text_key_paste_and_raw_bytes_reach_the_queue_in_order() {
    let (handle, queue) = create(8, 2);

    handle.input(InputEvent::Text("a".to_owned())).expect("text");
    assert_eq!(queue.take_written(), b"a");

    handle.input(InputEvent::Key(KeyEvent::down(Key::Enter))).expect("key");
    assert_eq!(queue.take_written(), b"\r");

    let pasted = handle.paste("two words").expect("paste");
    assert_eq!(pasted, "two words");
    assert_eq!(queue.take_written(), b"two words");

    handle.bytes(b"raw").expect("bytes");
    assert_eq!(queue.take_written(), b"raw");
}

#[test]
fn resize_updates_the_grid_and_connection() {
    let (handle, queue) = create(4, 2);
    handle.resize(6, 3).expect("resize");

    assert_eq!(queue.resized(), [(6, 3)]);
    let snapshot = handle.snapshot().expect("snapshot");
    assert_eq!((snapshot.width, snapshot.height), (6, 3));
}

#[test]
fn scroll_and_focus_are_copied_into_the_snapshot() {
    let (handle, queue) = create(5, 2);
    queue.feed(b"one\r\ntwo\r\nthree");
    handle.snapshot().expect("snapshot");

    let state = handle.scroll(Scroll::Top).expect("scroll");
    assert_eq!(state.scroll, state.max);
    let snapshot = handle.snapshot().expect("snapshot");
    assert!(!snapshot.cursor.visible);

    handle.scroll(Scroll::Bottom).expect("scroll");
    handle.focus(true).expect("focus");
    let snapshot = handle.snapshot().expect("snapshot");
    assert!(snapshot.focused);
    assert!(snapshot.cursor.visible);
}

#[test]
fn events_and_palette_are_neutral_copies() {
    let (handle, queue) = create(8, 2);
    queue.feed(b"\x1b]0;mobile title\x1b\\\x1b]4;1;rgb:ffff/0000/0000\x1b\\");
    handle.snapshot().expect("snapshot");

    let events = handle.events().expect("events");
    assert!(events.contains(&Event::TitleChanged("mobile title".to_owned())));

    let palette = handle.color_table().expect("palette");
    assert_eq!(
        palette.entries[1],
        Some(Color::Rgb {
            red: 255,
            green: 0,
            blue: 0
        })
    );

    queue.end();
    handle.pump().expect("pump");
    let events = handle.events().expect("events");
    assert!(events.contains(&Event::Exited { code: None }));
}

#[test]
fn close_is_idempotent_and_ends_the_queue() {
    let (handle, queue) = create(4, 2);
    let events = handle.close().expect("close");
    assert!(events.contains(&Event::Exited { code: None }));
    let events = handle.close().expect("close again");
    assert!(events.is_empty());
    assert!(handle.is_closed());
    assert_eq!(handle.snapshot(), Err(HandleError::Closed));

    let mut connection: Box<dyn Connection> = Box::new(queue.clone());
    assert!(connection.exited());
}

#[test]
fn snapshot_exposes_grapheme_spans_for_cjk_and_emoji() {
    assert_spans(
        "中🙂",
        vec![
            GraphemeSpan {
                text: "中".to_owned(),
                column: 0,
                cells: 2,
            },
            GraphemeSpan {
                text: "🙂".to_owned(),
                column: 2,
                cells: 2,
            },
        ],
    );
}

#[test]
fn combining_marks_keep_winter_cell_alignment() {
    assert_spans(
        "e\u{0301}",
        vec![
            GraphemeSpan {
                text: "e\u{0301}".to_owned(),
                column: 0,
                cells: 2,
            },
            GraphemeSpan {
                text: " ".to_owned(),
                column: 2,
                cells: 1,
            },
            GraphemeSpan {
                text: " ".to_owned(),
                column: 3,
                cells: 1,
            },
        ],
    );
}

#[test]
fn cjk_with_a_combining_mark_keeps_the_printed_cells() {
    assert_spans(
        "中\u{0301}",
        vec![
            GraphemeSpan {
                text: "中\u{0301}".to_owned(),
                column: 0,
                cells: 3,
            },
            GraphemeSpan {
                text: " ".to_owned(),
                column: 3,
                cells: 1,
            },
        ],
    );
}

#[test]
fn emoji_variation_selectors_keep_winter_cell_alignment() {
    assert_spans(
        "\u{1F600}\u{FE0F}",
        vec![
            GraphemeSpan {
                text: "\u{1F600}\u{FE0F}".to_owned(),
                column: 0,
                cells: 3,
            },
            GraphemeSpan {
                text: " ".to_owned(),
                column: 3,
                cells: 1,
            },
        ],
    );
}
