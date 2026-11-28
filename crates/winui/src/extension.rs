//! Extensions in the WinUI shell: the [`Host`] the engine calls, the pump that
//! turns the window's changes into events, and what the extensions dialog
//! lists.
//!
//! Loading is off by default: `[extensions] enabled = true` in the settings file
//! turns it on, and `WINTER_EXT` overrides the file for one run either way —
//! set it to `0` to keep the engine off, to anything else to force it on.
//! `WINTER_EXTENSIONS` adds a discovery root beside the standard ones.
//!
//! The engine is rebuilt without a restart when the `[extensions]` table
//! changes, when the switches are saved, and when a screen installs or removes a
//! directory. `[extensions] watch = true` (or `WINTER_WATCH` for one run) also
//! rebuilds when a file the loader read changes (ADR 088).
//!
//! Reads go through [`Host`] before a handler runs; writes are queued by the
//! engine and applied when it returns. The shell therefore never lets an
//! extension re-enter it mid-frame, and the engine is moved out of the field
//! for the duration of a dispatch so the shell can be its own host.

use std::collections::HashMap;
use std::path::PathBuf;

use winter::grid::MarkTick;
use winter::layout::PaneId;

use super::app::{PanelEntry, Shell};

/// One extension the extensions dialog lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found {
    /// The identifier its manifest declares, or the directory's name when the
    /// manifest could not be read.
    pub(super) id: String,
    /// The name a user sees.
    pub(super) name: String,
    /// `script`, `compiled`, `script + compiled`, `assets`, or `broken`.
    pub(super) kind: &'static str,
    /// Whether loading it is switched on and off by this row.
    pub(super) switchable: bool,
    /// Whether it is enabled: switched on, and not on the disabled list.
    pub(super) enabled: bool,
    /// Why it is not running, when it is not.
    pub(super) note: String,
    /// The registry record beside the manifest, when a registry installed it.
    pub(super) source: Option<registry::Provenance>,
}

/// Which tab the extensions dialog shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExtensionsTab {
    /// What is on disk, with the switches.
    Installed,
    /// Rows from the configured registries; the only tab that fetches.
    Search,
}

/// Every extension on disk, as the extensions dialog lists it.
///
/// Discovery runs *without* the disabled list, because the dialog has to show a
/// switched-off extension in order to offer it again. `failures` is what the
/// live engine reported at start, keyed by identifier; an installation with the
/// engine off has none, and every row then just follows the file.
pub(super) fn installed(roots: Vec<PathBuf>, disabled: &[String], failures: &[(String, String)]) -> Vec<Found> {
    let report = extensions::discover(&extensions::Options {
        roots,
        disabled: Vec::new(),
    });
    let mut rows: Vec<Found> = Vec::new();
    for loaded in &report.loaded {
        let kind = match (loaded.entry.is_some(), loaded.module.is_some()) {
            (true, true) => "script + compiled",
            (true, false) => "script",
            (false, true) => "compiled",
            (false, false) => "assets",
        };
        let id = loaded.manifest.id.clone();
        let failure = failures
            .iter()
            .find(|(failed, _)| *failed == id)
            .map(|(_, reason)| reason.clone());
        let off = disabled.contains(&id);
        rows.push(Found {
            note: failure.unwrap_or_default(),
            enabled: !off,
            switchable: true,
            id,
            name: loaded.manifest.name.clone(),
            kind,
            source: registry::provenance(&loaded.dir),
        });
    }
    for skipped in &report.skipped {
        let name = skipped
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| skipped.path.display().to_string());
        rows.push(Found {
            enabled: false,
            switchable: false,
            id: skipped.id.clone().unwrap_or_else(|| name.clone()),
            name,
            kind: "broken",
            note: skipped.reason.clone(),
            source: None,
        });
    }
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    rows
}

/// The engine, and what the shell has already reported to it.
pub(super) struct Extensions {
    engine: extensions::Engine,
    /// How many marks each pane had at its last report.
    ///
    /// A reload keeps this, so `commandFinished` history is not replayed to an
    /// extension that was already told about it (ADR 088).
    marks: HashMap<u64, usize>,
    /// The pane whose focus was last reported.
    focused: Option<PaneId>,
    /// The title last reported for the focused pane.
    title: Option<String>,
    /// The extensions that did not load, and why, for the dialog.
    failures: Vec<(String, String)>,
    /// Whether the opt-in file watcher runs.
    watch: bool,
    /// When each file the engine was built from last changed.
    stamps: extensions::Stamps,
}

impl Extensions {
    /// Starts the engine when the settings or the environment ask for it.
    ///
    /// A broken extension is logged and skipped: the dialog opens either way,
    /// because an extension must never be able to stop the terminal.
    fn start(settings: &settings::Extensions) -> Option<Self> {
        if !enabled(settings.enabled) {
            return None;
        }
        let (engine, failures, stamps) = build(settings);
        Some(Self {
            engine,
            marks: HashMap::new(),
            focused: None,
            title: None,
            failures,
            watch: watching(settings.watch),
            stamps,
        })
    }

    /// Rebuilds the engine from `settings` without a restart (ADR 088).
    ///
    /// The marks the shell already reported survive; the focus and title are
    /// forgotten so the new engine observes the current pane once. An extension
    /// that no longer loads is logged and skipped, and the rest keep running.
    fn rebuild(&mut self, settings: &settings::Extensions) {
        // Drop the old realms before the tree is read again.
        self.engine = extensions::Engine::default();
        let (engine, failures, stamps) = build(settings);
        self.engine = engine;
        self.failures = failures;
        self.watch = watching(settings.watch);
        self.stamps = stamps;
        self.focused = None;
        self.title = None;
    }

    /// Every command the loaded extensions registered.
    pub(super) fn commands(&self) -> Vec<extensions::Command> {
        self.engine.commands()
    }

    /// The extensions that did not load, and why.
    pub(super) fn failures(&self) -> &[(String, String)] {
        &self.failures
    }

    /// The events the window's state implies since the last call.
    fn changes(&mut self, shell: &Shell, marks: Option<(PaneId, &[MarkTick])>) -> Vec<extensions::Event> {
        let mut events = Vec::new();
        let Some(pane) = shell.tabs.active().and_then(|tab| tab.focused_pane()) else {
            self.focused = None;
            self.title = None;
            return events;
        };
        if self.focused != Some(pane.id) {
            self.focused = Some(pane.id);
            self.title = None;
            events.push(extensions::Event::PaneFocused);
        }
        if pane.title != self.title {
            self.title = pane.title.clone();
            if let Some(title) = &self.title {
                events.push(extensions::Event::TitleChanged { title: title.clone() });
            }
        }
        if let Some((id, marks)) = marks {
            let reported = self.marks.entry(id.0).or_insert(0);
            for mark in marks.iter().skip(*reported) {
                events.push(extensions::Event::CommandFinished {
                    row: mark.row.max(0) as usize,
                    error: mark.error,
                });
            }
            *reported = marks.len();
        }
        events
    }
}

impl Shell {
    /// Starts the engine if the settings or the environment asked for it.
    /// Called once, by `create`.
    pub(super) fn start_extensions(&mut self) {
        if self.extensions.is_none() {
            let settings = self.settings.extensions.clone();
            self.extensions = Extensions::start(&settings);
        }
    }

    /// Rebuilds the live engine from the settings the shell currently holds.
    ///
    /// Called when the `[extensions]` table changes, after the switches are
    /// saved, and by a screen that installed or removed a directory (ADR 088).
    pub(super) fn reload_extensions(&mut self) {
        // The old engine owns the panels' handlers, so its cards go too.
        self.clear_panels();
        let settings = self.settings.extensions.clone();
        if !enabled(settings.enabled) {
            self.extensions = None;
            return;
        }
        match &mut self.extensions {
            Some(holder) => holder.rebuild(&settings),
            None => self.extensions = Extensions::start(&settings),
        }
    }

    /// Rebuilds when a watched file changed. A no-op unless the table asked.
    pub(super) fn watch_extensions(&mut self) {
        let changed = self
            .extensions
            .as_mut()
            .is_some_and(|holder| holder.watch && holder.stamps.changed());
        if changed {
            self.reload_extensions();
        }
    }

    /// Every extension on disk, for the extensions dialog.
    pub(super) fn installed_extensions(&self) -> Vec<Found> {
        let failures = self
            .extensions
            .as_ref()
            .map(|extensions| extensions.failures().to_vec())
            .unwrap_or_default();
        installed(roots(), &self.settings.extensions.disabled, &failures)
    }

    /// Reports the window's changes to every extension.
    ///
    /// `marks` is the active pane's scrollbar marks, taken by the caller
    /// because reading them needs the pane mutably. `observed` are the pty
    /// events the tick saw (a bell, a notification, a pane exiting) in the order
    /// it saw them; `settings_reloaded` is the settings poll's answer for this
    /// tick.
    pub(super) fn pump_extensions(
        &mut self,
        marks: Option<(PaneId, &[MarkTick])>,
        observed: Vec<extensions::Event>,
        settings_reloaded: bool,
    ) {
        let Some(mut holder) = self.extensions.take() else {
            return;
        };
        let mut events = observed;
        events.extend(holder.changes(self, marks));
        if settings_reloaded {
            events.push(extensions::Event::SettingsReloaded);
        }
        if !events.is_empty() {
            let mut engine = std::mem::take(&mut holder.engine);
            for event in &events {
                engine.emit(self, event);
            }
            let logs = engine.take_logs();
            holder.engine = engine;
            for line in logs {
                eprintln!("winter: {line}");
            }
        }
        self.extensions = Some(holder);
    }

    /// Reports one event, for the changes a method makes rather than the tick
    /// polling for.
    pub(super) fn report_extension(&mut self, event: extensions::Event) {
        let Some(mut holder) = self.extensions.take() else {
            return;
        };
        let mut engine = std::mem::take(&mut holder.engine);
        engine.emit(self, &event);
        let logs = engine.take_logs();
        holder.engine = engine;
        self.extensions = Some(holder);
        for line in logs {
            eprintln!("winter: {line}");
        }
    }

    /// Runs an extension command from the palette or a chord.
    pub(super) fn run_extension(&mut self, key: &str) {
        let Some(mut holder) = self.extensions.take() else {
            return;
        };
        let mut engine = std::mem::take(&mut holder.engine);
        engine.run(self, key);
        let logs = engine.take_logs();
        holder.engine = engine;
        self.extensions = Some(holder);
        for line in logs {
            eprintln!("winter: {line}");
        }
    }

    /// Delivers a panel interaction to the extension that owns the panel.
    pub(super) fn deliver_panel_event(&mut self, panel: &str, event: extensions::ui::Event) {
        let Some(mut holder) = self.extensions.take() else {
            return;
        };
        let mut engine = std::mem::take(&mut holder.engine);
        engine.panel_event(self, panel, &event);
        let logs = engine.take_logs();
        holder.engine = engine;
        self.extensions = Some(holder);
        for line in logs {
            eprintln!("winter: {line}");
        }
    }

    /// Drops every panel's card, for a reload that invalidates them.
    pub(super) fn clear_panels(&mut self) {
        self.panels.clear();
        self.panel_focus = false;
    }

    /// Writes the `[extensions]` table, re-reads the file, and rebuilds the
    /// engine now (ADR 088).
    pub(super) fn save_extensions(&mut self, enabled: bool, disabled: Vec<String>) -> Result<(), String> {
        self.settings.extensions.enabled = enabled;
        self.settings.extensions.disabled = disabled;
        match settings::save(&self.settings) {
            Ok(()) => {
                self.reload_settings();
                self.reload_extensions();
                Ok(())
            }
            Err(error) => Err(error.to_string()),
        }
    }
}

impl extensions::Host for Shell {
    fn tabs(&self) -> Vec<extensions::TabInfo> {
        (0..self.tabs.len())
            .filter_map(|index| {
                self.tabs.get(index).map(|tab| extensions::TabInfo {
                    index,
                    title: tab.label().to_string(),
                    active: index == self.tabs.index(),
                    panes: tab.panes.len(),
                })
            })
            .collect()
    }

    fn focused(&self) -> Option<extensions::PaneInfo> {
        let pane = self.tabs.active().and_then(|tab| tab.focused_pane())?;
        Some(extensions::PaneInfo {
            id: pane.id.0.to_string(),
            tab: self.tabs.index(),
            focused: true,
            title: pane.title.clone().unwrap_or_default(),
            program: pane.program.clone(),
            columns: pane.grid.0.max(0) as usize,
            rows: pane.grid.1.max(0) as usize,
        })
    }

    fn panes(&self) -> Vec<extensions::PaneInfo> {
        let mut panes = Vec::new();
        for index in 0..self.tabs.len() {
            let Some(tab) = self.tabs.get(index) else {
                continue;
            };
            let focused = tab.focused_pane().map(|pane| pane.id);
            for pane in &tab.panes {
                panes.push(extensions::PaneInfo {
                    id: pane.id.0.to_string(),
                    tab: index,
                    focused: focused == Some(pane.id),
                    title: pane.title.clone().unwrap_or_default(),
                    program: pane.program.clone(),
                    columns: pane.grid.0.max(0) as usize,
                    rows: pane.grid.1.max(0) as usize,
                });
            }
        }
        panes
    }

    fn cursor(&mut self) -> Option<extensions::CursorInfo> {
        let pane = self.tabs.active_mut().and_then(|tab| tab.focused_pane_mut())?;
        let (column, row, visible) = pane.control.cursor_at(pane.view.scroll());
        Some(extensions::CursorInfo { column, row, visible })
    }

    fn scroll(&mut self) -> Option<extensions::ScrollInfo> {
        let pane = self.tabs.active_mut().and_then(|tab| tab.focused_pane_mut())?;
        let (document, _) = pane.control.scroll_facts();
        Some(extensions::ScrollInfo {
            scroll: pane.view.scroll(),
            max: pane.control.max_scroll(),
            document,
            visible: pane.control.size().1.max(0),
        })
    }

    fn modes(&mut self) -> Option<extensions::ModesInfo> {
        let pane = self.tabs.active_mut().and_then(|tab| tab.focused_pane_mut())?;
        let modes = pane.control.input_modes();
        Some(extensions::ModesInfo {
            mouse_tracking: modes.is_tracking_mouse(),
            bracketed_paste: pane.control.bracketed_paste(),
            application_cursor: modes.cursor_key,
            focus_events: modes.focus_event,
            alternate_buffer: modes.in_alternate_buffer,
        })
    }

    fn rows(&mut self, from: i32, count: i32) -> Vec<extensions::RowInfo> {
        let Some(pane) = self.tabs.active_mut().and_then(|tab| tab.focused_pane_mut()) else {
            return Vec::new();
        };
        let screen = pane.control.snapshot(&pane.view);
        rows_in(&screen, from, count)
    }

    fn actions(&self) -> Vec<String> {
        settings::Action::ALL
            .iter()
            .map(|action| action.name().to_string())
            .collect()
    }

    fn run_action(&mut self, action: &str) -> bool {
        settings::Action::from_name(action).is_some_and(|action| self.perform_detached(action))
    }

    fn focus_pane(&mut self, id: &str) -> bool {
        let Ok(id) = id.parse::<u64>() else {
            return false;
        };
        let target = PaneId(id);
        let Some(index) = (0..self.tabs.len()).find(|&index| {
            self.tabs
                .get(index)
                .is_some_and(|tab| tab.panes.iter().any(|pane| pane.id == target))
        }) else {
            return false;
        };
        if self.tabs.index() != index && !self.tabs.select(index) {
            return false;
        }
        self.focus_at(target)
    }

    fn visible_text(&mut self) -> String {
        self.tabs
            .active()
            .and_then(|tab| tab.focused_pane())
            .map(|pane| pane.renderer.data().visible_text())
            .unwrap_or_default()
    }

    fn history(&mut self, lines: usize) -> String {
        let Some(pane) = self.tabs.active_mut().and_then(|tab| tab.focused_pane_mut()) else {
            return String::new();
        };
        let (document, _) = pane.control.scroll_facts();
        let visible = pane.control.size().1.max(1);
        // The view may be scrolled back, and the walk stops where it starts.
        let end = (document - visible - pane.view.scroll()).max(0);
        pane.control.history_text(end, lines)
    }

    fn select_tab(&mut self, index: usize) {
        if self.tabs.select(index) {
            let _ = self.focus.request_focus();
        }
    }

    fn open_tab(&mut self) -> bool {
        let before = self.tabs.len();
        Shell::open_tab(self);
        self.tabs.len() > before
    }

    fn close_tab(&mut self, index: usize) -> bool {
        // An extension may not close the last tab: that is the window, and a
        // handler has no business ending it.
        if index >= self.tabs.len() || self.tabs.len() == 1 {
            return false;
        }
        if self.tabs.close(index) {
            let _ = self.focus.request_focus();
            true
        } else {
            false
        }
    }

    fn send_text(&mut self, text: &str) {
        if let Some(pane) = self.tabs.active_mut().and_then(|tab| tab.focused_pane_mut()) {
            pane.control.write(text);
        }
    }

    fn copy(&mut self, text: &str) {
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            let _ = clipboard.set_text(text.to_string());
        }
    }

    fn notify(&mut self, title: &str, body: &str) {
        winter::notifications::show(title, body);
    }

    /// Opens the URL through the shell's one `ShellExecuteW`, so a handler's
    /// link reaches the browser without a control to click (ADR 070, 086).
    fn open_url(&mut self, url: &str) -> bool {
        super::shell_exec::open(url)
    }

    fn set_panel(&mut self, id: &str, panel: &extensions::ui::Panel, assets: &extensions::ui::Assets) -> bool {
        let entry = PanelEntry {
            id: id.to_string(),
            panel: panel.clone(),
            assets: assets.clone(),
        };
        if let Some(slot) = self.panels.iter_mut().find(|open| open.id == id) {
            *slot = entry;
        } else {
            self.panels.push(entry);
        }
        true
    }

    fn close_panel(&mut self, id: &str) -> bool {
        let before = self.panels.len();
        self.panels.retain(|open| open.id != id);
        if self.panels.len() == before {
            return false;
        }
        self.panel_focus = false;
        true
    }
}

/// The rows a screen shows that fall in `[from, from + count)`, as the
/// extension surface spells them.
fn rows_in(screen: &winter::grid::Screen, from: i32, count: i32) -> Vec<extensions::RowInfo> {
    let end = from.saturating_add(count);
    screen
        .rows
        .iter()
        .enumerate()
        .filter_map(|(offset, row)| {
            let index = screen.top + offset as i32;
            (index >= from && index < end).then(|| extensions::RowInfo {
                index,
                text: row.runs.iter().map(|run| run.text.as_str()).collect(),
                wrapped: row.wrapped,
                segments: row
                    .runs
                    .iter()
                    .map(|run| {
                        let attribute = run.attribute;
                        extensions::SegmentInfo {
                            column: run.column,
                            cells: run.cells,
                            text: run.text.clone(),
                            hyperlink: run.hyperlink.clone(),
                            bold: attribute.is_intense(),
                            italic: attribute.is_italic(),
                            underline: attribute.get_underline_style() != types::UnderlineStyle::NoUnderline,
                            inverse: attribute.is_reverse_video(),
                        }
                    })
                    .collect(),
            })
        })
        .collect()
}

/// Whether the engine runs: the environment overrides the file either way, so
/// `WINTER_EXT=0` can keep an enabled installation quiet for one run.
fn enabled(configured: bool) -> bool {
    match std::env::var_os("WINTER_EXT") {
        Some(value) if value == "0" => false,
        Some(_) => true,
        None => configured,
    }
}

/// Whether the opt-in file watcher runs: `WINTER_WATCH` forces it on or off for
/// one run, otherwise the file decides (ADR 088).
fn watching(configured: bool) -> bool {
    match std::env::var_os("WINTER_WATCH") {
        Some(value) if value == "0" => false,
        Some(_) => true,
        None => configured,
    }
}

/// Builds a frozen engine from `settings`, logging what it read.
///
/// A broken extension is logged and skipped: the dialog opens either way,
/// because an extension must never be able to stop the terminal.
fn build(settings: &settings::Extensions) -> (extensions::Engine, Vec<(String, String)>, extensions::Stamps) {
    let roots = roots();
    let report = extensions::discover(&extensions::Options {
        roots: roots.clone(),
        disabled: settings.disabled.clone(),
    });
    let (mut engine, errors) = extensions::Engine::load_all(&report);
    let mut failures = Vec::new();
    for error in errors {
        eprintln!("winter: extension {error}");
        failures.push((error.id, error.message));
    }
    for line in engine.take_logs() {
        eprintln!("winter: {line}");
    }
    for skipped in &report.skipped {
        eprintln!("winter: skipped {}: {}", skipped.path.display(), skipped.reason);
    }
    let stamps = extensions::Stamps::of(&report, &roots);
    (engine, failures, stamps)
}

/// The Search screen for `settings`, without reading the network.
///
/// It is created when the extensions dialog opens; the Search tab's first
/// showing is what calls `open` and starts the only fetch (ADR 088).
pub(super) fn registry_screen(settings: &settings::Extensions) -> registry::Screen {
    let root = settings::settings_path().and_then(|path| path.parent().map(PathBuf::from));
    let cache = root.as_ref().map_or_else(
        || std::env::temp_dir().join("winter-registry-cache"),
        |dir| dir.join("registry-cache"),
    );
    let extensions = root.map_or_else(
        || std::env::current_dir().unwrap_or_default().join("extensions"),
        |dir| dir.join("extensions"),
    );
    registry::Screen::new(
        registry::configured_urls(settings.registries.as_deref()),
        cache,
        extensions,
    )
}

/// The roots discovery reads, in priority order: the explicit list, the user's
/// config directory, then beside the executable and in the working directory.
fn roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(list) = std::env::var_os("WINTER_EXTENSIONS") {
        roots.extend(std::env::split_paths(&list));
    }
    if let Some(dir) = settings::settings_path().and_then(|path| path.parent().map(PathBuf::from)) {
        roots.push(dir.join("extensions"));
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
    {
        roots.push(dir.join("extensions"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("extensions"));
    }
    roots
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn write(dir: &Path, name: &str, text: &str) {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(path, text).expect("write");
    }

    fn extension(root: &Path, id: &str, entry: Option<&str>, module: Option<&str>) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).expect("dir");
        let mut manifest = format!("id = \"{id}\"\nname = \"{id}\"\nversion = \"1.0.0\"\napi = 1\n");
        if let Some(entry) = entry {
            manifest.push_str(&format!("entry = \"{entry}\"\n"));
            write(&dir, entry, "export {};\n");
        }
        if let Some(module) = module {
            manifest.push_str(&format!("module = \"{module}\"\n"));
            write(&dir, module, "\0asm");
        }
        write(&dir, "extension.toml", &manifest);
    }

    #[test]
    fn the_dialog_lists_every_extension_on_disk() {
        let temp = tempfile::tempdir().expect("tempdir");
        extension(temp.path(), "a.script", Some("main.js"), None);
        extension(temp.path(), "b.compiled", None, Some("code.wasm"));

        let rows = installed(vec![temp.path().to_path_buf()], &[], &[]);
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["a.script", "b.compiled"]);
        assert!(rows.iter().all(|row| row.enabled && row.switchable));
        assert_eq!(rows[0].kind, "script");
        assert_eq!(rows[1].kind, "compiled");
    }

    #[test]
    fn a_switched_off_extension_is_still_listed_and_shows_off() {
        let temp = tempfile::tempdir().expect("tempdir");
        extension(temp.path(), "a.one", Some("main.js"), None);
        extension(temp.path(), "b.two", Some("main.js"), None);

        let rows = installed(vec![temp.path().to_path_buf()], &["b.two".to_string()], &[]);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].enabled);
        assert!(!rows[1].enabled, "{:?}", rows[1]);
        assert!(rows[1].switchable);
    }

    #[test]
    fn a_failure_is_attached_to_the_row_it_belongs_to() {
        let temp = tempfile::tempdir().expect("tempdir");
        extension(temp.path(), "a.one", Some("main.js"), None);
        let rows = installed(
            vec![temp.path().to_path_buf()],
            &[],
            &[("a.one".to_string(), "the entry module threw".to_string())],
        );
        assert_eq!(rows[0].note, "the entry module threw");
    }

    #[test]
    fn a_broken_manifest_is_a_row_with_nothing_to_switch() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path().join("broken");
        std::fs::create_dir_all(&dir).expect("dir");
        write(&dir, "extension.toml", "id = [unterminated");

        let rows = installed(vec![temp.path().to_path_buf()], &[], &[]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "broken");
        assert!(!rows[0].switchable);
        assert!(!rows[0].enabled);
        assert!(!rows[0].note.is_empty());
    }

    #[test]
    fn a_registry_install_carries_its_record() {
        let temp = tempfile::tempdir().expect("tempdir");
        extension(temp.path(), "a.one", Some("main.js"), None);
        write(
            &temp.path().join("a.one"),
            "winter-installed.toml",
            "registry = \"https://one.example/r.toml\"\nversion = \"0.1.0\"\narchive = \"https://x/y.zip\"\nsha256 = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\ninstalled = 1\n",
        );

        let rows = installed(vec![temp.path().to_path_buf()], &[], &[]);
        let source = rows[0].source.as_ref().expect("provenance");
        assert_eq!(source.registry, "https://one.example/r.toml");
        assert_eq!(source.version.to_string(), "0.1.0");
    }

    #[test]
    fn a_hand_made_row_has_no_record() {
        let temp = tempfile::tempdir().expect("tempdir");
        extension(temp.path(), "a.one", Some("main.js"), None);

        let rows = installed(vec![temp.path().to_path_buf()], &[], &[]);
        assert!(rows[0].source.is_none());
    }

    #[test]
    fn an_empty_installation_lists_nothing() {
        let temp = tempfile::tempdir().expect("tempdir");
        assert!(installed(vec![temp.path().to_path_buf()], &[], &[]).is_empty());
    }
}
