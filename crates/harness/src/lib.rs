//! A headless shell for the extension contract: a real terminal and the real
//! engine, with no window, no renderer and no native toolkit.
//!
//! Goats' harness substitutes the *platform* and keeps the code under test real
//! (ADR 090). This is the same trade on Winter's side: [`Harness`] implements
//! [`extensions::Host`] over [`winter::term_control::Control`] and
//! [`winter::view::View`], so the snapshot, the row runs, the cursor, the input
//! modes and the queued writes are exercised against the buffer a program
//! actually wrote — not against a recording of them.
//!
//! A pane's program is a [`winter::term_connection::Queue`], so a test feeds the
//! bytes a program would write and pumps them. Extensions load from a directory
//! exactly as a shell loads them, and a case can evaluate a snippet in an
//! extension's realm (`eval`, `eval_run`) for the questions a scripted event
//! cannot reach.
//!
//! The harness is deliberately not a fourth native shell: it maps the semantic
//! verbs the shells share, and its purpose is the contract, not a toolkit.

use std::collections::BTreeMap;
use std::path::Path;

use extensions::{CursorInfo, Engine, Event, Host, ModesInfo, PaneInfo, RowInfo, ScrollInfo, SegmentInfo, TabInfo, ui};
use settings::Action;
use types::UnderlineStyle;
use winter::grid::Screen;
use winter::layout::{self, Axis, Direction, Layout, PaneId};
use winter::tabs::Tabs;
use winter::term_connection::Queue;
use winter::term_control::Control;
use winter::view::View;

/// A headless shell: a tab list, a real terminal per pane, and the engine that
/// drives the extensions watching them.
pub struct Harness {
    tabs: Tabs<Tab>,
    next_pane: u64,
    /// The grid a new tab is measured at.
    grid: (i32, i32),
    /// The engine while no dispatch is borrowing the harness, as the shells do.
    engine: Option<Engine>,
    /// What the extensions logged, taken from the engine after each dispatch.
    logs: Vec<String>,
    /// What `clipboard.write` and `Action::Copy` put here.
    clipboard: String,
    /// What `openUrl` was asked to open, in order.
    opened: Vec<String>,
    /// What `notify` was asked to show, in order.
    notifications: Vec<(String, String)>,
    /// The panels the extensions rendered, by id.
    panels: BTreeMap<String, ui::Panel>,
    /// The asset bytes each panel's tree names, by panel id.
    panel_assets: BTreeMap<String, ui::Assets>,
}

/// One tab: real panes and the shared split tree.
struct Tab {
    panes: Vec<Pane>,
    layout: Layout,
    focused: PaneId,
    title: String,
}

impl Tab {
    fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.panes.iter_mut().find(|pane| pane.id == id)
    }

    fn focused_pane(&self) -> Option<&Pane> {
        self.panes.iter().find(|pane| pane.id == self.focused)
    }

    fn focused_pane_mut(&mut self) -> Option<&mut Pane> {
        self.pane_mut(self.focused)
    }

    fn label(&self) -> &str {
        self.focused_pane()
            .and_then(|pane| pane.title.as_deref())
            .unwrap_or(&self.title)
    }
}

/// One pane: its own terminal, viewport and the queue its program writes to.
struct Pane {
    id: PaneId,
    control: Control,
    view: View,
    /// The program's side; feeding it is how a test writes to the terminal.
    feed: Queue,
    title: Option<String>,
    program: String,
    grid: (i32, i32),
}

impl Pane {
    fn spawn(id: PaneId, columns: i32, rows: i32) -> Self {
        let feed = Queue::default();
        let control = Control::new(Box::new(feed.clone()), (columns, rows));
        Self {
            id,
            control,
            view: View::new(),
            feed,
            title: None,
            program: "harness".to_string(),
            grid: (columns, rows),
        }
    }
}

impl Harness {
    /// A headless shell of `columns` by `rows`, with one tab, one pane and no
    /// extensions yet.
    pub fn new(columns: i32, rows: i32) -> Self {
        let id = PaneId(0);
        let tab = Tab {
            panes: vec![Pane::spawn(id, columns, rows)],
            layout: Layout::leaf(id),
            focused: id,
            title: "harness".to_string(),
        };
        Self {
            tabs: Tabs::new(tab),
            next_pane: 1,
            grid: (columns, rows),
            engine: None,
            logs: Vec::new(),
            clipboard: String::new(),
            opened: Vec::new(),
            notifications: Vec::new(),
            panels: BTreeMap::new(),
            panel_assets: BTreeMap::new(),
        }
    }

    /// [`new`](Self::new), with every extension under `root` loaded and frozen.
    ///
    /// A discovery root is a directory of extension directories, exactly as a
    /// shell's `WINTER_EXTENSIONS` is.
    pub fn start(root: &Path, columns: i32, rows: i32) -> Self {
        let mut harness = Self::new(columns, rows);
        harness.load(root);
        harness
    }

    /// Discovers and loads the extensions under `root`, replacing the engine.
    ///
    /// An extension that fails to load is logged and skipped, as it is in a
    /// shell (ADR 088).
    pub fn load(&mut self, root: &Path) {
        let report = extensions::discover(&extensions::Options {
            roots: vec![root.to_path_buf()],
            disabled: Vec::new(),
        });
        let (engine, failures) = Engine::load_all(&report);
        self.logs.extend(failures.iter().map(|failure| failure.to_string()));
        self.engine = Some(engine);
        // A reload drops the old engine, so the panels it owned go with it.
        self.panels.clear();
        self.panel_assets.clear();
    }

    /// Writes `bytes` to the focused pane's program, as the program would, and
    /// pumps them into the terminal.
    pub fn feed(&mut self, bytes: &[u8]) {
        if let Some(pane) = self.focused_pane_mut() {
            pane.feed.feed(bytes);
            pane.control.pump();
        }
    }

    /// [`feed`](Self::feed) to the pane with `id`. `false` when no pane has it.
    pub fn feed_pane(&mut self, id: u64, bytes: &[u8]) -> bool {
        let target = PaneId(id);
        let Some(index) = (0..self.tabs.len()).find(|&index| {
            self.tabs
                .get(index)
                .is_some_and(|tab| tab.panes.iter().any(|pane| pane.id == target))
        }) else {
            return false;
        };
        let Some(tab) = self.tabs.get_mut(index) else {
            return false;
        };
        let Some(pane) = tab.pane_mut(target) else {
            return false;
        };
        pane.feed.feed(bytes);
        pane.control.pump();
        true
    }

    /// Reports `event` to every extension, as a shell's tick would.
    pub fn event(&mut self, event: &Event) {
        let Some(mut engine) = self.engine.take() else {
            return;
        };
        engine.emit(self, event);
        self.logs.extend(engine.take_logs());
        self.engine = Some(engine);
    }

    /// Runs the extension command `key` (`<extension id>:<command id>`).
    pub fn command(&mut self, key: &str) -> bool {
        let Some(mut engine) = self.engine.take() else {
            return false;
        };
        let ran = engine.run(self, key);
        self.logs.extend(engine.take_logs());
        self.engine = Some(engine);
        ran
    }

    /// Hands the shell's snapshot to the first extension and evaluates `code` in
    /// its realm, answering the script's value as a string.
    pub fn eval(&mut self, code: &str) -> Result<String, String> {
        let Some(mut engine) = self.engine.take() else {
            return Err("no engine is loaded".to_string());
        };
        let value = engine.eval(self, code);
        self.logs.extend(engine.take_logs());
        self.engine = Some(engine);
        value
    }

    /// [`eval`](Self::eval), and then apply what the snippet queued.
    pub fn eval_run(&mut self, code: &str) -> Result<String, String> {
        let Some(mut engine) = self.engine.take() else {
            return Err("no engine is loaded".to_string());
        };
        let value = engine.eval_run(self, code);
        self.logs.extend(engine.take_logs());
        self.engine = Some(engine);
        value
    }

    /// Everything the extensions logged since the last call, in order.
    pub fn logs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.logs)
    }

    /// What the extensions put on the clipboard.
    pub fn clipboard(&self) -> &str {
        &self.clipboard
    }

    /// The URLs the extensions asked to open, in order.
    pub fn opened(&self) -> &[String] {
        &self.opened
    }

    /// The notifications the extensions asked for, in order.
    pub fn notifications(&self) -> &[(String, String)] {
        &self.notifications
    }

    /// The panels the extensions rendered, by id.
    pub fn panels(&self) -> &BTreeMap<String, ui::Panel> {
        &self.panels
    }

    /// The asset bytes handed over with the panel `id`, if it is open.
    pub fn panel_assets(&self, id: &str) -> Option<&ui::Assets> {
        self.panel_assets.get(id)
    }

    /// Delivers a panel interaction, as a shell would, and applies what its
    /// handler queued.
    pub fn panel_event(&mut self, id: &str, event: &ui::Event) -> bool {
        let Some(mut engine) = self.engine.take() else {
            return false;
        };
        let delivered = engine.panel_event(self, id, event);
        self.logs.extend(engine.take_logs());
        self.engine = Some(engine);
        delivered
    }

    fn info(tab: usize, pane: &Pane, focused: bool) -> PaneInfo {
        PaneInfo {
            id: pane.id.0.to_string(),
            tab,
            focused,
            title: pane.title.clone().unwrap_or_default(),
            program: pane.program.clone(),
            columns: pane.grid.0.max(0) as usize,
            rows: pane.grid.1.max(0) as usize,
        }
    }

    fn focused_pane(&self) -> Option<&Pane> {
        self.tabs.active()?.focused_pane()
    }

    fn focused_pane_mut(&mut self) -> Option<&mut Pane> {
        self.tabs.active_mut()?.focused_pane_mut()
    }

    /// A fresh pane, measured like the focused one.
    fn next_pane(&mut self) -> Pane {
        let grid = self.focused_pane().map(|pane| pane.grid).unwrap_or(self.grid);
        let id = PaneId(self.next_pane);
        self.next_pane += 1;
        Pane::spawn(id, grid.0, grid.1)
    }

    fn add_tab(&mut self) {
        let pane = self.next_pane();
        let id = pane.id;
        self.tabs.add(Tab {
            panes: vec![pane],
            layout: Layout::leaf(id),
            focused: id,
            title: "harness".to_string(),
        });
    }

    fn split(&mut self, axis: Axis) -> bool {
        let pane = self.next_pane();
        let id = pane.id;
        let Some(tab) = self.tabs.active_mut() else {
            return false;
        };
        if !tab.layout.split(tab.focused, axis, id) {
            return false;
        }
        tab.panes.push(pane);
        tab.focused = id;
        true
    }

    fn focus_direction(&mut self, direction: Direction) -> bool {
        let Some(tab) = self.tabs.active_mut() else {
            return false;
        };
        let Some(next) = layout::neighbour(&tab.layout.rects(), tab.focused, direction) else {
            return false;
        };
        tab.focused = next;
        true
    }

    fn resize(&mut self, direction: Direction) -> bool {
        let Some(tab) = self.tabs.active_mut() else {
            return false;
        };
        tab.layout.resize(tab.focused, direction, 0.05)
    }

    /// Closes the focused pane, or its tab when it was that tab's only pane.
    ///
    /// `false` when that would end the window, which the harness declines just
    /// as a shell does (ADR 090).
    fn close_focused(&mut self) -> bool {
        let index = self.tabs.index();
        let Some(focused) = self.tabs.active().map(|tab| tab.focused) else {
            return false;
        };
        if !self.tabs.get(index).is_some_and(|tab| tab.layout.is_single()) {
            let Some(tab) = self.tabs.get_mut(index) else {
                return false;
            };
            if !tab.layout.remove(focused) {
                return false;
            }
            tab.panes.retain(|pane| pane.id != focused);
            if tab.focused == focused
                && let Some(next) = tab.layout.leaves().first().copied()
            {
                tab.focused = next;
            }
            return true;
        }
        if self.tabs.len() == 1 || !self.tabs.close(index) {
            return false;
        }
        true
    }

    fn copy_selection(&mut self) -> bool {
        let Some(pane) = self.focused_pane_mut() else {
            return false;
        };
        let Some(selection) = pane.view.selection().copied() else {
            return false;
        };
        let Some(text) = pane.control.selection_text(&selection) else {
            return false;
        };
        pane.view.clear_selection();
        self.clipboard = text;
        true
    }

    fn paste_clipboard(&mut self) {
        let text = self.clipboard.clone();
        if let Some(pane) = self.focused_pane_mut() {
            pane.control.paste(&text);
        }
    }

    fn scroll_by(&mut self, rows: i32) {
        let Some(pane) = self.focused_pane_mut() else {
            return;
        };
        let max = pane.control.max_scroll();
        pane.view.scroll_by(rows, max);
    }

    fn scroll_page(&mut self, direction: i32) {
        let Some(pane) = self.focused_pane_mut() else {
            return;
        };
        let page = pane.control.size().1.max(1);
        let max = pane.control.max_scroll();
        pane.view.scroll_by(page * direction, max);
    }

    /// The actions this harness performs; the rest are declined, which is what a
    /// shell without a settings dialog or a find bar does (ADR 090).
    fn supported(action: Action) -> bool {
        matches!(
            action,
            Action::NewTab
                | Action::CloseTab
                | Action::NextTab
                | Action::PrevTab
                | Action::SplitHorizontal
                | Action::SplitVertical
                | Action::FocusLeft
                | Action::FocusRight
                | Action::FocusUp
                | Action::FocusDown
                | Action::ResizeLeft
                | Action::ResizeRight
                | Action::ResizeUp
                | Action::ResizeDown
                | Action::Copy
                | Action::Paste
                | Action::ScrollUp
                | Action::ScrollDown
                | Action::ScrollUpPage
                | Action::ScrollDownPage
                | Action::ScrollToTop
                | Action::ScrollToBottom
        )
    }

    fn perform(&mut self, action: Action) -> bool {
        match action {
            Action::NewTab => self.add_tab(),
            Action::CloseTab => return self.close_focused(),
            Action::NextTab => self.tabs.step(1),
            Action::PrevTab => self.tabs.step(-1),
            Action::SplitHorizontal => return self.split(Axis::Horizontal),
            Action::SplitVertical => return self.split(Axis::Vertical),
            Action::FocusLeft => return self.focus_direction(Direction::Left),
            Action::FocusRight => return self.focus_direction(Direction::Right),
            Action::FocusUp => return self.focus_direction(Direction::Up),
            Action::FocusDown => return self.focus_direction(Direction::Down),
            Action::ResizeLeft => return self.resize(Direction::Left),
            Action::ResizeRight => return self.resize(Direction::Right),
            Action::ResizeUp => return self.resize(Direction::Up),
            Action::ResizeDown => return self.resize(Direction::Down),
            Action::Copy => return self.copy_selection(),
            Action::Paste => self.paste_clipboard(),
            Action::ScrollUp => self.scroll_by(1),
            Action::ScrollDown => self.scroll_by(-1),
            Action::ScrollUpPage => self.scroll_page(1),
            Action::ScrollDownPage => self.scroll_page(-1),
            Action::ScrollToTop => {
                if let Some(pane) = self.focused_pane_mut() {
                    let max = pane.control.max_scroll();
                    pane.view.set_scroll(max, max);
                }
            }
            Action::ScrollToBottom => {
                if let Some(pane) = self.focused_pane_mut() {
                    pane.view.scroll_to_bottom();
                }
            }
            _ => return false,
        }
        true
    }
}

impl Host for Harness {
    fn tabs(&self) -> Vec<TabInfo> {
        (0..self.tabs.len())
            .filter_map(|index| {
                self.tabs.get(index).map(|tab| TabInfo {
                    index,
                    title: tab.label().to_string(),
                    active: index == self.tabs.index(),
                    panes: tab.panes.len(),
                })
            })
            .collect()
    }

    fn focused(&self) -> Option<PaneInfo> {
        let index = self.tabs.index();
        let tab = self.tabs.active()?;
        let pane = tab.focused_pane()?;
        Some(Self::info(index, pane, true))
    }

    fn panes(&self) -> Vec<PaneInfo> {
        let mut panes = Vec::new();
        for index in 0..self.tabs.len() {
            let Some(tab) = self.tabs.get(index) else {
                continue;
            };
            for pane in &tab.panes {
                panes.push(Self::info(index, pane, tab.focused == pane.id));
            }
        }
        panes
    }

    fn cursor(&mut self) -> Option<CursorInfo> {
        let pane = self.focused_pane_mut()?;
        let (column, row, visible) = pane.control.cursor_at(pane.view.scroll());
        Some(CursorInfo { column, row, visible })
    }

    fn scroll(&mut self) -> Option<ScrollInfo> {
        let pane = self.focused_pane_mut()?;
        let (document, _) = pane.control.scroll_facts();
        Some(ScrollInfo {
            scroll: pane.view.scroll(),
            max: pane.control.max_scroll(),
            document,
            visible: pane.control.size().1.max(0),
        })
    }

    fn modes(&mut self) -> Option<ModesInfo> {
        let pane = self.focused_pane_mut()?;
        let modes = pane.control.input_modes();
        Some(ModesInfo {
            mouse_tracking: modes.is_tracking_mouse(),
            bracketed_paste: pane.control.bracketed_paste(),
            application_cursor: modes.cursor_key,
            focus_events: modes.focus_event,
            alternate_buffer: modes.in_alternate_buffer,
        })
    }

    fn rows(&mut self, from: i32, count: i32) -> Vec<RowInfo> {
        let Some(pane) = self.focused_pane_mut() else {
            return Vec::new();
        };
        let screen = pane.control.snapshot(&pane.view);
        rows_in(&screen, from, count)
    }

    fn actions(&self) -> Vec<String> {
        Action::ALL
            .iter()
            .copied()
            .filter(|action| Self::supported(*action))
            .map(|action| action.name().to_string())
            .collect()
    }

    fn run_action(&mut self, action: &str) -> bool {
        let Some(action) = Action::from_name(action) else {
            return false;
        };
        if !Self::supported(action) {
            return false;
        }
        self.perform(action)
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
        let Some(tab) = self.tabs.active_mut() else {
            return false;
        };
        tab.focused = target;
        true
    }

    fn visible_text(&mut self) -> String {
        let Some(pane) = self.focused_pane_mut() else {
            return String::new();
        };
        let screen = pane.control.snapshot(&pane.view);
        screen
            .rows
            .iter()
            .map(|row| row.runs.iter().map(|run| run.text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn history(&mut self, lines: usize) -> String {
        let Some(pane) = self.focused_pane_mut() else {
            return String::new();
        };
        let (document, _) = pane.control.scroll_facts();
        let visible = pane.control.size().1.max(1);
        let end = (document - visible - pane.view.scroll()).max(0);
        pane.control.history_text(end, lines)
    }

    fn select_tab(&mut self, index: usize) {
        self.tabs.select(index);
    }

    fn open_tab(&mut self) -> bool {
        self.add_tab();
        true
    }

    fn close_tab(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() || self.tabs.len() == 1 {
            return false;
        }
        self.tabs.close(index);
        true
    }

    fn send_text(&mut self, text: &str) {
        if let Some(pane) = self.focused_pane_mut() {
            pane.control.write(text);
        }
    }

    fn copy(&mut self, text: &str) {
        self.clipboard = text.to_string();
    }

    fn notify(&mut self, title: &str, body: &str) {
        self.notifications.push((title.to_string(), body.to_string()));
    }

    fn open_url(&mut self, url: &str) -> bool {
        self.opened.push(url.to_string());
        true
    }

    fn set_panel(&mut self, id: &str, panel: &ui::Panel, assets: &ui::Assets) -> bool {
        self.panels.insert(id.to_string(), panel.clone());
        self.panel_assets.insert(id.to_string(), assets.clone());
        true
    }

    fn close_panel(&mut self, id: &str) -> bool {
        self.panel_assets.remove(id);
        self.panels.remove(id).is_some()
    }
}

/// The rows a screen shows that fall in `[from, from + count)`, as the extension
/// surface spells them. The shells carry the same mapping; the contract is
/// [`extensions::RowInfo`] and [`extensions::SegmentInfo`].
fn rows_in(screen: &Screen, from: i32, count: i32) -> Vec<RowInfo> {
    let end = from.saturating_add(count);
    screen
        .rows
        .iter()
        .enumerate()
        .filter_map(|(offset, row)| {
            let index = screen.top + offset as i32;
            (index >= from && index < end).then(|| RowInfo {
                index,
                text: row.runs.iter().map(|run| run.text.as_str()).collect(),
                wrapped: row.wrapped,
                segments: row
                    .runs
                    .iter()
                    .map(|run| {
                        let attribute = run.attribute;
                        SegmentInfo {
                            column: run.column,
                            cells: run.cells,
                            text: run.text.clone(),
                            hyperlink: run.hyperlink.clone(),
                            bold: attribute.is_intense(),
                            italic: attribute.is_italic(),
                            underline: attribute.get_underline_style() != UnderlineStyle::NoUnderline,
                            inverse: attribute.is_reverse_video(),
                        }
                    })
                    .collect(),
            })
        })
        .collect()
}
