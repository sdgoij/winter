//! `Terminal` — the parser, engine and adapter behind one object.
//!
//! An application feeds bytes with [`Terminal::process_bytes`] and reads the
//! host-facing queues with the `take_*` methods. `Terminal` owns no I/O: a pty
//! writer, a window and a renderer are the caller's.

use adapter::adapt_dispatch::ModeFlags;
use adapter::term_dispatch::OptionalFeature;
use adapter::{AdaptDispatch, ITermDispatch, PageManager};
use types::VTInt;
use vt::{ParserMode, StateMachine, VtState};

use crate::input::{Key, KeyEvent, MouseEvent, TerminalInput};
use crate::output_engine::OutputStateMachineEngine;

/// A terminal: the VT parser driving an `ITermDispatch`.
pub struct Terminal {
    state: StateMachine<OutputStateMachineEngine<AdaptDispatch>>,
    input: TerminalInput,
    /// Whether the window has focus, as `Terminal::FocusChanged` tracks it.
    focused: bool,
    /// Upstream's `_altGrAliasing`, set from the profile (default on).
    alt_gr_aliasing: bool,
}

impl Terminal {
    /// Creates a terminal with a fresh adapter.
    pub fn new() -> Self {
        Self::with_dispatch(AdaptDispatch::new())
    }

    /// Creates a terminal around an existing adapter.
    pub fn with_dispatch(dispatch: AdaptDispatch) -> Self {
        Self {
            state: StateMachine::new(OutputStateMachineEngine::new(dispatch)),
            input: TerminalInput::new(),
            focused: false,
            alt_gr_aliasing: true,
        }
    }

    /// Translates a key event into the bytes to write to the pty.
    ///
    /// The input modes come from the adapter, which is their one home
    /// (ADR 009). `None` means the key has no VT encoding and the host may
    /// handle it itself.
    pub fn handle_key(&mut self, event: &KeyEvent) -> Option<String> {
        let modes = self.dispatch().input_modes();

        // Upstream's `autoMarkPrompts`: Enter submits a command line, so the
        // line becomes a prompt tick even when the shell sends no
        // shell-integration mark of its own (ADR 059). A full-screen program
        // owns the alternate buffer and marks nothing.
        if event.pressed && matches!(event.key, Key::Enter | Key::NumpadEnter) && !modes.in_alternate_buffer {
            self.dispatch_mut().mark_prompt();
        }

        // Upstream's `_altGrAliasing` (GH#5525, GH#6211): with the setting
        // off, Ctrl+Alt is a chord and not an AltGr layer, so the translated
        // character is discarded and the layout's base key wins.
        if !self.alt_gr_aliasing && event.modifiers.alt() && event.modifiers.ctrl() && !event.modifiers.is_alt_gr() {
            let suppressed = KeyEvent {
                codepoint: None,
                ..*event
            };
            return self.input.handle_key(&suppressed, &modes);
        }

        self.input.handle_key(event, &modes)
    }

    /// Sets whether Ctrl+Alt without a reported AltGr state is treated as an
    /// AltGr layer.
    ///
    /// Upstream takes this from the profile's `altGrAliasing`, which defaults
    /// to on. The setting is here, on the object that consumes it, until the
    /// settings model arrives.
    pub fn set_alt_gr_aliasing(&mut self, enabled: bool) {
        self.alt_gr_aliasing = enabled;
    }

    /// Enables the adapter's optional VT features.
    ///
    /// Upstream gates the families whose output leaves the terminal — desktop
    /// notifications and clipboard writes — behind profile settings; the
    /// application names the ones it provides.
    pub fn set_optional_features(&mut self, features: std::collections::HashSet<OptionalFeature>) {
        self.dispatch_mut().set_optional_features(features);
    }

    /// Tells the terminal whether the host paints the images the kitty graphics
    /// protocol carries.
    ///
    /// A host with no renderer turns this off, so the protocol is ignored
    /// entirely — including its capability query — and a client falls back to
    /// characters (ADR 095).
    pub fn set_graphics_supported(&mut self, supported: bool) {
        self.dispatch_mut().set_graphics_supported(supported);
    }

    /// Translates a mouse event into the bytes to write to the pty.
    ///
    /// `Some("")` means the event was consumed without producing bytes, as a
    /// partly accumulated wheel turn is.
    ///
    /// The position is clamped into the viewport first, as upstream's
    /// `SendMouseEvent` does (GH#6401): a drag that leaves the buffer still
    /// reports a cell instead of being dropped.
    pub fn handle_mouse(&mut self, event: &MouseEvent) -> Option<String> {
        let modes = self.dispatch().input_modes();
        let (width, height) = self.screen_size();
        let last_column = width.max(1) - 1;
        let last_row = height.max(1) - 1;
        let clamped = MouseEvent {
            position: (
                event.position.0.clamp(0, last_column),
                event.position.1.clamp(0, last_row),
            ),
            ..*event
        };
        self.input.handle_mouse(&clamped, &modes)
    }

    /// Returns whether an application asked for mouse tracking.
    ///
    /// The window uses this to decide whether a click belongs to the
    /// application (and Shift is the user's override) or starts a selection.
    pub fn is_tracking_mouse_input(&self) -> bool {
        let modes = self.dispatch().input_modes();
        self.input.is_tracking_mouse_input(&modes)
    }

    /// Formats clipboard text for the pty.
    ///
    /// The text is filtered (control codes dropped, line endings rewritten to
    /// a carriage return) and wrapped in the bracketed-paste markers when the
    /// program asked for them. The caller writes the result to the pty.
    pub fn paste(&mut self, text: &str) -> String {
        let filtered = types::filter_string_for_paste(text, types::FilterOption::PASTE);
        if self.dispatch().is_bracketed_paste() {
            format!("\x1b[200~{filtered}\x1b[201~")
        } else {
            filtered
        }
    }

    /// Translates a focus change into the bytes to write to the pty.
    ///
    /// A repeat of the state already known is not an event and produces
    /// nothing, which is upstream's `Terminal::FocusChanged`. Enabling focus
    /// reporting later does not replay the state that was set while it was
    /// off; the window sends the next real change.
    pub fn handle_focus(&mut self, focused: bool) -> Option<String> {
        if self.focused == focused {
            return None;
        }
        self.focused = focused;

        let modes = self.dispatch().input_modes();
        self.input.handle_focus(focused, &modes)
    }

    /// Turns the alternate screen's wheel into cursor keys, or off.
    ///
    /// This is DECSET 1007: a host sets it from its settings rather than a
    /// program asking for it, so it is not a byte the stream carries.
    pub fn set_alternate_scroll(&mut self, enabled: bool) {
        self.dispatch_mut().set_mode_flag(ModeFlags::ALTERNATE_SCROLL, enabled);
    }

    /// Processes a chunk of terminal output.
    ///
    /// Bytes are fed one at a time so a DECANM or C1-controls change takes
    /// effect on the byte after the sequence that requested it. The payload of
    /// an APC string is the exception: a kitty frame arrives as megabytes of it
    /// and is handed to the engine in runs.
    pub fn process_bytes(&mut self, bytes: &[u8]) {
        let mut index = 0;
        while index < bytes.len() {
            // Plain printable bytes in Ground take the same path whether they
            // are dispatched one at a time or as a run; a run keeps a
            // screenful of text out of the per-byte state machine.
            if self.state.state() == VtState::Ground {
                let accept_c1 = self.state.parser_mode(ParserMode::AcceptC1);
                let start = index;
                while index < bytes.len() && is_printable(bytes[index], accept_c1) {
                    index += 1;
                }
                if index > start {
                    self.state.process_printable_run(&bytes[start..index]);
                    if let Some(enabled) = self.dispatch_mut().take_ansi_mode_change() {
                        self.state.set_parser_mode(ParserMode::Ansi, enabled);
                    }
                    if let Some(enabled) = self.dispatch_mut().take_c1_controls_change() {
                        self.state.set_parser_mode(ParserMode::AcceptC1, enabled);
                    }
                    self.dispatch_mut().apply_pending_presentation_state();
                    self.dispatch_mut().answer_pending_setting_request();
                    continue;
                }
            }

            // A kitty frame is megabytes of APC payload; take a whole run of it
            // rather than dispatching one byte at a time.
            let consumed = self.state.process_apc_run(&bytes[index..]);
            if consumed > 0 {
                index += consumed;
                continue;
            }

            let byte = bytes[index];
            index += 1;
            self.state.process_char(byte);

            // A handler only produces these while a sequence is being parsed,
            // and every route back to the ground state passes through here, so
            // the payload of a long APC string (a kitty frame) skips the checks.
            if self.state.state() != VtState::Ground {
                continue;
            }

            if let Some(enabled) = self.dispatch_mut().take_ansi_mode_change() {
                self.state.set_parser_mode(ParserMode::Ansi, enabled);
            }
            if let Some(enabled) = self.dispatch_mut().take_c1_controls_change() {
                self.state.set_parser_mode(ParserMode::AcceptC1, enabled);
            }
            self.dispatch_mut().apply_pending_presentation_state();
            self.dispatch_mut().answer_pending_setting_request();
        }
        self.dispatch_mut().flush_graphics();
    }

    /// Processes a chunk of UTF-8 text, which is the same as its bytes.
    pub fn process_str(&mut self, text: &str) {
        self.process_bytes(text.as_bytes());
    }

    /// Returns the parser state, for diagnostics.
    pub const fn state(&self) -> VtState {
        self.state.state()
    }

    /// Whether the parser is between sequences and holds no partial character.
    ///
    /// A remoting keyframe may only be taken here: the bytes that follow resume
    /// as if the keyframe had not been inserted between them. A single shift
    /// awaiting its character is also not a boundary, because the keyframe
    /// restores designations but not the shift that is about to consume one.
    #[cfg(feature = "rehydrate")]
    pub fn is_at_boundary(&self) -> bool {
        let output = self.dispatch().term_output();
        self.state.state() == VtState::Ground
            && self.state.engine().decoder_is_empty()
            && !output.is_single_shift_pending(2)
            && !output.is_single_shift_pending(3)
    }

    /// Returns the adapter.
    pub fn dispatch(&self) -> &AdaptDispatch {
        self.state.engine().dispatch()
    }

    /// Returns the adapter mutably.
    pub fn dispatch_mut(&mut self) -> &mut AdaptDispatch {
        self.state.engine_mut().dispatch_mut()
    }

    /// Returns the page manager.
    pub fn page_manager(&self) -> &PageManager {
        self.dispatch().page_manager()
    }

    /// Returns the page manager mutably.
    pub fn page_manager_mut(&mut self) -> &mut PageManager {
        self.dispatch_mut().page_manager_mut()
    }

    /// Resizes every page and the size new pages start at.
    pub fn resize(&mut self, width: VTInt, height: VTInt) {
        self.page_manager_mut().resize_all(width, height);
    }

    /// Returns the current screen size in characters.
    pub fn screen_size(&self) -> (VTInt, VTInt) {
        self.page_manager().size()
    }

    /// Drains the responses the terminal owes the host.
    pub fn take_responses(&mut self) -> Vec<String> {
        self.dispatch_mut().take_responses()
    }

    /// Takes the clipboard content set by OSC 52.
    pub fn take_clipboard_content(&mut self) -> Option<String> {
        self.dispatch_mut().take_clipboard_content()
    }

    /// Takes the macro sequences queued by DECINVM.
    pub fn take_macro_input(&mut self) -> Vec<Vec<u8>> {
        self.dispatch_mut().take_macro_input()
    }

    /// Takes the window visibility requested by CSI 1/2 t; true means show.
    pub fn take_window_visibility(&mut self) -> Option<bool> {
        self.dispatch_mut().take_window_visibility()
    }

    /// Takes the window size requested by CSI 8 t as `(width, height)`.
    pub fn take_window_resize(&mut self) -> Option<(VTInt, VTInt)> {
        self.dispatch_mut().take_window_resize()
    }

    /// Takes the full-redraw request made by CSI 7 t.
    pub fn take_redraw_request(&mut self) -> bool {
        self.dispatch_mut().take_redraw_request()
    }

    /// Takes the notes requested by DECPS.
    pub fn take_sound_requests(&mut self) -> Vec<adapter::adapt_dispatch::MidiNote> {
        self.dispatch_mut().take_sound_requests()
    }

    /// Takes the number of bells requested since the last call.
    pub fn take_bell_requests(&mut self) -> usize {
        self.dispatch_mut().take_bell_requests()
    }

    /// Takes a pending ANSWERBACK request.
    pub fn take_answerback_request(&mut self) -> bool {
        self.dispatch_mut().take_answerback_request()
    }

    /// Takes the taskbar progress requested by ConEmu's OSC 9;4.
    pub fn take_taskbar_progress(&mut self) -> Option<(adapter::TaskbarState, usize)> {
        self.dispatch_mut().take_taskbar_progress()
    }

    /// Takes the working directory requested by ConEmu's OSC 9;9.
    pub fn take_conemu_working_directory(&mut self) -> Option<String> {
        self.dispatch_mut().take_conemu_working_directory()
    }

    /// Takes the number of shell-integration marks requested since the last call.
    pub fn take_shell_integration_marks(&mut self) -> usize {
        self.dispatch_mut().take_shell_integration_marks()
    }

    /// Takes the completion menu requested by VS Code's OSC 633.
    pub fn take_completions(&mut self) -> Option<(String, u32)> {
        self.dispatch_mut().take_completions()
    }

    /// Takes the missing command requested by Windows Terminal's OSC 9001.
    pub fn take_missing_command(&mut self) -> Option<String> {
        self.dispatch_mut().take_missing_command()
    }

    /// Takes the desktop notifications requested by urxvt's OSC 777.
    pub fn take_notifications(&mut self) -> Vec<(String, String)> {
        self.dispatch_mut().take_notifications()
    }

    /// Takes the number of unrecognised terminal-specific actions since the last call.
    pub fn take_unknown_sequences(&mut self) -> usize {
        self.dispatch_mut().take_unknown_sequences()
    }

    /// Returns the title set by OSC 0/2.
    pub fn window_title(&self) -> Option<&str> {
        self.dispatch().window_title()
    }

    /// Returns the working-directory URI set by OSC 7.
    pub fn current_working_directory(&self) -> Option<&str> {
        self.dispatch().current_working_directory()
    }
}

/// Whether a byte is printed text in the Ground state.
///
/// DEL is excluded because the parser treats it as a control. Bytes above
/// ASCII are part of UTF-8 text and belong to the run: the engine decodes a
/// whole run at once, and only a run that is not valid UTF-8 — or that starts
/// mid-character after a chunk boundary — falls back to the byte-at-a-time
/// decoder. Leaving them out made every CJK or emoji character take the
/// per-character path, which took the page lock and the margins once per
/// character instead of once per line.
///
/// The C1 range is the exception. When C1 interpretation is enabled those
/// bytes are controls converted to ESC plus their 7-bit equivalent, so they
/// must not be batched as text.
const fn is_printable(byte: u8, accept_c1: bool) -> bool {
    byte >= 0x20 && byte != 0x7F && !(accept_c1 && byte <= 0x9F)
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Key, KeyEvent, Modifiers, MouseButton, MouseEvent, WheelAxis};

    #[test]
    fn a_device_attributes_query_queues_a_response() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b[c");
        let responses = terminal.take_responses();
        assert_eq!(responses.len(), 1);
        assert!(responses[0].starts_with("\x1b[?"));
    }

    #[test]
    fn printed_text_lands_in_the_active_page() {
        let mut terminal = Terminal::new();
        terminal.process_str("hi");

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        assert_eq!(buffer.get_text_data_at(0, 0), Some("h"));
        assert_eq!(buffer.get_text_data_at(0, 1), Some("i"));
    }

    #[test]
    fn a_printable_run_stops_at_escapes_and_controls() {
        let mut terminal = Terminal::new();
        terminal.process_bytes(b"ab\x1b[31mcd\x07ef\x7fgh");

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        let text: String = (0..8).filter_map(|column| buffer.get_text_data_at(0, column)).collect();
        assert_eq!(text, "abcdefgh");
    }

    #[test]
    fn a_printable_run_keeps_a_utf8_sequence_together() {
        let mut terminal = Terminal::new();
        terminal.process_str("a\u{4e2d}b");

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        assert_eq!(buffer.get_text_data_at(0, 0), Some("a"));
        assert_eq!(buffer.get_text_data_at(0, 1), Some("\u{4e2d}"));
        assert_eq!(buffer.get_text_data_at(0, 3), Some("b"));
    }

    #[test]
    fn a_run_batches_ascii_and_wide_text_together() {
        let mut terminal = Terminal::new();
        terminal.process_str("ab\u{4e2d}\u{1f642}cd");

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        assert_eq!(buffer.get_text_data_at(0, 0), Some("a"));
        assert_eq!(buffer.get_text_data_at(0, 1), Some("b"));
        assert_eq!(buffer.get_text_data_at(0, 2), Some("\u{4e2d}"));
        assert_eq!(buffer.get_text_data_at(0, 4), Some("\u{1f642}"));
        assert_eq!(buffer.get_text_data_at(0, 6), Some("c"));
        assert_eq!(buffer.get_text_data_at(0, 7), Some("d"));
    }

    #[test]
    fn an_accepted_c1_byte_is_a_control_not_text() {
        let mut terminal = Terminal::new();
        // DECAC1 makes C1 bytes ESC plus their 7-bit equivalent, so 0x9B here
        // is CSI and must not be batched into the print run.
        terminal.process_bytes(b"\x1b 7\x9b31mX");

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        assert_eq!(buffer.get_text_data_at(0, 0), Some("X"));
        let after = buffer.get_text_data_at(0, 1).unwrap_or("");
        assert!(after.is_empty(), "the C1 byte was printed: {after:?}");
    }

    #[test]
    fn osc_title_and_cwd_are_kept_for_the_host() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b]2;title\x07\x1b]7;file:///tmp\x07");
        assert_eq!(terminal.window_title(), Some("title"));
        assert_eq!(terminal.current_working_directory(), Some("file:///tmp"));
    }

    #[test]
    fn osc_clipboard_content_is_drained_once() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(terminal.take_clipboard_content().as_deref(), Some("hello"));
        assert_eq!(terminal.take_clipboard_content(), None);
    }

    #[test]
    fn resizing_sizes_future_pages_too() {
        let mut terminal = Terminal::new();
        terminal.resize(100, 40);
        assert_eq!(terminal.screen_size(), (100, 40));

        // Activating the alternate screen creates a page at the new size.
        terminal.process_str("\x1b[?1049h");
        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        assert_eq!(buffer.screen_width(), 100);
        assert_eq!(buffer.screen_height(), 40);
    }

    #[test]
    fn a_mode_set_is_reflected_in_the_decrqm_report() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b[?1h");
        terminal.process_str("\x1b[?1$p");
        assert_eq!(terminal.take_responses(), vec!["\x1b[?1;1$y".to_string()]);
    }

    #[test]
    fn decanm_switches_the_parser_to_vt52() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b[6;6H");
        terminal.process_str("\x1b[?2l");
        assert!(!terminal.dispatch().is_ansi_mode());

        terminal.process_str("\x1bA");
        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        assert_eq!(buffer.cursor().position(), (4, 5));
    }

    #[test]
    fn accepting_c1_controls_makes_a_single_byte_csi_parse() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b 7");
        terminal.process_bytes(b"\x9b31m");
        terminal.process_str("A");

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        let cell = buffer.get_cell_data_at(0, 0).unwrap();
        assert_eq!(cell.get_attributes().get_foreground(), types::TextColor::index16(1));
    }

    #[test]
    fn finalterm_osc_actions_reach_the_adapter() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b]133;A\x1b\\\x1b]133;B\x1b\\\x1b]133;C\x1b\\\x1b]133;D;1\x1b\\");

        assert_eq!(terminal.take_shell_integration_marks(), 4);
        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        assert!(buffer.marks().get_mark_extents(types::MarkKind::Prompt).is_some());
    }

    #[test]
    fn a_reported_exit_code_makes_the_prompt_an_error() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b]133;A\x1b\\PS> ");
        terminal.process_str("\x1b]133;B\x1b\\");
        terminal.process_str("false\r\n");
        terminal.process_str("\x1b]133;D;1\x1b\\");
        terminal.process_str("\x1b]133;A\x1b\\PS> ");

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        let command = buffer
            .marks()
            .iter()
            .find(|mark| mark.kind() == types::MarkKind::Command);
        assert_eq!(
            command.and_then(|mark| mark.error()),
            Some(1),
            "the tick for a failed command is red"
        );
    }

    #[test]
    fn decdwl_reaches_the_buffer() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b#6");

        let buffer = terminal.page_manager_mut().active_page().buffer();
        assert_eq!(
            buffer.read().unwrap().get_line_rendition(0),
            types::LineRendition::DoubleWidth
        );
    }

    #[test]
    fn decrsps_applies_a_cursor_report_from_a_dcs_string() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b[4;6H\x1b[1m");
        terminal.process_str("\x1bP1$t4;6;1;A;@;@;0;2;@;BBBB\x1b\\");

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        assert_eq!(buffer.cursor().position(), (3, 5));
        drop(buffer);
        assert!(terminal.page_manager_mut().active_page().attributes().is_intense());
    }

    #[test]
    fn a_decrsps_report_applies_before_the_text_that_follows_it() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1bP1$t4;6;1;A;@;@;0;2;@;BBBB\x1b\\X");

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        assert_eq!(buffer.get_row_at_screen_line(3).unwrap().get_chars_at(5), "X");
    }

    #[test]
    fn decdld_through_the_parser_builds_a_soft_font() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1bP0;0;0;13;1;2;17;0{B~;\x1b\\");

        let buffer = terminal.dispatch().font_buffer();
        assert_eq!(buffer.cell_size(), (13, 17));
        assert_eq!(buffer.designation().as_bytes(), b"B");
    }

    #[test]
    fn decrqss_answers_through_the_parser() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b[1;31m\x1bP$qm\x1b\\");
        assert_eq!(terminal.take_responses(), vec!["\x1bP1$r0;1;31m\x1b\\".to_string()]);
    }

    #[test]
    fn a_retransmitted_image_paints_only_its_last_frame() {
        let mut terminal = Terminal::new();
        let red = vt::encode(&[255u8, 0, 0, 255]);
        let blue = vt::encode(&[0u8, 0, 255, 255]);
        terminal.process_str(&format!(
            "\x1b_Ga=T,f=32,s=1,v=1,c=1,r=1,i=1;{red}\x1b\\\x1b_Ga=T,f=32,s=1,v=1,c=1,r=1,i=1;{blue}\x1b\\"
        ));

        // Both frames arrive in one batch; only the newest is decoded and
        // painted (ADR 056).
        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        let image = buffer
            .get_row_at_screen_line(0)
            .expect("a row")
            .image_slice()
            .expect("the kitty image lands in the first row's band");
        assert_eq!(image.pixels()[0], 0xFF00_00FF);
    }

    #[test]
    fn a_delete_after_a_transmit_in_one_batch_still_erases_it() {
        let mut terminal = Terminal::new();
        let red = vt::encode(&[255u8, 0, 0, 255]);
        terminal.process_str(&format!(
            "\x1b_Ga=T,f=32,s=1,v=1,c=1,r=1,i=1;{red}\x1b\\\x1b_Ga=d,d=I,i=1\x1b\\"
        ));

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        if let Some(image) = buffer.get_row_at_screen_line(0).and_then(|row| row.image_slice()) {
            assert!(image.pixels().iter().all(|&pixel| pixel == 0));
        }
    }

    #[test]
    fn an_enter_marks_the_command_line_as_a_prompt() {
        let mut terminal = Terminal::new();
        terminal.process_str("PS> ");
        terminal.handle_key(&KeyEvent::down(Key::Enter));
        terminal.process_str("\r\nPS> ");
        terminal.handle_key(&KeyEvent::down(Key::Enter));

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        let rows: Vec<i32> = buffer
            .marks()
            .iter()
            .filter(|mark| mark.kind() == types::MarkKind::Prompt)
            .map(|mark| mark.start_row())
            .collect();
        assert_eq!(rows, vec![0, 1], "one tick per submitted command line");
    }

    #[test]
    fn an_enter_marks_the_document_row_not_the_screen_row() {
        let mut terminal = Terminal::new();

        // Enough output to push the first rows into the scrollback, which is
        // what separates a document row from a screen row.
        for row in 0..40 {
            terminal.process_str(&format!("line {row}\r\n"));
        }
        terminal.process_str("PS> ");

        terminal.handle_key(&KeyEvent::down(Key::Enter));

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        let scrollback = buffer.scrollback_len() as i32;
        assert!(scrollback > 0, "the pane must have scrolled for the offset to matter");

        let marked = buffer
            .marks()
            .iter()
            .filter(|mark| mark.kind() == types::MarkKind::Prompt)
            .map(|mark| mark.start_row())
            .max();
        assert_eq!(
            marked,
            Some(scrollback + buffer.cursor().position().0),
            "the tick belongs to the document row the command was typed on"
        );
    }

    #[test]
    fn a_shell_integration_prompt_is_not_marked_twice() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b]133;A\x1b\\PS> ");
        terminal.handle_key(&KeyEvent::down(Key::Enter));

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        let prompts = buffer
            .marks()
            .iter()
            .filter(|mark| mark.kind() == types::MarkKind::Prompt)
            .count();
        assert_eq!(prompts, 1, "the shell's own mark is kept, not duplicated");
    }

    #[test]
    fn an_enter_in_the_alternate_buffer_marks_nothing() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b[?1049h");
        terminal.handle_key(&KeyEvent::down(Key::Enter));

        let buffer = terminal.page_manager_mut().active_page().buffer();
        let buffer = buffer.read().unwrap();
        assert!(
            buffer.marks().iter().all(|mark| mark.kind() != types::MarkKind::Prompt),
            "a full-screen program's Enter is not a prompt"
        );
    }

    #[test]
    fn input_modes_come_from_the_adapter() {
        let mut terminal = Terminal::new();

        // Without application cursor mode, a cursor key is a CSI sequence.
        assert_eq!(
            terminal.handle_key(&KeyEvent::down(Key::Left)).as_deref(),
            Some("\x1b[D")
        );

        terminal.process_str("\x1b[?1h");
        assert_eq!(
            terminal.handle_key(&KeyEvent::down(Key::Left)).as_deref(),
            Some("\x1bOD")
        );

        // DECBKM makes Backspace send BS rather than DEL.
        terminal.process_str("\x1b[?67h");
        assert_eq!(
            terminal.handle_key(&KeyEvent::down(Key::Backspace)).as_deref(),
            Some("\x08")
        );

        // S8C1T switches the introducers to single-byte C1.
        terminal.process_str("\x1b G");
        assert_eq!(
            terminal
                .handle_key(&KeyEvent {
                    modifiers: crate::input::Modifiers {
                        left_ctrl: true,
                        ..crate::input::Modifiers::default()
                    },
                    ..KeyEvent::down(Key::Left)
                })
                .as_deref(),
            Some("\u{9b}1;5D")
        );

        // Focus reporting is off until the mode is set. The state still moves,
        // so enabling the report afterwards does not make the old state an
        // event; only the next change is reported. S7C1T restores the two-byte
        // introducer.
        terminal.process_str("\x1b F");
        assert_eq!(terminal.handle_focus(true), None);
        terminal.process_str("\x1b[?1004h");
        assert_eq!(terminal.handle_focus(true), None);
        assert_eq!(terminal.handle_focus(false).as_deref(), Some("\x1b[O"));
    }

    #[test]
    fn mouse_reporting_follows_the_tracking_mode() {
        let mut terminal = Terminal::new();
        let press = MouseEvent::press((2, 3), MouseButton::Left);

        // Nothing is reported until a tracking mode is set.
        assert_eq!(terminal.handle_mouse(&press), None);

        terminal.process_str("\x1b[?1000h");
        assert_eq!(terminal.handle_mouse(&press).as_deref(), Some("\x1b[M #$"));

        // SGR takes over when it is enabled.
        terminal.process_str("\x1b[?1006h");
        assert_eq!(terminal.handle_mouse(&press).as_deref(), Some("\x1b[<0;3;4M"));

        // On the alternate screen the wheel moves the cursor instead.
        terminal.process_str("\x1b[?1000l\x1b[?1006l\x1b[?1049h");
        let wheel = MouseEvent::wheel((0, 0), WheelAxis::Vertical, 120);
        assert_eq!(terminal.handle_mouse(&wheel).as_deref(), Some("\x1b[A"));
    }

    #[test]
    fn repeated_focus_changes_are_reported_once() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x1b[?1004h");

        assert_eq!(terminal.handle_focus(true).as_deref(), Some("\x1b[I"));
        assert_eq!(terminal.handle_focus(true), None);
        assert_eq!(terminal.handle_focus(false).as_deref(), Some("\x1b[O"));
        assert_eq!(terminal.handle_focus(false), None);
    }

    #[test]
    fn a_mouse_event_outside_the_screen_is_clamped_to_the_viewport() {
        let mut terminal = Terminal::new();
        terminal.resize(10, 5);
        terminal.process_str("\x1b[?1000h\x1b[?1006h");

        // GH#6401: the position is clamped, not dropped, so a drag off the
        // buffer still reports the last cell. SGR coordinates are one-based.
        let far = MouseEvent::press((99, 99), MouseButton::Left);
        assert_eq!(terminal.handle_mouse(&far).as_deref(), Some("\x1b[<0;10;5M"));

        let before = MouseEvent::press((-3, -1), MouseButton::Left);
        assert_eq!(terminal.handle_mouse(&before).as_deref(), Some("\x1b[<0;1;1M"));
    }

    #[test]
    fn disabling_alt_gr_aliasing_makes_ctrl_alt_a_control_chord() {
        let mut terminal = Terminal::new();
        let event = KeyEvent {
            key: Key::Char('q'),
            codepoint: Some('@'),
            modifiers: Modifiers {
                left_ctrl: true,
                left_alt: true,
                ..Modifiers::default()
            },
            ..KeyEvent::down(Key::Char('q'))
        };

        // A graphical character under Ctrl+Alt looks like an AltGr layer, so
        // the translated character is sent.
        assert_eq!(terminal.handle_key(&event).as_deref(), Some("@"));

        terminal.set_alt_gr_aliasing(false);
        // Now the chord is Ctrl+Alt+Q: Alt adds the escape prefix and Ctrl+Q is
        // 0x11, the layout's base key rather than the character it produced.
        assert_eq!(terminal.handle_key(&event).as_deref(), Some("\x1b\u{11}"));
    }

    #[test]
    fn a_real_alt_gr_chord_is_not_suppressed() {
        let mut terminal = Terminal::new();
        terminal.set_alt_gr_aliasing(false);

        // Right Alt with left Ctrl is what Windows sends for AltGr, so the
        // character survives the setting.
        let event = KeyEvent {
            key: Key::Char('q'),
            codepoint: Some('@'),
            modifiers: Modifiers {
                left_ctrl: true,
                right_alt: true,
                ..Modifiers::default()
            },
            ..KeyEvent::down(Key::Char('q'))
        };
        assert_eq!(terminal.handle_key(&event).as_deref(), Some("@"));
    }

    #[test]
    fn mouse_tracking_is_reported_from_the_input_modes() {
        let mut terminal = Terminal::new();
        assert!(!terminal.is_tracking_mouse_input());

        terminal.process_str("\x1b[?1000h");
        assert!(terminal.is_tracking_mouse_input());

        terminal.process_str("\x1b[?1000l");
        assert!(!terminal.is_tracking_mouse_input());
    }

    #[test]
    fn bell_and_sound_requests_reach_the_host_queues() {
        let mut terminal = Terminal::new();
        terminal.process_str("\x07");
        assert_eq!(terminal.take_bell_requests(), 1);

        terminal.process_str("\x1b[7;32;1,~");
        let notes = terminal.take_sound_requests();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].note, 72);
        assert_eq!(notes[0].velocity, 127);
    }
}
