//! The readout a shell hands an extension: the focused pane's rows, cursor,
//! scroll and input modes, built from `winter`'s own types.
//!
//! `extensions` names the contract and `winter` owns the terminal, but neither
//! may see the other: the first sees no workspace crate, and the core must not
//! learn that extensions exist (ADR 090). Every shell wrote the same four
//! mappings, so they live here, in the one crate above both. A shell keeps only
//! the part that is its own: finding the focused pane and taking the snapshot.

use extensions::{CursorInfo, ModesInfo, RowInfo, ScrollInfo, SegmentInfo};
use winter::grid::Screen;
use winter::term_control::Control;
use winter::view::View;

/// The rows of `screen` in `[from, from + count)`, with their attribute runs.
pub fn rows(screen: &Screen, from: i32, count: i32) -> Vec<RowInfo> {
    let end = from.saturating_add(count);
    screen
        .rows
        .iter()
        .enumerate()
        .filter_map(|(offset, row)| {
            let index = screen.top + offset as i32;
            (index >= from && index < end).then(|| RowInfo {
                index,
                text: row.runs.iter().map(|run| run.text.as_str()).collect(),
                wrapped: row.wrapped,
                segments: row
                    .runs
                    .iter()
                    .map(|run| {
                        let attribute = run.attribute;
                        SegmentInfo {
                            column: run.column,
                            cells: run.cells,
                            text: run.text.clone(),
                            hyperlink: run.hyperlink.clone(),
                            bold: attribute.is_intense(),
                            italic: attribute.is_italic(),
                            underline: attribute.get_underline_style() != types::UnderlineStyle::NoUnderline,
                            inverse: attribute.is_reverse_video(),
                        }
                    })
                    .collect(),
            })
        })
        .collect()
}

/// The cursor `control` shows at `view`'s scroll offset.
pub fn cursor(control: &mut Control, view: &View) -> CursorInfo {
    let (column, row, visible) = control.cursor_at(view.scroll());
    CursorInfo { column, row, visible }
}

/// The scroll state of `control` at `view`.
pub fn scroll(control: &mut Control, view: &View) -> ScrollInfo {
    let (document, _) = control.scroll_facts();
    ScrollInfo {
        scroll: view.scroll(),
        max: control.max_scroll(),
        document,
        visible: control.size().1.max(0),
    }
}

/// The input modes `control` is in.
pub fn modes(control: &mut Control) -> ModesInfo {
    let modes = control.input_modes();
    ModesInfo {
        mouse_tracking: modes.is_tracking_mouse(),
        bracketed_paste: control.bracketed_paste(),
        application_cursor: modes.cursor_key,
        focus_events: modes.focus_event,
        alternate_buffer: modes.in_alternate_buffer,
    }
}

#[cfg(test)]
mod tests {
    use winter::grid::{RowSnapshot, RunSnapshot};

    use super::*;

    fn run(text: &str) -> RunSnapshot {
        RunSnapshot {
            column: 0,
            cells: text.chars().count() as i32,
            attribute: types::TextAttribute::default(),
            text: text.to_string(),
            hyperlink: None,
        }
    }

    #[test]
    fn rows_select_the_window_the_script_asked_for() {
        let screen = Screen {
            top: 10,
            rows: vec![
                RowSnapshot {
                    runs: vec![run("one")],
                    wrapped: true,
                    image: None,
                },
                RowSnapshot {
                    runs: vec![run("two")],
                    wrapped: false,
                    image: None,
                },
                RowSnapshot {
                    runs: vec![run("three")],
                    wrapped: false,
                    image: None,
                },
            ],
            ..Screen::default()
        };

        let window = rows(&screen, 11, 1);
        assert_eq!(window.len(), 1);
        assert_eq!(window[0].index, 11);
        assert_eq!(window[0].text, "two");
        assert!(!window[0].wrapped);
        assert_eq!(window[0].segments.len(), 1);
        assert_eq!(window[0].segments[0].text, "two");
        assert_eq!(window[0].segments[0].cells, 3);

        // The first row is above the window and carries its wrap flag.
        let first = rows(&screen, 10, 1);
        assert_eq!(first[0].index, 10);
        assert!(first[0].wrapped);

        assert!(rows(&screen, 100, 5).is_empty());
    }
}
