//! The VT sequences the console host's output engine emits.
//!
//! Ported from `src/renderer/vt/VtSequences.cpp`. Upstream writes each sequence
//! straight into the pty pipe; the portable form appends to a byte buffer the
//! engine flushes as one frame.

use std::fmt::Write;

use utils::Point;

use crate::screen_info::{MouseEncoding, MouseTracking};

/// `FOREGROUND_INTENSITY`, the legacy attribute bit that selects a bright
/// rendition sequence.
const FOREGROUND_INTENSITY: u8 = 0x08;

/// Writes the engine's primitive control sequences into a byte buffer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct VtSequences {
    output: Vec<u8>,
}

impl VtSequences {
    /// Creates a writer with an empty frame.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the bytes written so far.
    pub fn as_bytes(&self) -> &[u8] {
        &self.output
    }

    /// Returns the number of bytes written.
    pub fn len(&self) -> usize {
        self.output.len()
    }

    /// Returns whether nothing has been written.
    pub fn is_empty(&self) -> bool {
        self.output.is_empty()
    }

    /// Takes the frame, leaving the writer empty.
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }

    /// Drops the frame without returning it.
    pub fn clear(&mut self) {
        self.output.clear();
    }

    /// Appends raw bytes to the frame.
    ///
    /// The engine uses this for control bytes it shares with a sequence, such
    /// as the `\r\n` that advances a line; every sequence has its own method.
    pub fn write(&mut self, text: &str) {
        self.output.extend_from_slice(text.as_bytes());
    }

    fn write_formatted(&mut self, arguments: std::fmt::Arguments<'_>) {
        // Writing into a `String` cannot fail; the `Result` is discarded.
        let mut text = String::new();
        let _ = text.write_fmt(arguments);
        self.write(&text);
    }

    /// `\x1b[?12l`: stop the cursor blinking without hiding it.
    pub fn stop_cursor_blinking(&mut self) {
        self.write("\x1b[?12l");
    }

    /// `\x1b[?12h`: start the cursor blinking.
    pub fn start_cursor_blinking(&mut self) {
        self.write("\x1b[?12h");
    }

    /// `\x1b[?25l`: hide the cursor.
    pub fn hide_cursor(&mut self) {
        self.write("\x1b[?25l");
    }

    /// `\x1b[?25h`: show the cursor.
    pub fn show_cursor(&mut self) {
        self.write("\x1b[?25h");
    }

    /// `\x1b[K`: erase from the cursor to the end of the line.
    pub fn erase_line(&mut self) {
        self.write("\x1b[K");
    }

    /// `\x1b[{chars}X`: erase `chars` cells by overwriting them with spaces.
    pub fn erase_character(&mut self, chars: i32) {
        self.write_formatted(format_args!("\x1b[{chars}X"));
    }

    /// `\x1b[{chars}C`: move the cursor right by `chars` cells.
    pub fn cursor_forward(&mut self, chars: i32) {
        self.write_formatted(format_args!("\x1b[{chars}C"));
    }

    /// `\x1b[2J`: clear the screen.
    pub fn clear_screen(&mut self) {
        self.write("\x1b[2J");
    }

    /// `\x1b[3J`: clear the scrollback.
    pub fn clear_scrollback(&mut self) {
        self.write("\x1b[3J");
    }

    /// `\x1b[L`/`\x1b[M`, or the parameterized form for more than one line.
    pub fn insert_delete_line(&mut self, lines: i32, insert: bool) {
        if lines <= 0 {
            return;
        }
        let final_byte = if insert { 'L' } else { 'M' };
        if lines == 1 {
            self.write_formatted(format_args!("\x1b[{final_byte}"));
        } else {
            self.write_formatted(format_args!("\x1b[{lines}{final_byte}"));
        }
    }

    /// `\x1b[{lines}S`: scroll the screen up by `lines`, moving the top rows
    /// into the host terminal's scrollback.
    pub fn scroll_up(&mut self, lines: i32) {
        if lines <= 0 {
            return;
        }
        self.write_formatted(format_args!("\x1b[{lines}S"));
    }

    /// `\x1b[{lines}M`: delete lines at the cursor.
    pub fn delete_line(&mut self, lines: i32) {
        self.insert_delete_line(lines, false);
    }

    /// `\x1b[{lines}L`: insert lines at the cursor.
    pub fn insert_line(&mut self, lines: i32) {
        self.insert_delete_line(lines, true);
    }

    /// `\x1b[{row};{column}H`: move to a console `(x, y)`, which is VT
    /// `(y + 1, x + 1)`.
    pub fn cursor_position(&mut self, position: Point) {
        self.write_formatted(format_args!("\x1b[{};{}H", position.y() + 1, position.x() + 1));
    }

    /// `\x1b[H`: move the cursor to the origin.
    pub fn cursor_home(&mut self) {
        self.write("\x1b[H");
    }

    /// `\x1b[m`: reset every attribute.
    pub fn set_graphics_default(&mut self) {
        self.write("\x1b[m");
    }

    /// `\x1b[{30,37,90,97}m` or `\x1b[{40,47,100,107}m` for a 16-colour index.
    ///
    /// The index is a legacy colour nibble: its intensity bit selects the
    /// bright half of the range, and its low three bits select the hue.
    pub fn set_graphics_rendition_16_color(&mut self, index: u8, foreground: bool) {
        let bright = index & FOREGROUND_INTENSITY != 0;
        let base = match (foreground, bright) {
            (true, false) => 30,
            (true, true) => 90,
            (false, false) => 40,
            (false, true) => 100,
        };
        self.write_formatted(format_args!("\x1b[{}m", base + (index & 0x07)));
    }

    /// `\x1b[38;5;{index}m` or `\x1b[48;5;{index}m` for a 256-colour index.
    pub fn set_graphics_rendition_256_color(&mut self, index: u8, foreground: bool) {
        let which = if foreground { 3 } else { 4 };
        self.write_formatted(format_args!("\x1b[{which}8;5;{index}m"));
    }

    /// `\x1b[38;2;{r};{g};{b}m` or `\x1b[48;2;{r};{g};{b}m` for an RGB colour.
    pub fn set_graphics_rendition_rgb_color(&mut self, red: u8, green: u8, blue: u8, foreground: bool) {
        let which = if foreground { 3 } else { 4 };
        self.write_formatted(format_args!("\x1b[{which}8;2;{red};{green};{blue}m"));
    }

    /// `\x1b[39m`/`\x1b[49m`: restore the default foreground or background.
    pub fn set_graphics_rendition_default_color(&mut self, foreground: bool) {
        self.write(if foreground { "\x1b[39m" } else { "\x1b[49m" });
    }

    /// `\x1b[8;{height};{width}t`: ask the terminal to resize its window.
    ///
    /// Returns `false` for a negative dimension, which upstream rejects with
    /// `E_INVALIDARG` and writes nothing.
    pub fn resize_window(&mut self, width: i32, height: i32) -> bool {
        if width < 0 || height < 0 {
            return false;
        }
        self.write_formatted(format_args!("\x1b[8;{height};{width}t"));
        true
    }

    /// `\x1b[6n`: ask the terminal to report the cursor position.
    pub fn request_cursor(&mut self) {
        self.write("\x1b[6n");
    }

    /// `\x1b]0;{title}\x07`: set the window title, ending with BEL.
    pub fn change_title(&mut self, title: &str) {
        self.write_formatted(format_args!("\x1b]0;{title}\x07"));
    }

    /// `\x1b[1m`/`\x1b[22m`: add or remove intensity.
    pub fn set_intense(&mut self, intense: bool) {
        self.write(if intense { "\x1b[1m" } else { "\x1b[22m" });
    }

    /// `\x1b[2m`/`\x1b[22m`: add or remove faintness.
    pub fn set_faint(&mut self, faint: bool) {
        self.write(if faint { "\x1b[2m" } else { "\x1b[22m" });
    }

    /// `\x1b[4m`/`\x1b[24m`: add or remove an underline.
    pub fn set_underlined(&mut self, underlined: bool) {
        self.write(if underlined { "\x1b[4m" } else { "\x1b[24m" });
    }

    /// `\x1b[21m`/`\x1b[24m`: add or remove a double underline.
    pub fn set_doubly_underlined(&mut self, underlined: bool) {
        self.write(if underlined { "\x1b[21m" } else { "\x1b[24m" });
    }

    /// `\x1b[53m`/`\x1b[55m`: add or remove an overline.
    pub fn set_overlined(&mut self, overlined: bool) {
        self.write(if overlined { "\x1b[53m" } else { "\x1b[55m" });
    }

    /// `\x1b[59m`: restore the default underline colour.
    pub fn set_underline_color_default(&mut self) {
        self.write("\x1b[59m");
    }

    /// `\x1b[58;5;{index}m`: an indexed underline colour.
    pub fn set_underline_color_indexed(&mut self, index: u8) {
        self.write_formatted(format_args!("\x1b[58;5;{index}m"));
    }

    /// `\x1b[58;2;{r};{g};{b}m`: an RGB underline colour.
    pub fn set_underline_color_rgb(&mut self, red: u8, green: u8, blue: u8) {
        self.write_formatted(format_args!("\x1b[58;2;{red};{green};{blue}m"));
    }

    /// `\x1b[3m`/`\x1b[23m`: add or remove italics.
    pub fn set_italic(&mut self, italic: bool) {
        self.write(if italic { "\x1b[3m" } else { "\x1b[23m" });
    }

    /// `\x1b[5m`/`\x1b[25m`: add or remove blinking.
    pub fn set_blinking(&mut self, blinking: bool) {
        self.write(if blinking { "\x1b[5m" } else { "\x1b[25m" });
    }

    /// `\x1b[8m`/`\x1b[28m`: hide or show the following text.
    pub fn set_invisible(&mut self, invisible: bool) {
        self.write(if invisible { "\x1b[8m" } else { "\x1b[28m" });
    }

    /// `\x1b[9m`/`\x1b[29m`: add or remove a strike-through.
    pub fn set_crossed_out(&mut self, crossed_out: bool) {
        self.write(if crossed_out { "\x1b[9m" } else { "\x1b[29m" });
    }

    /// `\x1b[7m`/`\x1b[27m`: add or remove reverse video.
    pub fn set_reverse_video(&mut self, reversed: bool) {
        self.write(if reversed { "\x1b[7m" } else { "\x1b[27m" });
    }

    /// `\x1b[?9001h`: ask the connected terminal for win32-input-mode.
    pub fn request_win32_input(&mut self) {
        self.write("\x1b[?9001h");
    }

    /// `\x1b[?1004h`: ask the connected terminal for focus events.
    pub fn request_focus_event_mode(&mut self) {
        self.write("\x1b[?1004h");
    }

    /// `\x1b[?2004h`/`\x1b[?2004l`: bracketed paste.
    pub fn set_bracketed_paste(&mut self, enabled: bool) {
        self.write(if enabled { "\x1b[?2004h" } else { "\x1b[?2004l" });
    }

    /// `\x1b[?1004h`/`\x1b[?1004l`: focus reporting.
    pub fn set_focus_event_mode(&mut self, enabled: bool) {
        self.write(if enabled { "\x1b[?1004h" } else { "\x1b[?1004l" });
    }

    /// `\x1b[?9001h`/`\x1b[?9001l`: Win32 input records.
    pub fn set_win32_input_mode(&mut self, enabled: bool) {
        self.write(if enabled { "\x1b[?9001h" } else { "\x1b[?9001l" });
    }

    /// `\x1b[?2026h`/`\x1b[?2026l`: synchronized output.
    pub fn set_synchronized_output(&mut self, enabled: bool) {
        self.write(if enabled { "\x1b[?2026h" } else { "\x1b[?2026l" });
    }

    /// The mouse tracking and encoding modes.
    ///
    /// Tracking (1000/1002/1003) and encoding (1005/1006) are each one choice,
    /// so the sequence clears all of them and then sets the active ones.
    pub fn set_mouse_modes(&mut self, tracking: MouseTracking, encoding: MouseEncoding, alternate_scroll: bool) {
        self.write("\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l");
        match tracking {
            MouseTracking::None => {}
            MouseTracking::Vt200 => self.write("\x1b[?1000h"),
            MouseTracking::Button => self.write("\x1b[?1002h"),
            MouseTracking::Any => self.write("\x1b[?1003h"),
        }
        match encoding {
            MouseEncoding::Default => {}
            MouseEncoding::Utf8 => self.write("\x1b[?1005h"),
            MouseEncoding::Sgr => self.write("\x1b[?1006h"),
        }
        self.write(if alternate_scroll { "\x1b[?1007h" } else { "\x1b[?1007l" });
    }

    /// `\x1b[={flags}u`: set the kitty keyboard protocol flags.
    pub fn set_kitty_keyboard(&mut self, flags: u8) {
        self.write_formatted(format_args!("\x1b[={flags}u"));
    }

    /// `\x1b[?1049h`/`\x1b[?1049l`: switch to the alternate or main buffer.
    pub fn switch_screen_buffer(&mut self, alternate: bool) {
        self.write(if alternate { "\x1b[?1049h" } else { "\x1b[?1049l" });
    }

    /// `\x1b]8;id=...;{uri}\x1b\\`: open a hyperlink.
    ///
    /// An auto-assigned id is prefixed with the session's process id so two
    /// sessions cannot overwrite each other; a user-supplied id is prefixed
    /// with `u-` so an application cannot override it.
    pub fn set_hyperlink(&mut self, session_id: u32, custom_id: Option<&str>, number_id: u16, uri: &str) {
        match custom_id {
            Some(custom_id) => {
                self.write_formatted(format_args!("\x1b]8;id=u-{custom_id};{uri}\x1b\\"));
            }
            None => {
                self.write_formatted(format_args!("\x1b]8;id={session_id}-{number_id};{uri}\x1b\\"));
            }
        }
    }

    /// `\x1b]8;;\x1b\\`: close a hyperlink.
    pub fn end_hyperlink(&mut self) {
        self.write("\x1b]8;;\x1b\\");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(sequence: impl FnOnce(&mut VtSequences)) -> String {
        let mut writer = VtSequences::new();
        sequence(&mut writer);
        String::from_utf8(writer.take()).expect("the sequences are UTF-8")
    }

    #[test]
    fn the_cursor_sequences_are_upstreams() {
        assert_eq!(written(|writer| writer.hide_cursor()), "\x1b[?25l");
        assert_eq!(written(|writer| writer.show_cursor()), "\x1b[?25h");
        assert_eq!(written(|writer| writer.stop_cursor_blinking()), "\x1b[?12l");
        assert_eq!(written(|writer| writer.start_cursor_blinking()), "\x1b[?12h");
    }

    #[test]
    fn cursor_positions_are_one_based() {
        assert_eq!(written(|writer| writer.cursor_position(Point::new(0, 0))), "\x1b[1;1H");
        assert_eq!(written(|writer| writer.cursor_position(Point::new(9, 4))), "\x1b[5;10H");
        assert_eq!(written(|writer| writer.cursor_home()), "\x1b[H");
    }

    #[test]
    fn erasing_uses_the_implicit_line_form_and_a_count_for_characters() {
        assert_eq!(written(|writer| writer.erase_line()), "\x1b[K");
        assert_eq!(written(|writer| writer.erase_character(3)), "\x1b[3X");
        assert_eq!(written(|writer| writer.clear_screen()), "\x1b[2J");
        assert_eq!(written(|writer| writer.clear_scrollback()), "\x1b[3J");
    }

    #[test]
    fn a_single_line_omits_the_count() {
        assert_eq!(written(|writer| writer.insert_line(1)), "\x1b[L");
        assert_eq!(written(|writer| writer.delete_line(1)), "\x1b[M");
        assert_eq!(written(|writer| writer.insert_line(4)), "\x1b[4L");
        assert_eq!(written(|writer| writer.delete_line(4)), "\x1b[4M");
        assert_eq!(written(|writer| writer.delete_line(0)), "");
    }

    #[test]
    fn the_sgr_default_sequences_are_upstreams() {
        assert_eq!(written(|writer| writer.set_graphics_default()), "\x1b[m");
        assert_eq!(
            written(|writer| writer.set_graphics_rendition_default_color(true)),
            "\x1b[39m"
        );
        assert_eq!(
            written(|writer| writer.set_graphics_rendition_default_color(false)),
            "\x1b[49m"
        );
    }

    #[test]
    fn a_16_colour_index_selects_the_half_and_the_hue() {
        assert_eq!(
            written(|writer| writer.set_graphics_rendition_16_color(0, true)),
            "\x1b[30m"
        );
        assert_eq!(
            written(|writer| writer.set_graphics_rendition_16_color(7, true)),
            "\x1b[37m"
        );
        // The intensity bit moves the foreground to the bright range.
        assert_eq!(
            written(|writer| writer.set_graphics_rendition_16_color(0x0f, true)),
            "\x1b[97m"
        );
        assert_eq!(
            written(|writer| writer.set_graphics_rendition_16_color(0x0f, false)),
            "\x1b[107m"
        );
        assert_eq!(
            written(|writer| writer.set_graphics_rendition_16_color(0, false)),
            "\x1b[40m"
        );
    }

    #[test]
    fn the_256_and_rgb_colours_use_the_extended_forms() {
        assert_eq!(
            written(|writer| writer.set_graphics_rendition_256_color(200, true)),
            "\x1b[38;5;200m"
        );
        assert_eq!(
            written(|writer| writer.set_graphics_rendition_256_color(200, false)),
            "\x1b[48;5;200m"
        );
        assert_eq!(
            written(|writer| writer.set_graphics_rendition_rgb_color(1, 2, 3, true)),
            "\x1b[38;2;1;2;3m"
        );
        assert_eq!(
            written(|writer| writer.set_graphics_rendition_rgb_color(1, 2, 3, false)),
            "\x1b[48;2;1;2;3m"
        );
    }

    #[test]
    fn the_text_style_toggles_match_their_bits() {
        let mut writer = VtSequences::new();
        writer.set_intense(true);
        writer.set_intense(false);
        writer.set_faint(true);
        writer.set_faint(false);
        writer.set_underlined(true);
        writer.set_doubly_underlined(true);
        writer.set_overlined(true);
        writer.set_italic(true);
        writer.set_blinking(true);
        writer.set_invisible(true);
        writer.set_crossed_out(true);
        writer.set_reverse_video(true);

        assert_eq!(
            String::from_utf8(writer.take()).unwrap(),
            concat!(
                "\x1b[1m", "\x1b[22m", "\x1b[2m", "\x1b[22m", "\x1b[4m", "\x1b[21m", "\x1b[53m", "\x1b[3m", "\x1b[5m",
                "\x1b[8m", "\x1b[9m", "\x1b[7m",
            )
        );
    }

    #[test]
    fn the_window_and_mode_requests_are_upstreams() {
        assert_eq!(written(|writer| writer.request_cursor()), "\x1b[6n");
        assert_eq!(
            written(|writer| {
                writer.resize_window(120, 30);
            }),
            "\x1b[8;30;120t"
        );
        assert_eq!(written(|writer| writer.request_win32_input()), "\x1b[?9001h");
        assert_eq!(written(|writer| writer.request_focus_event_mode()), "\x1b[?1004h");
        assert_eq!(written(|writer| writer.switch_screen_buffer(true)), "\x1b[?1049h");
        assert_eq!(written(|writer| writer.switch_screen_buffer(false)), "\x1b[?1049l");
    }

    #[test]
    fn a_negative_window_size_writes_nothing() {
        let mut writer = VtSequences::new();
        assert!(!writer.resize_window(-1, 30));
        assert!(writer.is_empty());
    }

    #[test]
    fn the_title_is_terminated_with_bel() {
        assert_eq!(written(|writer| writer.change_title("Winter")), "\x1b]0;Winter\x07");
    }

    #[test]
    fn hyperlinks_are_prefixed_by_their_id_kind() {
        assert_eq!(
            written(|writer| writer.set_hyperlink(1234, None, 7, "https://example.com")),
            "\x1b]8;id=1234-7;https://example.com\x1b\\"
        );
        assert_eq!(
            written(|writer| writer.set_hyperlink(1234, Some("mine"), 7, "https://example.com")),
            "\x1b]8;id=u-mine;https://example.com\x1b\\"
        );
        assert_eq!(written(|writer| writer.end_hyperlink()), "\x1b]8;;\x1b\\");
    }

    #[test]
    fn several_sequences_share_one_frame_until_it_is_taken() {
        let mut writer = VtSequences::new();
        writer.cursor_home();
        writer.erase_line();

        assert_eq!(writer.len(), 3 + 3);
        assert_eq!(writer.as_bytes(), b"\x1b[H\x1b[K");
        assert_eq!(writer.take(), b"\x1b[H\x1b[K".to_vec());
        assert!(writer.is_empty());
    }
}
