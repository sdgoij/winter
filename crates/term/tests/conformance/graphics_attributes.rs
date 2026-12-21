//! XTSMGRAPHICS — the graphics attribute report.

use crate::support::Screen;

#[test]
fn reading_the_colour_register_count_reports_the_sixel_palette_size() {
    let mut screen = Screen::new(20, 5);
    screen.feed_str("\x1b[?1;1;0S");

    // `CSI ? Pi ; Ps ; Pv S`: item 1 (colour registers), action 1 (read) and
    // omitted value 0; the answer marks success with 0 and reports the count
    // the sixel decoder supports.
    assert_eq!(screen.responses(), vec!["\x1b[?1;0;256S".to_string()]);
}

#[test]
fn an_unknown_item_or_action_answers_nothing() {
    let mut screen = Screen::new(20, 5);
    screen.feed_str("\x1b[?7;1;0S\x1b[?1;2;0S");

    assert!(screen.responses().is_empty());
}
