//! The pane scrollbar's geometry across buffer and window sizes.
//!
//! The scrollbar is `winter::scrollbar`, which the painter turns into pixels
//! from fractions of the track. These drive those public fractions for a spread
//! of documents and viewports, which is the range a live pane actually spans
//! (plan Phase 6, `scrollbar_state`).

use winter::scrollbar::{MIN_THUMB, Press, Scrollbar, position, scroll_at, thumb, thumb_pixels, tick_at};

#[test]
fn the_thumb_stays_inside_the_track_for_every_size() {
    for document in [0, 1, 2, 5, 24, 80, 1000] {
        for visible in [1, 2, 5, 24, 80] {
            let scrollable = (document - visible).max(0);
            for scroll in [0, 1, scrollable / 2, scrollable] {
                let (top, height) = thumb(scroll, document, visible);
                assert!(
                    (0.0..=1.0).contains(&top),
                    "top {top} for document {document}, visible {visible}, scroll {scroll}"
                );
                assert!(height > 0.0 && height <= 1.0, "height {height}");
                assert!(
                    top + height <= 1.0 + f32::EPSILON,
                    "bottom {} for document {document}, visible {visible}, scroll {scroll}",
                    top + height
                );
            }
        }
    }
}

#[test]
fn the_thumb_bottom_is_the_live_screen() {
    for (document, visible) in [(80, 24), (1000, 40), (25, 24)] {
        let (top, height) = thumb(0, document, visible);
        assert!(
            (top + height - 1.0).abs() < 1e-6,
            "document {document}, visible {visible}: bottom {}",
            top + height
        );
    }
}

#[test]
fn scrolling_to_the_thumb_top_round_trips() {
    for (document, visible) in [(80, 24), (1000, 40), (200, 50)] {
        let scrollable = document - visible;
        for scroll in [0, 1, scrollable / 3, scrollable / 2, scrollable] {
            let (top, _) = thumb(scroll, document, visible);
            assert_eq!(
                scroll_at(top, document, visible),
                scroll,
                "document {document}, visible {visible}, scroll {scroll}"
            );
        }
    }
}

#[test]
fn an_empty_or_short_document_pins_the_thumb_to_the_whole_track() {
    assert_eq!(thumb(0, 0, 24), (0.0, 1.0));
    assert_eq!(thumb(0, 10, 24), (0.0, 1.0));
}

#[test]
fn the_pixel_thumb_is_grabbable_and_inside_the_track() {
    for track in [40.0, 120.0, 600.0] {
        for (document, visible, scroll) in [(0, 24, 0), (24, 24, 0), (200, 24, 0), (200, 24, 100), (2000, 40, 700)] {
            let (top, height) = thumb_pixels(scroll, document, visible, track);
            // The minimum keeps a short thumb grabbable, unless the whole track
            // is already shorter than it.
            assert!(
                height >= f64::from(MIN_THUMB) - 1e-6 || (height - track).abs() < 1e-6,
                "height {height}, track {track}"
            );
            assert!(height <= track + 1e-6, "height {height}, track {track}");
            assert!(top >= -1e-6, "top {top}, track {track}");
            assert!(
                top <= track - height + 1e-6,
                "top {top}, height {height}, track {track}"
            );
        }
    }
}

#[test]
fn a_press_on_the_thumb_grabs_it() {
    let mut bar = Scrollbar::default();
    let (top, height) = thumb(0, 100, 20);
    assert_eq!(bar.press(top + height / 2.0, 0, 100, 20), Press::Grab);
    assert!(bar.dragging());
    // A drag maps the pointer back to a scroll offset and can be released.
    assert!(bar.drag(top + height, 100, 20).is_some());
    bar.release();
    assert!(!bar.dragging());
    assert_eq!(bar.drag(0.5, 100, 20), None);
}

#[test]
fn a_press_on_the_track_jumps_towards_the_oldest_row() {
    let mut bar = Scrollbar::default();
    let Press::Jump(rows) = bar.press(0.0, 0, 100, 20) else {
        panic!("a press above the thumb jumps");
    };
    assert_eq!(rows, 80);
    assert!(!bar.dragging());
}

#[test]
fn a_row_maps_to_its_fraction() {
    assert_eq!(position(0, 100), 0.0);
    assert_eq!(position(50, 100), 0.5);
    assert_eq!(position(100, 100), 1.0);
    assert_eq!(position(0, 0), 0.0);
}

#[test]
fn a_tick_is_found_within_tolerance_and_the_nearest_wins() {
    assert_eq!(tick_at(&[0.1, 0.5, 0.9], 0.12, 0.05), Some(0));
    assert_eq!(tick_at(&[0.50, 0.52], 0.505, 0.05), Some(0));
    assert_eq!(tick_at(&[0.1, 0.5], 0.3, 0.05), None);
}
