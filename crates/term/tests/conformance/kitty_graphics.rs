//! The kitty graphics protocol over APC (kitty's graphics-protocol
//! specification; ADR 054, ADR 095).

use crate::support::Screen;

/// One direct-transmission APC string around `payload`.
fn transmit(control: &str, payload: &str) -> String {
    format!("\x1b_G{control};{payload}\x1b\\")
}

/// An eight-bit PNG in `color`.
fn png(width: u32, height: u32, color: png::ColorType, pixels: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(pixels).expect("png data");
    }
    bytes
}

#[test]
fn the_support_query_is_answered_with_ok_before_any_other_reply() {
    let mut screen = Screen::new(20, 5);
    // The specification's support query, with its one-pixel payload.
    screen.feed_str("\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\");
    screen.feed_str("\x1b[c");

    let responses = screen.responses();
    assert_eq!(responses.len(), 2, "{responses:?}");
    assert_eq!(responses[0], "\x1b_Gi=31;OK\x1b\\");
    assert!(
        responses[1].starts_with("\x1b[?") && responses[1].ends_with('c'),
        "{responses:?}"
    );
}

#[test]
fn a_feature_query_reports_only_the_keys_this_port_honours() {
    let mut screen = Screen::new(20, 5);
    screen.feed_str("\x1b_Ga=q,i=32,e=T,U=1,C=1\x1b\\");

    // Transmit-and-display and the cursor policy are implemented; Unicode
    // placeholders (`U=1`) are not.
    assert_eq!(screen.responses(), vec!["\x1b_Gi=32,e=T,C=1;OK\x1b\\".to_string()]);
}

#[test]
fn a_feature_query_reports_png_support() {
    let mut screen = Screen::new(20, 5);
    screen.feed_str("\x1b_Ga=q,i=34,e=T,f=100\x1b\\");

    // The reply names the format only when it is understood, which is how a
    // client negotiates PNG (the protocol has no format query).
    assert_eq!(screen.responses(), vec!["\x1b_Gi=34,e=T,f=100;OK\x1b\\".to_string()]);
}

#[test]
fn an_unimplemented_feature_query_reports_an_error() {
    let mut screen = Screen::new(20, 5);
    screen.feed_str("\x1b_Ga=q,i=33,e=f\x1b\\");

    assert_eq!(
        screen.responses(),
        vec!["\x1b_Gi=33;ENOTSUP:unsupported extension\x1b\\".to_string()]
    );
}

#[test]
fn q_2_suppresses_a_query_reply() {
    let mut screen = Screen::new(20, 5);
    screen.feed_str("\x1b_Ga=q,i=31,q=2\x1b\\");

    assert!(screen.responses().is_empty());
}

#[test]
fn a_direct_rgb_transmission_paints_the_cursor_cell() {
    let mut screen = Screen::new(20, 5);
    let payload = vt::encode(&[255, 0, 0]);
    screen.feed_str(&transmit("a=T,f=24,s=1,v=1,c=1,r=1,i=7", &payload));

    assert_eq!(screen.image_pixel(0), Some(0xFFFF_0000));
    assert_eq!(screen.image_pixel_width(0), Some(10));
    assert_eq!(screen.image_columns(0), Some((0, 1)));
    // `C=1`, and this port never moves the cursor for an image.
    assert_eq!(screen.cursor(), (0, 0));
}

#[test]
fn a_chunked_image_is_assembled_before_it_paints() {
    let mut screen = Screen::new(20, 5);
    let payload = vt::encode(&[255, 0, 0, 0, 0, 255]);
    // Two chunks, split at a base64 quantum; the continuation repeats only `m`.
    // One pixel wide and two rows, so each row carries one colour.
    screen.feed_str(&format!(
        "\x1b_Ga=T,f=24,s=1,v=2,c=1,r=2,i=8,m=1;{}\x1b\\\x1b_Gm=0;{}\x1b\\",
        &payload[..4],
        &payload[4..]
    ));

    assert_eq!(screen.image_columns(0), Some((0, 1)));
    assert_eq!(screen.image_pixel(0), Some(0xFFFF_0000));
    assert_eq!(screen.image_pixel(1), Some(0xFF00_00FF));
}

#[test]
fn a_cursor_sync_injected_inside_an_apc_does_not_cut_the_image() {
    let mut screen = Screen::new(20, 5);
    let payload = vt::encode(&[255, 0, 0]);
    // The ConPTY host flushes its output engine inside a long string and
    // inserts a cursor sync; the image must still assemble (ADR 096).
    let apc = format!(
        "\x1b_Ga=T,f=24,s=1,v=1,c=1,r=1,i=17;{}\x1b[6n\x1b[1;3H{}\x1b\\",
        &payload[..2],
        &payload[2..]
    );
    screen.feed_str(&apc);

    assert_eq!(screen.image_pixel(0), Some(0xFFFF_0000));
}

#[test]
fn a_png_transmission_paints_the_cursor_cell() {
    let mut screen = Screen::new(20, 5);
    let png = png(1, 1, png::ColorType::Rgba, &[255, 0, 0, 255]);
    // `f=100` carries no `s`/`v`: the dimensions come from the PNG.
    screen.feed_str(&transmit("a=T,f=100,c=1,r=1,i=12", &vt::encode(&png)));

    assert_eq!(screen.image_pixel(0), Some(0xFFFF_0000));
    assert_eq!(screen.image_columns(0), Some((0, 1)));
}

#[test]
fn a_compressed_png_transmission_paints_the_cursor_cell() {
    let mut screen = Screen::new(20, 5);
    let png = png(1, 1, png::ColorType::Rgba, &[0, 0, 255, 255]);
    let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&png, 6);
    // With `o=z`, `S` is the PNG stream's length.
    screen.feed_str(&transmit(
        &format!("a=T,f=100,o=z,S={},c=1,r=1,i=13", png.len()),
        &vt::encode(&compressed),
    ));

    assert_eq!(screen.image_pixel(0), Some(0xFF00_00FF));
}

#[test]
fn a_transparent_png_pixel_stays_transparent() {
    let mut screen = Screen::new(20, 5);
    let png = png(1, 1, png::ColorType::Rgba, &[0, 0, 0, 0]);
    screen.feed_str(&transmit("a=T,f=100,c=1,r=1,i=14", &vt::encode(&png)));

    assert_eq!(screen.image_pixel(0), Some(0));
}

#[test]
fn a_malformed_png_paints_nothing() {
    let mut screen = Screen::new(20, 5);
    screen.feed_str(&transmit("a=T,f=100,c=1,r=1,i=15", &vt::encode(b"not a png")));

    assert_eq!(screen.image_pixel(0), None);
}

#[test]
fn an_oversized_png_paints_nothing() {
    let mut screen = Screen::new(20, 5);
    // Header only: the dimensions are past the pixel cap, so nothing decodes.
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 5000, 5000);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let _writer = encoder.write_header().expect("png header");
    }
    screen.feed_str(&transmit("a=T,f=100,c=1,r=1,i=16", &vt::encode(&bytes)));

    assert_eq!(screen.image_pixel(0), None);
}

#[test]
fn a_delete_by_id_clears_the_placement() {
    let mut screen = Screen::new(20, 5);
    let payload = vt::encode(&[255, 0, 0]);
    screen.feed_str(&transmit("a=T,f=24,s=1,v=1,c=1,r=1,i=9", &payload));
    assert!(screen.image_pixel(0).is_some());

    screen.feed_str("\x1b_Ga=d,d=I,i=9\x1b\\");

    assert_eq!(screen.image_pixel(0), None);
}

#[test]
fn a_retransmission_of_one_id_replaces_the_previous_frame() {
    let mut screen = Screen::new(20, 5);
    let red = vt::encode(&[255, 0, 0]);
    let blue = vt::encode(&[0, 0, 255]);
    screen.feed_str(&transmit("a=T,f=24,s=1,v=1,c=1,r=1,i=10", &red));
    assert_eq!(screen.image_pixel(0), Some(0xFFFF_0000));

    screen.feed_str(&transmit("a=T,f=24,s=1,v=1,c=1,r=1,i=10", &blue));

    assert_eq!(screen.image_pixel(0), Some(0xFF00_00FF));
}

#[test]
fn a_short_payload_paints_nothing() {
    let mut screen = Screen::new(20, 5);
    screen.feed_str(&transmit("a=T,f=24,s=4,v=4,c=1,r=1,i=11", "AAAA"));

    assert_eq!(screen.image_pixel(0), None);
}
