//! Extensions: the manifest, discovery, and — behind the `host` feature — the
//! JavaScript host that runs them.
//!
//! `docs/extensions-scope.md` is the working record of the surface. In short:
//! an extension is a directory with an `extension.toml` and an ES module entry,
//! evaluated in its own `slag::Context` with a `winter` global built from host
//! functions. This crate is the loader half (`manifest`, `discover`, `watch`) and
//! it sees no workspace crate and no window, so it can be unit-tested with
//! neither.
//!
//! The shell implements [`Host`]. That trait is the *internal* half of the
//! contract — never exposed to extensions — and it is what keeps the core
//! `winter` crate free of both this crate and a JavaScript engine.

pub mod discover;
#[cfg(feature = "host")]
pub mod host;
pub mod manifest;
pub mod ui;
pub mod watch;

pub use discover::{Loaded, Options, Report, Skipped, Source, discover};
#[cfg(feature = "host")]
pub use host::{Command, Engine, Event};
pub use manifest::{Capabilities, Manifest};
pub use watch::Stamps;

/// A tab as an extension sees it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabInfo {
    /// The tab's position in the strip.
    pub index: usize,
    /// The title the shell shows for it.
    pub title: String,
    /// Whether it is the selected tab.
    pub active: bool,
    /// How many panes it holds.
    pub panes: usize,
}

/// The focused pane as an extension sees it, and the workspace's list of them.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneInfo {
    /// The pane's own identifier, stable for the pane's life.
    pub id: String,
    /// The tab the pane belongs to, as `tabs.list()` numbers it.
    pub tab: usize,
    /// Whether this is the focused pane.
    pub focused: bool,
    /// The title the shell shows for the pane.
    pub title: String,
    /// The program running in it, as the session reports it.
    pub program: String,
    /// The grid's width in cells.
    pub columns: usize,
    /// The grid's height in cells.
    pub rows: usize,
}

/// The cursor's cell and whether it is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorInfo {
    /// The cursor's column, zero-based.
    pub column: i32,
    /// The cursor's screen row, zero-based.
    pub row: i32,
    /// Whether the painter draws it: a scrolled view hides the cursor.
    pub visible: bool,
}

/// How far the focused viewport has scrolled, and how tall its document is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollInfo {
    /// Rows scrolled into the history; zero is the live screen.
    pub scroll: i32,
    /// How many history rows the buffer holds.
    pub max: i32,
    /// The document's height, history included.
    pub document: i32,
    /// The screen's height in rows.
    pub visible: i32,
}

/// The input modes a handler can ask about.
///
/// This is the useful subset of the terminal's state, not every flag: a
/// program that tracks the mouse, asked for bracketed paste, sends application
/// cursor keys, wants focus events or is on the alternate screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModesInfo {
    /// The program is tracking the mouse, so the pointer belongs to it.
    pub mouse_tracking: bool,
    /// The program asked for bracketed paste.
    pub bracketed_paste: bool,
    /// The cursor keys send application sequences (DECCKM).
    pub application_cursor: bool,
    /// The program asked to be told about focus changes (mode 1004).
    pub focus_events: bool,
    /// The alternate screen buffer is active.
    pub alternate_buffer: bool,
}

/// One document row, as the painter sees it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowInfo {
    /// The row's index in the document, history included.
    pub index: i32,
    /// The row's text, trailing blanks included, as the screen paints it.
    pub text: String,
    /// Whether the row continues on the next one.
    pub wrapped: bool,
    /// The row's attribute runs, left to right.
    pub segments: Vec<SegmentInfo>,
}

/// A run of adjacent cells that share an attribute.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentInfo {
    /// The first column the run covers, zero-based.
    pub column: i32,
    /// How many columns it covers.
    pub cells: i32,
    /// The run's text.
    pub text: String,
    /// The OSC 8 hyperlink the cells carry, if the program set one.
    pub hyperlink: Option<String>,
    /// The text is intense (usually drawn bold).
    pub bold: bool,
    /// The text is italic.
    pub italic: bool,
    /// The text is underlined.
    pub underline: bool,
    /// The colours are reversed.
    pub inverse: bool,
}

/// What the shell lends an extension. Implemented by each shell, never by an
/// extension.
///
/// The reads are taken once per dispatch by the host, so an extension's event
/// handler observes one coherent picture of the shell; the writes are applied
/// after the handler returns, so a handler can never re-enter the shell
/// mid-frame. A shell that cannot do something answers `false` or nothing, and
/// the extension sees a normal failure rather than a crash.
pub trait Host {
    /// The tabs in the strip, in order.
    fn tabs(&self) -> Vec<TabInfo>;
    /// The focused pane, if a tab has one.
    fn focused(&self) -> Option<PaneInfo>;
    /// The focused pane's visible screen, row by row.
    ///
    /// Mutable because a host without its own renderer, such as the contract
    /// harness, reads the rows from the terminal's buffer.
    fn visible_text(&mut self) -> String;
    /// Up to `lines` document rows directly above the visible screen, joined by
    /// newlines — the scrollback the extension can read.
    fn history(&mut self, lines: usize) -> String;
    /// Select the tab at `index`, if it exists.
    fn select_tab(&mut self, index: usize);
    /// Open a new tab on the shell's default profile, made active. `false` when
    /// the shell could not start one.
    fn open_tab(&mut self) -> bool;
    /// Close the tab at `index`, if it exists and is not the last one. `false`
    /// when nothing was closed; an extension cannot end the window.
    fn close_tab(&mut self, index: usize) -> bool;
    /// Write `text` into the focused pane's pty.
    fn send_text(&mut self, text: &str);
    /// Put `text` on the clipboard.
    fn copy(&mut self, text: &str);
    /// Show a desktop notification.
    fn notify(&mut self, title: &str, body: &str);
    /// Open `url` in the user's browser. `false` when the shell has no opener.
    fn open_url(&mut self, url: &str) -> bool;

    /// Every pane in every tab, with the focused one flagged.
    ///
    /// A shell that knows only the focused pane may leave this defaulted: it
    /// answers that one. A shell that lists its tree should override it.
    fn panes(&self) -> Vec<PaneInfo> {
        self.focused().into_iter().collect()
    }
    /// The focused pane's cursor, if there is one.
    fn cursor(&mut self) -> Option<CursorInfo> {
        None
    }
    /// The focused viewport's scroll facts, if there is one.
    fn scroll(&mut self) -> Option<ScrollInfo> {
        None
    }
    /// The focused pane's input modes, if there is one.
    fn modes(&mut self) -> Option<ModesInfo> {
        None
    }
    /// The document rows the focused screen shows, `from` onwards, at most
    /// `count` of them. A shell that cannot read rows answers none.
    fn rows(&mut self, from: i32, count: i32) -> Vec<RowInfo> {
        let _ = (from, count);
        Vec::new()
    }
    /// The window actions this shell will run, by the names the settings file
    /// writes. `winter.actions.supports` answers from this list.
    fn actions(&self) -> Vec<String> {
        Vec::new()
    }
    /// Run a window action by name. `false` when the shell does not know it or
    /// declines it, which the engine logs.
    fn run_action(&mut self, action: &str) -> bool {
        let _ = action;
        false
    }
    /// Focus the pane with `id`, across tabs. `false` when no pane has it.
    fn focus_pane(&mut self, id: &str) -> bool {
        let _ = id;
        false
    }
    /// Show or replace the panel `id` with `panel`, already validated, and the
    /// bytes of the assets it names.
    ///
    /// `false` when this shell does not draw panels, which the engine logs
    /// (ADR 090). The id is `<extension id>:panel<n>`, so a shell can drop every
    /// panel of an extension when its engine is rebuilt.
    fn set_panel(&mut self, id: &str, panel: &crate::ui::Panel, assets: &crate::ui::Assets) -> bool {
        let _ = (id, panel, assets);
        false
    }
    /// Close the panel `id`, if the shell has it.
    fn close_panel(&mut self, id: &str) -> bool {
        let _ = id;
        false
    }
}
