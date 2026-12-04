//! The sorter's routine table, made concrete.
//!
//! `ApiSorter` validates a request and hands it to `ApiRoutines::call` with the
//! entry's `ConsoleApiRoutine`. This module is that trait's implementation: it
//! maps each entry to the ported `server_*` dispatcher, the way upstream's
//! `s_ConsoleDispatchTable` names `ApiDispatchers::Server*` for every row.
//!
//! The routines still unported — most of layer 3 — return `E_NOTIMPL`, which is
//! what upstream's table reports for an entry with no handler.

use types::HResult;

use crate::api_dispatchers::{self as dispatchers, IApiRoutines};
use crate::api_message::ApiMessage;
use crate::api_sorter::{ApiRoutines, ConsoleApiRoutine};

/// `s_ConsoleDispatchTable`: the sorter's entries bound to their routines.
pub struct ApiTable<'routines> {
    routines: &'routines mut dyn IApiRoutines,
}

impl<'routines> ApiTable<'routines> {
    /// Binds the host side the dispatchers call.
    pub fn new(routines: &'routines mut dyn IApiRoutines) -> Self {
        Self { routines }
    }
}

impl ApiRoutines for ApiTable<'_> {
    fn call(&mut self, routine: ConsoleApiRoutine, message: &mut ApiMessage) -> (HResult, bool) {
        use ConsoleApiRoutine::*;

        match routine {
            // Layer 1.
            ServerGetConsoleCp => dispatchers::server_get_console_cp(self.routines, message),
            ServerGetConsoleMode => dispatchers::server_get_console_mode(self.routines, message),
            ServerSetConsoleMode => dispatchers::server_set_console_mode(self.routines, message),
            ServerGetNumberOfInputEvents => dispatchers::server_get_number_of_input_events(self.routines, message),
            ServerGetConsoleInput => dispatchers::server_get_console_input(self.routines, message),
            ServerWriteConsole => dispatchers::server_write_console(self.routines, message),
            ServerGetConsoleLangId => dispatchers::server_get_console_lang_id(self.routines, message),
            ServerDeprecatedApi => dispatchers::server_deprecated_api(message),

            // Layer 2.
            ServerSetConsoleCp => dispatchers::server_set_console_cp(self.routines, message),
            ServerFlushConsoleInputBuffer => dispatchers::server_flush_console_input_buffer(self.routines, message),
            ServerSetConsoleActiveScreenBuffer => {
                dispatchers::server_set_console_active_screen_buffer(self.routines, message)
            }
            ServerGetConsoleCursorInfo => dispatchers::server_get_console_cursor_info(self.routines, message),
            ServerSetConsoleCursorInfo => dispatchers::server_set_console_cursor_info(self.routines, message),
            ServerSetConsoleTextAttribute => dispatchers::server_set_console_text_attribute(self.routines, message),
            ServerGetConsoleScreenBufferInfo => {
                dispatchers::server_get_console_screen_buffer_info(self.routines, message)
            }
            ServerSetConsoleScreenBufferInfo => {
                dispatchers::server_set_console_screen_buffer_info(self.routines, message)
            }
            ServerSetConsoleScreenBufferSize => {
                dispatchers::server_set_console_screen_buffer_size(self.routines, message)
            }
            ServerSetConsoleCursorPosition => dispatchers::server_set_console_cursor_position(self.routines, message),
            ServerGetLargestConsoleWindowSize => {
                dispatchers::server_get_largest_console_window_size(self.routines, message)
            }
            ServerSetConsoleWindowInfo => dispatchers::server_set_console_window_info(self.routines, message),

            #[cfg(all(windows, feature = "conhost"))]
            ServerReadConsole => dispatchers::server_read_console(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerFillConsoleOutput => dispatchers::server_fill_console_output(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerScrollConsoleScreenBuffer => dispatchers::server_scroll_console_screen_buffer(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGenerateConsoleCtrlEvent => dispatchers::server_generate_console_ctrl_event(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerReadConsoleOutputString => dispatchers::server_read_console_output_string(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerWriteConsoleOutputString => dispatchers::server_write_console_output_string(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerWriteConsoleInput => dispatchers::server_write_console_input(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerWriteConsoleOutput => dispatchers::server_write_console_output(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerReadConsoleOutput => dispatchers::server_read_console_output(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleTitle => dispatchers::server_get_console_title(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerSetConsoleTitle => dispatchers::server_set_console_title(self.routines, message),

            // Layer 3, ported so far.
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleFontSize => dispatchers::server_get_console_font_size(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleCurrentFont => dispatchers::server_get_current_console_font(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerAddConsoleAlias => dispatchers::server_add_console_alias(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleAlias => dispatchers::server_get_console_alias(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleAliasesLength => dispatchers::server_get_console_aliases_length(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleAliasExesLength => {
                dispatchers::server_get_console_alias_exes_length(self.routines, message)
            }
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleAliases => dispatchers::server_get_console_aliases(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleAliasExes => dispatchers::server_get_console_alias_exes(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerExpungeConsoleCommandHistory => {
                dispatchers::server_expunge_console_command_history(self.routines, message)
            }
            #[cfg(all(windows, feature = "conhost"))]
            ServerSetConsoleNumberOfCommands => {
                dispatchers::server_set_console_number_of_commands(self.routines, message)
            }
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleCommandHistoryLength => {
                dispatchers::server_get_console_command_history_length(self.routines, message)
            }
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleCommandHistory => dispatchers::server_get_console_command_history(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerSetConsoleDisplayMode => dispatchers::server_set_console_display_mode(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleDisplayMode => dispatchers::server_get_console_display_mode(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleHistory => dispatchers::server_get_console_history(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerSetConsoleHistory => dispatchers::server_set_console_history(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleProcessList => dispatchers::server_get_console_process_list(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerSetConsoleCurrentFont => dispatchers::server_set_current_console_font(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleMouseInfo => dispatchers::server_get_console_mouse_info(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleWindow => dispatchers::server_get_console_window(self.routines, message),
            #[cfg(all(windows, feature = "conhost"))]
            ServerGetConsoleSelectionInfo => dispatchers::server_get_console_selection_info(self.routines, message),

            // Without the driver seam, the gated routines above are absent from
            // the match and fall through here.
            #[cfg(not(all(windows, feature = "conhost")))]
            _ => (HResult::E_NOTIMPL, false),
        }
    }
}
