//! `CONSOLE_INFORMATION` — the console's shared state.
//!
//! Ported from `consoleInformation.cpp` and the class declaration in
//! `server.h`. The Win32 build reaches for the screen buffers, the VT I/O
//! object, the MIDI player, the code pages and the console window; those belong
//! to `screenInfo.cpp`, the server and the UI layer, and are named here rather
//! than stubbed.
//!
//! What remains is the state the host's own modules read: the input buffer, the
//! per-application command histories, the titles, the flags, bracketed paste and
//! the pending clipboard text.

use bitflags::bitflags;
use utils::Size;
use utils::ticket_lock::RecursiveTicketLock;

use crate::history::{CommandHistory, CommandHistoryList};
use crate::input_buffer::InputBuffer;
use crate::settings::Settings;

bitflags! {
    /// `CONSOLE_INFORMATION::Flags` from `server.h`.
    ///
    /// The values are part of the console's observable state, not a local
    /// convenience, so they keep their documented numbers.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct ConsoleFlags: u32 {
        /// The window is minimized.
        const IS_ICONIC = 0x0000_0001;
        /// Output is suspended.
        const OUTPUT_SUSPENDED = 0x0000_0002;
        /// The window has focus.
        const HAS_FOCUS = 0x0000_0004;
        /// The next mouse event is ignored.
        const IGNORE_NEXT_MOUSE_INPUT = 0x0000_0008;
        /// The user is selecting text.
        const SELECTING = 0x0000_0010;
        /// The user is scrolling.
        const SCROLLING = 0x0000_0020;
        /// The scroll bars are being recalculated.
        const UPDATING_SCROLL_BARS = 0x0000_0400;
        /// Quick-edit selection is enabled.
        const QUICK_EDIT_MODE = 0x0000_0800;
        /// The console is attached to an emulator.
        const CONNECTED_TO_EMULATOR = 0x0000_2000;
        /// A quit message has been posted.
        const QUIT_POSTED = 0x0000_8000;
        /// The window positions itself automatically.
        const AUTO_POSITION = 0x0001_0000;
        /// The next key-up event is ignored.
        const IGNORE_NEXT_KEYUP = 0x0002_0000;
        /// Duplicate commands are not added to a history.
        const HISTORY_NODUP = 0x0010_0000;
        /// The user is dragging a scroll-bar thumb.
        const SCROLLBAR_TRACKING = 0x0020_0000;
        /// The console is applying a window size.
        const SETTING_WINDOW_SIZE = 0x0080_0000;
        /// The private console flags API is enabled.
        const USE_PRIVATE_FLAGS = 0x2000_0000;
        /// The console finished initializing.
        const INITIALIZED = 0x8000_0000;
    }
}

/// The formats a copy hands to the window's clipboard.
///
/// Upstream always writes the plain text and, when formatting was requested,
/// the registered "HTML Format" and "Rich Text Format" data. The host keeps
/// the three strings here; the window layer publishes them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipboardData {
    /// The `CF_UNICODETEXT` form.
    pub text: String,
    /// The registered "HTML Format" data, when formatting was copied.
    pub html: Option<String>,
    /// The registered "Rich Text Format" data, when formatting was copied.
    pub rtf: Option<String>,
}

/// The console, as the host's modules see it.
#[derive(Debug)]
pub struct ConsoleInformation {
    input_buffer: InputBuffer,
    history: CommandHistoryList,
    flags: ConsoleFlags,
    title: String,
    title_prefix: String,
    title_and_prefix: String,
    original_title: String,
    link_title: String,
    bracketed_paste_mode: bool,
    pending_clipboard: Option<ClipboardData>,
    code_page: u32,
    output_code_page: u32,
    default_code_page: u32,
    default_output_code_page: u32,
    /// `None` when no read is pending; `Some(presenting_popup)` when one is.
    cooked_read: Option<bool>,
    lock: RecursiveTicketLock,
}

/// The state `AllocateConsole` settles before the buffers exist.
///
/// The port's screen buffers are the server's objects (ADR 012), so the host
/// returns what they are created from instead of creating them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleInitialState {
    /// The screen buffer's size in cells.
    pub screen_buffer_size: Size,
    /// The window's size in cells.
    pub window_size: Size,
    /// The popup fill attribute.
    pub popup_fill_attribute: u16,
    /// The cursor's size, a percentage of the cell.
    pub cursor_size: u32,
}

impl ConsoleInformation {
    /// Creates an empty console.
    pub fn new() -> Self {
        Self {
            input_buffer: InputBuffer::new(),
            history: CommandHistoryList::new(),
            flags: ConsoleFlags::empty(),
            title: String::new(),
            title_prefix: String::new(),
            title_and_prefix: String::new(),
            original_title: String::new(),
            link_title: String::new(),
            bracketed_paste_mode: false,
            pending_clipboard: None,
            code_page: 0,
            output_code_page: 0,
            default_code_page: 0,
            default_output_code_page: 0,
            cooked_read: None,
            lock: RecursiveTicketLock::new(),
        }
    }

    /// Acquires the console lock. Recursive, as upstream's is.
    pub fn lock(&self) {
        self.lock.lock();
    }

    /// Releases one acquisition of the console lock.
    pub fn unlock(&self) {
        self.lock.unlock();
    }

    /// Returns whether the calling thread holds the console lock.
    pub fn is_console_locked(&self) -> bool {
        self.lock.is_locked()
    }

    /// Returns the calling thread's lock recursion depth.
    pub fn recursion_depth(&self) -> u32 {
        self.lock.recursion_depth()
    }

    /// Returns the console's input modes and pending records.
    pub const fn input_buffer(&self) -> &InputBuffer {
        &self.input_buffer
    }

    /// Returns the console's input buffer mutably.
    pub const fn input_buffer_mut(&mut self) -> &mut InputBuffer {
        &mut self.input_buffer
    }

    /// Returns the per-application command histories.
    pub const fn history(&self) -> &CommandHistoryList {
        &self.history
    }

    /// Returns the per-application command histories mutably.
    pub const fn history_mut(&mut self) -> &mut CommandHistoryList {
        &mut self.history
    }

    /// `CommandHistory::s_Allocate`: the history a client's commands are kept in,
    /// sized from the settings.
    pub fn allocate_command_history(&mut self, app_name: &str, settings: &Settings) -> &mut CommandHistory {
        let max_commands = i32::try_from(settings.history_buffer_size()).unwrap_or(i32::MAX);
        self.history.find_or_create(app_name, max_commands)
    }

    /// Returns the console flags.
    pub const fn flags(&self) -> ConsoleFlags {
        self.flags
    }

    /// Returns the console flags mutably.
    pub const fn flags_mut(&mut self) -> &mut ConsoleFlags {
        &mut self.flags
    }

    /// Sets the title without the prefix.
    pub fn set_title(&mut self, title: &str) {
        self.title.clear();
        self.title.push_str(title);
        self.recompose_title();
    }

    /// Sets the title prefix, the "Mark", "Select" or "Scroll" a window shows.
    pub fn set_title_prefix(&mut self, prefix: &str) {
        self.title_prefix.clear();
        self.title_prefix.push_str(prefix);
        self.recompose_title();
    }

    /// Sets the title the console launched with.
    pub fn set_original_title(&mut self, original_title: &str) {
        self.original_title.clear();
        self.original_title.push_str(original_title);
    }

    /// Sets the shortcut's title, empty when the console was not launched from
    /// one.
    pub fn set_link_title(&mut self, link_title: &str) {
        self.link_title.clear();
        self.link_title.push_str(link_title);
    }

    /// Returns the title without the prefix.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Returns the title with its prefix, as a window shows it.
    pub fn title_and_prefix(&self) -> &str {
        &self.title_and_prefix
    }

    /// Returns the title the console launched with.
    pub fn original_title(&self) -> &str {
        &self.original_title
    }

    /// Returns the shortcut's title.
    pub fn link_title(&self) -> &str {
        &self.link_title
    }

    /// Returns the input code page.
    pub const fn code_page(&self) -> u32 {
        self.code_page
    }

    /// Sets the input code page.
    pub const fn set_code_page(&mut self, code_page: u32) {
        self.code_page = code_page;
    }

    /// Returns the output code page.
    pub const fn output_code_page(&self) -> u32 {
        self.output_code_page
    }

    /// Sets the output code page.
    pub const fn set_output_code_page(&mut self, code_page: u32) {
        self.output_code_page = code_page;
    }

    /// Returns the code page a new process starts from.
    pub const fn default_code_page(&self) -> u32 {
        self.default_code_page
    }

    /// Sets the code page a new process starts from.
    pub const fn set_default_code_page(&mut self, code_page: u32) {
        self.default_code_page = code_page;
    }

    /// Returns the output code page a new process starts from.
    pub const fn default_output_code_page(&self) -> u32 {
        self.default_output_code_page
    }

    /// Sets the output code page a new process starts from.
    pub const fn set_default_output_code_page(&mut self, code_page: u32) {
        self.default_output_code_page = code_page;
    }

    /// `CONSOLE_INFORMATION::AllocateConsole`, the portable half: synchronises
    /// the flags, the code pages and the title, and reports what the screen
    /// buffers are created from.
    ///
    /// Upstream creates the input buffer and the screen buffers here; the port
    /// already owns its input buffer and leaves the output buffers to the
    /// server's objects (ADR 012). `TranslateConsoleTitle` is not ported, so the
    /// client's title also becomes the original title.
    pub fn allocate_console(&mut self, title: &str, settings: &Settings) -> ConsoleInitialState {
        let flags = self.flags_mut();
        flags.set(ConsoleFlags::AUTO_POSITION, settings.auto_position());
        flags.set(ConsoleFlags::QUICK_EDIT_MODE, settings.quick_edit());
        flags.set(ConsoleFlags::HISTORY_NODUP, settings.history_no_dup());

        let code_page = settings.code_page();
        self.code_page = code_page;
        self.output_code_page = code_page;
        self.default_code_page = code_page;
        self.default_output_code_page = code_page;

        self.set_title(title);
        self.set_original_title(title);

        ConsoleInitialState {
            screen_buffer_size: settings.screen_buffer_size(),
            window_size: settings.window_size(),
            popup_fill_attribute: settings.popup_fill_attribute(),
            cursor_size: settings.cursor_size(),
        }
    }

    /// Returns whether pasted text is bracketed.
    pub const fn bracketed_paste_mode(&self) -> bool {
        self.bracketed_paste_mode
    }

    /// Turns bracketed paste on or off.
    pub const fn set_bracketed_paste_mode(&mut self, enabled: bool) {
        self.bracketed_paste_mode = enabled;
    }

    /// Offers `data` to the window's clipboard.
    ///
    /// Upstream posts a message to the GUI thread because only it may touch the
    /// clipboard. The portable host keeps the data here and the window layer
    /// takes it with [`use_pending_clipboard`](Self::use_pending_clipboard).
    pub fn copy_to_clipboard(&mut self, data: ClipboardData) {
        self.pending_clipboard = Some(data);
    }

    /// Takes the pending clipboard data, leaving none.
    pub fn use_pending_clipboard(&mut self) -> Option<ClipboardData> {
        self.pending_clipboard.take()
    }

    /// Records whether a cooked read is pending, and whether it shows a popup.
    ///
    /// Upstream keeps a non-owning pointer to the read, which lives on the
    /// stack of the routine driving it. The console therefore only records what
    /// these two predicates report.
    pub const fn set_cooked_read_data(&mut self, presenting_popup: Option<bool>) {
        self.cooked_read = presenting_popup;
    }

    /// Returns whether a cooked read is pending.
    pub const fn has_pending_cooked_read(&self) -> bool {
        self.cooked_read.is_some()
    }

    /// Returns whether the pending cooked read is showing a popup.
    pub const fn has_pending_popup(&self) -> bool {
        matches!(self.cooked_read, Some(true))
    }

    fn recompose_title(&mut self) {
        self.title_and_prefix.clear();
        self.title_and_prefix.push_str(&self.title_prefix);
        self.title_and_prefix.push_str(&self.title);
    }
}

impl Default for ConsoleInformation {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::{InputRecord, KeyEventRecord};

    #[test]
    fn titles_compose_with_the_prefix() {
        let mut console = ConsoleInformation::new();
        console.set_title("Command Prompt");
        assert_eq!(console.title(), "Command Prompt");
        assert_eq!(console.title_and_prefix(), "Command Prompt");

        console.set_title_prefix("Select ");
        assert_eq!(console.title(), "Command Prompt");
        assert_eq!(console.title_and_prefix(), "Select Command Prompt");
    }

    #[test]
    fn changing_the_title_recomposes_the_displayed_one() {
        let mut console = ConsoleInformation::new();
        console.set_title_prefix("Mark ");
        console.set_title("one");
        console.set_title("two");
        assert_eq!(console.title_and_prefix(), "Mark two");
    }

    #[test]
    fn original_and_link_titles_are_separate() {
        let mut console = ConsoleInformation::new();
        console.set_original_title("original");
        console.set_link_title("C:\\shortcut.lnk");

        assert_eq!(console.original_title(), "original");
        assert_eq!(console.link_title(), "C:\\shortcut.lnk");
        assert_eq!(console.title(), "");
    }

    #[test]
    fn bracketed_paste_toggles() {
        let mut console = ConsoleInformation::new();
        assert!(!console.bracketed_paste_mode());
        console.set_bracketed_paste_mode(true);
        assert!(console.bracketed_paste_mode());
    }

    #[test]
    fn the_clipboard_text_is_consumed_once() {
        let mut console = ConsoleInformation::new();
        console.copy_to_clipboard(ClipboardData {
            text: "copied".to_string(),
            html: None,
            rtf: None,
        });

        assert_eq!(
            console.use_pending_clipboard(),
            Some(ClipboardData {
                text: "copied".to_string(),
                html: None,
                rtf: None,
            })
        );
        assert_eq!(console.use_pending_clipboard(), None);
    }

    #[test]
    fn a_pending_read_reports_its_popup() {
        let mut console = ConsoleInformation::new();
        assert!(!console.has_pending_cooked_read());
        assert!(!console.has_pending_popup());

        console.set_cooked_read_data(Some(true));
        assert!(console.has_pending_cooked_read());
        assert!(console.has_pending_popup());

        console.set_cooked_read_data(Some(false));
        assert!(console.has_pending_cooked_read());
        assert!(!console.has_pending_popup());

        console.set_cooked_read_data(None);
        assert!(!console.has_pending_cooked_read());
    }

    #[test]
    fn the_lock_is_recursive() {
        let console = ConsoleInformation::new();
        assert!(!console.is_console_locked());

        console.lock();
        console.lock();
        assert!(console.is_console_locked());
        assert_eq!(console.recursion_depth(), 2);

        console.unlock();
        assert!(console.is_console_locked());
        console.unlock();
        assert!(!console.is_console_locked());
    }

    #[test]
    fn the_console_owns_its_input_buffer() {
        let mut console = ConsoleInformation::new();
        console
            .input_buffer_mut()
            .write(InputRecord::Key(KeyEventRecord::pressed('a')));

        let record = console.input_buffer().peek(1);
        assert_eq!(record[0].key().map(|key| key.character), Some('a'));
    }

    #[test]
    fn the_histories_are_keyed_by_application() {
        let mut console = ConsoleInformation::new();
        console.history_mut().find_or_create("cmd.exe", 50).add("dir", false);
        console
            .history_mut()
            .find_or_create("powershell.exe", 50)
            .add("Get-ChildItem", false);

        assert_eq!(console.history().len(), 2);
    }

    #[test]
    fn the_flags_start_empty_and_keep_their_bits() {
        let mut console = ConsoleInformation::new();
        assert!(console.flags().is_empty());

        console
            .flags_mut()
            .insert(ConsoleFlags::QUICK_EDIT_MODE | ConsoleFlags::HISTORY_NODUP);
        assert!(console.flags().contains(ConsoleFlags::QUICK_EDIT_MODE));
        assert_eq!(console.flags().bits(), 0x0010_0800);
    }

    #[test]
    fn allocating_a_console_syncs_the_settings() {
        let mut console = ConsoleInformation::new();
        let mut settings = Settings::new();
        settings.set_quick_edit(false);
        settings.set_auto_position(false);
        settings.set_history_no_dup(true);
        settings.set_code_page(65001);
        settings.set_cursor_size(50);
        settings.set_popup_fill_attribute(0x0007);
        settings.set_screen_buffer_size(Size::new(120, 9001));
        settings.set_window_size(Size::new(120, 30));

        let state = console.allocate_console("Title", &settings);

        assert!(!console.flags().contains(ConsoleFlags::QUICK_EDIT_MODE));
        assert!(!console.flags().contains(ConsoleFlags::AUTO_POSITION));
        assert!(console.flags().contains(ConsoleFlags::HISTORY_NODUP));
        assert_eq!(console.code_page(), 65001);
        assert_eq!(console.output_code_page(), 65001);
        assert_eq!(console.default_code_page(), 65001);
        assert_eq!(console.default_output_code_page(), 65001);
        assert_eq!(console.title(), "Title");
        assert_eq!(console.original_title(), "Title");
        assert_eq!(state.screen_buffer_size, Size::new(120, 9001));
        assert_eq!(state.window_size, Size::new(120, 30));
        assert_eq!(state.cursor_size, 50);
        assert_eq!(state.popup_fill_attribute, 0x0007);
    }

    #[test]
    fn allocating_a_console_clears_a_flag_the_settings_turned_off() {
        let mut console = ConsoleInformation::new();
        console.flags_mut().insert(ConsoleFlags::QUICK_EDIT_MODE);
        let mut settings = Settings::new();
        settings.set_quick_edit(false);

        console.allocate_console("", &settings);

        assert!(!console.flags().contains(ConsoleFlags::QUICK_EDIT_MODE));
    }

    #[test]
    fn a_command_history_is_sized_from_the_settings() {
        let mut console = ConsoleInformation::new();
        let mut settings = Settings::new();
        settings.set_history_buffer_size(2);

        console.allocate_command_history("cmd.exe", &settings).add("one", false);
        console.allocate_command_history("cmd.exe", &settings).add("two", false);
        console
            .allocate_command_history("cmd.exe", &settings)
            .add("three", false);

        assert_eq!(console.history().len(), 1, "one history, keyed by application");
        let history = console.history_mut().find_or_create("cmd.exe", 2);
        assert_eq!(history.len(), 2, "the oldest command falls off the ring");
    }
}
