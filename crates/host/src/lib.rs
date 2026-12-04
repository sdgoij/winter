//! # winter-host
//!
//! The console host: the side of the terminal that owns what a client writes
//! and what it reads back. Ported from `src/host`.
//!
//! Phase 6 starts here with the command history. The input buffer, cooked read,
//! screen buffer and the input parser (`InputStateMachineEngine`, ADR 010) are
//! the modules that follow.
//!
//! ## Modules
//!
//! - [`accessibility_notifier`] — `AccessibilityNotifier`, the batched MSAA/UIA
//!   events a change primes and a flush raises
//! - [`history`] — `CommandHistory`, the per-application command ring
//! - [`input_buffer`] — `InputBuffer`, the records a client has written but not
//!   yet read, their modes and their coalescing rules
//! - [`read_data_cooked`] — `CookedReadData`, the edit line and history popups
//!   behind a cooked read
//! - [`read_data`] — the completion contract the cooked, raw and direct reads
//!   share, where `None` is a wait
//! - [`read_data_raw`] — `RawReadData`, characters with no edit line
//! - [`read_data_direct`] — `DirectReadData`, the input events themselves
//! - [`stream`] — `GetChar`/`ReadCharacterInput`, the raw character read the
//!   raw read drives
//! - [`input_state_machine_engine`] — `InputStateMachineEngine`, the grammar
//!   that turns an application's VT input into console records
//! - [`console_information`] — `ConsoleInformation`, the console's shared state
//! - [`screen_info`] — `ScreenInformation`, one screen's buffer, viewport and
//!   console modes
//! - [`settings`] — `Settings`, the console's configurable values
//! - [`alias`] — the `doskey`-style command aliases and their expansion
//! - [`console_arguments`] — `ConsoleArguments`, the host's own launch arguments
//! - [`console_setup`] — `SetUpConsole`'s settings pipeline: the registry, the
//!   shortcut, the client's startup information and the command line, in order
//! - [`delegation_config`] — which console and terminal a session may delegate to
//! - [`input_key_info`] — `InputKeyInfo`, one key press and its modifiers
//! - [`input_read_handle_data`] — `InputReadHandleData`, the continuation a
//!   read keeps across calls and the count of readers on the handle
//! - [`scrolling`] — `Scrolling`, the wheel and scroll-key handling
//! - [`selection_state`] — `SelectionState`, the console's selection state
//! - [`selection`] — the selection operations that move that state
//! - [`selection_input`] — the selection's key handling and word navigation
//! - [`cmdline`] — `IsWordDelim` and `DelimiterClass`, the word delimiter rules
//! - [`utils`] — window arithmetic, decimal parsing and coordinate helpers

pub mod accessibility_notifier;
pub mod alias;
pub mod cmdline;
pub mod console_arguments;
pub mod console_information;
pub mod console_setup;
pub mod console_vt;
pub mod delegation_config;
pub mod history;
pub mod image_passthrough;
pub mod input_buffer;
pub mod input_key_info;
pub mod input_read_handle_data;
pub mod input_state_machine_engine;
pub mod read_data;
pub mod read_data_cooked;
pub mod read_data_direct;
pub mod read_data_raw;
pub mod registry;
pub mod screen_info;
pub mod scrolling;
pub mod selection;
pub mod selection_input;
pub mod selection_state;
pub mod settings;
pub mod stream;
pub mod utils;
pub mod vt_engine;
pub mod vt_sequences;
