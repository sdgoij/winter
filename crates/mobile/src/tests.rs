use std::time::Instant;

use winter::embed::Engine;
use winter::grid::{ImageBandSnapshot, RowSnapshot, RunSnapshot, Screen};
use winter::term_connection::{Connection, Queue};

use crate::dto::{ImageBand, snapshot_from_winter};
use crate::{
    Cell, Color, Event, GraphemeSpan, HandleError, InputEvent, Key, KeyEvent, Modifiers, MouseButtons, MouseEvent,
    MouseEventKind, Scroll, Selection, TerminalHandle, WheelAxis,
};

fn create(columns: i32, rows: i32) -> (TerminalHandle, Queue) {
    let queue = Queue::default();
    let handle = TerminalHandle::create(Box::new(queue.clone()), columns, rows).expect("create");
    (handle, queue)
}

fn mouse_event() -> MouseEvent {
    MouseEvent {
        position: Cell { column: 3, row: 1 },
        kind: MouseEventKind::Wheel(WheelAxis::Vertical),
        buttons: MouseButtons::default(),
        modifiers: Modifiers::default(),
        delta: 120,
    }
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
fn mobile_owner_answers_graphics_queries_because_it_has_image_bands() {
    let (handle, queue) = create(40, 10);
    queue.feed(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c");
    handle.snapshot().expect("snapshot");

    let written = String::from_utf8_lossy(&queue.written()).into_owned();
    assert!(written.contains("\x1b_Gi=31;OK\x1b\\"), "written: {written:?}");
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
fn selection_commands_copy_set_clear_and_select_all() {
    let (handle, queue) = create(8, 2);
    queue.feed(b"one two");
    handle.snapshot().expect("snapshot");

    let selection = Selection {
        anchor: Cell { column: 0, row: 0 },
        end: Cell { column: 1, row: 0 },
        block: false,
    };
    handle.set_selection(Some(selection)).expect("set selection");
    assert_eq!(handle.selection().expect("selection"), Some(selection));
    assert!(handle.selection_text().expect("selection text").is_some());

    handle.clear_selection().expect("clear selection");
    assert_eq!(handle.selection().expect("selection"), None);
    assert_eq!(handle.selection_text().expect("selection text"), None);

    handle.select_all().expect("select all");
    let all = handle.selection().expect("selection").expect("select all");
    assert_eq!(all.anchor, Cell { column: 0, row: 0 });
    assert!(handle.selection_text().expect("selection text").is_some());

    handle.set_selection(None).expect("clear through set");
    assert_eq!(handle.selection().expect("selection"), None);
}

#[test]
fn pointer_press_drag_and_drag_scroll_update_the_engine() {
    let (handle, queue) = create(5, 2);
    queue.feed(b"one\r\ntwo\r\nthree");
    let top = handle.snapshot().expect("snapshot").top;

    let clicks = handle.press(Cell { column: 0, row: 0 }, Instant::now()).expect("press");
    assert_eq!(clicks, 1);
    let selection = handle.selection().expect("selection").expect("press selection");
    assert_eq!(selection.anchor, Cell { column: 0, row: top });

    handle.drag(Cell { column: 1, row: 0 }).expect("drag");
    let selection = handle.selection().expect("selection").expect("drag selection");
    assert_eq!(selection.end, Cell { column: 1, row: top });

    let state = handle.drag_scroll(-1, Instant::now()).expect("drag scroll");
    assert!(state.scroll > 0);
}

#[test]
fn mouse_tracking_is_forwarded_only_when_the_program_tracks() {
    let (handle, queue) = create(8, 2);
    assert!(!handle.mouse(mouse_event()).expect("untracked mouse"));
    assert!(queue.take_written().is_empty());

    queue.feed(b"\x1b[?1000h");
    handle.snapshot().expect("snapshot");
    assert!(handle.mouse(mouse_event()).expect("tracked mouse"));
    assert!(!queue.take_written().is_empty());
}

#[test]
fn new_commands_report_closed_handles() {
    let (handle, _queue) = create(4, 2);
    handle.close().expect("close");

    let cell = Cell { column: 0, row: 0 };
    let selection = Selection {
        anchor: cell,
        end: cell,
        block: false,
    };
    assert_eq!(handle.key(KeyEvent::down(Key::Enter)), Err(HandleError::Closed));
    assert_eq!(handle.selection(), Err(HandleError::Closed));
    assert_eq!(handle.set_selection(Some(selection)), Err(HandleError::Closed));
    assert_eq!(handle.clear_selection(), Err(HandleError::Closed));
    assert_eq!(handle.select_all(), Err(HandleError::Closed));
    assert_eq!(handle.selection_text(), Err(HandleError::Closed));
    assert_eq!(handle.scroll(Scroll::Top), Err(HandleError::Closed));
    assert_eq!(handle.scroll_state(), Err(HandleError::Closed));
    assert_eq!(handle.focus(true), Err(HandleError::Closed));
    assert_eq!(handle.press(cell, Instant::now()), Err(HandleError::Closed));
    assert_eq!(handle.drag(cell), Err(HandleError::Closed));
    assert_eq!(handle.drag_scroll(-1, Instant::now()), Err(HandleError::Closed));
    assert_eq!(handle.mouse(mouse_event()), Err(HandleError::Closed));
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
fn snapshot_maps_image_band_and_serializes_cell_size_as_an_array() {
    let screen = Screen {
        rows: vec![RowSnapshot {
            runs: Vec::new(),
            wrapped: false,
            image: Some(ImageBandSnapshot {
                cell_size: (2, 1),
                column_begin: 1,
                column_end: 3,
                pixel_width: 4,
                pixels: vec![0xFFFFFFFF, 0, 255, 0xFF0000],
                revision: 9,
            }),
        }],
        ..Screen::default()
    };

    let snapshot = snapshot_from_winter(screen, None, None, false);
    assert_eq!(
        snapshot.rows[0].image,
        Some(ImageBand {
            cell_size: (2, 1),
            column_begin: 1,
            column_end: 3,
            pixel_width: 4,
            pixels: vec![0xFFFFFFFF, 0, 255, 0xFF0000],
            revision: 9,
        })
    );

    let json = serde_json::to_value(&snapshot).expect("serialize");
    assert_eq!(
        json["rows"][0]["image"],
        serde_json::json!({
            "cell_size": [2, 1],
            "column_begin": 1,
            "column_end": 3,
            "pixel_width": 4,
            "pixels": [4294967295u32, 0, 255, 16711680],
            "revision": 9
        })
    );
}

#[test]
fn snapshot_serializes_an_absent_image_as_null() {
    let screen = Screen {
        rows: vec![RowSnapshot {
            runs: Vec::new(),
            wrapped: false,
            image: None,
        }],
        ..Screen::default()
    };

    let snapshot = snapshot_from_winter(screen, None, None, false);
    assert!(snapshot.rows[0].image.is_none());

    let json = serde_json::to_value(&snapshot).expect("serialize");
    assert_eq!(json["rows"][0]["image"], serde_json::json!(null));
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
