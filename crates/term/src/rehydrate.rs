//! Serialises a terminal's state into the bytes a fresh terminal can consume.
//!
//! A viewer that attaches to a terminal that is already running has missed the
//! bytes that built the screen. This module is the host's half of the "keyframe
//! plus tail" join described in `docs/tab-sharing-scope.md`: it walks the
//! adapter and the active page and emits a sequence that reconstructs them, so
//! the live stream can continue after it.
//!
//! It is a producer of VT, not a port of an upstream file, and it is behind the
//! `rehydrate` feature until the share crate consumes it.
//!
//! What it deliberately leaves out: scrollback (the visible screen is exact and
//! history starts at the join), images already transmitted, macros, soft fonts,
//! DRCS, saved cursors, custom tab stops, protected cells and marks. The scope
//! document records those as later work rather than silently losing them.

use std::fmt::Write as _;

use adapter::adapt_dispatch::ModeFlags;
use types::color_table::{CURSOR_COLOR, ColorAlias};
use types::dispatch_types::{DEC_PRIVATE_MODE, ModeParams};
use types::{ColorType, LineRendition, TextAttribute, TextColor, UnderlineStyle};

use crate::terminal::Terminal;

/// The DEC private modes and the adapter flag each one restores.
const DEC_MODES: &[(ModeParams, ModeFlags)] = &[
    (ModeParams::DecCkm, ModeFlags::DECCKM),
    (ModeParams::DecScnm, ModeFlags::SCREEN_REVERSED),
    (ModeParams::DecOm, ModeFlags::DECOM),
    (ModeParams::DecAwm, ModeFlags::DECAWM),
    (ModeParams::DecArm, ModeFlags::DECARM),
    (ModeParams::EnableDecColmSupport, ModeFlags::ALLOW_DECCOLM),
    (ModeParams::DecPccm, ModeFlags::PAGE_CURSOR_COUPLING),
    (ModeParams::DecNkm, ModeFlags::DECNKM),
    (ModeParams::DecBkm, ModeFlags::DECBKM),
    (ModeParams::DecLrmm, ModeFlags::DECLRMM),
    (ModeParams::DecSdm, ModeFlags::SIXEL_DISPLAY),
    (ModeParams::DecEcm, ModeFlags::DECECM),
    (ModeParams::Vt200MouseMode, ModeFlags::MOUSE_VT200),
    (ModeParams::ButtonEventMouseMode, ModeFlags::MOUSE_BUTTON),
    (ModeParams::AnyEventMouseMode, ModeFlags::MOUSE_ANY),
    (ModeParams::FocusEventMode, ModeFlags::FOCUS_EVENT),
    (ModeParams::Utf8ExtendedMode, ModeFlags::MOUSE_UTF8),
    (ModeParams::SgrExtendedMode, ModeFlags::MOUSE_SGR),
    (ModeParams::AlternateScroll, ModeFlags::ALTERNATE_SCROLL),
    (ModeParams::BracketedPasteMode, ModeFlags::BRACKETED_PASTE),
    (ModeParams::SynchronizedOutput, ModeFlags::SYNCHRONIZED_OUTPUT),
    (ModeParams::Win32InputMode, ModeFlags::WIN32_INPUT),
];

/// The ANSI modes and the flag each restores.
const ANSI_MODES: &[(ModeParams, ModeFlags)] = &[(ModeParams::Irm, ModeFlags::IRM), (ModeParams::Lnm, ModeFlags::LNM)];

/// One run of cells that share an attribute.
struct RunState {
    column: i32,
    attribute: TextAttribute,
    text: String,
    hyperlink: Option<String>,
}

/// One row of the visible screen.
struct RowState {
    rendition: LineRendition,
    runs: Vec<RunState>,
}

/// Everything the keyframe needs, read out of the terminal before emitting.
struct State {
    width: i32,
    height: i32,
    alternate: bool,
    cursor_style: u8,
    kitty_flags: u8,
    send_c1: bool,
    vertical_margins: (i32, i32),
    horizontal_margins: (i32, i32),
    modes: Vec<(ModeParams, bool)>,
    colors: Vec<(usize, (u8, u8, u8))>,
    default_foreground: Option<(u8, u8, u8)>,
    default_background: Option<(u8, u8, u8)>,
    cursor_color: Option<(u8, u8, u8)>,
    charsets: [(u8, usize); 4],
    left_set: usize,
    right_set: usize,
    title: Option<String>,
    pen: TextAttribute,
    pen_hyperlink: Option<String>,
    cursor: (i32, i32, bool, bool),
    rows: Vec<RowState>,
}

/// Emits a keyframe that reconstructs `terminal`'s visible state.
///
/// The caller feeds the result to a fresh terminal of the same size, then
/// resumes with the bytes produced after the keyframe. It must only be called
/// when [`Terminal::is_at_boundary`] is true, so the tail resumes between
/// sequences.
pub fn keyframe(terminal: &mut Terminal) -> Vec<u8> {
    emit(&collect(terminal)).into_bytes()
}

/// Reads the terminal's state without changing it.
fn collect(terminal: &mut Terminal) -> State {
    let (width, height) = terminal.screen_size();

    let (
        alternate,
        cursor_style,
        kitty_flags,
        send_c1,
        vertical_margins,
        horizontal_margins,
        modes,
        colors,
        default_foreground,
        default_background,
        cursor_color,
        charsets,
        left_set,
        right_set,
        title,
    ) = {
        let dispatch = terminal.dispatch();

        let table_handle = dispatch.color_table();
        let table = table_handle.lock().unwrap_or_else(|error| error.into_inner());
        let resolve = |index: usize| -> Option<(u8, u8, u8)> {
            table.get(index).map(|color| rgb(color.get_color(&table, index, false)))
        };
        let colors: Vec<(usize, (u8, u8, u8))> = (0..256)
            .filter_map(|index| resolve(index).map(|rgb| (index, rgb)))
            .collect();
        let default_foreground = resolve(table.alias_index(ColorAlias::DefaultForeground));
        let default_background = resolve(table.alias_index(ColorAlias::DefaultBackground));
        let cursor_color = resolve(CURSOR_COLOR);
        drop(table);

        let output = dispatch.term_output();
        let mut charsets = [(b'B', 94usize); 4];
        for (gset, slot) in charsets.iter_mut().enumerate() {
            let id = output.get_charset_id(gset);
            let byte = if id.is_empty() { b'B' } else { id.byte_at(0) };
            *slot = (byte, output.get_charset_size(gset));
        }
        let left_set = output.get_left_set_number();
        let right_set = output.get_right_set_number();
        drop(output);

        let modes: Vec<(ModeParams, bool)> = DEC_MODES
            .iter()
            .chain(ANSI_MODES.iter())
            .map(|(mode, flag)| (*mode, dispatch.mode_is_set(*flag)))
            .collect();

        (
            dispatch.is_alternate_buffer_active(),
            dispatch.cursor_style() as u8,
            dispatch.kitty_keyboard_flags(),
            dispatch.mode_is_set(ModeFlags::SEND_C1),
            dispatch.vertical_margins(),
            dispatch.horizontal_margins(),
            modes,
            colors,
            default_foreground,
            default_background,
            cursor_color,
            charsets,
            left_set,
            right_set,
            dispatch.window_title().map(str::to_string),
        )
    };

    let (pen, pen_hyperlink, cursor, rows) = {
        let page = terminal.page_manager_mut().active_page();
        let pen = page.attributes();
        let buffer = page.buffer();
        let buffer = buffer.read().unwrap_or_else(|error| error.into_inner());

        let cursor = {
            let cursor = buffer.cursor();
            let (row, column) = cursor.position();
            (row, column, cursor.is_visible(), cursor.is_blinking())
        };

        let pen_hyperlink = if pen.get_hyperlink_id() == 0 {
            None
        } else {
            buffer.get_hyperlink_uri(pen.get_hyperlink_id()).map(str::to_string)
        };

        let mut rows = Vec::with_capacity(height.max(0) as usize);
        for row in 0..height {
            let rendition = buffer.get_line_rendition(row);
            let mut runs = Vec::new();
            if let Some(buffer_row) = buffer.get_row_at_screen_line(row) {
                let mut column = 0;
                for (attribute, count) in buffer_row.attribute_runs(0, width) {
                    let text = buffer_row.get_text_range(column, column + count);
                    let hyperlink = if attribute.get_hyperlink_id() == 0 {
                        None
                    } else {
                        buffer
                            .get_hyperlink_uri(attribute.get_hyperlink_id())
                            .map(str::to_string)
                    };
                    runs.push(RunState {
                        column,
                        attribute,
                        text,
                        hyperlink,
                    });
                    column += count;
                }
            }
            rows.push(RowState { rendition, runs });
        }

        (pen, pen_hyperlink, cursor, rows)
    };

    State {
        width,
        height,
        alternate,
        cursor_style,
        kitty_flags,
        send_c1,
        vertical_margins,
        horizontal_margins,
        modes,
        colors,
        default_foreground,
        default_background,
        cursor_color,
        charsets,
        left_set,
        right_set,
        title,
        pen,
        pen_hyperlink,
        cursor,
        rows,
    }
}

/// Writes the sequence.
fn emit(state: &State) -> String {
    let mut out = String::new();

    // A known, blank canvas. RIS resets modes, charsets and the colour table;
    // the explicit erase also clears a target that was not fresh.
    out.push_str("\x1bc");
    // Batch the whole keyframe if the viewer honours synchronized output.
    out.push_str("\x1b[?2026h");
    // Safe drawing state: absolute addressing, no wrap, no insert, no margins.
    out.push_str("\x1b[?6l\x1b[?7l\x1b[4l\x1b[?69l");
    // RIS does not move the page manager off the alternate buffer.
    out.push_str("\x1b[?1049l");
    out.push_str("\x1b[0m\x1b[2J\x1b[3J\x1b[H");
    if state.alternate {
        out.push_str("\x1b[?1049h");
        out.push_str("\x1b[0m\x1b[2J\x1b[3J\x1b[H");
    }

    // The text below is UTF-8; GL and GR must translate as ASCII while it is
    // drawn, or a program's line-drawing set would consume the continuation
    // bytes. They are restored after the screen.
    out.push_str("\x1b(B\x1b)B\x1b*B\x1b+B\x0f\x1b~");

    push_colors(&mut out, state);
    push_rows(&mut out, state);

    // The pen the tail continues with.
    push_sgr(&mut out, &state.pen);
    push_hyperlink(&mut out, state.pen_hyperlink.as_deref());

    // The real designations and shifts, for the bytes after the keyframe.
    push_charsets(&mut out, &state.charsets);
    push_shifts(&mut out, state.left_set, state.right_set);

    push_margins_and_cursor(&mut out, state);
    push_modes(&mut out, state);

    if state.kitty_flags != 0 {
        let _ = write!(out, "\x1b[={};1u", state.kitty_flags);
    }
    // The cursor's blink is a mode, its visibility another, its shape DECSCUSR.
    let _ = write!(out, "\x1b[{} q", state.cursor_style);
    out.push_str(if state.cursor.2 { "\x1b[?25h" } else { "\x1b[?25l" });
    out.push_str(if state.cursor.3 { "\x1b[?12h" } else { "\x1b[?12l" });

    if let Some(title) = &state.title {
        out.push_str("\x1b]2;");
        push_text(&mut out, title);
        out.push_str("\x1b\\");
    }

    // Leave synchronized output as the program had it; if it was on, the tail
    // ends the block in the program's own time.
    let synchronized = state
        .modes
        .iter()
        .any(|(mode, enabled)| *mode == ModeParams::SynchronizedOutput && *enabled);
    out.push_str(if synchronized { "\x1b[?2026h" } else { "\x1b[?2026l" });

    out
}

/// The palette and the xterm default colours.
fn push_colors(out: &mut String, state: &State) {
    for (index, (red, green, blue)) in &state.colors {
        let _ = write!(out, "\x1b]4;{};rgb:{:02x}/{:02x}/{:02x}\x1b\\", index, red, green, blue);
    }
    for (resource, color) in [
        (10, state.default_foreground),
        (11, state.default_background),
        (12, state.cursor_color),
    ] {
        if let Some((red, green, blue)) = color {
            let _ = write!(
                out,
                "\x1b]{};rgb:{:02x}/{:02x}/{:02x}\x1b\\",
                resource, red, green, blue
            );
        }
    }
}

/// The screen, one row at a time.
fn push_rows(out: &mut String, state: &State) {
    for (row, row_state) in state.rows.iter().enumerate() {
        let row = row as i32;
        if row_state.rendition != LineRendition::SingleWidth {
            push_cup(out, row, 0);
            out.push_str(match row_state.rendition {
                LineRendition::DoubleHeightTop => "\x1b#3",
                LineRendition::DoubleHeightBottom => "\x1b#4",
                LineRendition::DoubleWidth => "\x1b#6",
                LineRendition::SingleWidth => "\x1b#5",
            });
        }

        for run in &row_state.runs {
            // An untouched gap needs no bytes; the screen was just erased.
            if run.attribute == TextAttribute::new() && run.text.chars().all(|ch| ch == ' ') {
                continue;
            }
            push_cup(out, row, run.column);
            push_sgr(out, &run.attribute);
            push_hyperlink(out, run.hyperlink.as_deref());
            push_text(out, &run.text);
        }
    }
}

/// The margins, origin mode and the cursor.
fn push_margins_and_cursor(out: &mut String, state: &State) {
    let (top, _) = effective(state.vertical_margins, state.height);
    let (left, _) = effective(state.horizontal_margins, state.width);

    let vertical_set = state.vertical_margins.0 < state.vertical_margins.1 && state.vertical_margins.1 < state.height;
    let horizontal_set =
        state.horizontal_margins.0 < state.horizontal_margins.1 && state.horizontal_margins.1 < state.width;

    if horizontal_set {
        out.push_str("\x1b[?69h");
        let _ = write!(
            out,
            "\x1b[{};{}s",
            state.horizontal_margins.0 + 1,
            state.horizontal_margins.1 + 1
        );
    }
    if vertical_set {
        let _ = write!(
            out,
            "\x1b[{};{}r",
            state.vertical_margins.0 + 1,
            state.vertical_margins.1 + 1
        );
    }

    let origin = state
        .modes
        .iter()
        .any(|(mode, enabled)| *mode == ModeParams::DecOm && *enabled);
    out.push_str(if origin { "\x1b[?6h" } else { "\x1b[?6l" });

    let (row, column) = (state.cursor.0, state.cursor.1);
    let cup_row = if origin { row - top + 1 } else { row + 1 };
    let cup_column = if origin { column - left + 1 } else { column + 1 };
    let _ = write!(out, "\x1b[{};{}H", cup_row.max(1), cup_column.max(1));
}

/// Every mode except the three handled with the cursor.
fn push_modes(out: &mut String, state: &State) {
    for (mode, enabled) in &state.modes {
        if matches!(
            mode,
            ModeParams::DecOm | ModeParams::DecLrmm | ModeParams::SynchronizedOutput
        ) {
            continue;
        }
        let number = mode.param_number();
        let private = mode.raw() & DEC_PRIVATE_MODE != 0;
        let _ = write!(
            out,
            "\x1b[{}{}{}",
            if private { "?" } else { "" },
            number,
            if *enabled { 'h' } else { 'l' }
        );
    }

    // DECLRMM was emitted with the margins when it had any; otherwise it is
    // just a mode.
    let horizontal_set =
        state.horizontal_margins.0 < state.horizontal_margins.1 && state.horizontal_margins.1 < state.width;
    if !horizontal_set {
        let lrmm = state
            .modes
            .iter()
            .any(|(mode, enabled)| *mode == ModeParams::DecLrmm && *enabled);
        out.push_str(if lrmm { "\x1b[?69h" } else { "\x1b[?69l" });
    }

    // S8C1T is an escape, not a mode number.
    out.push_str(if state.send_c1 { "\x1b G" } else { "\x1b F" });
}

/// The 94- and 96-character set designations.
fn push_charsets(out: &mut String, charsets: &[(u8, usize); 4]) {
    const NINETY_FOUR: [u8; 4] = *b"()*+";
    // The parser has no G0 form for a 96-character set.
    const NINETY_SIX: [u8; 4] = *b"\0-./";

    for (gset, (byte, size)) in charsets.iter().enumerate() {
        let prefix = if *size == 96 {
            if gset == 0 {
                continue;
            }
            NINETY_SIX[gset]
        } else {
            NINETY_FOUR[gset]
        };
        out.push('\x1b');
        out.push(prefix as char);
        out.push(*byte as char);
    }
}

/// The GL and GR sets the next character uses.
fn push_shifts(out: &mut String, left: usize, right: usize) {
    out.push_str(match left {
        1 => "\x0e",  // SO: G1
        2 => "\x1bn", // LS2: G2
        3 => "\x1bo", // LS3: G3
        _ => "\x0f",  // SI: G0
    });
    out.push_str(match right {
        1 => "\x1b~", // LS1R: G1
        2 => "\x1b}", // LS2R: G2
        3 => "\x1b|", // LS3R: G3
        _ => "",
    });
}

/// The effective margins: an unset or out-of-range pair means the full page.
fn effective(margins: (i32, i32), size: i32) -> (i32, i32) {
    let last = (size - 1).max(0);
    if margins.0 < margins.1 && margins.1 <= last {
        margins
    } else {
        (0, last)
    }
}

/// Moves the cursor to a zero-based cell.
fn push_cup(out: &mut String, row: i32, column: i32) {
    let _ = write!(out, "\x1b[{};{}H", row + 1, column + 1);
}

/// Resets then applies every rendition the cells can carry.
fn push_sgr(out: &mut String, attribute: &TextAttribute) {
    let mut parts = vec!["0".to_string()];

    if attribute.is_intense() {
        parts.push("1".into());
    }
    if attribute.is_faint() {
        parts.push("2".into());
    }
    if attribute.is_italic() {
        parts.push("3".into());
    }
    match attribute.get_underline_style() {
        UnderlineStyle::NoUnderline => {}
        UnderlineStyle::SinglyUnderlined => parts.push("4".into()),
        UnderlineStyle::DoublyUnderlined => parts.push("4:2".into()),
        UnderlineStyle::CurlyUnderlined => parts.push("4:3".into()),
        UnderlineStyle::DottedUnderlined => parts.push("4:4".into()),
        UnderlineStyle::DashedUnderlined => parts.push("4:5".into()),
    }
    if attribute.is_blinking() {
        parts.push("5".into());
    }
    if attribute.is_reverse_video() {
        parts.push("7".into());
    }
    if attribute.is_invisible() {
        parts.push("8".into());
    }
    if attribute.is_crossed_out() {
        parts.push("9".into());
    }
    // Overline shares the top-gridline bit (TextAttribute::SetOverlined).
    if attribute.is_top_horizontal_displayed() {
        parts.push("53".into());
    }

    push_color(&mut parts, 30, 90, attribute.get_foreground());
    push_color(&mut parts, 40, 100, attribute.get_background());
    push_underline_color(&mut parts, attribute.get_underline_color());

    out.push_str("\x1b[");
    out.push_str(&parts.join(";"));
    out.push('m');
}

/// One foreground or background colour.
fn push_color(parts: &mut Vec<String>, base: u8, bright: u8, color: TextColor) {
    match color.get_type() {
        ColorType::Default => parts.push((base + 9).to_string()),
        ColorType::Index16(index) => {
            let value = if index < 8 { base + index } else { bright + (index - 8) };
            parts.push(value.to_string());
        }
        ColorType::Index256(index) => parts.push(format!("{}:5:{}", base + 8, index)),
        ColorType::Rgb { r, g, b } => parts.push(format!("{}:2::{}:{}:{}", base + 8, r, g, b)),
    }
}

/// The underline colour, which only 256-colour and RGB forms have.
fn push_underline_color(parts: &mut Vec<String>, color: TextColor) {
    match color.get_type() {
        ColorType::Default => {}
        ColorType::Index16(index) | ColorType::Index256(index) => parts.push(format!("58:5:{}", index)),
        ColorType::Rgb { r, g, b } => parts.push(format!("58:2::{}:{}:{}", r, g, b)),
    }
}

/// Opens or closes an `OSC 8` hyperlink.
fn push_hyperlink(out: &mut String, uri: Option<&str>) {
    match uri {
        Some(uri) => {
            out.push_str("\x1b]8;;");
            push_text(out, uri);
            out.push_str("\x1b\\");
        }
        None => out.push_str("\x1b]8;;\x1b\\"),
    }
}

/// Copies text, replacing anything a parser would treat as a control.
fn push_text(out: &mut String, text: &str) {
    for character in text.chars() {
        if character.is_control() {
            out.push('\u{fffd}');
        } else {
            out.push(character);
        }
    }
}

/// A `COLORREF` (`0x00BBGGRR`) as components.
fn rgb(color: u32) -> (u8, u8, u8) {
    (color as u8, (color >> 8) as u8, (color >> 16) as u8)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn fresh(width: i32, height: i32) -> Terminal {
        let mut terminal = Terminal::new();
        terminal.resize(width, height);
        terminal
    }

    fn round_trip(source: &mut Terminal, width: i32, height: i32) -> Terminal {
        assert!(source.is_at_boundary(), "a keyframe starts between sequences");
        let bytes = keyframe(source);
        let mut target = fresh(width, height);
        target.process_bytes(&bytes);
        target
    }

    fn lines(terminal: &mut Terminal) -> Vec<String> {
        let (width, height) = terminal.screen_size();
        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap_or_else(|error| error.into_inner());
        (0..height)
            .map(|row| {
                buffer
                    .get_row_at_screen_line(row)
                    .map_or_else(String::new, |row| row.get_text_range(0, width))
            })
            .collect()
    }

    fn attributes(terminal: &mut Terminal) -> Vec<Vec<TextAttribute>> {
        let (width, height) = terminal.screen_size();
        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap_or_else(|error| error.into_inner());
        (0..height)
            .map(|row| {
                (0..width)
                    .map(|column| {
                        buffer
                            .get_row_at_screen_line(row)
                            .map_or_else(TextAttribute::new, |row| row.get_attr_by_column(column))
                    })
                    .collect()
            })
            .collect()
    }

    fn hyperlinks(terminal: &mut Terminal) -> Vec<Vec<Option<String>>> {
        let (width, height) = terminal.screen_size();
        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap_or_else(|error| error.into_inner());
        (0..height)
            .map(|row| {
                (0..width)
                    .map(|column| {
                        let id = buffer
                            .get_row_at_screen_line(row)?
                            .get_attr_by_column(column)
                            .get_hyperlink_id();
                        if id == 0 {
                            None
                        } else {
                            buffer.get_hyperlink_uri(id).map(str::to_string)
                        }
                    })
                    .collect()
            })
            .collect()
    }

    fn renditions(terminal: &mut Terminal) -> Vec<LineRendition> {
        let height = terminal.screen_size().1;
        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap_or_else(|error| error.into_inner());
        (0..height).map(|row| buffer.get_line_rendition(row)).collect()
    }

    fn cursor(terminal: &mut Terminal) -> (i32, i32, bool, bool) {
        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap_or_else(|error| error.into_inner());
        let cursor = buffer.cursor();
        let (row, column) = cursor.position();
        (row, column, cursor.is_visible(), cursor.is_blinking())
    }

    fn pen(terminal: &mut Terminal) -> TextAttribute {
        terminal.page_manager_mut().active_page().attributes()
    }

    fn mode_is(terminal: &Terminal, target: ModeParams) -> bool {
        DEC_MODES
            .iter()
            .chain(ANSI_MODES.iter())
            .find(|(mode, _)| *mode == target)
            .is_some_and(|(_, flag)| terminal.dispatch().mode_is_set(*flag))
    }

    fn palette(terminal: &Terminal) -> Vec<Option<TextColor>> {
        let handle = terminal.dispatch().color_table();
        let table = handle.lock().unwrap_or_else(|error| error.into_inner());
        (0..256).map(|index| table.get(index)).collect()
    }

    fn alias(terminal: &Terminal, alias: ColorAlias) -> Option<TextColor> {
        let handle = terminal.dispatch().color_table();
        let table = handle.lock().unwrap_or_else(|error| error.into_inner());
        table.get(table.alias_index(alias))
    }

    fn special(terminal: &Terminal, index: usize) -> Option<TextColor> {
        let handle = terminal.dispatch().color_table();
        let table = handle.lock().unwrap_or_else(|error| error.into_inner());
        table.get(index)
    }

    fn assert_same_screen(source: &mut Terminal, target: &mut Terminal) {
        assert_eq!(lines(source), lines(target), "text");
        assert_eq!(attributes(source), attributes(target), "attributes");
        assert_eq!(pen(source), pen(target), "pen");
        assert_eq!(cursor(source), cursor(target), "cursor");
        assert_eq!(renditions(source), renditions(target), "line renditions");
    }

    #[test]
    fn a_blank_screen_round_trips() {
        let (width, height) = (10, 3);
        let mut source = fresh(width, height);
        let mut target = round_trip(&mut source, width, height);

        assert_same_screen(&mut source, &mut target);
        assert_eq!(source.dispatch().cursor_style(), target.dispatch().cursor_style());
    }

    #[test]
    fn styled_runs_round_trip() {
        let (width, height) = (20, 3);
        let mut source = fresh(width, height);
        source.process_str("\x1b[1;3;4;38:2::10:20:30;48:5:200mStyled\x1b[0m plain \x1b[4:3;58:5:99;9;7mcurly\x1b[0m");

        let mut target = round_trip(&mut source, width, height);
        assert_same_screen(&mut source, &mut target);
    }

    #[test]
    fn wide_and_combining_cells_round_trip() {
        let (width, height) = (12, 3);
        let mut source = fresh(width, height);
        source.process_str("a漢b\x1b[2;1He\u{301}x");

        let mut target = round_trip(&mut source, width, height);
        assert_same_screen(&mut source, &mut target);
    }

    #[test]
    fn cursor_and_modes_round_trip() {
        let (width, height) = (12, 4);
        let mut source = fresh(width, height);
        source.process_str("\x1b[?7l\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[?25l\x1b[=5u\x1b[2;3H");

        let mut target = round_trip(&mut source, width, height);
        assert_same_screen(&mut source, &mut target);

        for (mode, _) in DEC_MODES.iter().chain(ANSI_MODES.iter()) {
            assert_eq!(mode_is(&source, *mode), mode_is(&target, *mode), "{mode:?}");
        }
        assert_eq!(
            source.dispatch().kitty_keyboard_flags(),
            target.dispatch().kitty_keyboard_flags()
        );
        assert_eq!(source.dispatch().cursor_style(), target.dispatch().cursor_style());
    }

    #[test]
    fn margins_and_origin_round_trip() {
        let (width, height) = (10, 6);
        let mut source = fresh(width, height);
        source.process_str("\x1b[2;4r\x1b[?6h\x1b[3;2H");

        let mut target = round_trip(&mut source, width, height);
        assert_same_screen(&mut source, &mut target);
        assert_eq!(
            source.dispatch().vertical_margins(),
            target.dispatch().vertical_margins()
        );
        assert!(mode_is(&target, ModeParams::DecOm));
    }

    #[test]
    fn horizontal_margins_round_trip() {
        let (width, height) = (10, 4);
        let mut source = fresh(width, height);
        source.process_str("\x1b[?69h\x1b[3;7s");

        let target = round_trip(&mut source, width, height);
        assert_eq!(
            source.dispatch().horizontal_margins(),
            target.dispatch().horizontal_margins()
        );
        assert!(mode_is(&target, ModeParams::DecLrmm));
    }

    #[test]
    fn the_alternate_screen_round_trips() {
        let (width, height) = (12, 3);
        let mut source = fresh(width, height);
        source.process_str("\x1b[?1049hALT\x1b[2;1Hsecond");

        let mut target = round_trip(&mut source, width, height);
        assert!(target.dispatch().is_alternate_buffer_active());
        assert_same_screen(&mut source, &mut target);
    }

    #[test]
    fn title_colours_and_cursor_colour_round_trip() {
        let (width, height) = (10, 3);
        let mut source = fresh(width, height);
        source.process_str("\x1b]2;hello\x1b\\");
        source.process_str("\x1b]4;1;rgb:12/34/56\x07");
        source.process_str("\x1b]10;rgb:aa/bb/cc\x1b\\");
        source.process_str("\x1b]11;rgb:01/02/03\x07");
        source.process_str("\x1b]12;rgb:04/05/06\x07");

        let target = round_trip(&mut source, width, height);
        assert_eq!(source.window_title(), target.window_title());
        assert_eq!(palette(&source), palette(&target));
        assert_eq!(
            alias(&source, ColorAlias::DefaultForeground),
            alias(&target, ColorAlias::DefaultForeground)
        );
        assert_eq!(
            alias(&source, ColorAlias::DefaultBackground),
            alias(&target, ColorAlias::DefaultBackground)
        );
        assert_eq!(special(&source, CURSOR_COLOR), special(&target, CURSOR_COLOR));
    }

    #[test]
    fn hyperlinks_round_trip() {
        let (width, height) = (20, 3);
        let mut source = fresh(width, height);
        source.process_str("\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\ plain");

        let mut target = round_trip(&mut source, width, height);
        assert_eq!(hyperlinks(&mut source), hyperlinks(&mut target));
    }

    #[test]
    fn line_renditions_round_trip() {
        let (width, height) = (10, 3);
        let mut source = fresh(width, height);
        source.process_str("\x1b[1;1H\x1b#6WIDE\x1b[2;1H\x1b#3TOP");

        let mut target = round_trip(&mut source, width, height);
        assert_eq!(renditions(&mut source), renditions(&mut target));
        assert_eq!(
            renditions(&mut target),
            vec![
                LineRendition::DoubleWidth,
                LineRendition::DoubleHeightTop,
                LineRendition::SingleWidth
            ]
        );
    }

    #[test]
    fn a_broad_mode_set_round_trips() {
        let (width, height) = (20, 5);
        let mut source = fresh(width, height);
        // Reverse screen, erase-colour, focus, Win32 input, cursor keys,
        // keypad, backarrow, auto-repeat off, DECCOLM permission, kitty flags
        // and S8C1T. Autowrap, insert and origin are covered elsewhere.
        source.process_str(
            "\x1b[?5h\x1b[?117h\x1b[?1004h\x1b[?9001h\x1b[?1h\x1b[?66h\x1b[?67h\x1b[?8l\x1b[?40h\x1b[=7u\x1b G",
        );

        let target = round_trip(&mut source, width, height);
        for (mode, _) in DEC_MODES.iter().chain(ANSI_MODES.iter()) {
            assert_eq!(mode_is(&source, *mode), mode_is(&target, *mode), "{mode:?}");
        }
        assert_eq!(
            source.dispatch().mode_is_set(ModeFlags::SEND_C1),
            target.dispatch().mode_is_set(ModeFlags::SEND_C1)
        );
        assert_eq!(
            source.dispatch().kitty_keyboard_flags(),
            target.dispatch().kitty_keyboard_flags()
        );
    }

    #[test]
    fn a_designated_charset_survives_for_the_tail() {
        let (width, height) = (10, 3);
        let mut source = fresh(width, height);
        // G0 is DEC Special Graphics; `l` draws a corner and `q` a horizontal
        // line. The keyframe must restore the designation, not only the cells.
        source.process_str("\x1b(0l");

        let mut target = round_trip(&mut source, width, height);
        source.process_str("q");
        target.process_str("q");

        assert_same_screen(&mut source, &mut target);
    }

    #[test]
    fn the_boundary_check_rejects_partial_sequences_and_characters() {
        let mut terminal = fresh(10, 3);

        terminal.process_str("\x1b[1");
        assert!(!terminal.is_at_boundary(), "mid-CSI");
        terminal.process_str("m");
        assert!(terminal.is_at_boundary(), "after the final byte");

        terminal.process_bytes(&[0xE2]);
        assert!(!terminal.is_at_boundary(), "a partial UTF-8 sequence");
        terminal.process_bytes(&[0x82, 0xAC]);
        assert!(terminal.is_at_boundary(), "the sequence completed");

        terminal.process_str("\x1b]0;partial");
        assert!(!terminal.is_at_boundary(), "inside an OSC string");
        terminal.process_str("\x1b\\");
        assert!(terminal.is_at_boundary(), "the string ended");

        // A single shift is pending until the character it prefixes arrives.
        terminal.process_str("\x1bN");
        assert!(!terminal.is_at_boundary(), "a pending single shift");
        terminal.process_str("A");
        assert!(terminal.is_at_boundary(), "the shift was consumed");
    }

    proptest! {
        #[test]
        fn a_random_ascii_screen_round_trips(text in "[ -~]{0,60}") {
            let (width, height) = (12, 4);
            let mut source = fresh(width, height);
            source.process_str(&text);
            let mut target = round_trip(&mut source, width, height);
            prop_assert_eq!(lines(&mut source), lines(&mut target));
            prop_assert_eq!(cursor(&mut source), cursor(&mut target));
        }
    }
}
