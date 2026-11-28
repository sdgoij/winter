//! The shell side of the contract, recorded rather than acted on, and the
//! fixtures and seams the cases share.

pub(super) use std::path::{Path, PathBuf};

pub(super) use crate::discover::{Options, discover};
pub(super) use crate::{CursorInfo, ModesInfo, PaneInfo, RowInfo, ScrollInfo, SegmentInfo, TabInfo};

use super::super::*;

/// The shell side of the contract, recorded rather than acted on.
#[derive(Default)]
pub(super) struct Recorder {
    pub(super) tabs: Vec<TabInfo>,
    pub(super) panes: Vec<PaneInfo>,
    pub(super) focused: Option<PaneInfo>,
    pub(super) cursor: Option<CursorInfo>,
    pub(super) scroll: Option<ScrollInfo>,
    pub(super) modes: Option<ModesInfo>,
    pub(super) rows: Vec<RowInfo>,
    pub(super) actions: Vec<String>,
    pub(super) text: String,
    pub(super) history: String,
    pub(super) sent: Vec<String>,
    pub(super) copied: Vec<String>,
    pub(super) notified: Vec<(String, String)>,
    pub(super) opened: Vec<String>,
    pub(super) selected: Vec<usize>,
    pub(super) opened_tabs: usize,
    pub(super) closed: Vec<usize>,
    pub(super) ran: Vec<String>,
    pub(super) focused_panes: Vec<String>,
    pub(super) panels: Vec<(String, crate::ui::Panel)>,
    pub(super) closed_panels: Vec<String>,
}

impl Host for Recorder {
    fn tabs(&self) -> Vec<TabInfo> {
        self.tabs.clone()
    }
    fn focused(&self) -> Option<PaneInfo> {
        self.focused.clone()
    }
    fn panes(&self) -> Vec<PaneInfo> {
        self.panes.clone()
    }
    fn cursor(&mut self) -> Option<CursorInfo> {
        self.cursor
    }
    fn scroll(&mut self) -> Option<ScrollInfo> {
        self.scroll
    }
    fn modes(&mut self) -> Option<ModesInfo> {
        self.modes
    }
    fn rows(&mut self, from: i32, count: i32) -> Vec<RowInfo> {
        self.rows
            .iter()
            .filter(|row| row.index >= from && row.index < from.saturating_add(count))
            .cloned()
            .collect()
    }
    fn actions(&self) -> Vec<String> {
        self.actions.clone()
    }
    fn run_action(&mut self, action: &str) -> bool {
        self.ran.push(action.to_string());
        self.actions.iter().any(|name| name == action)
    }
    fn focus_pane(&mut self, id: &str) -> bool {
        self.focused_panes.push(id.to_string());
        self.panes.iter().any(|pane| pane.id == id)
    }
    fn set_panel(&mut self, id: &str, panel: &crate::ui::Panel, _assets: &crate::ui::Assets) -> bool {
        self.panels.push((id.to_string(), panel.clone()));
        true
    }
    fn close_panel(&mut self, id: &str) -> bool {
        self.closed_panels.push(id.to_string());
        self.panels.retain(|(open, _)| open != id);
        true
    }
    fn visible_text(&mut self) -> String {
        self.text.clone()
    }
    fn history(&mut self, lines: usize) -> String {
        let rows: Vec<&str> = if self.history.is_empty() {
            Vec::new()
        } else {
            self.history.split('\n').collect()
        };
        rows[rows.len().saturating_sub(lines)..].join("\n")
    }
    fn send_text(&mut self, text: &str) {
        self.sent.push(text.to_string());
    }
    fn copy(&mut self, text: &str) {
        self.copied.push(text.to_string());
    }
    fn notify(&mut self, title: &str, body: &str) {
        self.notified.push((title.to_string(), body.to_string()));
    }
    fn open_url(&mut self, url: &str) -> bool {
        self.opened.push(url.to_string());
        true
    }
    fn select_tab(&mut self, index: usize) {
        self.selected.push(index);
    }
    fn open_tab(&mut self) -> bool {
        self.opened_tabs += 1;
        true
    }
    fn close_tab(&mut self, index: usize) -> bool {
        self.closed.push(index);
        true
    }
}

pub(super) fn write(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent");
    }
    std::fs::write(path, text).expect("write");
}

/// An extension directory under a fresh temp root, with the given entry and
/// extra files.
pub(super) fn extension(entry: &str, files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().join("fixture");
    std::fs::create_dir_all(&dir).expect("dir");
    write(
        &dir,
        "extension.toml",
        "id = \"test.fixture\"\nname = \"Fixture\"\nversion = \"1.0.0\"\napi = 1\nentry = \"main.js\"\n",
    );
    write(&dir, "main.js", entry);
    for (name, text) in files {
        write(&dir, name, text);
    }
    (temp, dir)
}

pub(super) fn load(dir: &Path) -> (Engine, Vec<String>) {
    let report = discover(&Options {
        roots: vec![dir.to_path_buf()],
        disabled: Vec::new(),
    });
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    let mut engine = Engine::default();
    for loaded in &report.loaded {
        engine.load(loaded).expect("load");
    }
    engine.freeze();
    let logs = engine.take_logs();
    (engine, logs)
}

/// [`load`] with a directory for the extensions' persisted state.
pub(super) fn load_with_data(dir: &Path, data: &Path) -> (Engine, Vec<String>) {
    let report = discover(&Options {
        roots: vec![dir.to_path_buf()],
        disabled: Vec::new(),
    });
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    let (mut engine, failures) = Engine::load_all_in(&report, Some(data.to_path_buf()));
    assert!(failures.is_empty(), "{failures:?}");
    engine.freeze();
    let logs = engine.take_logs();
    (engine, logs)
}

/// Whether a snippet throws, the way the bootstrap refuses a bad argument.
///
/// A snippet that threw halfway may have queued a call first, so the queue is
/// emptied: a refusal must not leak into the next case.
pub(super) fn throws(engine: &mut Engine, host: &mut dyn Host, code: &str) -> bool {
    let threw = engine.eval(host, code).is_err();
    for running in &mut engine.extensions {
        running.state.borrow_mut().calls.clear();
    }
    threw
}

/// [`Engine::eval`] and parse the answer as JSON, failing the case with the
/// code and the unreadable answer when it is not.
pub(super) fn json(engine: &mut Engine, host: &mut dyn Host, code: &str) -> serde_json::Value {
    let text = engine
        .eval(host, code)
        .unwrap_or_else(|error| panic!("{code}: {error}"));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{code} answered {text:?}: {error}"))
}
