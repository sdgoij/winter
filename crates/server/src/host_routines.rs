//! The host side of the console API: `IApiRoutines`.
//!
//! Ported from `src/server/IApiRoutines.h` and the `*Impl` routines in
//! `src/host/getset.cpp` and `output.cpp`. The dispatchers decode a request and
//! call one of these; the host owns the screen, the input buffer and the few
//! settings no buffer holds.
//!
//! This slice implements the startup and write path — modes, code pages,
//! cursor and buffer queries, `WriteConsole`, the linear fills, rectangle
//! scrolling and the output character/attribute writes — so a shell can print
//! its first output and clear or scroll its screen. The remaining routines
//! answer `E_NOTIMPL` until they and the state they need land.
//! `WriteCharsLegacy`'s full rules (attributes per cell, scrolling, the VT
//! path) are not ported yet; the write here handles printable characters,
//! `\r`, `\n`, `\b`, `\t` and wrapping.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use core::ffi::c_void;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use buffer::OutputCell;
use host::console_information::{ConsoleFlags, ConsoleInformation};
use host::console_vt::ConsoleVt;
use host::history::DEFAULT_MAX_COMMANDS;
use host::input_buffer::{InputBuffer, InputMode};
use host::input_read_handle_data::InputReadHandleData;
use host::passthrough::Passthrough;
use host::read_data::ReadData;
use host::read_data_cooked::{CookedReadData, PopupLine};
use host::read_data_raw::RawReadData;
use host::screen_info::{OutputMode, ScreenInformation};
use types::{HResult, InputRecord, NtStatus, ReplyDataType, TextAttribute, Viewport, WaitTerminationReason};
use utils::{Point, Size};

use crate::api_dispatchers::{
    ConsoleApiResult, ConsoleFontInfoEx, ConsoleHistoryInfo, ConsoleScreenBufferInfoEx, IApiRoutines,
};
use crate::api_message::ApiMessage;
use crate::codepage;
use crate::console_abi::wincon::{CharInfo, ConsoleSelectionInfo};
use crate::console_object::ClientObject;
use crate::ctrl_event::CtrlEvents;
use crate::input_record_wire;
use crate::interact::ConsoleState;
use crate::process_list::{ConsoleProcessList, ProcessListError};
use crate::pseudo_window::PseudoWindow;
use crate::wait_block::ConsoleWaitBlock;
use crate::wait_routine::IWaitRoutine;
use std::collections::BTreeMap;

/// The viewport height a cooked read assumes for its history popup until the
/// host learns the active screen's size.
const READ_VIEWPORT_HEIGHT: i32 = 24;

/// The host's console API routines.
#[derive(Debug)]
pub struct HostRoutines {
    attributes: u16,
    cursor_size: u32,
    cursor_visible: bool,
    /// The console the server and the read path share.
    console: Rc<RefCell<ConsoleInformation>>,
    /// The Ctrl events this routine queues for the IO loop to deliver.
    ctrl: Rc<RefCell<CtrlEvents>>,
    /// Sequences the terminal must see — images, the working-directory report
    /// and the terminal's query requests — split out of the written text for
    /// the paint loop to forward (ADRs 055, 108, 121).
    images: Rc<RefCell<Vec<u8>>>,
    /// The sequence scanner feeding `images`.
    passthrough: Passthrough,
    /// The VT output parser for `ENABLE_VIRTUAL_TERMINAL_PROCESSING` writes.
    vt: ConsoleVt,
    /// Responses (DSR/DA/DECRQSS) the parser owes the client's input stream.
    replies: Arc<Mutex<Vec<String>>>,
    /// Per-EXE command aliases, upstream's `g_aliasData`. The EXE and source
    /// are lowercased on insert; the list is ordered by source.
    aliases: BTreeMap<String, BTreeMap<String, String>>,
    /// The input parser's shared state, when a session connected one. It is how
    /// the read path reaches the active screen to echo what the user types.
    state: Option<Rc<RefCell<ConsoleState>>>,
    /// The console's attached processes, when a session shared them. `GetConsole
    /// ProcessList` reports them, and Cygwin uses that list to find the console's
    /// owner before it opens `CONIN$`.
    processes: Option<Rc<RefCell<ConsoleProcessList<ClientObject>>>>,
    /// The invisible window `GetConsoleWindow` reports, created on first use.
    window: Option<PseudoWindow>,
}

impl Default for HostRoutines {
    fn default() -> Self {
        Self::new()
    }
}

impl HostRoutines {
    /// A host with the defaults a new console starts from.
    pub fn new() -> Self {
        Self::with_console(Rc::new(RefCell::new(ConsoleInformation::new())))
    }

    /// A host serving `console`, the same object the IO loop owns.
    pub fn with_console(console: Rc<RefCell<ConsoleInformation>>) -> Self {
        Self::with_console_and_ctrl(console, CtrlEvents::create(), Rc::new(RefCell::new(Vec::new())))
    }

    /// A host serving `console`, queueing Ctrl events into `ctrl` and image
    /// sequences into `images`, the queues the IO loop delivers.
    pub fn with_console_and_ctrl(
        console: Rc<RefCell<ConsoleInformation>>,
        ctrl: Rc<RefCell<CtrlEvents>>,
        images: Rc<RefCell<Vec<u8>>>,
    ) -> Self {
        let replies = Arc::new(Mutex::new(Vec::new()));
        Self {
            attributes: 0x0007,
            cursor_size: 25,
            cursor_visible: true,
            console,
            ctrl,
            images,
            passthrough: Passthrough::new(),
            vt: ConsoleVt::with_replies_in_pty(Arc::clone(&replies)),
            replies,
            aliases: BTreeMap::new(),
            state: None,
            processes: None,
            window: None,
        }
    }

    /// Shares the console's attached process list, so `GetConsoleProcessList`
    /// reports the same processes `ConsoleHandleConnectionRequest` added.
    pub fn set_process_list(&mut self, processes: Rc<RefCell<ConsoleProcessList<ClientObject>>>) {
        self.processes = Some(processes);
    }

    /// Shares the input parser's state, so a cooked read can paint its edit line
    /// to the active screen.
    pub fn set_console_state(&mut self, state: Rc<RefCell<ConsoleState>>) {
        self.state = Some(state);
    }

    /// The response queue the parser writes into; the IO loop empties it into
    /// the client's input buffer.
    pub fn replies(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.replies)
    }

    /// The console's input code page.
    fn input_code_page(&self) -> u32 {
        self.console.borrow().code_page()
    }

    /// The console's output code page.
    fn output_code_page(&self) -> u32 {
        self.console.borrow().output_code_page()
    }

    /// Splits the sequences the terminal must see out of written text,
    /// queueing them for the terminal and returning what should be written to
    /// the screen.
    fn split_forwarded(&mut self, text: &str) -> String {
        let (ordinary, sequences) = self.passthrough.process(text);
        if !sequences.is_empty() {
            self.images.borrow_mut().extend_from_slice(&sequences);
        }
        ordinary
    }

    /// Looks up an alias. Upstream stores the EXE and source lowercased but
    /// looks them up as given, so this mirrors that.
    fn alias_target(&self, source: &str, exe: &str) -> Option<String> {
        self.aliases.get(exe).and_then(|list| list.get(source)).cloned()
    }

    /// The `source=target` lines for an EXE, in source order.
    fn alias_list(&self, exe: &str) -> Vec<String> {
        self.aliases
            .get(exe)
            .map(|list| {
                list.iter()
                    .map(|(source, target)| format!("{source}={target}"))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `AddConsoleAlias`: an empty target erases, and the EXE and source are
    /// lowercased on insert.
    fn add_alias(&mut self, source: String, target: String, exe: String) -> HResult {
        if source.is_empty() {
            return HResult::E_INVALIDARG;
        }
        let exe = exe.to_lowercase();
        let source = source.to_lowercase();
        if target.is_empty() {
            if let Some(list) = self.aliases.get_mut(&exe) {
                list.remove(&source);
            }
        } else {
            self.aliases.entry(exe).or_default().insert(source, target);
        }
        HResult::S_OK
    }

    /// The commands recorded for `exe`. A missing history is created empty.
    fn history_entries(&self, exe: &str) -> Vec<String> {
        let max = i32::try_from(self.console.borrow().history_buffer_size())
            .unwrap_or(i32::MAX)
            .max(1);
        let history = self.console.borrow_mut().history_mut().find_or_create(exe, max);
        history.borrow().commands().map(str::to_string).collect()
    }

    /// Empties the history for `exe`.
    fn empty_history(&mut self, exe: &str) {
        let max = i32::try_from(self.console.borrow().history_buffer_size())
            .unwrap_or(i32::MAX)
            .max(1);
        let history = self.console.borrow_mut().history_mut().find_or_create(exe, max);
        history.borrow_mut().empty();
    }

    /// Resizes the history for `exe`.
    fn realloc_history(&mut self, exe: &str, commands: u32) {
        let max = i32::try_from(commands).unwrap_or(i32::MAX);
        let history = self.console.borrow_mut().history_mut().find_or_create(exe, max);
        history.borrow_mut().realloc(max);
    }

    /// Writes an alias target into a wide buffer, returning the units written.
    fn write_alias_target_w(&self, target: Option<String>, buffer: &mut [u16], written: &mut usize) -> HResult {
        *written = 0;
        let Some(target) = target else {
            *written = buffer.len();
            return HResult::from_win32(ERROR_GEN_FAILURE);
        };
        let needed = target.encode_utf16().count() + 1;
        if buffer.len() < needed {
            *written = buffer.len();
            return HResult::from_win32(ERROR_INSUFFICIENT_BUFFER);
        }
        let count = write_wide_into(&target, buffer);
        buffer[count] = 0;
        *written = needed;
        HResult::S_OK
    }

    /// Writes an alias target into a byte buffer in the input code page,
    /// returning the bytes written.
    fn write_alias_target_a(&self, target: Option<String>, buffer: &mut [u8], written: &mut usize) -> HResult {
        *written = 0;
        let Some(target) = target else {
            *written = buffer.len();
            return HResult::from_win32(ERROR_GEN_FAILURE);
        };
        let bytes = codepage::encode(self.input_code_page(), &target);
        let needed = bytes.len() + 1;
        if buffer.len() < needed {
            *written = buffer.len();
            return HResult::from_win32(ERROR_INSUFFICIENT_BUFFER);
        }
        buffer[..bytes.len()].copy_from_slice(&bytes);
        buffer[bytes.len()] = 0;
        *written = needed;
        HResult::S_OK
    }

    /// Writes `text` with the classic (non-VT) rules. The test helper uses this
    /// so a test can pass a borrowed screen.
    #[cfg(test)]
    fn write_console_into(&mut self, screen: &mut ScreenInformation, text: &str) {
        let ordinary = self.split_forwarded(text);
        self.write_text(screen, ordinary.chars());
    }

    /// Writes decoded output, through the VT parser when the screen has
    /// `ENABLE_VIRTUAL_TERMINAL_PROCESSING` set.
    fn write_console(&mut self, screen: &Rc<RefCell<ScreenInformation>>, text: &str) {
        let ordinary = self.split_forwarded(text);
        let vt = screen
            .borrow()
            .output_mode()
            .contains(OutputMode::VIRTUAL_TERMINAL_PROCESSING);
        if vt {
            self.vt.process(Rc::clone(screen), &ordinary);
        } else {
            self.write_text(&mut screen.borrow_mut(), ordinary.chars());
        }
    }

    /// Writes `text` at the cursor with the classic (non-VT) rules, ported from
    /// `WriteCharsLegacy`.
    ///
    /// With `ENABLE_PROCESSED_OUTPUT` set, C0 controls are handled (CR, LF, BS,
    /// BEL, TAB, NUL); without it every character is a glyph. Wrapping follows
    /// `ENABLE_WRAP_AT_EOL_OUTPUT`, a line feed returns the cursor unless
    /// `DISABLE_NEWLINE_AUTO_RETURN` is set, output scrolls at the bottom, and
    /// every cell carries the screen's current attribute. The wrap is delayed by
    /// one character, kept across calls through the cursor's delayed-wrap marker.
    fn write_text(&mut self, screen: &mut ScreenInformation, text: impl Iterator<Item = char>) {
        write_classic_text(screen, text);
    }
}

/// Writes `text` at the cursor with the classic (non-VT) rules, ported from
/// `WriteCharsLegacy`. The read echo and `WriteConsole` share it.
///
/// With `ENABLE_PROCESSED_OUTPUT` set, C0 controls are handled (CR, LF, BS,
/// BEL, TAB, NUL); without it every character is a glyph. Wrapping follows
/// `ENABLE_WRAP_AT_EOL_OUTPUT`, a line feed returns the cursor unless
/// `DISABLE_NEWLINE_AUTO_RETURN` is set, output scrolls at the bottom, and every
/// cell carries the screen's current attribute. The wrap is delayed by one
/// character, kept across calls through the cursor's delayed-wrap marker.
fn write_classic_text(screen: &mut ScreenInformation, text: impl Iterator<Item = char>) {
    let width = screen.text_buffer().screen_width().max(1);
    let height = screen.text_buffer().screen_height().max(1);
    let mode = screen.output_mode();
    let wrap = mode.contains(OutputMode::WRAP_AT_EOL_OUTPUT);
    let processed = mode.contains(OutputMode::PROCESSED_OUTPUT);
    let newline_returns = !mode.contains(OutputMode::DISABLE_NEWLINE_AUTO_RETURN);
    let attributes = screen.attributes();

    let mut position = screen.cursor_position();
    let mut pending_wrap = false;

    // A delayed wrap left by a previous write (or by VT output) becomes a real
    // break before this text starts.
    if let Some(delayed) = screen.text_buffer().cursor().delayed_eol_wrap() {
        screen.text_buffer_mut().cursor_mut().reset_delayed_eol_wrap();
        pending_wrap = wrap && delayed == (position.y, position.x);
    }

    for character in text {
        if processed {
            match character {
                '\0' => {
                    classic_glyph(
                        screen,
                        &mut position,
                        &mut pending_wrap,
                        ' ',
                        attributes,
                        wrap,
                        width,
                        height,
                    );
                }
                '\u{7}' => {}
                '\u{8}' => {
                    pending_wrap = false;
                    position.x = classic_previous_column(screen, position, width);
                }
                '\t' => {
                    let count = (width - position.x).min(8 - (position.x & 7));
                    for _ in 0..count {
                        classic_glyph(
                            screen,
                            &mut position,
                            &mut pending_wrap,
                            ' ',
                            attributes,
                            wrap,
                            width,
                            height,
                        );
                    }
                }
                '\n' => {
                    pending_wrap = false;
                    if let Some(line) = screen.text_buffer_mut().get_row_at_screen_line_mut(position.y) {
                        line.set_wrap(false);
                    }
                    let x = if newline_returns { 0 } else { position.x };
                    position = classic_advance_line(screen, position, x, height);
                }
                '\r' => {
                    pending_wrap = false;
                    position.x = 0;
                }
                control if (control as u32) < 0x20 || control == '\u{7f}' => {
                    // Upstream maps these to the OEM glyph characters; the
                    // portable host has no code-page table, so a space keeps the
                    // cursor honest without inventing a glyph.
                    classic_glyph(
                        screen,
                        &mut position,
                        &mut pending_wrap,
                        ' ',
                        attributes,
                        wrap,
                        width,
                        height,
                    );
                }
                _ => classic_glyph(
                    screen,
                    &mut position,
                    &mut pending_wrap,
                    character,
                    attributes,
                    wrap,
                    width,
                    height,
                ),
            }
        } else {
            classic_glyph(
                screen,
                &mut position,
                &mut pending_wrap,
                character,
                attributes,
                wrap,
                width,
                height,
            );
        }
    }

    let _ = screen.set_cursor_position(Point::new(position.x, position.y));
    if pending_wrap {
        screen.text_buffer_mut().cursor_mut().delay_eol_wrap();
    }
}

/// Moves to the next line, scrolling when the cursor is already on the last.
fn classic_advance_line(screen: &mut ScreenInformation, position: Point, x: i32, height: i32) -> Point {
    let mut y = position.y + 1;
    if y >= height {
        screen.text_buffer_mut().scroll_rows_up(1);
        y = height - 1;
    }
    Point::new(x, y)
}

/// Writes one glyph, taking a pending wrap, the wrap mode and wide glyphs into
/// account, and leaves the cursor one column past it (or pending a wrap).
#[allow(clippy::too_many_arguments)]
fn classic_glyph(
    screen: &mut ScreenInformation,
    position: &mut Point,
    pending_wrap: &mut bool,
    ch: char,
    attributes: TextAttribute,
    wrap: bool,
    width: i32,
    height: i32,
) {
    if *pending_wrap {
        *position = classic_advance_line(screen, *position, 0, height);
        *pending_wrap = false;
    }

    if position.x >= width {
        position.x = width - 1;
    }

    let mut cell = OutputCell::from_char(ch);
    cell.set_attributes(attributes);
    let glyph_width = i32::from(cell.column_width());

    // A combining mark attaches to the glyph before the cursor and does not
    // advance it. At the start of a line it is drawn as a one-cell glyph.
    if glyph_width == 0 && position.x > 0 {
        if let Some(line) = screen.text_buffer_mut().get_row_at_screen_line_mut(position.y) {
            let lead = line.adjust_to_glyph_start(position.x - 1);
            let mut target = *line.get_cell(lead);
            if target.push_char(ch) {
                line.write_printed_cell(lead, target, false, true);
            }
        }
        return;
    }
    let glyph_width = glyph_width.max(1);

    if position.x + glyph_width > width {
        if wrap {
            if let Some(line) = screen.text_buffer_mut().get_row_at_screen_line_mut(position.y) {
                line.set_wrap(true);
            }
            *position = classic_advance_line(screen, *position, 0, height);
        } else {
            position.x = (width - glyph_width).max(0);
        }
    }

    if let Some(line) = screen.text_buffer_mut().get_row_at_screen_line_mut(position.y) {
        line.write_printed_cell(position.x, cell, false, !ch.is_whitespace());
        // The trailing half of a wide glyph belongs to the lead.
        for trailer in 1..glyph_width {
            let column = position.x + trailer;
            if column < width {
                line.write_printed_cell(column, OutputCell::new(), false, false);
            }
        }
    }

    position.x += glyph_width;
    if position.x >= width {
        position.x = width - 1;
        if wrap {
            *pending_wrap = true;
        }
    }
}

/// The column a backspace moves to: the start of the previous glyph.
fn classic_previous_column(screen: &ScreenInformation, position: Point, width: i32) -> i32 {
    if position.x <= 0 {
        return 0;
    }
    let previous = (position.x - 1).clamp(0, width - 1);
    screen
        .text_buffer()
        .get_row_at_screen_line(position.y)
        .map_or(previous, |line| line.adjust_to_glyph_start(previous))
}

/// The four linear fills `FillConsoleOutput` and `WriteConsoleOutput` share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FillMode {
    /// Each input element is the next cell's attribute.
    WriteAttribute,
    /// One attribute repeated over the run.
    FillAttribute,
    /// Each input element is the next cell's character.
    WriteCharacter,
    /// One character repeated over the run.
    FillCharacter,
}

/// Whether a fill covers the whole buffer from its origin.
///
/// PowerShell's `Clear-Host` fills the entire buffer with spaces at `(0, 0)`,
/// which is the call upstream recognises in `FillConsoleOutputCharacterWImpl`
/// (GH#3126).
fn fills_whole_buffer(screen: &ScreenInformation, length: usize, position: (i16, i16)) -> bool {
    let buffer = screen.buffer_size();
    let area = (buffer.width().max(0) as usize).saturating_mul(buffer.height().max(0) as usize);
    position == (0, 0) && length == area
}

/// Upstream's `WriteClearScreen`: clears the screen and the scrollback, homes
/// the cursor, and asks the painter to clear the terminal's history too.
fn clear_screen_and_scrollback(screen: &mut ScreenInformation) {
    screen.clear_text_data();
    screen.text_buffer_mut().clear_scrollback();
    screen.note_scrollback_cleared();
    screen.text_buffer_mut().cursor_mut().set_position(0, 0);
}

/// Upstream's `FillConsoleImpl`: a run of cells from `start`, in reading order,
/// stopping at the last cell of the buffer.
///
/// Returns the input elements consumed and the cells touched. The two differ for
/// a wide glyph, which takes one element and two cells; the caller reports the
/// count its API defines (`lengthRead` for characters, `cellsModified` for
/// attributes).
fn fill_console(
    screen: &mut ScreenInformation,
    mode: FillMode,
    data: &[u16],
    length: usize,
    start: (i16, i16),
) -> (usize, usize) {
    let width = screen.text_buffer().screen_width();
    let height = screen.text_buffer().screen_height();
    let mut x = i32::from(start.0);
    let mut y = i32::from(start.1);
    if data.is_empty() || length == 0 || x < 0 || x >= width || y < 0 || y >= height {
        return (0, 0);
    }

    let repeats = matches!(mode, FillMode::FillAttribute | FillMode::FillCharacter);
    let mut read = 0usize;
    let mut modified = 0usize;

    while y < height && read < length {
        let available = (width - x) as usize;
        let existing: Vec<OutputCell> = match screen.text_buffer().get_row_at_screen_line(y) {
            Some(row) => (0..available).map(|column| *row.get_cell(x + column as i32)).collect(),
            None => break,
        };

        let mut segment: Vec<OutputCell> = Vec::with_capacity(available.min(length - read));
        let mut index = 0usize;
        while segment.len() < available && read < length {
            let value = if repeats { data[0] } else { data[index] };
            match mode {
                FillMode::WriteAttribute | FillMode::FillAttribute => {
                    let mut cell = existing[segment.len()];
                    cell.set_attributes(TextAttribute::from_legacy_word(value));
                    segment.push(cell);
                    modified += 1;
                    read += 1;
                    if !repeats {
                        index += 1;
                    }
                }
                FillMode::WriteCharacter | FillMode::FillCharacter => {
                    let character = char::from_u32(u32::from(value)).unwrap_or(char::REPLACEMENT_CHARACTER);
                    let advance = usize::from(types::codepoint_width(u32::from(character))).max(1);
                    let column = segment.len();
                    if advance == 2 && column + 1 >= available {
                        // A wide glyph cannot be split; upstream pads the last
                        // column with a space and stops this row.
                        let mut cell = OutputCell::from_char(' ');
                        cell.set_attributes(*existing[column].get_attributes());
                        segment.push(cell);
                        modified += 1;
                        read += 1;
                        break;
                    }
                    let mut cell = OutputCell::from_char(character);
                    cell.set_attributes(*existing[column].get_attributes());
                    segment.push(cell);
                    if advance == 2 {
                        let mut trail = OutputCell::new();
                        trail.set_attributes(*existing[column + 1].get_attributes());
                        segment.push(trail);
                    }
                    modified += advance;
                    read += 1;
                    if !repeats {
                        index += 1;
                    }
                }
            }
        }

        if let Some(row) = screen.text_buffer_mut().get_row_at_screen_line_mut(y) {
            row.write_cells(x, &segment, false);
        }
        x = 0;
        y += 1;
    }

    (read, modified)
}

/// Upstream's `ReadOutputStringW`: the characters of `amount` cells from
/// `origin`, in reading order, with a space where a leading or trailing half of
/// a wide glyph was cut off.
fn read_output_characters(screen: &ScreenInformation, origin: (i16, i16), amount: usize) -> Vec<char> {
    let width = screen.text_buffer().screen_width();
    let height = screen.text_buffer().screen_height();
    let mut x = i32::from(origin.0);
    let mut y = i32::from(origin.1);
    if amount == 0 || x < 0 || x >= width || y < 0 || y >= height {
        return Vec::new();
    }

    let mut characters = Vec::with_capacity(amount);
    let mut cells = 0usize;
    let mut last_was_lead = false;

    while y < height && cells < amount {
        let Some(row) = screen.text_buffer().get_row_at_screen_line(y) else {
            break;
        };
        while x < width && cells < amount {
            if row.is_trailing_half(x) {
                // The run started on the second half of a glyph, whose lead is
                // outside it; a space keeps the column count.
                if cells == 0 {
                    characters.push(' ');
                    last_was_lead = false;
                }
            } else {
                let cell = row.get_cell(x);
                let character = cell.chars().chars().next().unwrap_or(' ');
                characters.push(character);
                last_was_lead = cell.column_width() == 2;
            }
            cells += 1;
            x += 1;
        }
        x = 0;
        y += 1;
    }

    // A wide glyph whose trailing half falls outside the run cannot be
    // represented, so upstream pads it with a space.
    if last_was_lead {
        characters.push(' ');
    }

    characters
}

/// The legacy attribute word of every cell from `origin`, in reading order.
fn read_output_attributes(screen: &ScreenInformation, origin: (i16, i16), amount: usize) -> Vec<u16> {
    let width = screen.text_buffer().screen_width();
    let height = screen.text_buffer().screen_height();
    let mut x = i32::from(origin.0);
    let mut y = i32::from(origin.1);
    if amount == 0 || x < 0 || x >= width || y < 0 || y >= height {
        return Vec::new();
    }

    let mut attributes = Vec::with_capacity(amount);
    while y < height && attributes.len() < amount {
        let Some(row) = screen.text_buffer().get_row_at_screen_line(y) else {
            break;
        };
        while x < width && attributes.len() < amount {
            // Both halves of a wide glyph carry the lead's attributes.
            let lead = row.adjust_to_glyph_start(x);
            attributes.push(row.get_cell(lead).get_attributes().to_legacy_word());
            x += 1;
        }
        x = 0;
        y += 1;
    }
    attributes
}

/// Fills `cells` with the requested rectangle, row by row.
fn read_console_output_cells(
    screen: &ScreenInformation,
    cells: &mut [CharInfo],
    region: Viewport,
    read: &mut Viewport,
    code_page: Option<u32>,
) -> HResult {
    let buffer = screen.text_buffer();
    let width = buffer.screen_width();
    let height = buffer.screen_height();

    let stride = region.width().max(0) as usize;
    let left = region.left().max(0);
    let top = region.top().max(0);
    let right = region.right_inclusive().min(width - 1);
    let bottom = region.bottom_inclusive().min(height - 1);

    if stride == 0 || right < left || bottom < top {
        *read = Viewport::from_origin_size(region.origin(), Size::new(0, 0));
        return HResult::S_OK;
    }

    let columns = (right - left + 1) as usize;
    let rows = (bottom - top + 1) as usize;
    let offset_x = (left - region.left()).max(0) as usize;
    let offset_y = (top - region.top()).max(0) as usize;
    let start = offset_y.saturating_mul(stride).saturating_add(offset_x);
    let required = start
        .saturating_add(rows.saturating_sub(1).saturating_mul(stride))
        .saturating_add(columns);
    if cells.len() < required {
        return HResult::E_INVALIDARG;
    }

    for (row_index, y) in (top..=bottom).enumerate() {
        let Some(row) = buffer.get_row_at_screen_line(y) else {
            break;
        };
        let base = start + row_index * stride;
        for column in 0..columns {
            let x = left + column as i32;
            let cell = row.get_cell(x);
            let attributes = cell.get_attributes().to_legacy_word();
            cells[base + column] = match code_page {
                Some(code_page) => {
                    // A narrow cell carries the first encoded byte; a glyph the
                    // code page cannot represent becomes a question mark, and a
                    // blank cell is a space.
                    let text = cell.chars();
                    let text = if text.is_empty() { " " } else { text };
                    let byte = codepage::encode(code_page, text).first().copied().unwrap_or(b'?');
                    let mut info = CharInfo::new(0, attributes);
                    info.set_ascii(byte);
                    info
                }
                None => {
                    let character = cell.chars().encode_utf16().next().unwrap_or(0);
                    CharInfo::new(character, attributes)
                }
            };
        }
    }

    *read = Viewport::from_origin_size(Point::new(left, top), Size::new(columns as i32, rows as i32));
    HResult::S_OK
}

/// Writes a rectangle of `CHAR_INFO` cells, row by row. A narrow cell is
/// decoded from its single byte with `code_page`; a wide cell carries UTF-16.
fn write_console_output_cells(
    screen: &mut ScreenInformation,
    cells: &[CharInfo],
    region: Viewport,
    written: &mut Viewport,
    code_page: Option<u32>,
) -> HResult {
    let width = screen.text_buffer().screen_width();
    let height = screen.text_buffer().screen_height();

    let stride = region.width().max(0) as usize;
    let left = region.left().max(0);
    let top = region.top().max(0);
    let right = region.right_inclusive().min(width - 1);
    let bottom = region.bottom_inclusive().min(height - 1);

    if stride == 0 || right < left || bottom < top {
        *written = Viewport::from_origin_size(region.origin(), Size::new(0, 0));
        return HResult::S_OK;
    }

    let columns = (right - left + 1) as usize;
    let rows = (bottom - top + 1) as usize;
    let offset_x = (left - region.left()).max(0) as usize;
    let offset_y = (top - region.top()).max(0) as usize;
    let start = offset_y.saturating_mul(stride).saturating_add(offset_x);
    let required = start
        .saturating_add(rows.saturating_sub(1).saturating_mul(stride))
        .saturating_add(columns);
    if cells.len() < required {
        *written = Viewport::from_origin_size(region.origin(), Size::new(0, 0));
        return HResult::E_INVALIDARG;
    }

    for (row_index, y) in (top..=bottom).enumerate() {
        let base = start + row_index * stride;
        let mut segment = Vec::with_capacity(columns);
        for column in 0..columns {
            let info = cells[base + column];
            let text = match code_page {
                Some(code_page) => codepage::decode(code_page, &[(info.character() & 0x00ff) as u8]),
                None => String::from_utf16_lossy(&[info.character()]),
            };
            let character = text.chars().next().unwrap_or(' ');
            let mut cell = OutputCell::from_char(character);
            cell.set_attributes(TextAttribute::from_legacy_word(info.attributes));
            segment.push(cell);
        }
        if let Some(row) = screen.text_buffer_mut().get_row_at_screen_line_mut(y) {
            row.write_cells(left, &segment, false);
        }
    }

    *written = Viewport::from_origin_size(Point::new(left, top), Size::new(columns as i32, rows as i32));
    HResult::S_OK
}

/// The fill cell a scroll leaves behind: an all-zero request means "a space in
/// the buffer's current colours", and a control character is written as a
/// space.
fn scroll_fill_cell(screen: &ScreenInformation, fill_character: u16, fill_attribute: u16) -> OutputCell {
    let (character, attributes) = if fill_character == 0 && fill_attribute == 0 {
        (' ', screen.attributes())
    } else {
        let character = char::from_u32(u32::from(fill_character)).unwrap_or(' ');
        let character = if u32::from(character) < 0x20 { ' ' } else { character };
        (character, TextAttribute::from_legacy_word(fill_attribute))
    };

    let mut cell = OutputCell::from_char(character);
    cell.set_attributes(attributes);
    cell
}

/// Upstream's `ScrollRegion`: move a rectangle to `target`, fill the part of the
/// source the copy does not cover, and keep every change inside `clip`.
fn scroll_region(
    screen: &mut ScreenInformation,
    source: Viewport,
    target: (i16, i16),
    clip: Option<Viewport>,
    fill_character: u16,
    fill_attribute: u16,
) {
    let target_origin = Point::new(i32::from(target.0), i32::from(target.1));
    if source.width() <= 0 || source.height() <= 0 || source.origin() == target_origin {
        return;
    }

    let buffer = Viewport::new(Size::new(
        screen.text_buffer().screen_width(),
        screen.text_buffer().screen_height(),
    ));
    let source_origin = source.origin();
    let Some(source) = source.intersection(&buffer) else {
        return;
    };
    let clip = clip.unwrap_or(buffer);
    let Some(clip) = clip.intersection(&buffer) else {
        return;
    };
    let Some(fill) = source.intersection(&clip) else {
        return;
    };

    // A source clipped at the buffer edge moves the target by the same amount.
    let target_origin = Point::new(
        target_origin.x() + source.origin().x() - source_origin.x(),
        target_origin.y() + source.origin().y() - source_origin.y(),
    );
    let target_rect = Viewport::from_origin_size(target_origin, source.size());

    // Take the source before the fill overwrites it.
    let write = target_rect.intersection(&clip);
    let snapshot: Vec<Vec<OutputCell>> = match &write {
        Some(write) => {
            let origin = Point::new(
                source.origin().x() + write.origin().x() - target_origin.x(),
                source.origin().y() + write.origin().y() - target_origin.y(),
            );
            let source_for_write = Viewport::from_origin_size(origin, write.size());
            (source_for_write.top()..=source_for_write.bottom_inclusive())
                .map(|row_line| match screen.text_buffer().get_row_at_screen_line(row_line) {
                    Some(row) => (source_for_write.left()..=source_for_write.right_inclusive())
                        .map(|column| *row.get_cell(column))
                        .collect(),
                    None => Vec::new(),
                })
                .collect()
        }
        None => Vec::new(),
    };

    let fill_cell = scroll_fill_cell(screen, fill_character, fill_attribute);
    for row_line in fill.top()..=fill.bottom_inclusive() {
        let cells = vec![fill_cell; fill.width() as usize];
        if let Some(row) = screen.text_buffer_mut().get_row_at_screen_line_mut(row_line) {
            row.write_cells(fill.left(), &cells, false);
        }
    }

    if let Some(write) = write {
        for (offset, cells) in snapshot.iter().enumerate() {
            if cells.is_empty() {
                continue;
            }
            if let Some(row) = screen
                .text_buffer_mut()
                .get_row_at_screen_line_mut(write.top() + offset as i32)
            {
                row.write_cells(write.left(), cells, false);
            }
        }
    }
}

/// A `ReadConsoleInput` that had nothing to return yet.
///
/// The waiter holds the object's buffer, so the queue's notification can retry
/// the read after the original call has returned.
struct DirectInputWait {
    input: Rc<RefCell<InputBuffer>>,
    max_records: usize,
    peek: bool,
}

impl IWaitRoutine for DirectInputWait {
    fn reply_type(&self) -> ReplyDataType {
        ReplyDataType::Read
    }

    fn notify(
        &mut self,
        _message: &mut ApiMessage,
        reason: WaitTerminationReason,
        _is_unicode: bool,
        num_bytes: &mut usize,
        _control_key_state: &mut u32,
        output_events: &mut Vec<InputRecord>,
    ) -> Option<NtStatus> {
        let events = {
            let mut input = self.input.borrow_mut();
            if self.peek {
                input.peek(self.max_records)
            } else {
                input.read(self.max_records)
            }
        };

        if events.is_empty() {
            // A dying process still has to be answered, with no records.
            if reason.contains(WaitTerminationReason::THREAD_DYING) {
                *num_bytes = 0;
                return Some(NtStatus::SUCCESS);
            }
            return None;
        }

        *num_bytes = events.len() * input_record_wire::INPUT_RECORD_SIZE;
        *output_events = events;
        Some(NtStatus::SUCCESS)
    }
}

/// One pending `ReadConsole`, cooked or raw.
enum ConsoleRead {
    Cooked(CookedReadData<'static>),
    Raw(RawReadData),
}

/// What a read produced, whichever kind it is.
struct ReadOutcome {
    text: String,
    control_key_state: u32,
    pending_input: Option<String>,
}

impl ConsoleRead {
    fn read(&mut self, input: &mut InputBuffer) -> Option<ReadOutcome> {
        match self {
            Self::Cooked(data) => data.read(input).map(|output| ReadOutcome {
                text: output.text,
                control_key_state: u32::from(output.control_key_state.to_console_flags()),
                pending_input: output.pending_input,
            }),
            Self::Raw(data) => data.read(input).map(|text| ReadOutcome {
                text,
                control_key_state: 0,
                pending_input: None,
            }),
        }
    }

    /// The current edit line, empty for a raw read.
    fn text(&self) -> String {
        match self {
            Self::Cooked(data) => data.text(),
            Self::Raw(_) => String::new(),
        }
    }

    /// The caret's offset into the edit line, zero for a raw read.
    fn cursor(&self) -> usize {
        match self {
            Self::Cooked(data) => data.cursor(),
            Self::Raw(_) => 0,
        }
    }

    /// The lines the open popup draws, empty for a raw read.
    fn popup_lines(&self) -> Vec<PopupLine> {
        match self {
            Self::Cooked(data) => data.popup_lines(),
            Self::Raw(_) => Vec::new(),
        }
    }
}

/// Writes `text` into the reply payload and returns its byte length.
///
/// A narrow read encodes with the input code page, as `InputBuffer::Consume`
/// does for `ReadConsoleA`.
fn write_read_text(message: &mut ApiMessage, text: &str, unicode: bool, code_page: u32) -> usize {
    let Ok(buffer) = message.get_output_buffer() else {
        return 0;
    };

    if unicode {
        let mut bytes = 0;
        for unit in text.encode_utf16() {
            if bytes + 2 > buffer.len() {
                break;
            }
            buffer[bytes..bytes + 2].copy_from_slice(&unit.to_le_bytes());
            bytes += 2;
        }
        bytes
    } else {
        // `InputBuffer::Consume` encodes one character at a time and never splits
        // it across calls; the same rule keeps the byte count honest for a
        // multibyte code page.
        let mut bytes = 0;
        for character in text.chars() {
            let mut scratch = [0u8; 4];
            let encoded = codepage::encode(code_page, character.encode_utf8(&mut scratch));
            if encoded.is_empty() || bytes + encoded.len() > buffer.len() {
                break;
            }
            buffer[bytes..bytes + encoded.len()].copy_from_slice(&encoded);
            bytes += encoded.len();
        }
        bytes
    }
}

/// Paints a cooked read's edit line and any open popup to the active screen.
///
/// Upstream's `COOKED_READ_DATA::_redisplay`; the port redraws the whole edit
/// line (and the popup below it) from where the read began, which is simple and
/// correct for the common case.
struct ReadEcho {
    screen: Rc<RefCell<ScreenInformation>>,
    /// Where the read began: the cursor the prompt left.
    origin: Point,
    /// The columns the edit line covered last time, so the next redraw can erase
    /// them.
    columns: i32,
    /// The row the popups started on last time, and how many rows they covered.
    popup_top: i32,
    popup_rows: i32,
    /// `ENABLE_ECHO_INPUT`: whether typed characters are shown.
    echo: bool,
    /// `ENABLE_PROCESSED_INPUT`: whether the finished line ends in `\r\n`.
    processed: bool,
}

impl ReadEcho {
    fn new(screen: Rc<RefCell<ScreenInformation>>, initial_columns: i32, echo: bool, processed: bool) -> Self {
        let mut origin = screen.borrow().cursor_position();
        // `nInitialChars` are already on the screen; begin before them so the
        // first redraw does not print them twice.
        origin.x = (origin.x - initial_columns).max(0);
        Self {
            screen,
            origin,
            columns: 0,
            popup_top: 0,
            popup_rows: 0,
            echo,
            processed,
        }
    }

    /// Redraws the edit line with the caret `cursor` characters in, then the
    /// popup's lines below it.
    fn redisplay(&mut self, text: &str, cursor: usize, popups: &[PopupLine]) {
        if !self.echo {
            return;
        }
        // Clone the handle so the painter's own methods can take `&mut self`
        // while the screen is borrowed.
        let screen_handle = Rc::clone(&self.screen);
        let mut screen = screen_handle.borrow_mut();
        let width = screen.text_buffer().screen_width().max(1);

        // Clear the popup first: it sits below the edit line and a longer line
        // would otherwise overwrite it before it is wiped.
        self.clear_popup_rows(&mut screen);

        let columns = display_columns(text);
        // Scroll the prompt up if the line and its popups do not fit below it.
        let wraps = if columns > 0 {
            (self.origin.x + columns - 1).div_euclid(width)
        } else {
            0
        };
        let needed = 1 + wraps + popups.len() as i32;
        self.ensure_room(&mut screen, needed);

        // Erase the old edit line, then draw the new one.
        let _ = screen.set_cursor_position(self.origin);
        if self.columns > 0 {
            write_classic_text(&mut screen, std::iter::repeat_n(' ', self.columns as usize));
        }
        let _ = screen.set_cursor_position(self.origin);
        write_classic_text(&mut screen, text.chars());
        self.columns = columns;

        // The popups start on the row after the edit line.
        if !popups.is_empty() {
            write_classic_text(&mut screen, "\r\n".chars());
            self.popup_top = screen.cursor_position().y;
            self.popup_rows = popups.len() as i32;
            let saved = screen.attributes();
            for (index, line) in popups.iter().enumerate() {
                let mut padded = clip_to_width(&line.text, width);
                let used = display_columns(&padded);
                padded.extend(std::iter::repeat_n(' ', (width - used).max(0) as usize));
                if line.highlight {
                    let popup = screen.popup_attributes();
                    screen.set_attributes(popup);
                }
                write_classic_text(&mut screen, padded.chars());
                screen.set_attributes(saved);
                if index + 1 < popups.len() {
                    write_classic_text(&mut screen, "\r\n".chars());
                }
            }
            // A full-width row leaves a pending wrap; clear it before moving the
            // caret back to the edit line.
            write_classic_text(&mut screen, "\r".chars());
        }

        let _ = screen.set_cursor_position(self.origin);
        write_classic_text(&mut screen, text.chars().take(cursor));
    }

    /// Scrolls the screen up until `rows` rows fit from `origin` to the bottom,
    /// moving the origin with the content.
    fn ensure_room(&mut self, screen: &mut ScreenInformation, rows: i32) {
        let height = screen.text_buffer().screen_height();
        let available = (height - self.origin.y).max(0);
        if rows > available {
            let scroll = rows - available;
            screen.text_buffer_mut().scroll_rows_up(scroll);
            self.origin.y = (self.origin.y - scroll).max(0);
        }
    }

    /// Wipes the rows the previous popup covered.
    fn clear_popup_rows(&mut self, screen: &mut ScreenInformation) {
        if self.popup_rows <= 0 {
            return;
        }
        let width = screen.text_buffer().screen_width().max(0) as usize;
        let blank = OutputCell::from_str_with_attrs(" ", screen.attributes());
        for offset in 0..self.popup_rows {
            if let Some(row) = screen
                .text_buffer_mut()
                .get_row_at_screen_line_mut(self.popup_top + offset)
            {
                row.write_cells(0, &vec![blank; width], false);
            }
        }
        self.popup_rows = 0;
    }

    /// Finishes the line: put the caret at its end, then write the newline the
    /// client would otherwise have echoed itself.
    fn finish(&mut self, text: &str) {
        if self.echo {
            self.redisplay(text, text.chars().count(), &[]);
        }
        let newline = if self.processed { "\r\n" } else { "\r" };
        let screen_handle = Rc::clone(&self.screen);
        let mut screen = screen_handle.borrow_mut();
        write_classic_text(&mut screen, newline.chars());
    }
}

/// The columns `text` occupies.
fn display_columns(text: &str) -> i32 {
    text.chars()
        .map(|character| i32::from(types::codepoint_width(character as u32)))
        .sum()
}

/// `text` cut so it fits `width` columns.
fn clip_to_width(text: &str, width: i32) -> String {
    let mut columns = 0;
    let mut clipped = String::new();
    for character in text.chars() {
        let advance = i32::from(types::codepoint_width(character as u32));
        if columns + advance > width {
            break;
        }
        columns += advance;
        clipped.push(character);
    }
    clipped
}

/// A `ReadConsole` that is still collecting input.
struct ConsoleReadWait {
    input: Rc<RefCell<InputBuffer>>,
    read: ConsoleRead,
    /// The input code page a narrow (`A`) reply is encoded with.
    code_page: u32,
    /// Paints the edit line while the read waits, when a screen is available.
    echo: Option<ReadEcho>,
}

impl IWaitRoutine for ConsoleReadWait {
    fn reply_type(&self) -> ReplyDataType {
        ReplyDataType::Read
    }

    fn is_raw_read(&self) -> bool {
        matches!(self.read, ConsoleRead::Raw(_))
    }

    fn notify(
        &mut self,
        message: &mut ApiMessage,
        reason: WaitTerminationReason,
        is_unicode: bool,
        num_bytes: &mut usize,
        control_key_state: &mut u32,
        _events: &mut Vec<InputRecord>,
    ) -> Option<NtStatus> {
        let outcome = {
            let mut input = self.input.borrow_mut();
            self.read.read(&mut input)
        };

        match outcome {
            Some(outcome) => {
                let line = self.read.text();
                if let Some(echo) = self.echo.as_mut() {
                    echo.finish(&line);
                }
                *control_key_state = outcome.control_key_state;
                *num_bytes = write_read_text(message, &outcome.text, is_unicode, self.code_page);
                Some(NtStatus::SUCCESS)
            }
            // A dying process still has to be answered, with no characters.
            None if reason.contains(WaitTerminationReason::THREAD_DYING) => {
                *num_bytes = 0;
                Some(NtStatus::SUCCESS)
            }
            None => {
                let line = self.read.text();
                let cursor = self.read.cursor();
                let popups = self.read.popup_lines();
                if let Some(echo) = self.echo.as_mut() {
                    echo.redisplay(&line, cursor, &popups);
                }
                None
            }
        }
    }
}

#[allow(unused_variables)]
impl IApiRoutines for HostRoutines {
    fn write_console_w(
        &mut self,
        screen: &Rc<RefCell<ScreenInformation>>,
        text: &[u16],
        characters_read: &mut usize,
    ) -> ConsoleApiResult {
        let count = count_units(text);
        let decoded: String = char::decode_utf16(text.iter().copied())
            .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        self.write_console(screen, &decoded);
        *characters_read = count;
        ConsoleApiResult::Done
    }

    fn write_console_a(
        &mut self,
        screen: &Rc<RefCell<ScreenInformation>>,
        text: &[u8],
        characters_read: &mut usize,
    ) -> ConsoleApiResult {
        let decoded = codepage::decode(self.output_code_page(), text);
        self.write_console(screen, &decoded);
        *characters_read = text.len();
        ConsoleApiResult::Done
    }

    fn get_console_input_mode(&mut self, input: &InputBuffer) -> InputMode {
        input.modes()
    }

    fn read_console(
        &mut self,
        input: &Rc<RefCell<InputBuffer>>,
        message: &mut ApiMessage,
        initial_data: &[u16],
        exe_name: &[u16],
        read_handle: &mut InputReadHandleData,
        unicode: bool,
        client: *mut c_void,
        ctrl_wakeup_mask: u32,
        control_key_state: &mut u32,
        bytes_written: &mut usize,
    ) -> ConsoleApiResult {
        let code_page = self.input_code_page();
        let capacity = match message.get_output_buffer() {
            Ok(buffer) => buffer.len() / if unicode { 2 } else { 1 },
            Err(status) => return ConsoleApiResult::Failed(status),
        };
        if capacity == 0 {
            *bytes_written = 0;
            return ConsoleApiResult::Done;
        }

        let initial = String::from_utf16_lossy(initial_data);
        let exe_name = String::from_utf16_lossy(exe_name);
        let modes = input.borrow().modes();
        // Upstream's `ReadConsoleImpl` picks the line-input path by
        // `ENABLE_LINE_INPUT`; `ENABLE_PROCESSED_INPUT` only decides how the
        // characters are handled inside it.
        let cooked = modes.contains(InputMode::LINE);
        let screen = self.state.as_ref().and_then(|state| state.borrow().screen.clone());
        // The popup sizes itself to half the real screen, not a guess.
        let viewport_height = screen.as_ref().map_or(READ_VIEWPORT_HEIGHT, |screen| {
            screen.borrow().text_buffer().screen_height()
        });
        // A cooked read echoes the line it collects; a raw read does not.
        let mut echo = if cooked {
            let initial_columns = initial
                .chars()
                .map(|character| i32::from(types::codepoint_width(character as u32)))
                .sum();
            screen.map(|screen| ReadEcho::new(screen, initial_columns, modes.contains(InputMode::ECHO), true))
        } else {
            None
        };
        let mut read = if cooked {
            // The cooked read records finished lines in the console's history,
            // which the IO loop and this routine share.
            let history = {
                let mut console = self.console.borrow_mut();
                console.history_mut().find_or_create(&exe_name, DEFAULT_MAX_COMMANDS)
            };
            ConsoleRead::Cooked(CookedReadData::new(
                modes,
                viewport_height,
                ctrl_wakeup_mask,
                &initial,
                Some(history),
            ))
        } else {
            ConsoleRead::Raw(RawReadData::new(capacity))
        };

        let outcome = {
            let mut input = input.borrow_mut();
            read.read(&mut input)
        };
        if let Some(outcome) = outcome {
            if let Some(echo) = echo.as_mut() {
                echo.finish(&read.text());
            }
            *control_key_state = outcome.control_key_state;
            *bytes_written = write_read_text(message, &outcome.text, unicode, code_page);
            if let Some(pending) = outcome.pending_input {
                read_handle.save_multiline_pending_input(&pending);
            }
            return ConsoleApiResult::Done;
        }

        // Nothing to finish yet: queue the read so the next record completes it.
        if let Some(echo) = echo.as_mut() {
            let popups = read.popup_lines();
            echo.redisplay(&read.text(), read.cursor(), &popups);
        }
        let waiter = ConsoleReadWait {
            input: Rc::clone(input),
            read,
            code_page,
            echo,
        };
        let status = ConsoleWaitBlock::create_wait(message, Box::new(waiter));
        if status == HResult::S_OK {
            ConsoleApiResult::Wait
        } else {
            ConsoleApiResult::Failed(status)
        }
    }

    fn get_console_input(
        &mut self,
        input: &Rc<RefCell<InputBuffer>>,
        events: &mut Vec<InputRecord>,
        max_records: usize,
        read_handle: &mut InputReadHandleData,
        unicode: bool,
        peek: bool,
        wait_allowed: bool,
        message: &mut ApiMessage,
    ) -> ConsoleApiResult {
        if max_records == 0 {
            return ConsoleApiResult::Done;
        }

        let taken = {
            let mut buffer = input.borrow_mut();
            if peek {
                buffer.peek(max_records)
            } else {
                buffer.read(max_records)
            }
        };
        if !taken.is_empty() {
            events.extend(taken);
            return ConsoleApiResult::Done;
        }
        if !wait_allowed {
            return ConsoleApiResult::Done;
        }

        // Nothing arrived: queue the read so the next record written to this
        // buffer finishes it (`ConsoleWaitQueue::s_CreateWait`).
        let waiter = DirectInputWait {
            input: Rc::clone(input),
            max_records,
            peek,
        };
        let status = ConsoleWaitBlock::create_wait(message, Box::new(waiter));
        if status == HResult::S_OK {
            ConsoleApiResult::Wait
        } else {
            ConsoleApiResult::Failed(status)
        }
    }

    fn get_console_input_code_page(&mut self) -> u32 {
        self.input_code_page()
    }

    fn get_console_output_code_page(&mut self) -> u32 {
        self.output_code_page()
    }

    fn get_console_output_mode(&mut self, screen: &ScreenInformation) -> OutputMode {
        screen.output_mode()
    }

    fn set_console_input_mode(&mut self, input: &mut InputBuffer, mode: InputMode) -> HResult {
        input.set_modes(mode);
        HResult::S_OK
    }

    fn set_console_output_mode(&mut self, screen: &mut ScreenInformation, mode: OutputMode) -> HResult {
        screen.set_output_mode(mode);
        HResult::S_OK
    }

    fn number_of_console_input_events(&mut self, input: &InputBuffer) -> u32 {
        u32::try_from(input.len()).unwrap_or(u32::MAX)
    }

    fn get_console_lang_id(&mut self) -> Result<u16, HResult> {
        // Upstream reports the loader's locale only for an East Asian code page;
        // otherwise the call is not supported.
        Err(HResult::E_NOTIMPL)
    }

    fn set_console_input_code_page(&mut self, code_page: u32) -> HResult {
        let mut console = self.console.borrow_mut();
        console.set_code_page(code_page);
        console.set_default_code_page(code_page);
        HResult::S_OK
    }

    fn set_console_output_code_page(&mut self, code_page: u32) -> HResult {
        let mut console = self.console.borrow_mut();
        console.set_output_code_page(code_page);
        console.set_default_output_code_page(code_page);
        HResult::S_OK
    }

    fn set_console_active_screen_buffer(&mut self, screen: &ScreenInformation) {}

    fn flush_console_input_buffer(&mut self, input: &mut InputBuffer) {
        input.flush();
    }

    fn get_console_cursor_info(&mut self, screen: &ScreenInformation) -> (u32, bool) {
        (self.cursor_size, self.cursor_visible)
    }

    fn set_console_cursor_info(&mut self, screen: &mut ScreenInformation, cursor_size: u32, visible: bool) -> HResult {
        self.cursor_size = cursor_size;
        self.cursor_visible = visible;
        screen.set_cursor_information(cursor_size, visible);
        HResult::S_OK
    }

    fn set_console_text_attribute(&mut self, screen: &mut ScreenInformation, attributes: u16) -> HResult {
        self.attributes = attributes & 0x00ff;
        screen.set_attributes(TextAttribute::from_legacy_word(attributes));
        HResult::S_OK
    }

    fn get_console_screen_buffer_info(&mut self, screen: &ScreenInformation) -> ConsoleScreenBufferInfoEx {
        let size = screen.buffer_size();
        let cursor = screen.cursor_position();
        let window = screen.viewport();
        let width = size.width().max(0) as i16;
        let height = size.height().max(0) as i16;

        ConsoleScreenBufferInfoEx {
            size: (width, height),
            cursor_position: (cursor.x.max(0) as i16, cursor.y.max(0) as i16),
            window: (
                window.left().max(0) as i16,
                window.top().max(0) as i16,
                window.right_inclusive().max(0) as i16,
                window.bottom_inclusive().max(0) as i16,
            ),
            attributes: self.attributes,
            maximum_window_size: (width, height),
            popup_attributes: 0x0007,
            fullscreen_supported: false,
            color_table: [0; 16],
        }
    }

    fn set_console_screen_buffer_info(
        &mut self,
        screen: &mut ScreenInformation,
        info: &ConsoleScreenBufferInfoEx,
    ) -> HResult {
        HResult::E_NOTIMPL
    }

    fn set_console_screen_buffer_size(&mut self, screen: &mut ScreenInformation, size: (i16, i16)) -> HResult {
        let (columns, rows) = size;
        if columns <= 0 || rows <= 0 {
            return HResult::E_INVALIDARG;
        }
        let columns = i32::from(columns);
        let rows = i32::from(rows);

        // Reflow the text into the new width and follow it with the window; the
        // buffer clamps the cursor into the new bounds.
        screen.text_buffer_mut().resize(columns, rows);
        screen.set_viewport(Viewport::new(Size::new(columns, rows)), true);
        HResult::S_OK
    }

    fn set_console_cursor_position(&mut self, screen: &mut ScreenInformation, position: (i16, i16)) -> HResult {
        if screen.set_cursor_position(Point::new(i32::from(position.0), i32::from(position.1))) {
            HResult::S_OK
        } else {
            HResult::E_INVALIDARG
        }
    }

    fn get_largest_console_window_size(&mut self, screen: &ScreenInformation) -> (i16, i16) {
        let size = screen.buffer_size();
        (size.width().max(0) as i16, size.height().max(0) as i16)
    }

    fn fill_console_output_attribute(
        &mut self,
        screen: &mut ScreenInformation,
        attribute: u16,
        length: usize,
        position: (i16, i16),
        written: &mut usize,
        powershell: bool,
    ) -> HResult {
        // PowerShell's Clear-Host follows the character fill with the same
        // whole-buffer pattern; upstream ignores it because the clear already
        // happened (GH#3126).
        if powershell && fills_whole_buffer(screen, length, position) && attribute == 0x0007 {
            *written = length;
            return HResult::S_OK;
        }
        let (_, cells) = fill_console(screen, FillMode::FillAttribute, &[attribute], length, position);
        *written = cells;
        HResult::S_OK
    }

    fn fill_console_output_character_w(
        &mut self,
        screen: &mut ScreenInformation,
        character: u16,
        length: usize,
        position: (i16, i16),
        written: &mut usize,
        powershell: bool,
    ) -> HResult {
        // PowerShell's Clear-Host: a whole-buffer fill of spaces at the origin
        // is its way of asking for a clear, and upstream answers with the VT
        // clear sequence so the terminal's scrollback empties too (GH#3126).
        if powershell && fills_whole_buffer(screen, length, position) && character == u16::from(b' ') {
            clear_screen_and_scrollback(screen);
            *written = length;
            return HResult::S_OK;
        }
        let (read, _) = fill_console(screen, FillMode::FillCharacter, &[character], length, position);
        *written = read;
        HResult::S_OK
    }

    fn fill_console_output_character_a(
        &mut self,
        screen: &mut ScreenInformation,
        character: u8,
        length: usize,
        position: (i16, i16),
        written: &mut usize,
    ) -> HResult {
        let code_page = self.output_code_page();
        let wide: Vec<u16> = codepage::decode(code_page, &[character]).encode_utf16().collect();
        if wide.is_empty() {
            *written = 0;
            return HResult::S_OK;
        }
        let (read, _) = fill_console(screen, FillMode::FillCharacter, &wide, length, position);
        *written = read;
        HResult::S_OK
    }

    fn set_console_window_info(&mut self, screen: &mut ScreenInformation, absolute: bool, window: Viewport) -> HResult {
        if window.width() <= 0 || window.height() <= 0 {
            return HResult::E_INVALIDARG;
        }

        if absolute {
            let buffer = screen.buffer_size();
            if window.right_inclusive() >= buffer.width() || window.bottom_inclusive() >= buffer.height() {
                return HResult::E_INVALIDARG;
            }
            screen.set_viewport(window, true);
            HResult::S_OK
        } else if screen.set_viewport_origin(false, window.origin(), true) {
            HResult::S_OK
        } else {
            HResult::E_INVALIDARG
        }
    }

    fn scroll_console_screen_buffer_w(
        &mut self,
        screen: &mut ScreenInformation,
        source: Viewport,
        target: (i16, i16),
        clip: Option<Viewport>,
        fill_character: u16,
        fill_attribute: u16,
        cmd_shim: bool,
    ) -> HResult {
        // cmd's `cls` scrolls the whole buffer away; upstream recognises the
        // exact call and writes a clear instead, so the terminal's scrollback
        // empties (GH#3126).
        if cmd_shim {
            let buffer = screen.buffer_size();
            let clears = source.origin().x() <= 0
                && source.origin().y() <= 0
                && source.right_inclusive() >= buffer.right_inclusive()
                && source.bottom_inclusive() >= buffer.bottom_inclusive()
                && i32::from(target.0) == 0
                && i32::from(target.1) <= -buffer.height()
                && clip.is_none()
                && fill_character == u16::from(b' ')
                && fill_attribute == screen.attributes().to_legacy_word();
            if clears {
                clear_screen_and_scrollback(screen);
                return HResult::S_OK;
            }
        }
        scroll_region(screen, source, target, clip, fill_character, fill_attribute);
        HResult::S_OK
    }

    fn scroll_console_screen_buffer_a(
        &mut self,
        screen: &mut ScreenInformation,
        source: Viewport,
        target: (i16, i16),
        clip: Option<Viewport>,
        fill_character: u8,
        fill_attribute: u16,
    ) -> HResult {
        let code_page = self.output_code_page();
        let fill_character = codepage::decode(code_page, &[fill_character])
            .encode_utf16()
            .next()
            .unwrap_or(0);
        scroll_region(screen, source, target, clip, fill_character, fill_attribute);
        HResult::S_OK
    }

    fn write_console_input_w(
        &mut self,
        input: &mut InputBuffer,
        records: &[InputRecord],
        written: &mut usize,
        append: bool,
    ) -> HResult {
        *written = if append {
            input.write_events(records.iter().cloned())
        } else {
            input.prepend(records.iter().cloned())
        };
        HResult::S_OK
    }

    fn write_console_input_a(
        &mut self,
        input: &mut InputBuffer,
        records: &[InputRecord],
        written: &mut usize,
        append: bool,
    ) -> HResult {
        self.write_console_input_w(input, records, written, append)
    }

    fn read_console_output_attribute(
        &mut self,
        screen: &ScreenInformation,
        position: (i16, i16),
        buffer: &mut [u16],
        written: &mut usize,
    ) -> HResult {
        let attributes = read_output_attributes(screen, position, buffer.len());
        let count = attributes.len().min(buffer.len());
        buffer[..count].copy_from_slice(&attributes[..count]);
        *written = count;
        HResult::S_OK
    }

    fn read_console_output_character_w(
        &mut self,
        screen: &ScreenInformation,
        position: (i16, i16),
        buffer: &mut [u16],
        written: &mut usize,
    ) -> HResult {
        let characters = read_output_characters(screen, position, buffer.len());
        // Upstream writes nothing when the whole result does not fit.
        if characters.len() <= buffer.len() {
            for (slot, character) in buffer.iter_mut().zip(&characters) {
                *slot = u16::try_from(u32::from(*character)).unwrap_or(0);
            }
            *written = characters.len();
        } else {
            *written = 0;
        }
        HResult::S_OK
    }

    fn read_console_output_character_a(
        &mut self,
        screen: &ScreenInformation,
        position: (i16, i16),
        buffer: &mut [u8],
        written: &mut usize,
    ) -> HResult {
        let code_page = self.output_code_page();
        let characters = read_output_characters(screen, position, buffer.len());
        if characters.len() <= buffer.len() {
            for (slot, character) in buffer.iter_mut().zip(&characters) {
                *slot = codepage::encode(code_page, &character.to_string())
                    .first()
                    .copied()
                    .unwrap_or(b'?');
            }
            *written = characters.len();
        } else {
            *written = 0;
        }
        HResult::S_OK
    }

    fn write_console_output_character_a(
        &mut self,
        screen: &mut ScreenInformation,
        text: &[u8],
        position: (i16, i16),
        used: &mut usize,
    ) -> HResult {
        let code_page = self.output_code_page();
        let wide_text = codepage::decode(code_page, text);
        let wide: Vec<u16> = wide_text.encode_utf16().collect();
        let (read, _) = fill_console(screen, FillMode::WriteCharacter, &wide, wide.len(), position);
        // The narrow API reports the bytes consumed, not the code units written.
        let consumed = String::from_utf16_lossy(&wide[..read.min(wide.len())]);
        *used = codepage::encode(code_page, &consumed).len();
        HResult::S_OK
    }

    fn write_console_output_character_w(
        &mut self,
        screen: &mut ScreenInformation,
        text: &[u16],
        position: (i16, i16),
        used: &mut usize,
    ) -> HResult {
        let (read, _) = fill_console(screen, FillMode::WriteCharacter, text, text.len(), position);
        *used = read;
        HResult::S_OK
    }

    fn write_console_output_attribute(
        &mut self,
        screen: &mut ScreenInformation,
        attributes: &[u16],
        position: (i16, i16),
        used: &mut usize,
    ) -> HResult {
        let (_, cells) = fill_console(screen, FillMode::WriteAttribute, attributes, attributes.len(), position);
        *used = cells;
        HResult::S_OK
    }

    fn write_console_output_a(
        &mut self,
        screen: &mut ScreenInformation,
        buffer: &mut [CharInfo],
        region: Viewport,
        written: &mut Viewport,
    ) -> HResult {
        let code_page = self.output_code_page();
        write_console_output_cells(screen, buffer, region, written, Some(code_page))
    }

    fn write_console_output_w(
        &mut self,
        screen: &mut ScreenInformation,
        buffer: &mut [CharInfo],
        region: Viewport,
        written: &mut Viewport,
    ) -> HResult {
        write_console_output_cells(screen, buffer, region, written, None)
    }

    fn read_console_output_a(
        &mut self,
        screen: &ScreenInformation,
        buffer: &mut [CharInfo],
        region: Viewport,
        read: &mut Viewport,
    ) -> HResult {
        let code_page = self.output_code_page();
        read_console_output_cells(screen, buffer, region, read, Some(code_page))
    }

    fn read_console_output_w(
        &mut self,
        screen: &ScreenInformation,
        buffer: &mut [CharInfo],
        region: Viewport,
        read: &mut Viewport,
    ) -> HResult {
        read_console_output_cells(screen, buffer, region, read, None)
    }

    fn get_console_title_w(
        &mut self,
        buffer: &mut [u16],
        written: &mut usize,
        needed: &mut usize,
        original: bool,
    ) -> HResult {
        let console = self.console.borrow();
        let title = if original {
            console.original_title()
        } else {
            console.title()
        };
        let units: Vec<u16> = title.encode_utf16().collect();
        *needed = units.len();
        let count = units.len().min(buffer.len());
        buffer[..count].copy_from_slice(&units[..count]);
        *written = count;
        HResult::S_OK
    }

    fn get_console_title_a(
        &mut self,
        buffer: &mut [u8],
        written: &mut usize,
        needed: &mut usize,
        original: bool,
    ) -> HResult {
        let code_page = self.output_code_page();
        let console = self.console.borrow();
        let title = if original {
            console.original_title()
        } else {
            console.title()
        };
        let bytes = codepage::encode(code_page, title);
        *needed = bytes.len();
        let count = bytes.len().min(buffer.len());
        buffer[..count].copy_from_slice(&bytes[..count]);
        *written = count;
        HResult::S_OK
    }

    fn set_console_title_w(&mut self, title: &[u16]) -> HResult {
        let title = wide_string(title);
        self.console.borrow_mut().set_title(&title);
        HResult::S_OK
    }

    fn set_console_title_a(&mut self, title: &[u8]) -> HResult {
        let code_page = self.output_code_page();
        let title = narrow_string(title, code_page);
        self.console.borrow_mut().set_title(&title);
        HResult::S_OK
    }

    fn generate_console_ctrl_event(&mut self, event: u32, process_group_id: u32) -> HResult {
        // `ServerGenerateConsoleCtrlEvent` resolves the group against the
        // process list, which lives with the IO loop. Queue the request; the
        // loop delivers it to the matching group.
        self.ctrl.borrow_mut().request(event, process_group_id);
        HResult::S_OK
    }

    fn get_console_font_size(&mut self, screen: &ScreenInformation, font_index: u32, size: &mut (i16, i16)) -> HResult {
        HResult::E_NOTIMPL
    }

    fn get_current_console_font(
        &mut self,
        screen: &ScreenInformation,
        maximum_window: bool,
        info: &mut ConsoleFontInfoEx,
    ) -> HResult {
        HResult::E_NOTIMPL
    }

    fn add_console_alias_a(&mut self, source: &[u8], target: &[u8], exe_name: &[u8]) -> HResult {
        let code_page = self.input_code_page();
        self.add_alias(
            narrow_string(source, code_page),
            narrow_string(target, code_page),
            narrow_string(exe_name, code_page),
        )
    }

    fn add_console_alias_w(&mut self, source: &[u16], target: &[u16], exe_name: &[u16]) -> HResult {
        self.add_alias(wide_string(source), wide_string(target), wide_string(exe_name))
    }

    fn get_console_alias_a(
        &mut self,
        source: &[u8],
        target: &mut [u8],
        written: &mut usize,
        exe_name: &[u8],
    ) -> HResult {
        let code_page = self.input_code_page();
        let value = self.alias_target(&narrow_string(source, code_page), &narrow_string(exe_name, code_page));
        self.write_alias_target_a(value, target, written)
    }

    fn get_console_alias_w(
        &mut self,
        source: &[u16],
        target: &mut [u16],
        written: &mut usize,
        exe_name: &[u16],
    ) -> HResult {
        let value = self.alias_target(&wide_string(source), &wide_string(exe_name));
        self.write_alias_target_w(value, target, written)
    }

    fn get_console_aliases_length_a(&mut self, exe_name: &[u8], length: &mut usize) -> HResult {
        let code_page = self.input_code_page();
        let entries = self.alias_list(&narrow_string(exe_name, code_page));
        *length = nul_terminated_bytes(entries.iter().map(String::as_str), code_page).len();
        HResult::S_OK
    }

    fn get_console_aliases_length_w(&mut self, exe_name: &[u16], length: &mut usize) -> HResult {
        let entries = self.alias_list(&wide_string(exe_name));
        *length = nul_terminated_wide(entries.iter().map(String::as_str)).len();
        HResult::S_OK
    }

    fn get_console_alias_exes_length_a(&mut self, length: &mut usize) -> HResult {
        let code_page = self.input_code_page();
        *length = nul_terminated_bytes(self.aliases.keys().map(String::as_str), code_page).len();
        HResult::S_OK
    }

    fn get_console_alias_exes_length_w(&mut self, length: &mut usize) -> HResult {
        *length = nul_terminated_wide(self.aliases.keys().map(String::as_str)).len();
        HResult::S_OK
    }

    fn get_console_aliases_a(&mut self, exe_name: &[u8], aliases: &mut [u8], written: &mut usize) -> HResult {
        let code_page = self.input_code_page();
        let entries = self.alias_list(&narrow_string(exe_name, code_page));
        let blob = nul_terminated_bytes(entries.iter().map(String::as_str), code_page);
        copy_byte_blob(&blob, aliases, written)
    }

    fn get_console_aliases_w(&mut self, exe_name: &[u16], aliases: &mut [u16], written: &mut usize) -> HResult {
        let entries = self.alias_list(&wide_string(exe_name));
        let blob = nul_terminated_wide(entries.iter().map(String::as_str));
        copy_wide_blob(&blob, aliases, written)
    }

    fn get_console_alias_exes_a(&mut self, aliases: &mut [u8], written: &mut usize) -> HResult {
        let code_page = self.input_code_page();
        let blob = nul_terminated_bytes(self.aliases.keys().map(String::as_str), code_page);
        copy_byte_blob(&blob, aliases, written)
    }

    fn get_console_alias_exes_w(&mut self, aliases: &mut [u16], written: &mut usize) -> HResult {
        let blob = nul_terminated_wide(self.aliases.keys().map(String::as_str));
        copy_wide_blob(&blob, aliases, written)
    }

    fn expunge_console_command_history_a(&mut self, exe_name: &[u8]) -> HResult {
        let code_page = self.input_code_page();
        self.empty_history(&narrow_string(exe_name, code_page));
        HResult::S_OK
    }

    fn expunge_console_command_history_w(&mut self, exe_name: &[u16]) -> HResult {
        self.empty_history(&wide_string(exe_name));
        HResult::S_OK
    }

    fn set_console_number_of_commands_a(&mut self, exe_name: &[u8], commands: u32) -> HResult {
        let code_page = self.input_code_page();
        self.realloc_history(&narrow_string(exe_name, code_page), commands);
        HResult::S_OK
    }

    fn set_console_number_of_commands_w(&mut self, exe_name: &[u16], commands: u32) -> HResult {
        self.realloc_history(&wide_string(exe_name), commands);
        HResult::S_OK
    }

    fn get_console_command_history_length_a(&mut self, exe_name: &[u8], length: &mut usize) -> HResult {
        let code_page = self.input_code_page();
        let entries = self.history_entries(&narrow_string(exe_name, code_page));
        *length = nul_terminated_bytes(entries.iter().map(String::as_str), code_page).len();
        HResult::S_OK
    }

    fn get_console_command_history_length_w(&mut self, exe_name: &[u16], length: &mut usize) -> HResult {
        let entries = self.history_entries(&wide_string(exe_name));
        *length = nul_terminated_wide(entries.iter().map(String::as_str)).len();
        HResult::S_OK
    }

    fn get_console_command_history_a(&mut self, exe_name: &[u8], history: &mut [u8], written: &mut usize) -> HResult {
        let code_page = self.input_code_page();
        let entries = self.history_entries(&narrow_string(exe_name, code_page));
        let blob = nul_terminated_bytes(entries.iter().map(String::as_str), code_page);
        copy_byte_blob(&blob, history, written)
    }

    fn get_console_command_history_w(&mut self, exe_name: &[u16], history: &mut [u16], written: &mut usize) -> HResult {
        let entries = self.history_entries(&wide_string(exe_name));
        let blob = nul_terminated_wide(entries.iter().map(String::as_str));
        copy_wide_blob(&blob, history, written)
    }

    fn get_console_display_mode(&mut self) -> u32 {
        0
    }

    fn set_console_display_mode(
        &mut self,
        screen: &mut ScreenInformation,
        flags: u32,
        size: &mut (i16, i16),
    ) -> HResult {
        HResult::E_NOTIMPL
    }

    fn get_console_history_info(&mut self, info: &mut ConsoleHistoryInfo) {
        let console = self.console.borrow();
        *info = ConsoleHistoryInfo {
            cb_size: ConsoleHistoryInfo::SIZE,
            history_buffer_size: console.history_buffer_size(),
            number_of_history_buffers: console.number_of_history_buffers(),
            flags: u32::from(console.flags().contains(ConsoleFlags::HISTORY_NODUP)),
        };
    }

    fn set_console_history_info(&mut self, info: &ConsoleHistoryInfo) -> HResult {
        let mut console = self.console.borrow_mut();
        console.set_history_settings(info.history_buffer_size, info.number_of_history_buffers);
        console
            .flags_mut()
            .set(ConsoleFlags::HISTORY_NODUP, info.flags & 1 != 0);
        console
            .history_mut()
            .resize_all(i32::try_from(info.history_buffer_size).unwrap_or(i32::MAX));
        HResult::S_OK
    }

    fn get_console_process_list(&mut self, buffer: &mut [u32]) -> Result<usize, usize> {
        let Some(processes) = &self.processes else {
            return Ok(0);
        };
        match processes.borrow().get_process_list(buffer) {
            Ok(count) => Ok(count),
            Err(ProcessListError::NotSufficientBuffer { required }) => Err(required),
        }
    }

    fn set_current_console_font(
        &mut self,
        screen: &mut ScreenInformation,
        maximum_window: bool,
        info: &ConsoleFontInfoEx,
    ) -> HResult {
        HResult::E_NOTIMPL
    }

    fn get_number_of_console_mouse_buttons(&mut self) -> u32 {
        3
    }

    fn get_console_window(&mut self) -> *mut c_void {
        // Upstream returns a real hidden window in pty mode; Cygwin silently
        // disables its console when this is null (getset.cpp, GH#13066).
        if self.window.is_none() {
            self.window = PseudoWindow::create();
        }
        self.window.as_ref().map_or(std::ptr::null_mut(), PseudoWindow::hwnd)
    }

    fn get_console_selection_info(&mut self) -> ConsoleSelectionInfo {
        ConsoleSelectionInfo::default()
    }
}

/// The UTF-16 code units `text` occupies, counting a surrogate pair as two.
fn count_units(text: &[u16]) -> usize {
    text.len()
}

/// `ERROR_GEN_FAILURE`, what the alias lookup reports when there is no alias.
const ERROR_GEN_FAILURE: u32 = 31;
/// `ERROR_INSUFFICIENT_BUFFER`, when the caller's buffer cannot hold the alias.
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
/// `ERROR_BUFFER_OVERFLOW`, when a list does not fit the caller's buffer.
const ERROR_BUFFER_OVERFLOW: u32 = 111;

/// Decodes a wide API string, stopping at the first NUL.
fn wide_string(text: &[u16]) -> String {
    let end = text.iter().position(|&unit| unit == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

/// Decodes a narrow API string in `code_page`, stopping at the first NUL.
fn narrow_string(text: &[u8], code_page: u32) -> String {
    let end = text.iter().position(|&byte| byte == 0).unwrap_or(text.len());
    codepage::decode(code_page, &text[..end])
}

/// Copies `text` into a wide buffer, returning the units written.
fn write_wide_into(text: &str, buffer: &mut [u16]) -> usize {
    let mut written = 0;
    for unit in text.encode_utf16() {
        if written >= buffer.len() {
            break;
        }
        buffer[written] = unit;
        written += 1;
    }
    written
}

/// The NUL-terminated wide blob a list API returns.
fn nul_terminated_wide<'a>(entries: impl IntoIterator<Item = &'a str>) -> Vec<u16> {
    let mut blob = Vec::new();
    for entry in entries {
        blob.extend(entry.encode_utf16());
        blob.push(0);
    }
    blob
}

/// The NUL-terminated byte blob a list API returns, encoded in `code_page`.
fn nul_terminated_bytes<'a>(entries: impl IntoIterator<Item = &'a str>, code_page: u32) -> Vec<u8> {
    let mut blob = Vec::new();
    for entry in entries {
        blob.extend_from_slice(&codepage::encode(code_page, entry));
        blob.push(0);
    }
    blob
}

/// Copies a wide list blob into a caller buffer.
fn copy_wide_blob(blob: &[u16], buffer: &mut [u16], written: &mut usize) -> HResult {
    if blob.len() > buffer.len() {
        *written = 0;
        return HResult::from_win32(ERROR_BUFFER_OVERFLOW);
    }
    buffer[..blob.len()].copy_from_slice(blob);
    *written = blob.len();
    HResult::S_OK
}

/// Copies a byte list blob into a caller buffer.
fn copy_byte_blob(blob: &[u8], buffer: &mut [u8], written: &mut usize) -> HResult {
    if blob.len() > buffer.len() {
        *written = 0;
        return HResult::from_win32(ERROR_BUFFER_OVERFLOW);
    }
    buffer[..blob.len()].copy_from_slice(blob);
    *written = blob.len();
    HResult::S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> ScreenInformation {
        ScreenInformation::new(10, 5, 0, TextAttribute::new(), TextAttribute::new())
    }

    fn write(host: &mut HostRoutines, screen: &mut ScreenInformation, text: &str) -> usize {
        host.write_console_into(screen, text);
        text.encode_utf16().count()
    }

    #[test]
    fn writing_text_advances_the_cursor() {
        let mut host = HostRoutines::new();
        let mut screen = screen();

        assert_eq!(write(&mut host, &mut screen, "hi"), 2);
        assert_eq!(screen.cursor_position(), Point::new(2, 0));
    }

    #[test]
    fn a_combining_mark_joins_the_previous_glyph() {
        let mut host = HostRoutines::new();
        let mut screen = screen();

        write(&mut host, &mut screen, "e\u{0301}x");

        assert_eq!(screen.cursor_position(), Point::new(2, 0));
        let row = screen.text_buffer().get_row_at_screen_line(0).expect("row 0");
        assert_eq!(row.get_cell(0).chars(), "e\u{0301}");
        assert_eq!(row.get_cell(1).chars(), "x");
    }

    #[test]
    fn written_cells_carry_the_current_attribute() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        let mut attributes = TextAttribute::new();
        attributes.set_indexed_foreground(1);
        screen.set_attributes(attributes);

        write(&mut host, &mut screen, "hi");

        assert_eq!(
            screen
                .text_buffer()
                .get_cell_data_at(0, 0)
                .map(|cell| cell.get_attributes().get_foreground().get_index()),
            Some(1)
        );
    }

    #[test]
    fn a_line_feed_at_the_bottom_scrolls() {
        let mut host = HostRoutines::new();
        let mut screen = ScreenInformation::new(6, 2, 0, TextAttribute::new(), TextAttribute::new());

        write(&mut host, &mut screen, "one\r\ntwo\r\nthree");

        let row = |line: i32| {
            screen
                .text_buffer()
                .get_row_at_screen_line(line)
                .map(|row| row.get_text_range(0, 6))
                .unwrap_or_default()
        };
        assert_eq!(row(0).trim_end(), "two");
        assert_eq!(row(1).trim_end(), "three");
    }

    #[test]
    fn a_tab_advances_to_the_next_stop() {
        let mut host = HostRoutines::new();
        let mut screen = ScreenInformation::new(20, 2, 0, TextAttribute::new(), TextAttribute::new());

        write(&mut host, &mut screen, "a\tb");

        assert_eq!(screen.text_buffer().get_text_data_at(0, 8), Some("b"));
    }

    #[test]
    fn a_newline_keeps_the_column_without_auto_return() {
        let mut host = HostRoutines::new();
        let mut screen = ScreenInformation::new(10, 2, 0, TextAttribute::new(), TextAttribute::new());
        screen.set_output_mode(
            OutputMode::PROCESSED_OUTPUT | OutputMode::WRAP_AT_EOL_OUTPUT | OutputMode::DISABLE_NEWLINE_AUTO_RETURN,
        );

        write(&mut host, &mut screen, "ab\nc");

        assert_eq!(screen.text_buffer().get_text_data_at(1, 2), Some("c"));
    }

    #[test]
    fn without_wrap_the_last_column_is_overwritten() {
        let mut host = HostRoutines::new();
        let mut screen = ScreenInformation::new(5, 2, 0, TextAttribute::new(), TextAttribute::new());
        screen.set_output_mode(OutputMode::PROCESSED_OUTPUT);

        write(&mut host, &mut screen, "abcdefg");

        let row = screen.text_buffer().get_row_at_screen_line(0).unwrap();
        assert_eq!(row.get_text_range(0, 5), "abcdg");
        assert_eq!(screen.cursor_position(), Point::new(4, 0));
    }

    #[test]
    fn an_image_sequence_is_split_out_of_a_console_write() {
        let console = Rc::new(RefCell::new(ConsoleInformation::new()));
        let images = Rc::new(RefCell::new(Vec::new()));
        let mut host = HostRoutines::with_console_and_ctrl(console, CtrlEvents::create(), Rc::clone(&images));
        let mut screen = screen();

        let read = write(&mut host, &mut screen, "a\x1bPq~~\x1b\\b");

        assert_eq!(read, 9, "the client's whole write is acknowledged");
        assert_eq!(&*images.borrow(), b"\x1bPq~~\x1b\\");
        // Only the two ordinary characters reached the screen.
        assert_eq!(screen.cursor_position(), Point::new(2, 0));
        let row = screen.text_buffer().get_row_at_screen_line(0).unwrap();
        assert_eq!(row.get_text_range(0, 10).trim(), "ab");
    }

    #[test]
    fn terminal_queries_are_split_out_of_a_console_write() {
        let console = Rc::new(RefCell::new(ConsoleInformation::new()));
        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let mut host = HostRoutines::with_console_and_ctrl(console, CtrlEvents::create(), Rc::clone(&forwarded));
        let mut screen = screen();
        let probe = "\x1b[?1;1;0S\x1b[14t\x1b[16t\x1b[18t\x1b[c";

        let read = write(&mut host, &mut screen, &format!("a{probe}b"));

        assert_eq!(read, 2 + probe.len(), "the client's whole write is acknowledged");
        assert_eq!(&*forwarded.borrow(), probe.as_bytes());
        // Only the two ordinary characters reached the screen.
        assert_eq!(screen.cursor_position(), Point::new(2, 0));
        let row = screen.text_buffer().get_row_at_screen_line(0).unwrap();
        assert_eq!(row.get_text_range(0, 10).trim(), "ab");
    }

    #[test]
    fn a_working_directory_report_is_split_out_of_a_console_write() {
        let console = Rc::new(RefCell::new(ConsoleInformation::new()));
        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let mut host = HostRoutines::with_console_and_ctrl(console, CtrlEvents::create(), Rc::clone(&forwarded));
        let mut screen = screen();

        let read = write(&mut host, &mut screen, "a\x1b]9;9;\"C:\\work\"\x07b");

        assert_eq!(read, 18, "the client's whole write is acknowledged");
        assert_eq!(&*forwarded.borrow(), b"\x1b]9;9;\"C:\\work\"\x07");
        // Only the two ordinary characters reached the screen.
        assert_eq!(screen.cursor_position(), Point::new(2, 0));
        let row = screen.text_buffer().get_row_at_screen_line(0).unwrap();
        assert_eq!(row.get_text_range(0, 10).trim(), "ab");
    }

    #[test]
    fn virtual_terminal_processing_is_interpreted() {
        let mut host = HostRoutines::new();
        let screen = Rc::new(RefCell::new(screen()));
        screen.borrow_mut().set_output_mode(
            OutputMode::PROCESSED_OUTPUT | OutputMode::WRAP_AT_EOL_OUTPUT | OutputMode::VIRTUAL_TERMINAL_PROCESSING,
        );

        let text: Vec<u16> = "\x1b[31mhi".encode_utf16().collect();
        let mut read = 0;
        let _ = host.write_console_w(&screen, &text, &mut read);

        let screen = screen.borrow();
        assert_eq!(screen.attributes().get_foreground().get_index(), 1);
        assert_eq!(screen.text_buffer().get_text_data_at(0, 0), Some("h"));
        assert_eq!(read, text.len());
    }

    #[test]
    fn a_vt_cursor_report_is_left_for_the_terminal_to_answer() {
        let mut host = HostRoutines::new();
        let screen = Rc::new(RefCell::new(screen()));
        screen
            .borrow_mut()
            .set_output_mode(OutputMode::VIRTUAL_TERMINAL_PROCESSING);

        let text: Vec<u16> = "\x1b[3;4H\x1b[6n".encode_utf16().collect();
        let mut read = 0;
        let _ = host.write_console_w(&screen, &text, &mut read);

        // The in-process host is a ConPTY: upstream's `ReturnResponse` is a
        // no-op there, because the terminal answers and the client keys on the
        // order of the terminal's replies.
        assert!(
            host.replies()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty(),
            "the host must not answer a DSR itself"
        );
    }

    #[test]
    fn without_virtual_terminal_processing_the_escape_is_a_cell() {
        let mut host = HostRoutines::new();
        let mut screen = screen();

        write(&mut host, &mut screen, "\x1b[31m");

        // The classic path writes the bytes, which is what a non-VT client
        // expects from `WriteConsole`.
        assert_eq!(screen.cursor_position(), Point::new(5, 0));
    }

    #[test]
    fn carriage_return_and_newline_move_the_cursor() {
        let mut host = HostRoutines::new();
        let mut screen = screen();

        write(&mut host, &mut screen, "a\r\nb");
        assert_eq!(screen.cursor_position(), Point::new(1, 1));
    }

    #[test]
    fn a_full_row_wraps_to_the_next_line() {
        let mut host = HostRoutines::new();
        let mut screen = screen();

        write(&mut host, &mut screen, "0123456789x");
        assert_eq!(screen.cursor_position(), Point::new(1, 1));
    }

    #[test]
    fn the_settings_round_trip_through_the_host() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        let input = InputBuffer::new();

        assert_eq!(host.set_console_input_code_page(65001), HResult::S_OK);
        assert_eq!(host.get_console_input_code_page(), 65001);
        assert_eq!(host.set_console_output_code_page(1252), HResult::S_OK);
        assert_eq!(host.get_console_output_code_page(), 1252);

        assert_eq!(host.set_console_text_attribute(&mut screen, 0x001e), HResult::S_OK);
        assert_eq!(host.get_console_screen_buffer_info(&screen).attributes, 0x001e);

        assert_eq!(host.get_console_screen_buffer_info(&screen).size, (10, 5));
        assert_eq!(host.get_console_input_mode(&input), input.modes());
    }

    #[test]
    fn the_cursor_settings_round_trip() {
        let mut host = HostRoutines::new();
        let mut screen = screen();

        assert_eq!(host.set_console_cursor_info(&mut screen, 50, false), HResult::S_OK);
        assert_eq!(host.get_console_cursor_info(&screen), (50, false));
    }

    #[test]
    fn a_console_input_read_returns_the_records_waiting() {
        use crate::test_device::TestDevice;

        let mut host = HostRoutines::new();
        let input = Rc::new(RefCell::new(InputBuffer::new()));
        input
            .borrow_mut()
            .write(InputRecord::Key(types::KeyEventRecord::pressed('a')));
        input
            .borrow_mut()
            .write(InputRecord::Key(types::KeyEventRecord::pressed('b')));

        let mut events = Vec::new();
        let mut read_handle = InputReadHandleData::new();
        let mut message = ApiMessage::new(Rc::new(TestDevice::default()));

        assert_eq!(
            host.get_console_input(
                &input,
                &mut events,
                4,
                &mut read_handle,
                true,
                false,
                true,
                &mut message
            ),
            ConsoleApiResult::Done
        );
        assert_eq!(events.len(), 2);
        assert!(input.borrow().is_empty());
    }

    #[test]
    fn a_peek_leaves_the_records_in_the_buffer() {
        use crate::test_device::TestDevice;

        let mut host = HostRoutines::new();
        let input = Rc::new(RefCell::new(InputBuffer::new()));
        input
            .borrow_mut()
            .write(InputRecord::Key(types::KeyEventRecord::pressed('a')));

        let mut events = Vec::new();
        let mut read_handle = InputReadHandleData::new();
        let mut message = ApiMessage::new(Rc::new(TestDevice::default()));

        assert_eq!(
            host.get_console_input(&input, &mut events, 4, &mut read_handle, true, true, true, &mut message),
            ConsoleApiResult::Done
        );
        assert_eq!(events.len(), 1);
        assert_eq!(input.borrow().len(), 1);
    }

    #[test]
    fn an_empty_buffer_without_waiting_returns_no_records() {
        use crate::test_device::TestDevice;

        let mut host = HostRoutines::new();
        let input = Rc::new(RefCell::new(InputBuffer::new()));
        let mut events = Vec::new();
        let mut read_handle = InputReadHandleData::new();
        let mut message = ApiMessage::new(Rc::new(TestDevice::default()));

        assert_eq!(
            host.get_console_input(
                &input,
                &mut events,
                4,
                &mut read_handle,
                true,
                false,
                false,
                &mut message
            ),
            ConsoleApiResult::Done
        );
        assert!(events.is_empty());
    }

    #[test]
    fn a_cooked_read_returns_the_finished_line() {
        use crate::test_device::TestDevice;

        let mut host = HostRoutines::new();
        let input = Rc::new(RefCell::new(InputBuffer::new()));
        input.borrow_mut().write_text("echo hi\r");

        let mut message = ApiMessage::new(Rc::new(TestDevice::default()));
        message.packet.descriptor.output_size = 64;
        let mut read_handle = InputReadHandleData::new();
        let mut control_key_state = 0;
        let mut bytes = 0;

        let result = host.read_console(
            &input,
            &mut message,
            &[],
            &[],
            &mut read_handle,
            true,
            std::ptr::null_mut(),
            0,
            &mut control_key_state,
            &mut bytes,
        );

        assert_eq!(result, ConsoleApiResult::Done);
        let buffer = message.output_buffer().expect("the reply buffer");
        let units: Vec<u16> = buffer[..bytes]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| u16::from_le_bytes(*chunk))
            .collect();
        assert_eq!(String::from_utf16(&units).unwrap(), "echo hi\r\n");
    }

    #[test]
    fn a_cooked_read_echoes_the_typed_line() {
        use crate::interact::ConsoleState;
        use crate::test_device::TestDevice;

        let mut host = HostRoutines::new();
        let screen = Rc::new(RefCell::new(screen()));
        // The prompt ended at column 2; the read should draw from there.
        let _ = screen.borrow_mut().set_cursor_position(Point::new(2, 0));
        let state = Rc::new(RefCell::new(ConsoleState {
            screen: Some(Rc::clone(&screen)),
            ..ConsoleState::default()
        }));
        host.set_console_state(state);

        let input = Rc::new(RefCell::new(InputBuffer::new()));
        input.borrow_mut().write_text("echo hi\r");

        let mut message = ApiMessage::new(Rc::new(TestDevice::default()));
        message.packet.descriptor.output_size = 64;
        let mut read_handle = InputReadHandleData::new();
        let mut control_key_state = 0;
        let mut bytes = 0;

        let result = host.read_console(
            &input,
            &mut message,
            &[],
            &[],
            &mut read_handle,
            true,
            std::ptr::null_mut(),
            0,
            &mut control_key_state,
            &mut bytes,
        );

        assert_eq!(result, ConsoleApiResult::Done);
        let screen = screen.borrow();
        let row = screen.text_buffer().get_row_at_screen_line(0).expect("row 0");
        assert_eq!(row.get_text_range(0, 9), "  echo hi");
        // The finished line left a newline behind, as conhost does.
        assert_eq!(screen.cursor_position(), Point::new(0, 1));
    }

    #[test]
    fn a_raw_read_returns_the_typed_characters() {
        use crate::test_device::TestDevice;

        let mut host = HostRoutines::new();
        let input = Rc::new(RefCell::new(InputBuffer::new()));
        input.borrow_mut().set_modes(InputMode::from_bits(0));
        input.borrow_mut().write_text("ab");

        let mut message = ApiMessage::new(Rc::new(TestDevice::default()));
        message.packet.descriptor.output_size = 64;
        let mut read_handle = InputReadHandleData::new();
        let mut control_key_state = 0;
        let mut bytes = 0;

        let result = host.read_console(
            &input,
            &mut message,
            &[],
            &[],
            &mut read_handle,
            false,
            std::ptr::null_mut(),
            0,
            &mut control_key_state,
            &mut bytes,
        );

        assert_eq!(result, ConsoleApiResult::Done);
        assert_eq!(&message.output_buffer().expect("the reply buffer")[..bytes], b"ab");
    }

    #[test]
    fn line_input_selects_the_cooked_read_not_processed_input() {
        use crate::test_device::TestDevice;

        // `ENABLE_PROCESSED_INPUT` on with `ENABLE_LINE_INPUT` off is a raw
        // read: the characters waiting come back without a carriage return.
        // Upstream's `ReadConsoleImpl` keys the choice on `ENABLE_LINE_INPUT`.
        let mut host = HostRoutines::new();
        let input = Rc::new(RefCell::new(InputBuffer::new()));
        input.borrow_mut().set_modes(InputMode::PROCESSED);
        input.borrow_mut().write_text("ab");

        let mut message = ApiMessage::new(Rc::new(TestDevice::default()));
        message.packet.descriptor.output_size = 64;
        let mut read_handle = InputReadHandleData::new();
        let mut control_key_state = 0;
        let mut bytes = 0;

        let result = host.read_console(
            &input,
            &mut message,
            &[],
            &[],
            &mut read_handle,
            true,
            std::ptr::null_mut(),
            0,
            &mut control_key_state,
            &mut bytes,
        );

        assert_eq!(result, ConsoleApiResult::Done);
        let buffer = message.output_buffer().expect("the reply buffer");
        let units: Vec<u16> = buffer[..bytes]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| u16::from_le_bytes(*chunk))
            .collect();
        assert_eq!(String::from_utf16(&units).unwrap(), "ab");
    }

    #[test]
    fn a_queued_cooked_read_completes_when_the_line_arrives() {
        use crate::test_device::TestDevice;

        let input = Rc::new(RefCell::new(InputBuffer::new()));
        let mut message = ApiMessage::new(Rc::new(TestDevice::default()));
        message.packet.descriptor.output_size = 64;
        let mut wait = ConsoleReadWait {
            input: Rc::clone(&input),
            read: ConsoleRead::Cooked(CookedReadData::new(InputMode::new_console(), 24, 0, "", None)),
            code_page: 65001,
            echo: None,
        };

        let mut bytes = 0;
        let mut control_key_state = 0;
        let mut events = Vec::new();
        assert!(
            wait.notify(
                &mut message,
                WaitTerminationReason::empty(),
                true,
                &mut bytes,
                &mut control_key_state,
                &mut events
            )
            .is_none()
        );

        input.borrow_mut().write_text("ok\r");
        assert_eq!(
            wait.notify(
                &mut message,
                WaitTerminationReason::empty(),
                true,
                &mut bytes,
                &mut control_key_state,
                &mut events
            ),
            Some(NtStatus::SUCCESS)
        );
        assert!(bytes > 0);
    }

    #[test]
    fn a_queued_input_read_completes_when_a_record_arrives() {
        use crate::test_device::TestDevice;

        let input = Rc::new(RefCell::new(InputBuffer::new()));
        let mut message = ApiMessage::new(Rc::new(TestDevice::default()));
        let mut wait = DirectInputWait {
            input: Rc::clone(&input),
            max_records: 4,
            peek: false,
        };

        let mut bytes = 0;
        let mut control_key_state = 0;
        let mut events = Vec::new();
        assert!(
            wait.notify(
                &mut message,
                WaitTerminationReason::empty(),
                false,
                &mut bytes,
                &mut control_key_state,
                &mut events
            )
            .is_none()
        );

        input
            .borrow_mut()
            .write(InputRecord::Key(types::KeyEventRecord::pressed('a')));
        assert_eq!(
            wait.notify(
                &mut message,
                WaitTerminationReason::empty(),
                false,
                &mut bytes,
                &mut control_key_state,
                &mut events
            ),
            Some(NtStatus::SUCCESS)
        );
        assert_eq!(events.len(), 1);
        assert_eq!(bytes, input_record_wire::INPUT_RECORD_SIZE);
    }

    #[test]
    fn powershells_clear_host_fill_clears_the_screen_and_history() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        host.write_console_into(&mut screen, "hello");
        screen.text_buffer_mut().scroll_region_up(0, 4);
        let area = {
            let buffer = screen.buffer_size();
            (buffer.width() * buffer.height()) as usize
        };
        let mut written = 0;

        assert_eq!(
            host.fill_console_output_character_w(&mut screen, u16::from(b' '), area, (0, 0), &mut written, true),
            HResult::S_OK
        );
        assert_eq!(written, area);
        assert!(
            screen.text_buffer_mut().take_scrolled_rows().is_empty(),
            "the clear drops the rows waiting for the painter"
        );
        assert!(screen.take_scrollback_cleared(), "the painter clears the terminal");
        assert!(!screen.take_scrollback_cleared(), "and only once");
        assert_eq!(screen.text_buffer().cursor().position(), (0, 0));
        assert!(!screen.text_buffer().get_row_at_screen_line(0).unwrap().contains_text());

        // The attribute fill that Clear-Host sends next is a no-op.
        assert_eq!(
            host.fill_console_output_attribute(&mut screen, 0x0007, area, (0, 0), &mut written, true),
            HResult::S_OK
        );
        assert_eq!(written, area);
    }

    #[test]
    fn the_clear_host_shim_needs_powershell_and_the_whole_buffer() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        let mut written = 0;

        // Another client's fill is ordinary.
        assert_eq!(
            host.fill_console_output_character_w(&mut screen, u16::from(b' '), 10, (0, 0), &mut written, false),
            HResult::S_OK
        );
        assert_eq!(written, 10);
        assert!(!screen.take_scrollback_cleared());

        // PowerShell, but not the whole buffer, is ordinary too.
        assert_eq!(
            host.fill_console_output_character_w(&mut screen, u16::from(b' '), 10, (0, 0), &mut written, true),
            HResult::S_OK
        );
        assert_eq!(written, 10);
        assert!(!screen.take_scrollback_cleared());
    }

    #[test]
    fn cmds_cls_scroll_clears_the_screen_and_history() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        host.write_console_into(&mut screen, "hello");
        let source = screen.buffer_size();
        let attribute = screen.attributes().to_legacy_word();

        assert_eq!(
            host.scroll_console_screen_buffer_w(
                &mut screen,
                source,
                (0, -(source.height() as i16)),
                None,
                u16::from(b' '),
                attribute,
                true,
            ),
            HResult::S_OK
        );
        assert!(screen.take_scrollback_cleared());
        assert!(!screen.text_buffer().get_row_at_screen_line(0).unwrap().contains_text());
    }

    #[test]
    fn an_attribute_fill_walks_rows_and_stops_after_the_run() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        let mut written = 0;

        assert_eq!(
            host.fill_console_output_attribute(&mut screen, 0x001e, 10, (3, 1), &mut written, false),
            HResult::S_OK
        );
        assert_eq!(written, 10);

        let attribute = TextAttribute::from_legacy_word(0x001e);
        // Seven cells finish row 1, three continue on row 2.
        assert_eq!(
            screen.text_buffer().get_cell_data_at(1, 3).unwrap().get_attributes(),
            &attribute
        );
        assert_eq!(
            screen.text_buffer().get_cell_data_at(1, 9).unwrap().get_attributes(),
            &attribute
        );
        assert_eq!(
            screen.text_buffer().get_cell_data_at(2, 2).unwrap().get_attributes(),
            &attribute
        );
        assert_eq!(
            screen.text_buffer().get_cell_data_at(2, 3).unwrap().get_attributes(),
            &TextAttribute::new()
        );
    }

    #[test]
    fn a_character_fill_keeps_the_attributes_it_overwrites() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        let mut written = 0;

        host.fill_console_output_attribute(&mut screen, 0x002e, 10, (0, 0), &mut written, false);
        assert_eq!(
            host.fill_console_output_character_w(&mut screen, u16::from(b'x'), 3, (0, 0), &mut written, false),
            HResult::S_OK
        );
        assert_eq!(written, 3);

        let row = screen.text_buffer().get_row_at_screen_line(0).unwrap();
        assert_eq!(row.get_text_range(0, 3), "xxx");
        assert_eq!(
            screen.text_buffer().get_cell_data_at(0, 0).unwrap().get_attributes(),
            &TextAttribute::from_legacy_word(0x002e)
        );
    }

    #[test]
    fn a_wide_character_at_the_last_column_is_padded() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        let mut written = 0;

        assert_eq!(
            host.fill_console_output_character_w(&mut screen, 0x4E2D, 1, (9, 0), &mut written, false),
            HResult::S_OK
        );
        assert_eq!(written, 1);
        assert_eq!(screen.text_buffer().get_cell_data_at(0, 9).unwrap().chars(), " ");
    }

    #[test]
    fn a_character_read_returns_the_cells_it_covers() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        write(&mut host, &mut screen, "abc");

        let mut buffer = [0u16; 2];
        let mut written = 0;
        assert_eq!(
            host.read_console_output_character_w(&screen, (0, 0), &mut buffer, &mut written),
            HResult::S_OK
        );
        assert_eq!(written, 2);
        assert_eq!(buffer, [u16::from(b'a'), u16::from(b'b')]);
    }

    #[test]
    fn a_cell_read_returns_characters_and_attributes() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        screen.set_attributes(TextAttribute::from_legacy_word(0x001e));
        write(&mut host, &mut screen, "ab");

        let region = Viewport::from_origin_size(Point::new(0, 0), Size::new(2, 1));
        let mut cells = vec![CharInfo::new(0, 0); 2];
        let mut read = Viewport::default();
        assert_eq!(
            host.read_console_output_w(&screen, &mut cells, region, &mut read),
            HResult::S_OK
        );

        assert_eq!(cells[0].character(), u16::from(b'a'));
        assert_eq!(cells[1].character(), u16::from(b'b'));
        assert_eq!(cells[0].attributes, 0x001e);
        assert_eq!(read.width(), 2);
        assert_eq!(read.height(), 1);
    }

    #[test]
    fn an_attribute_read_returns_the_attribute_words() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        screen.set_attributes(TextAttribute::from_legacy_word(0x001e));
        write(&mut host, &mut screen, "ab");

        let mut buffer = [0u16; 2];
        let mut written = 0;
        assert_eq!(
            host.read_console_output_attribute(&screen, (0, 0), &mut buffer, &mut written),
            HResult::S_OK
        );
        assert_eq!(written, 2);
        assert_eq!(buffer, [0x001e, 0x001e]);
    }

    #[test]
    fn a_read_that_would_cut_a_wide_glyph_writes_nothing() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        write(&mut host, &mut screen, "a\u{4E2D}");

        // The two cells end on the wide glyph's lead, so the result is padded to
        // three characters and no longer fits the two-slot buffer.
        let mut buffer = [0u16; 2];
        let mut written = 0;
        assert_eq!(
            host.read_console_output_character_w(&screen, (0, 0), &mut buffer, &mut written),
            HResult::S_OK
        );
        assert_eq!(written, 0);
    }

    #[test]
    fn a_scroll_moves_the_region_and_fills_the_source() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        write(&mut host, &mut screen, "abc");

        let source = Viewport::from_origin_size(Point::new(0, 0), Size::new(10, 1));
        assert_eq!(
            host.scroll_console_screen_buffer_w(&mut screen, source, (0, 1), None, u16::from(b' '), 0x0007, false),
            HResult::S_OK
        );

        assert_eq!(
            screen
                .text_buffer()
                .get_row_at_screen_line(1)
                .unwrap()
                .get_text_range(0, 3),
            "abc"
        );
        assert_eq!(
            screen
                .text_buffer()
                .get_row_at_screen_line(0)
                .unwrap()
                .get_text_range(0, 3),
            "   "
        );
    }

    #[test]
    fn a_dispatched_write_reaches_the_screen_buffer() {
        use std::cell::RefCell;
        use std::rc::Rc;

        use crate::api_dispatchers::server_write_console;
        use crate::console_object::{ClientObject, ConsoleOutputObject};
        use crate::device_comm::IDeviceComm;
        use crate::object_handle::{ConsoleHandleData, GENERIC_WRITE};
        use crate::test_device::TestDevice;

        // The message names an output object whose screen is shared with the
        // test, so the bytes travel the dispatcher and the host routine and
        // land where the client would see them.
        let screen = Rc::new(RefCell::new(screen()));
        let output = ConsoleOutputObject::create(Rc::clone(&screen));
        let Ok(handle) = output.allocate_io_handle(GENERIC_WRITE, 0) else {
            panic!("the object has no other handles");
        };
        let device = Rc::new(TestDevice {
            payload: b"hi".to_vec(),
            ..TestDevice::default()
        });
        let id = device.put_handle(handle.into_raw().cast());

        let mut message = ApiMessage::new(device.clone());
        message.packet.descriptor.object = id;
        message.packet.descriptor.input_size = 2;
        message.write_console_mut().unicode = 0;

        let mut host = HostRoutines::new();
        let (status, pending) = server_write_console(&mut host, &mut message);

        assert_eq!(status, HResult::S_OK);
        assert!(!pending);
        {
            let screen = screen.borrow();
            assert_eq!(screen.text_buffer().get_text_data_at(0, 0), Some("h"));
            assert_eq!(screen.text_buffer().get_text_data_at(0, 1), Some("i"));
            assert_eq!(screen.cursor_position(), Point::new(2, 0));
        }

        // The driver's handle is reclaimed exactly once here, as the
        // dispatcher tests do.
        let pointer = device.get_handle(id) as *mut ConsoleHandleData<ClientObject>;
        // SAFETY: the pointer came from `ConsoleOutputObject::create`.
        let handle = unsafe { ConsoleHandleData::from_raw(pointer) };
        handle.release_object_count();
        drop(handle);
    }

    fn ascii(text: &str) -> Vec<u8> {
        text.as_bytes().to_vec()
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn a_title_round_trips_through_the_routines() {
        let mut host = HostRoutines::new();
        let (mut written, mut needed) = (0usize, 0usize);

        assert_eq!(host.set_console_title_w(&wide("Winter")), HResult::S_OK);
        let mut buffer = [0u16; 16];
        assert_eq!(
            host.get_console_title_w(&mut buffer, &mut written, &mut needed, false),
            HResult::S_OK
        );
        assert_eq!(&buffer[..written], wide("Winter").as_slice());
        assert_eq!(needed, 6);

        // The narrow arm reads the same title.
        let mut bytes = [0u8; 16];
        assert_eq!(
            host.get_console_title_a(&mut bytes, &mut written, &mut needed, false),
            HResult::S_OK
        );
        assert_eq!(&bytes[..written], b"Winter");

        assert_eq!(host.set_console_title_a(b"Prompt"), HResult::S_OK);
        assert_eq!(
            host.get_console_title_a(&mut bytes, &mut written, &mut needed, false),
            HResult::S_OK
        );
        assert_eq!(&bytes[..written], b"Prompt");
    }

    #[test]
    fn an_alias_is_added_read_listed_and_erased() {
        let mut host = HostRoutines::new();
        let exe = ascii("cmd.exe");

        assert_eq!(
            host.add_console_alias_w(&wide("d"), &wide("dir /d"), &wide("cmd.exe")),
            HResult::S_OK
        );

        let mut target = [0u16; 16];
        let mut written = 0;
        assert_eq!(
            host.get_console_alias_w(&wide("d"), &mut target, &mut written, &wide("cmd.exe")),
            HResult::S_OK
        );
        // `written` includes the terminator.
        assert_eq!(&target[..written], wide("dir /d\0").as_slice());

        let mut length = 0;
        assert_eq!(
            host.get_console_aliases_length_w(&wide("cmd.exe"), &mut length),
            HResult::S_OK
        );
        assert_eq!(length, wide("d=dir /d\0").len());
        let mut list = vec![0u16; length];
        assert_eq!(
            host.get_console_aliases_w(&wide("cmd.exe"), &mut list, &mut written),
            HResult::S_OK
        );
        assert_eq!(&list[..written], wide("d=dir /d\0").as_slice());

        let mut exes_len = 0;
        assert_eq!(host.get_console_alias_exes_length_a(&mut exes_len), HResult::S_OK);
        let mut exes = vec![0u8; exes_len];
        assert_eq!(host.get_console_alias_exes_a(&mut exes, &mut written), HResult::S_OK);
        assert_eq!(&exes[..written], b"cmd.exe\0");

        // An empty target erases the alias.
        assert_eq!(host.add_console_alias_a(b"d", b"", &exe), HResult::S_OK);
        assert_eq!(
            host.get_console_alias_a(b"d", &mut [0u8; 16], &mut written, &exe),
            HResult::from_win32(ERROR_GEN_FAILURE)
        );
    }

    #[test]
    fn command_history_is_listed_and_expunged() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let console = Rc::new(RefCell::new(ConsoleInformation::new()));
        let mut host = HostRoutines::with_console(Rc::clone(&console));
        console
            .borrow_mut()
            .history_mut()
            .find_or_create("cmd.exe", 10)
            .borrow_mut()
            .add("dir", false);

        let mut length = 0;
        assert_eq!(
            host.get_console_command_history_length_w(&wide("cmd.exe"), &mut length),
            HResult::S_OK
        );
        assert_eq!(length, wide("dir\0").len());

        let mut blob = vec![0u16; length];
        let mut written = 0;
        assert_eq!(
            host.get_console_command_history_w(&wide("cmd.exe"), &mut blob, &mut written),
            HResult::S_OK
        );
        assert_eq!(&blob[..written], wide("dir\0").as_slice());

        assert_eq!(host.expunge_console_command_history_w(&wide("cmd.exe")), HResult::S_OK);
        assert_eq!(
            host.get_console_command_history_length_w(&wide("cmd.exe"), &mut length),
            HResult::S_OK
        );
        assert_eq!(length, 0);
    }

    #[test]
    fn history_info_round_trips() {
        let mut host = HostRoutines::new();
        let info = ConsoleHistoryInfo {
            cb_size: ConsoleHistoryInfo::SIZE,
            history_buffer_size: 20,
            number_of_history_buffers: 4,
            flags: 1,
        };

        assert_eq!(host.set_console_history_info(&info), HResult::S_OK);

        let mut read = ConsoleHistoryInfo::default();
        host.get_console_history_info(&mut read);
        assert_eq!(read.history_buffer_size, 20);
        assert_eq!(read.number_of_history_buffers, 4);
        assert_eq!(read.flags, 1);
    }

    #[test]
    fn a_buffer_resize_reflows_the_text() {
        let mut host = HostRoutines::new();
        let mut screen = screen();
        write(&mut host, &mut screen, "abcdefghij");

        // Growing the width keeps the line on one row.
        assert_eq!(host.set_console_screen_buffer_size(&mut screen, (20, 5)), HResult::S_OK);
        assert_eq!(screen.text_buffer().screen_width(), 20);
        assert_eq!(
            screen
                .text_buffer()
                .get_row_at_screen_line(0)
                .unwrap()
                .get_text_range(0, 10),
            "abcdefghij"
        );

        // Shrinking it reflows the same text onto two rows.
        assert_eq!(host.set_console_screen_buffer_size(&mut screen, (5, 5)), HResult::S_OK);
        assert_eq!(screen.text_buffer().screen_width(), 5);
        assert_eq!(
            screen
                .text_buffer()
                .get_row_at_screen_line(0)
                .unwrap()
                .get_text_range(0, 5),
            "abcde"
        );
        assert_eq!(
            screen
                .text_buffer()
                .get_row_at_screen_line(1)
                .unwrap()
                .get_text_range(0, 5),
            "fghij"
        );
    }

    #[test]
    fn window_info_moves_the_viewport_and_refuses_to_leave_the_buffer() {
        let mut host = HostRoutines::new();
        let mut screen = ScreenInformation::new(10, 3, 10, TextAttribute::new(), TextAttribute::new());

        let window = Viewport::from_origin_size(Point::new(0, 2), Size::new(10, 3));
        assert_eq!(host.set_console_window_info(&mut screen, true, window), HResult::S_OK);
        assert_eq!(screen.viewport().origin(), Point::new(0, 2));

        let outside = Viewport::from_origin_size(Point::new(0, 12), Size::new(10, 3));
        assert_eq!(
            host.set_console_window_info(&mut screen, true, outside),
            HResult::E_INVALIDARG
        );
    }

    #[test]
    fn narrow_paths_decode_with_the_console_code_page() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut host = HostRoutines::new();
        assert_eq!(host.set_console_output_code_page(65001), HResult::S_OK);
        assert_eq!(host.set_console_input_code_page(65001), HResult::S_OK);

        // UTF-8 "hé" is three bytes but two characters, so a Latin-1 byte map
        // would leave a stray 'Ã' on the screen.
        let screen = Rc::new(RefCell::new(screen()));
        let bytes = "hé".as_bytes();
        let mut read = 0;
        assert_eq!(host.write_console_a(&screen, bytes, &mut read), ConsoleApiResult::Done);
        assert_eq!(read, bytes.len());
        {
            let screen = screen.borrow();
            assert_eq!(screen.text_buffer().get_text_data_at(0, 0), Some("h"));
            assert_eq!(screen.text_buffer().get_text_data_at(0, 1), Some("é"));
        }

        // A narrow alias with a non-Latin-1 target round-trips through UTF-8.
        let target = "dír";
        assert_eq!(
            host.add_console_alias_a(b"d", target.as_bytes(), b"cmd.exe"),
            HResult::S_OK
        );
        let mut length = 0;
        assert_eq!(
            host.get_console_aliases_length_a(b"cmd.exe", &mut length),
            HResult::S_OK
        );
        let mut list = vec![0u8; length];
        let mut written = 0;
        assert_eq!(
            host.get_console_aliases_a(b"cmd.exe", &mut list, &mut written),
            HResult::S_OK
        );
        assert_eq!(&list[..written], format!("d={target}\0").as_bytes());
    }
}
