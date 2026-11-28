//! The half that runs extensions: one `slag::Context` per extension, the
//! `winter` global, and event and command dispatch (feature `host`).
//!
//! Each extension gets its own agent and realm, so no extension can see
//! another's globals, and a reload is a dropped context. The entry is an ES
//! module evaluated in that realm; the modules beside it are registered with
//! the agent first, so a static import resolves without a network or a
//! filesystem (the loader read the text already).
//!
//! Reads are a handover, writes are a queue: before a handler runs the host
//! takes one snapshot of the shell ([`Host::tabs`], [`Host::focused`],
//! [`Host::visible_text`]), and the `winter` calls that change something append
//! to a list the engine applies after the handler returns. A handler therefore
//! never re-enters the shell mid-frame, and the worst a second handler can
//! observe is the state the first one was given.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use serde::Deserialize;
use slag::{Context, ErrorKind, HostCallbacks, JsError, JsValue, PromiseState};

use crate::{Host, Loaded, Report, manifest};

mod storage;

use storage::Storage;

/// How many queued command runs (across extensions) one dispatch may perform.
const HOPS_MAX: usize = 8;

/// How many rounds of history continuations one dispatch may answer. A
/// continuation that asks for more history is answered again, but the count is
/// bounded the way command hops are.
const HISTORY_ROUNDS: usize = 8;

/// An event the shell reports, as `winter.events` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A new shell-integration mark appeared: a command finished.
    CommandFinished {
        /// The row the mark is on.
        row: usize,
        /// Whether the command exited non-zero.
        error: bool,
    },
    /// The focused pane's title changed.
    TitleChanged {
        /// The new title.
        title: String,
    },
    /// The focused pane moved.
    PaneFocused,
    /// A program rang the terminal bell.
    Bell,
    /// A program asked for a desktop notification.
    Notification {
        /// The notification's title.
        title: String,
        /// The notification's body.
        body: String,
    },
    /// A pane's process exited.
    PaneExited {
        /// The tab the pane belonged to.
        tab: usize,
        /// The pane's identifier, as `panes.focused()` reports it.
        pane: String,
    },
    /// A pane was split, and `pane` is the new pane.
    PaneSplit {
        /// The tab that was split.
        tab: usize,
        /// The new pane's identifier.
        pane: String,
    },
    /// A tab was opened.
    TabOpened {
        /// The new tab's index.
        index: usize,
    },
    /// A tab was closed.
    TabClosed {
        /// The closed tab's index.
        index: usize,
    },
    /// The settings file was reloaded.
    SettingsReloaded,
}

impl Event {
    /// The name `winter.events.on` uses.
    pub fn name(&self) -> &'static str {
        match self {
            Event::CommandFinished { .. } => "commandFinished",
            Event::TitleChanged { .. } => "titleChanged",
            Event::PaneFocused => "paneFocused",
            Event::Bell => "bell",
            Event::Notification { .. } => "notification",
            Event::PaneExited { .. } => "paneExited",
            Event::PaneSplit { .. } => "paneSplit",
            Event::TabOpened { .. } => "tabOpened",
            Event::TabClosed { .. } => "tabClosed",
            Event::SettingsReloaded => "settingsReloaded",
        }
    }

    /// The event as JSON, which the bootstrap parses for the handler.
    fn payload(&self) -> String {
        match self {
            Event::CommandFinished { row, error } => serde_json::json!({ "row": row, "error": error }).to_string(),
            Event::TitleChanged { title } => serde_json::json!({ "title": title }).to_string(),
            Event::TabOpened { index } | Event::TabClosed { index } => {
                serde_json::json!({ "index": index }).to_string()
            }
            Event::Bell | Event::PaneFocused | Event::SettingsReloaded => "{}".to_string(),
            Event::Notification { title, body } => serde_json::json!({ "title": title, "body": body }).to_string(),
            Event::PaneExited { tab, pane } | Event::PaneSplit { tab, pane } => {
                serde_json::json!({ "tab": tab, "pane": pane }).to_string()
            }
        }
    }
}

/// One command an extension registered, as the palette sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// `<extension id>:<command id>`, the key the palette dispatches with.
    pub key: String,
    /// The extension that registered it.
    pub extension: String,
    /// The command's own identifier.
    pub id: String,
    /// The row's label.
    pub label: String,
}

/// The extensions this process loaded.
///
/// Not `Send`: a Slag context is a single-threaded agent, and handlers run on
/// the shell's thread, like the pty pump.
#[derive(Default)]
pub struct Engine {
    extensions: Vec<Running>,
    logs: Vec<String>,
    /// Where each extension's persistent state goes, when the shell named one.
    data: Option<PathBuf>,
}

/// One loaded extension: its realm, its entry points into the bootstrap, and
/// the queue its calls land in.
struct Running {
    id: String,
    context: Context,
    state: Rc<RefCell<State>>,
    logs: Rc<RefCell<Vec<String>>>,
    snapshot: JsValue,
    dispatch: JsValue,
    command: JsValue,
    freeze: JsValue,
    /// The two halves of a history continuation: what the handler asked for
    /// beyond the snapshot, and the answer.
    history_take: JsValue,
    history_resolve: JsValue,
    /// Delivers a panel interaction to the extension that owns the panel.
    panel_event: JsValue,
    /// The assets the manifest declares, with the bytes a panel's `image`
    /// needs, and the names `Panel::validate` checks against.
    assets: crate::ui::Assets,
    /// The panels this extension has open, by id, capped at `ui::PANELS_MAX`.
    panels: Vec<String>,
    commands: Vec<Command>,
}

/// What a handler asked the shell to do, applied after it returns.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Send(String),
    Copy(String),
    Notify(String, String),
    OpenUrl(String),
    SelectTab(usize),
    OpenTab,
    CloseTab(usize),
    Run(String),
    Action(String),
    FocusPane(String),
    /// A panel id and the tree the extension rendered, as JSON.
    Panel(String, String),
    ClosePanel(String),
    /// A storage key and the value to commit to it.
    Store(String, String),
    /// The storage key to forget.
    Remove(String),
}

#[derive(Default)]
struct State {
    calls: Vec<Call>,
    /// The entries the extension may persist, read when the engine started.
    storage: Storage,
}

impl Engine {
    /// Load one discovered extension.
    ///
    /// A fresh context is built and discarded on failure, so a broken
    /// extension leaves nothing behind; the caller reports the error and moves
    /// to the next extension.
    pub fn load(&mut self, loaded: &Loaded) -> Result<(), Error> {
        let id = loaded.manifest.id.clone();
        if loaded.entry.is_none() && loaded.module.is_none() {
            return Err(Error::new(
                &id,
                "the manifest declares neither an `entry` nor a `module`",
            ));
        }

        let mut context = Context::new().map_err(|error| Error::new(&id, error.to_string()))?;
        let logs = Rc::new(RefCell::new(Vec::new()));
        let (storage, warning) = match (&self.data, loaded.manifest.capabilities.storage) {
            (Some(root), true) => Storage::load_for(root, &id),
            _ => (Storage::disabled(), None),
        };
        if let Some(warning) = warning {
            push_log(&logs, &id, &warning);
        }
        let state = Rc::new(RefCell::new(State {
            calls: Vec::new(),
            storage,
        }));

        context.set_host_callbacks(host_callbacks(&id, &logs));
        // The engine's name resolution: a relative specifier resolves from the
        // file that wrote it. Unhandled rejections still reach the console
        // through the callbacks above.
        context.set_host_hooks(Box::new(Specifiers));
        install_primitives(&mut context, &id, &state, &logs).map_err(|error| Error::new(&id, error.to_string()))?;

        let identity = serde_json::json!({
            "id": loaded.manifest.id,
            "name": loaded.manifest.name,
            "version": loaded.manifest.version,
            "api": crate::manifest::API,
        })
        .to_string();
        let assets = serde_json::to_string(&loaded.manifest.assets.keys().collect::<Vec<_>>())
            .map_err(|error| Error::new(&id, error.to_string()))?;
        let bootstrap = BOOTSTRAP
            .replace("__IDENTITY__", &identity)
            .replace("__ASSETS__", &assets);

        // The assets are read once, here: a compiled module copies them through
        // its own memory during a callback, and a read that could fail
        // mid-frame would be a trap in a handler rather than a skipped
        // extension. The order matches the names the bootstrap is handed.
        let mut asset_buffers = Vec::with_capacity(loaded.manifest.assets.len());
        let mut asset_total: u64 = 0;
        let mut asset_bytes = crate::ui::Assets::new();
        for name in loaded.manifest.assets.keys() {
            let Some(path) = loaded.assets.get(name) else {
                continue;
            };
            let bytes =
                manifest::read_capped(path, manifest::ASSET_MAX).map_err(|error| Error::new(&id, error.to_string()))?;
            asset_total = asset_total.saturating_add(bytes.len() as u64);
            if asset_total > manifest::ASSETS_MAX {
                return Err(Error::new(
                    &id,
                    format!(
                        "the assets total {asset_total} bytes, over the {}-byte cap",
                        manifest::ASSETS_MAX
                    ),
                ));
            }
            let buffer = context
                .array_buffer_from_bytes(&bytes)
                .map_err(|error| Error::new(&id, format!("asset `{name}`: {error}")))?;
            asset_buffers.push(buffer);
            asset_bytes.insert(name.clone(), Arc::from(bytes));
        }
        let registry = context
            .create_array(&asset_buffers)
            .map_err(|error| Error::new(&id, format!("the assets were not handed over: {error}")))?;
        context
            .set_global("__winter_asset_bytes", registry)
            .map_err(|error| Error::new(&id, format!("the assets were not handed over: {error}")))?;

        context
            .eval(&bootstrap)
            .map_err(|error| Error::new(&id, format!("the bootstrap failed: {error}")))?;

        let keys: HashSet<String> = loaded.sources.iter().map(|source| source.name.clone()).collect();
        let entry_name = loaded.entry.as_ref().map(|entry| entry.name.as_str()).unwrap_or("");

        // Every module is compiled once to read what it imports, so a bad
        // specifier is reported against the file that wrote it instead of
        // surfacing as `Cannot find module` mid-link.
        let mut problems = Vec::new();
        for source in &loaded.sources {
            let source_module = context
                .compile_module(&source.name, Some(&source.name), &source.text)
                .map_err(|error| Error::new(&id, format!("{}: {error}", source.name)))?;
            problems.extend(validate_specifiers(&source_module, &source.name, &keys, entry_name));
        }
        if let Some(entry) = &loaded.entry {
            let entry_module = context
                .compile_module(&entry.name, Some(&entry.name), &entry.text)
                .map_err(|error| Error::new(&id, format!("{}: {error}", entry.name)))?;
            problems.extend(validate_specifiers(&entry_module, &entry.name, &keys, entry_name));
            if !problems.is_empty() {
                return Err(Error::new(&id, problems.join("; ")));
            }

            for source in &loaded.sources {
                // The supported registration call, with the kind declared rather
                // than guessed from the suffix: a `.json` file is a JSON module.
                let kind = if source.name.ends_with(".json") {
                    slag::ModuleSourceKind::Json
                } else {
                    slag::ModuleSourceKind::Js
                };
                context.add_module_source(&source.name, source.text.as_bytes(), kind);
            }
            context
                .instantiate_module(&entry_module)
                .map_err(|error| Error::new(&id, format!("{}: {error}", entry.name)))?;

            // The evaluation promise is the only reliable answer: the engine
            // marks a module with a pending top-level await `Evaluated`, as V8
            // does. No timer and no I/O exists in this realm, so a promise
            // still pending after the drain can never settle.
            let promise = context
                .evaluate_module(&entry_module)
                .map_err(|error| Error::new(&id, format!("{}: {error}", entry.name)))?;
            match context.promise_state(promise.clone()) {
                Ok(PromiseState::Fulfilled) => {}
                Ok(PromiseState::Rejected) => {
                    let detail = context
                        .promise_result(promise)
                        .map(|reason| context.describe_thrown(&reason))
                        .unwrap_or_else(|error| error.to_string());
                    return Err(Error::new(&id, detail));
                }
                Ok(PromiseState::Pending) => {
                    // The engine knows which modules are still waiting, which is a
                    // better sentence than "the promise never settled".
                    let stalled: Vec<String> = entry_module
                        .stalled_top_level_await_modules()
                        .iter()
                        .filter_map(|module| module.as_api_module().name())
                        .collect();
                    let detail = if stalled.is_empty() {
                        "the entry module's evaluation never settled".to_string()
                    } else {
                        format!(
                            "{} awaits something that will never settle; no timer or I/O exists in this realm",
                            stalled.join(", ")
                        )
                    };
                    return Err(Error::new(&id, detail));
                }
                Err(error) => return Err(Error::new(&id, error.to_string())),
            }
        } else if !problems.is_empty() {
            return Err(Error::new(&id, problems.join("; ")));
        }

        let winter = context
            .global()
            .and_then(|global| global.get("winter"))
            .and_then(|winter| context.to_object(&winter))
            .map_err(|error| Error::new(&id, format!("the bootstrap left no `winter` global: {error}")))?;

        // The compiled half runs after the entry, in the same realm and against
        // the same registries, so an extension may be either or both. Its
        // `winter_init` is where registration happens; a wasm start function
        // runs before the host owns the module's memory, so it cannot.
        if let Some(bytes) = &loaded.module {
            let buffer = context
                .array_buffer_from_bytes(bytes)
                .map_err(|error| Error::new(&id, format!("the module was not handed over: {error}")))?;
            let instantiate = winter
                .get("__wasm")
                .map_err(|error| Error::new(&id, error.to_string()))?;
            let outcome = context
                .call(&instantiate, &JsValue::undefined(), &[buffer])
                .map_err(|error| Error::new(&id, format!("the module failed: {error}")))?;
            // `__wasm` answers the sentence that failed it, or the empty string.
            let failed = context.to_string(&outcome).unwrap_or_default();
            if !failed.is_empty() {
                return Err(Error::new(&id, failed));
            }
        }

        let snapshot = winter
            .get("__snapshot")
            .map_err(|error| Error::new(&id, error.to_string()))?;
        let dispatch = winter
            .get("__dispatch")
            .map_err(|error| Error::new(&id, error.to_string()))?;
        let command = winter
            .get("__command")
            .map_err(|error| Error::new(&id, error.to_string()))?;
        let freeze = winter
            .get("__freeze")
            .map_err(|error| Error::new(&id, error.to_string()))?;
        let history_take = winter
            .get("__historyTake")
            .map_err(|error| Error::new(&id, error.to_string()))?;
        let history_resolve = winter
            .get("__historyResolve")
            .map_err(|error| Error::new(&id, error.to_string()))?;
        let panel_event = winter
            .get("__panelEvent")
            .map_err(|error| Error::new(&id, error.to_string()))?;
        self.extensions.push(Running {
            id,
            context,
            state,
            logs,
            snapshot,
            dispatch,
            command,
            freeze,
            history_take,
            history_resolve,
            panel_event,
            assets: asset_bytes,
            panels: Vec::new(),
            commands: Vec::new(),
        });
        Ok(())
    }

    /// Loads every extension in `report` and freezes the result.
    ///
    /// Returns the engine and the extensions that failed to load. A failure
    /// skips that extension and leaves the rest running, which is what a reload
    /// owes a user who broke one file (ADR 088).
    pub fn load_all(report: &Report) -> (Self, Vec<Error>) {
        Self::load_all_in(report, None)
    }

    /// [`load_all`](Self::load_all) with the directory each extension's
    /// persistent state lives under.
    pub fn load_all_in(report: &Report, data: Option<PathBuf>) -> (Self, Vec<Error>) {
        let mut engine = Self {
            data,
            ..Self::default()
        };
        let mut failures = Vec::new();
        for loaded in &report.loaded {
            if let Err(error) = engine.load(loaded) {
                failures.push(error);
            }
        }
        engine.freeze();
        (engine, failures)
    }

    /// Close registration in every extension and read what each one added.
    ///
    /// Called once, after the last extension has loaded: an extension may
    /// register for its whole load, and none may register after it.
    pub fn freeze(&mut self) {
        for index in 0..self.extensions.len() {
            let running = &mut self.extensions[index];
            let value = match running.context.call(&running.freeze, &JsValue::undefined(), &[]) {
                Ok(value) => value,
                Err(error) => {
                    push_log(&running.logs, &running.id, &format!("freeze failed: {error}"));
                    continue;
                }
            };
            let Some(text) = running.context.to_string(&value).ok() else {
                continue;
            };
            match serde_json::from_str::<Vec<Frozen>>(&text) {
                Ok(frozen) => {
                    let extension = running.id.clone();
                    running.commands = frozen
                        .into_iter()
                        .map(|frozen| Command {
                            key: format!("{extension}:{}", frozen.id),
                            extension: extension.clone(),
                            id: frozen.id,
                            label: frozen.label,
                        })
                        .collect();
                }
                Err(error) => {
                    push_log(&running.logs, &running.id, &format!("freeze returned junk: {error}"));
                }
            }
        }
    }

    /// Every command any extension registered, in palette order.
    pub fn commands(&self) -> Vec<Command> {
        self.extensions
            .iter()
            .flat_map(|running| running.commands.iter().cloned())
            .collect()
    }

    /// Report an observation to every extension.
    pub fn emit(&mut self, host: &mut dyn Host, event: &Event) {
        let snapshot = snapshot(host);
        let payload = event.payload();
        for index in 0..self.extensions.len() {
            let mut calls = self.call_hook(host, index, &snapshot, event.name(), &payload);
            self.drain_history(host, index, &mut calls);
            self.apply(host, index, calls);
        }
    }

    /// Run the command `key` (`<extension id>:<command id>`). `false` when no
    /// extension registered it.
    pub fn run(&mut self, host: &mut dyn Host, key: &str) -> bool {
        let mut hops = HOPS_MAX;
        self.run_key(host, key, &mut hops)
    }

    /// Deliver an interaction from the panel `panel` to the extension that owns
    /// it, then apply what its handler queued.
    ///
    /// `false` when no open panel has that id, or the handler could not be
    /// called; a shell may drop such an event without treating it as an error.
    pub fn panel_event(&mut self, host: &mut dyn Host, panel: &str, event: &crate::ui::Event) -> bool {
        let Some(index) = self
            .extensions
            .iter()
            .position(|running| running.panels.iter().any(|open| open == panel))
        else {
            return false;
        };
        let Ok(payload) = serde_json::to_string(event) else {
            return false;
        };
        let snapshot_json = snapshot(host);
        let failed = {
            let running = &mut self.extensions[index];
            if let Err(error) = running.context.call(
                &running.snapshot,
                &JsValue::undefined(),
                &[JsValue::string(&snapshot_json)],
            ) {
                push_log(
                    &running.logs,
                    &running.id,
                    &format!("the snapshot was refused: {error}"),
                );
            }
            running
                .context
                .call(
                    &running.panel_event,
                    &JsValue::undefined(),
                    &[JsValue::string(panel), JsValue::string(&payload)],
                )
                .err()
                .map(|error| error.to_string())
        };
        if let Some(error) = failed {
            let running = &self.extensions[index];
            push_log(&running.logs, &running.id, &format!("a panel event failed: {error}"));
            return false;
        }
        let mut calls = std::mem::take(&mut self.extensions[index].state.borrow_mut().calls);
        self.drain_history(host, index, &mut calls);
        self.apply(host, index, calls);
        true
    }

    /// Take everything the extensions logged since the last call, in order,
    /// each line prefixed with the extension that wrote it.
    pub fn take_logs(&mut self) -> Vec<String> {
        for running in &self.extensions {
            let mut logs = running.logs.borrow_mut();
            self.logs.append(&mut logs);
        }
        std::mem::take(&mut self.logs)
    }

    /// Set a snapshot on an extension and call one of the bootstrap's entry
    /// points, returning what the handler queued.
    fn call_hook(
        &mut self,
        host: &mut dyn Host,
        index: usize,
        snapshot_json: &str,
        name: &str,
        payload: &str,
    ) -> Vec<Call> {
        let running = &mut self.extensions[index];
        if let Err(error) = running.context.call(
            &running.snapshot,
            &JsValue::undefined(),
            &[JsValue::string(snapshot_json)],
        ) {
            push_log(
                &running.logs,
                &running.id,
                &format!("the snapshot was refused: {error}"),
            );
        }
        if let Err(error) = running.context.call(
            &running.dispatch,
            &JsValue::undefined(),
            &[JsValue::string(name), JsValue::string(payload)],
        ) {
            push_log(&running.logs, &running.id, &format!("{name} dispatch failed: {error}"));
        }
        let _ = host;
        std::mem::take(&mut running.state.borrow_mut().calls)
    }

    /// Run one extension's command, then whatever its handler queued.
    fn run_key(&mut self, host: &mut dyn Host, key: &str, hops: &mut usize) -> bool {
        let Some(index) = self
            .extensions
            .iter()
            .position(|running| running.commands.iter().any(|command| command.key == key))
        else {
            self.logs.push(format!("no extension registered the command `{key}`"));
            return false;
        };
        if *hops == 0 {
            let id = self.extensions[index].id.clone();
            self.logs
                .push(format!("{id}: command `{key}` re-entered too deeply; dropped"));
            return false;
        }
        *hops -= 1;

        let snapshot_json = snapshot(host);
        let calls = {
            let running = &mut self.extensions[index];
            let Some(command) = running.commands.iter().find(|command| command.key == key).cloned() else {
                return false;
            };
            if let Err(error) = running.context.call(
                &running.snapshot,
                &JsValue::undefined(),
                &[JsValue::string(&snapshot_json)],
            ) {
                push_log(
                    &running.logs,
                    &running.id,
                    &format!("the snapshot was refused: {error}"),
                );
            }
            if let Err(error) =
                running
                    .context
                    .call(&running.command, &JsValue::undefined(), &[JsValue::string(&command.id)])
            {
                push_log(
                    &running.logs,
                    &running.id,
                    &format!("command `{}` failed: {error}", command.id),
                );
                return false;
            }
            std::mem::take(&mut running.state.borrow_mut().calls)
        };
        let mut calls = calls;
        self.drain_history(host, index, &mut calls);
        self.apply(host, index, calls);
        true
    }

    /// Answer the history a handler asked for beyond the snapshot.
    ///
    /// The bootstrap holds the callbacks; this walks the buffer for each
    /// request, hands the text back, and takes whatever the callbacks queued.
    /// A continuation may ask for more, so the rounds are bounded rather than
    /// trusted.
    fn drain_history(&mut self, host: &mut dyn Host, index: usize, calls: &mut Vec<Call>) {
        for _ in 0..HISTORY_ROUNDS {
            let requested = {
                let running = &mut self.extensions[index];
                let taken = match running.context.call(&running.history_take, &JsValue::undefined(), &[]) {
                    Ok(value) => running.context.to_string(&value).unwrap_or_default(),
                    Err(error) => {
                        push_log(
                            &running.logs,
                            &running.id,
                            &format!("the history request was refused: {error}"),
                        );
                        String::new()
                    }
                };
                serde_json::from_str::<Vec<usize>>(&taken).unwrap_or_default()
            };
            if requested.is_empty() {
                return;
            }
            for (position, lines) in requested.iter().enumerate() {
                let text = host.history(*lines);
                let running = &mut self.extensions[index];
                if let Err(error) = running.context.call(
                    &running.history_resolve,
                    &JsValue::undefined(),
                    &[JsValue::number(position as f64), JsValue::string(text)],
                ) {
                    push_log(
                        &running.logs,
                        &running.id,
                        &format!("a history continuation failed: {error}"),
                    );
                }
            }
            calls.extend(std::mem::take(&mut self.extensions[index].state.borrow_mut().calls));
        }
        let id = self.extensions[index].id.clone();
        self.logs
            .push(format!("{id}: history continuations kept asking; stopped"));
    }

    /// Apply one extension's queued calls, in the order it made them.
    fn apply(&mut self, host: &mut dyn Host, index: usize, calls: Vec<Call>) {
        let mut hops = HOPS_MAX;
        for call in calls {
            match call {
                Call::Send(text) => host.send_text(&text),
                Call::Copy(text) => host.copy(&text),
                Call::Notify(title, body) => host.notify(&title, &body),
                Call::OpenUrl(url) => {
                    if !host.open_url(&url)
                        && let Some(running) = self.extensions.get(index)
                    {
                        push_log(&running.logs, &running.id, "the shell has no URL opener");
                    }
                }
                Call::SelectTab(tab) => host.select_tab(tab),
                Call::OpenTab => {
                    if !host.open_tab()
                        && let Some(running) = self.extensions.get(index)
                    {
                        push_log(&running.logs, &running.id, "the shell could not open a tab");
                    }
                }
                Call::CloseTab(tab) => {
                    if !host.close_tab(tab)
                        && let Some(running) = self.extensions.get(index)
                    {
                        push_log(
                            &running.logs,
                            &running.id,
                            &format!("the shell could not close the tab at index {tab}"),
                        );
                    }
                }
                Call::Run(key) => {
                    self.run_key(host, &key, &mut hops);
                }
                Call::Action(action) => {
                    if !host.run_action(&action)
                        && let Some(running) = self.extensions.get(index)
                    {
                        push_log(
                            &running.logs,
                            &running.id,
                            &format!("the shell does not run the action `{action}`"),
                        );
                    }
                }
                Call::FocusPane(id) => {
                    if !host.focus_pane(&id)
                        && let Some(running) = self.extensions.get(index)
                    {
                        push_log(
                            &running.logs,
                            &running.id,
                            &format!("the shell could not focus the pane `{id}`"),
                        );
                    }
                }
                Call::Panel(id, json) => self.show_panel(host, index, &id, &json),
                Call::ClosePanel(id) => {
                    if let Some(running) = self.extensions.get_mut(index) {
                        running.panels.retain(|open| open != &id);
                    }
                    host.close_panel(&id);
                }
                Call::Store(key, value) => {
                    if let Some(running) = self.extensions.get_mut(index) {
                        let result = {
                            let mut state = running.state.borrow_mut();
                            state.storage.set(&key, &value)
                        };
                        if let Err(message) = result {
                            push_log(&running.logs, &running.id, &message);
                        }
                    }
                }
                Call::Remove(key) => {
                    if let Some(running) = self.extensions.get_mut(index) {
                        let result = {
                            let mut state = running.state.borrow_mut();
                            state.storage.remove(&key)
                        };
                        if let Err(message) = result {
                            push_log(&running.logs, &running.id, &message);
                        }
                    }
                }
            }
        }
    }

    /// Validates a panel and hands it to the shell, refusing the invalid and the
    /// over-cap rather than drawing a half panel (ADR 090).
    fn show_panel(&mut self, host: &mut dyn Host, index: usize, id: &str, json: &str) {
        let Some(running) = self.extensions.get_mut(index) else {
            return;
        };
        let known = running.panels.iter().any(|open| open == id);
        if !known && running.panels.len() >= crate::ui::PANELS_MAX {
            push_log(
                &running.logs,
                &running.id,
                &format!("`{id}` is over the {} panel cap", crate::ui::PANELS_MAX),
            );
            return;
        }
        let panel = match serde_json::from_str::<crate::ui::Panel>(json) {
            Ok(panel) => panel,
            Err(error) => {
                push_log(&running.logs, &running.id, &format!("the panel was refused: {error}"));
                return;
            }
        };
        if let Err(error) = panel.validate(&running.assets) {
            push_log(&running.logs, &running.id, &format!("the panel was refused: {error}"));
            return;
        }
        if !known {
            running.panels.push(id.to_string());
        }
        if !host.set_panel(id, &panel, &running.assets) {
            push_log(&running.logs, &running.id, "the shell does not show panels");
        }
    }
}

/// The direct seam a harness drives (ADR 090).
///
/// Compiled for this crate's own tests and for a harness that enables the
/// `harness` feature; a shell build never sees it. Goats' harness evaluates its
/// scene the same way, because some questions a scripted event cannot reach.
#[cfg(any(test, feature = "harness"))]
impl Engine {
    /// Hands `host`'s snapshot to the first extension and evaluates `code` in its
    /// realm, answering the script's value as a string.
    pub fn eval(&mut self, host: &mut dyn Host, code: &str) -> Result<String, String> {
        let snapshot_json = snapshot(host);
        let running = self
            .extensions
            .first_mut()
            .ok_or_else(|| "no extension is loaded".to_string())?;
        running
            .context
            .call(
                &running.snapshot,
                &JsValue::undefined(),
                &[JsValue::string(&snapshot_json)],
            )
            .map_err(|error| error.to_string())?;
        let value = running.context.eval(code).map_err(|error| error.to_string())?;
        running.context.to_string(&value).map_err(|error| error.to_string())
    }

    /// [`eval`](Self::eval), and then apply what the snippet queued, as a
    /// dispatch would.
    pub fn eval_run(&mut self, host: &mut dyn Host, code: &str) -> Result<String, String> {
        let value = self.eval(host, code)?;
        let mut calls = std::mem::take(&mut self.extensions[0].state.borrow_mut().calls);
        self.drain_history(host, 0, &mut calls);
        self.apply(host, 0, calls);
        Ok(value)
    }
}

/// What `__freeze` answers for each command.
#[derive(Debug, Deserialize)]
struct Frozen {
    id: String,
    label: String,
}

/// The engine's name resolution for one extension: a relative specifier is
/// resolved against the importing module's directory, and the answer is the key
/// the module was registered under.
#[derive(Debug)]
struct Specifiers;

impl slag::HostHooks for Specifiers {
    fn resolve_imported_specifier(
        &self,
        specifier: &slag::JsString,
        referrer: Option<&slag::JsString>,
    ) -> Option<slag::JsString> {
        let referrer = referrer?.to_string_lossy();
        let specifier = specifier.to_string_lossy();
        resolve_specifier(&referrer, &specifier).map(|key| slag::JsString::from_utf8(&key))
    }
}

/// Check that every specifier a module declares resolves to one the extension
/// ships.
///
/// A relative specifier resolves against the importing file, exactly as the
/// engine's resolver will at instantiation, so a miss names the file the
/// specifier actually denotes. A bare specifier is refused because nothing is
/// installed under one, a specifier that climbs out of the root is refused for
/// the same reason, and the entry is named as unimportable.
fn validate_specifiers(module: &slag::JsModule, referrer: &str, keys: &HashSet<String>, entry: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for index in 0..module.request_count() {
        let Some(specifier) = module
            .request_specifier(index)
            .map(|specifier| specifier.to_string_lossy())
        else {
            continue;
        };
        if !is_relative(&specifier) {
            problems.push(format!(
                "`{referrer}` imports `{specifier}`, a bare specifier; every import resolves from the importing file, so write it as `./{specifier}`"
            ));
            continue;
        }
        let Some(resolved) = resolve_specifier(referrer, &specifier) else {
            problems.push(format!(
                "`{referrer}` imports `{specifier}`, which climbs out of the extension root"
            ));
            continue;
        };
        if resolved == entry {
            problems.push(format!(
                "`{referrer}` imports `{specifier}`, which resolves to the entry `{entry}`; the entry cannot be imported, so move the shared code to another module"
            ));
        } else if !keys.contains(&resolved) {
            problems.push(format!(
                "`{referrer}` imports `{specifier}`, which resolves to `{resolved}`, a module the extension does not ship"
            ));
        }
    }
    problems
}

/// Resolve `specifier` against the importing module's directory, relative to the
/// extension root. `None` for a bare specifier (the engine has no module under
/// it) or for one that climbs out of the root.
fn resolve_specifier(referrer: &str, specifier: &str) -> Option<String> {
    if !is_relative(specifier) {
        return None;
    }
    join(parent(referrer), specifier)
}

/// Whether `specifier` names a file relative to the importer rather than a bare
/// module name.
fn is_relative(specifier: &str) -> bool {
    matches!(specifier, "." | ".." | "./" | "../") || specifier.starts_with("./") || specifier.starts_with("../")
}

/// The directory part of a root-relative module name.
fn parent(name: &str) -> &str {
    name.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

/// Resolve `specifier` against `dir`, or `None` when it climbs out of the root.
fn join(dir: &str, specifier: &str) -> Option<String> {
    let mut parts: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for segment in specifier.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() { None } else { Some(parts.join("/")) }
}

/// The most scrollback the host gathers for one dispatch. An extension may ask
/// for less; asking for more returns what the host has, because the snapshot is
/// taken before the handler runs and cannot grow underneath it.
pub const HISTORY_LINES: usize = 200;

/// The one picture of the shell a handler sees.
///
/// Taken before the handler runs, so every read in it agrees: the tabs, the
/// focused pane, the visible screen, and a bounded walk of the scrollback above
/// that screen. The walk is the only part that needs the pane mutably, which is
/// why the whole snapshot takes the host mutably.
fn snapshot(host: &mut dyn Host) -> String {
    let tabs = host.tabs();
    let panes = host.panes();
    let focused = host.focused();
    let text = host.visible_text();
    let history = host.history(HISTORY_LINES);
    let scroll = host.scroll();
    let terminal = serde_json::json!({
        "cursor": host.cursor(),
        "scroll": scroll,
        "modes": host.modes(),
    });
    // The visible window, addressed by document row. The scroll facts name the
    // first row the screen shows, so a handler asking for rows within it gets
    // them without a second walk.
    let rows = scroll.map_or_else(Vec::new, |scroll| {
        let first = (scroll.document - scroll.visible - scroll.scroll).max(0);
        host.rows(first, scroll.visible)
    });
    let actions = host.actions();
    serde_json::json!({
        "tabs": tabs,
        "panes": panes,
        "focused": focused,
        "terminal": terminal,
        "rows": rows,
        "actions": actions,
        "text": text,
        "history": history,
    })
    .to_string()
}

/// Console output and unhandled rejections, prefixed with the extension's id.
fn host_callbacks(id: &str, logs: &Rc<RefCell<Vec<String>>>) -> HostCallbacks {
    let sink = {
        let id = id.to_string();
        let logs = Rc::clone(logs);
        move |text: &str| push_log(&logs, &id, text)
    };
    let console = || Some(Box::new(sink.clone()) as Box<dyn Fn(&str)>);
    HostCallbacks {
        console_log: console(),
        console_info: console(),
        console_warn: console(),
        console_error: console(),
        console_debug: console(),
        promise_rejection: console(),
        ..Default::default()
    }
}

/// Install the primitives the bootstrap reads and then deletes.
fn install_primitives(
    context: &mut Context,
    id: &str,
    state: &Rc<RefCell<State>>,
    logs: &Rc<RefCell<Vec<String>>>,
) -> Result<(), JsError> {
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_send",
            1,
            Box::new(move |call| {
                queue(&state, Call::Send(argument(call, 0)?));
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_copy",
            1,
            Box::new(move |call| {
                queue(&state, Call::Copy(argument(call, 0)?));
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_notify",
            2,
            Box::new(move |call| {
                let title = argument(call, 0)?;
                let body = argument(call, 1).unwrap_or_default();
                queue(&state, Call::Notify(title, body));
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_open_url",
            1,
            Box::new(move |call| {
                queue(&state, Call::OpenUrl(argument(call, 0)?));
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_run",
            1,
            Box::new(move |call| {
                queue(&state, Call::Run(argument(call, 0)?));
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_action",
            1,
            Box::new(move |call| {
                queue(&state, Call::Action(argument(call, 0)?));
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_focus",
            1,
            Box::new(move |call| {
                queue(&state, Call::FocusPane(argument(call, 0)?));
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_panel",
            2,
            Box::new(move |call| {
                let id = argument(call, 0)?;
                let tree = argument(call, 1)?;
                queue(&state, Call::Panel(id, tree));
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_panel_close",
            1,
            Box::new(move |call| {
                queue(&state, Call::ClosePanel(argument(call, 0)?));
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_storage_get",
            1,
            Box::new(move |call| {
                let key = argument(call, 0)?;
                let state = state.borrow();
                if !state.storage.enabled() {
                    return Err(JsError::new(
                        ErrorKind::TypeError,
                        "the manifest does not request storage".to_string(),
                    ));
                }
                Ok(match state.storage.get(&key) {
                    Some(value) => JsValue::string(value),
                    None => JsValue::null(),
                })
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_storage_set",
            2,
            Box::new(move |call| {
                let key = argument(call, 0)?;
                let value = argument(call, 1)?;
                {
                    let state = state.borrow();
                    state
                        .storage
                        .check(&key, &value)
                        .map_err(|message| JsError::new(ErrorKind::TypeError, message))?;
                }
                queue(&state, Call::Store(key, value));
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_storage_remove",
            1,
            Box::new(move |call| {
                let key = argument(call, 0)?;
                {
                    let state = state.borrow();
                    if !state.storage.enabled() {
                        return Err(JsError::new(
                            ErrorKind::TypeError,
                            "the manifest does not request storage".to_string(),
                        ));
                    }
                }
                queue(&state, Call::Remove(key));
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        let logs = Rc::clone(logs);
        let id = id.to_string();
        context.register_fn(
            "__winter_select",
            1,
            Box::new(move |call| {
                let number = call.arg(0).map(|value| call.to_number(&value)).transpose()?;
                match number {
                    Some(number) if number >= 0.0 && number.fract() == 0.0 => {
                        let index = number as usize;
                        queue(&state, Call::SelectTab(index));
                    }
                    _ => push_log(&logs, &id, "tabs.select was given a negative or fractional index"),
                }
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        context.register_fn(
            "__winter_open_tab",
            0,
            Box::new(move |_call| {
                queue(&state, Call::OpenTab);
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let state = Rc::clone(state);
        let logs = Rc::clone(logs);
        let id = id.to_string();
        context.register_fn(
            "__winter_close_tab",
            1,
            Box::new(move |call| {
                let number = call.arg(0).map(|value| call.to_number(&value)).transpose()?;
                match number {
                    Some(number) if number >= 0.0 && number.fract() == 0.0 => {
                        let index = number as usize;
                        queue(&state, Call::CloseTab(index));
                    }
                    _ => push_log(&logs, &id, "tabs.close was given a negative or fractional index"),
                }
                Ok(JsValue::undefined())
            }),
        )?;
    }
    {
        let logs = Rc::clone(logs);
        let id = id.to_string();
        context.register_fn(
            "__winter_log",
            1,
            Box::new(move |call| {
                let message = argument(call, 0).unwrap_or_else(|_| "<unprintable>".to_string());
                push_log(&logs, &id, &message);
                Ok(JsValue::undefined())
            }),
        )?;
    }
    Ok(())
}

fn argument(call: &slag::FunctionCall<'_>, index: usize) -> Result<String, JsError> {
    match call.arg(index) {
        Some(value) => call.to_string(&value),
        None => Ok(String::new()),
    }
}

fn queue(state: &Rc<RefCell<State>>, call: Call) {
    state.borrow_mut().calls.push(call);
}

fn push_log(logs: &Rc<RefCell<Vec<String>>>, id: &str, message: &str) {
    let mut logs = logs.borrow_mut();
    if message.is_empty() {
        return;
    }
    for line in message.lines() {
        logs.push(format!("{id}: {line}"));
    }
}

/// Why an extension did not load.
#[derive(Debug, thiserror::Error)]
#[error("{id}: {message}")]
pub struct Error {
    /// The extension's identifier.
    pub id: String,
    /// What went wrong, in a line fit for the log.
    pub message: String,
}

impl Error {
    fn new(id: &str, message: impl Into<String>) -> Self {
        Self {
            id: id.to_string(),
            message: message.into(),
        }
    }
}

/// The `winter` global and the dispatcher the host calls back into.
///
/// The identity and the asset names are spliced in before evaluation; the
/// primitives it reads are deleted from the global as soon as it has captured
/// them, so an extension cannot reach the shell except through `winter`.
const BOOTSTRAP: &str = r##"(function (identity, assetNames) {
  "use strict";

  const sendText = globalThis.__winter_send;
  const copyText = globalThis.__winter_copy;
  const notify = globalThis.__winter_notify;
  const openUrl = globalThis.__winter_open_url;
  const log = globalThis.__winter_log;
  const runElsewhere = globalThis.__winter_run;
  const selectTab = globalThis.__winter_select;
  const openTab = globalThis.__winter_open_tab;
  const closeTab = globalThis.__winter_close_tab;
  const runAction = globalThis.__winter_action;
  const focusPane = globalThis.__winter_focus;
  const setPanel = globalThis.__winter_panel;
  const closePanel = globalThis.__winter_panel_close;
  const storageGet = globalThis.__winter_storage_get;
  const storageSet = globalThis.__winter_storage_set;
  const storageRemove = globalThis.__winter_storage_remove;

  delete globalThis.__winter_send;
  delete globalThis.__winter_copy;
  delete globalThis.__winter_notify;
  delete globalThis.__winter_open_url;
  delete globalThis.__winter_log;
  delete globalThis.__winter_run;
  delete globalThis.__winter_select;
  delete globalThis.__winter_open_tab;
  delete globalThis.__winter_close_tab;
  delete globalThis.__winter_action;
  delete globalThis.__winter_focus;
  delete globalThis.__winter_panel;
  delete globalThis.__winter_panel_close;
  delete globalThis.__winter_storage_get;
  delete globalThis.__winter_storage_set;
  delete globalThis.__winter_storage_remove;

  const handlers = new Map();
  const commands = new Map();
  // Panel ids are the extension's own, and the handlers are keyed by them so a
  // shell event finds the one callback that asked for the panel.
  const panelHandlers = new Map();
  let panelCount = 0;
  // The history a handler asked for beyond the snapshot, and the batch the host
  // is resolving now; both are drained by the host after the handler returns.
  const historyRequests = [];
  let historyTaken = [];
  // The declared assets, by the opaque name the extension asks for: the bytes
  // arrive as `ArrayBuffer`s in the same order as the names.
  const bytesByAsset = globalThis.__winter_asset_bytes || [];
  delete globalThis.__winter_asset_bytes;
  const assets = new Map();
  for (let i = 0; i < assetNames.length; i++) {
    assets.set(assetNames[i], bytesByAsset[i]);
  }
  let current = null;
  let frozen = false;

  function fail(where, message) {
    throw new TypeError("winter." + where + ": " + message);
  }

  function report(where, error) {
    let detail;
    try {
      detail = error && error.stack ? String(error.stack) : String(error);
    } catch (_) {
      detail = "an unprintable error";
    }
    log(where + " threw: " + detail);
  }

  function invoke(where, handler, argument) {
    try {
      handler(argument);
    } catch (error) {
      report(where, error);
    }
  }

  function open(where) {
    if (frozen) {
      throw new Error("winter." + where + ": registration is closed");
    }
  }

  const winter = {
    api: identity.api,
    extension: Object.freeze({
      id: identity.id,
      name: identity.name,
      version: identity.version,
    }),

    events: {
      on(name, handler) {
        open("events.on");
        if (typeof name !== "string" || name === "") {
          fail("events.on", "the event name must be a non-empty string");
        }
        if (typeof handler !== "function") {
          fail("events.on", "the handler must be a function");
        }
        const list = handlers.get(name) || [];
        list.push(handler);
        handlers.set(name, list);
        let removed = false;
        return function unsubscribe() {
          if (removed) return;
          removed = true;
          const current = handlers.get(name) || [];
          const at = current.indexOf(handler);
          if (at >= 0) current.splice(at, 1);
        };
      },
    },

    commands: {
      add(id, label, handler) {
        open("commands.add");
        if (typeof id !== "string" || id === "" || id.indexOf(":") >= 0) {
          fail("commands.add", "the id must be a non-empty string without `:`");
        }
        if (typeof label !== "string") {
          fail("commands.add", "the label must be a string");
        }
        if (typeof handler !== "function") {
          fail("commands.add", "the handler must be a function");
        }
        if (commands.has(id)) {
          fail("commands.add", "`" + id + "` is already registered");
        }
        commands.set(id, { label: label, handler: handler });
      },
      run(id) {
        if (typeof id !== "string" || id === "") {
          fail("commands.run", "the command id must be a non-empty string");
        }
        const prefix = identity.id + ":";
        const local = id.slice(0, prefix.length) === prefix ? id.slice(prefix.length) : id;
        if (commands.has(local)) {
          invoke("command " + prefix + local, commands.get(local).handler, undefined);
          return;
        }
        if (id.slice(0, prefix.length) === prefix || id.indexOf(":") < 0) {
          throw new Error("winter.commands.run: `" + id + "` is not registered");
        }
        runElsewhere(id);
      },
    },

    actions: {
      // The names are the settings file's (`splitHorizontal`, `find`, …). The
      // shell applies the call after the handler returns, and logs a refusal.
      run(name) {
        if (typeof name !== "string" || name === "") {
          fail("actions.run", "the name must be a non-empty string");
        }
        runAction(name);
      },
      // Whether this shell runs the action, read from the snapshot it was
      // handed. A name the shell declined still runs nothing.
      supports(name) {
        if (typeof name !== "string") {
          fail("actions.supports", "the name must be a string");
        }
        return !!(current && Array.isArray(current.actions) && current.actions.indexOf(name) >= 0);
      },
    },

    terminal: {
      // The cursor, the scroll facts and the input modes, as one object.
      snapshot() {
        return current ? current.terminal : null;
      },
      // The visible window's rows, by document row. A row outside the window
      // is not in the answer: `history` is how the scrollback is read.
      rows(from, count) {
        if (!Number.isInteger(from)) {
          fail("terminal.rows", "the first row must be an integer");
        }
        if (!Number.isInteger(count) || count < 0) {
          fail("terminal.rows", "the count must be a non-negative integer");
        }
        const all = current && Array.isArray(current.rows) ? current.rows : [];
        const end = from + count;
        return all.filter(function (row) {
          return row.index >= from && row.index < end;
        });
      },
    },

    panes: {
      focused() {
        return current ? current.focused : null;
      },
      text() {
        return current ? current.text : "";
      },
      // The last `lines` rows of the scrollback the host gathered before this
      // handler ran. Without a callback, a larger request returns what was
      // gathered; with one, the host walks the buffer for exactly that many rows
      // and calls back before the dispatch ends.
      history(lines, callback) {
        if (!Number.isInteger(lines) || lines < 1) {
          fail("panes.history", "the row count must be a positive integer");
        }
        if (callback !== undefined && typeof callback !== "function") {
          fail("panes.history", "the second argument must be a function");
        }
        const all = current && typeof current.history === "string" ? current.history : "";
        const rows = all === "" ? [] : all.split("\n");
        if (callback === undefined) {
          return rows.length === 0 ? "" : rows.slice(Math.max(0, rows.length - lines)).join("\n");
        }
        if (lines <= rows.length) {
          invoke("panes.history", callback, rows.slice(rows.length - lines).join("\n"));
          return;
        }
        historyRequests.push({ lines: lines, callback: callback });
      },
      send(text) {
        if (typeof text !== "string") fail("panes.send", "the text must be a string");
        sendText(text);
      },
    },

    tabs: {
      list() {
        return current ? current.tabs : [];
      },
      select(index) {
        if (!Number.isInteger(index) || index < 0) {
          fail("tabs.select", "the index must be a non-negative integer");
        }
        selectTab(index);
      },
      open() {
        openTab();
      },
      close(index) {
        if (!Number.isInteger(index) || index < 0) {
          fail("tabs.close", "the index must be a non-negative integer");
        }
        closeTab(index);
      },
    },

    workspace: {
      // Every pane in every tab, with the focused one flagged.
      panes() {
        return current ? current.panes : [];
      },
      // The pane's id, as `panes()` and `paneFocused`/`paneSplit` spell it.
      focus(id) {
        if (typeof id !== "string" || id === "") {
          fail("workspace.focus", "the id must be a non-empty string");
        }
        focusPane(id);
      },
      // `right` is side by side, `down` is stacked.
      split(axis) {
        if (axis === "right") {
          runAction("splitHorizontal");
        } else if (axis === "down") {
          runAction("splitVertical");
        } else {
          fail("workspace.split", "the axis must be `right` or `down`");
        }
      },
    },

    ui: {
      // A panel is a card a shell draws over its panes. The tree is validated by
      // the host: an unknown node, an unknown field, a string over the cap or a
      // fifth panel is refused and logged, never half-drawn (ADR 090).
      panel(options) {
        if (!options || typeof options !== "object") {
          fail("ui.panel", "the options must be an object");
        }
        const handler = options.onEvent;
        if (handler !== undefined && typeof handler !== "function") {
          fail("ui.panel", "onEvent must be a function");
        }
        const id = identity.id + ":panel" + (++panelCount);
        const slot = options.slot === undefined ? "overlay" : options.slot;
        const anchor = options.anchor === undefined ? "topRight" : options.anchor;
        const edge = options.edge === undefined ? "right" : options.edge;
        const title = options.title;
        const width = options.width;
        if (handler !== undefined) panelHandlers.set(id, handler);
        return {
          // `render` replaces the whole tree; a field that changes redraws the
          // panel from the state the extension keeps.
          render(root) {
            if (!root || typeof root !== "object") {
              fail("ui.panel.render", "the root must be a node object");
            }
            const panel = { slot: slot, anchor: anchor, edge: edge, root: root };
            if (title !== undefined) panel.title = title;
            if (width !== undefined) panel.width = width;
            setPanel(id, JSON.stringify(panel));
          },
          close() {
            panelHandlers.delete(id);
            closePanel(id);
          },
        };
      },
    },

    app: {
      notify(title, body) {
        if (typeof title !== "string") fail("app.notify", "the title must be a string");
        notify(title, body === undefined ? "" : String(body));
      },
      clipboard: {
        write(text) {
          if (typeof text !== "string") fail("clipboard.write", "the text must be a string");
          copyText(text);
        },
      },
      openUrl(url) {
        if (typeof url !== "string") fail("app.openUrl", "the url must be a string");
        openUrl(url);
      },
      log(message) {
        log(message === undefined ? "" : String(message));
      },
    },

    assets: {
      get(name) {
        if (typeof name !== "string" || !assets.has(name)) {
          fail("assets.get", "`" + name + "` is not declared in the manifest");
        }
        return name;
      },
      // A copy: an extension that overwrites a buffer must not change what the
      // next reader of the same asset sees.
      bytes(name) {
        if (typeof name !== "string") {
          fail("assets.bytes", "the name must be a string");
        }
        const buffer = assets.get(name);
        if (buffer === undefined) {
          fail("assets.bytes", "`" + name + "` is not declared in the manifest");
        }
        return copyBytes(buffer);
      },
    },

    storage: {
      // Only an extension whose manifest says `[capabilities] storage = true`
      // can reach these; the host refuses every call otherwise. A read returns
      // the committed value, and a write is applied after the handler returns
      // like every other write, so a handler that writes then reads sees the
      // value from before its own write.
      get(key) {
        if (typeof key !== "string") fail("storage.get", "the key must be a string");
        return storageGet(key);
      },
      set(key, value) {
        if (typeof key !== "string") fail("storage.set", "the key must be a string");
        if (typeof value !== "string") fail("storage.set", "the value must be a string");
        storageSet(key, value);
      },
      remove(key) {
        if (typeof key !== "string") fail("storage.remove", "the key must be a string");
        storageRemove(key);
      },
    },
  };

  function hidden(target, name, value) {
    Object.defineProperty(target, name, {
      value: value,
      enumerable: false,
      writable: false,
      configurable: false,
    });
  }

  hidden(winter, "__snapshot", function (json) {
    current = json ? JSON.parse(json) : null;
  });

  hidden(winter, "__dispatch", function (name, payload) {
    const list = handlers.get(name);
    if (!list || list.length === 0) return;
    const event = payload ? JSON.parse(payload) : {};
    for (const handler of list.slice()) {
      invoke("event " + name, handler, event);
    }
  });

  hidden(winter, "__command", function (id) {
    const command = commands.get(id);
    if (!command) return;
    invoke("command " + identity.id + ":" + id, command.handler, undefined);
  });

  // A shell's panel interaction. The payload is the event's JSON, so `onEvent`
  // sees `{ kind, id, value }` exactly as the shell recorded it.
  hidden(winter, "__panelEvent", function (id, payload) {
    const handler = panelHandlers.get(id);
    if (!handler) return;
    invoke("panel " + id, handler, payload ? JSON.parse(payload) : {});
  });

  hidden(winter, "__freeze", function () {
    frozen = true;
    const list = [];
    for (const entry of commands) {
      list.push({ id: entry[0], label: entry[1].label });
    }
    return JSON.stringify(list);
  });

  // ── The compiled half ────────────────────────────────────────────────────
  // A module declares the capabilities it wants as imports from `winter`, so
  // its import list *is* its API: anything else fails to link. It registers
  // through those imports during `winter_init` and is driven through four
  // optional exports; every string crosses as UTF-8 at a pointer into the
  // module's own exported memory.
  let memory = null;
  let wasmExports = null;

  function encodeUtf8(text) {
    const bytes = [];
    for (let i = 0; i < text.length; i++) {
      let code = text.charCodeAt(i);
      if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
        const low = text.charCodeAt(i + 1);
        if (low >= 0xdc00 && low <= 0xdfff) {
          code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
          i++;
        }
      }
      if (code < 0x80) {
        bytes.push(code);
      } else if (code < 0x800) {
        bytes.push(0xc0 | (code >> 6), 0x80 | (code & 0x3f));
      } else if (code < 0x10000) {
        bytes.push(0xe0 | (code >> 12), 0x80 | ((code >> 6) & 0x3f), 0x80 | (code & 0x3f));
      } else {
        bytes.push(
          0xf0 | (code >> 18),
          0x80 | ((code >> 12) & 0x3f),
          0x80 | ((code >> 6) & 0x3f),
          0x80 | (code & 0x3f),
        );
      }
    }
    return bytes;
  }

  function readText(ptr, len) {
    if (!memory) {
      throw new Error("winter: the module's memory is not in hand yet; register from winter_init, not a start function");
    }
    if (ptr < 0 || len < 0 || ptr + len > memory.buffer.byteLength) {
      throw new RangeError("winter: the module pointed outside its own memory");
    }
    const bytes = new Uint8Array(memory.buffer, ptr, len);
    let out = "";
    for (let i = 0; i < bytes.length; ) {
      const first = bytes[i++];
      if (first < 0x80) {
        out += String.fromCharCode(first);
        continue;
      }
      let need = 0;
      let code = 0;
      if ((first & 0xe0) === 0xc0) {
        need = 1;
        code = first & 0x1f;
      } else if ((first & 0xf0) === 0xe0) {
        need = 2;
        code = first & 0x0f;
      } else if ((first & 0xf8) === 0xf0) {
        need = 3;
        code = first & 0x07;
      } else {
        throw new Error("winter: the module wrote an invalid UTF-8 lead byte");
      }
      if (i + need > bytes.length) {
        throw new Error("winter: the module wrote a truncated UTF-8 sequence");
      }
      for (let k = 0; k < need; k++) {
        const next = bytes[i++];
        if ((next & 0xc0) !== 0x80) {
          throw new Error("winter: the module wrote an invalid UTF-8 continuation");
        }
        code = (code << 6) | (next & 0x3f);
      }
      if (code > 0x10ffff) {
        throw new Error("winter: the module wrote a code point past U+10FFFF");
      }
      if (code > 0xffff) {
        const rest = code - 0x10000;
        out += String.fromCharCode(0xd800 + (rest >> 10), 0xdc00 + (rest & 0x3ff));
      } else {
        out += String.fromCharCode(code);
      }
    }
    return out;
  }

  // Writes a host string into the module's memory through its own allocator,
  // so the module decides where its arena is.
  function writeText(text) {
    if (!wasmExports || typeof wasmExports.winter_alloc !== "function") {
      throw new Error("winter: the module exports no winter_alloc, so no string can reach it");
    }
    const bytes = encodeUtf8(text);
    const ptr = wasmExports.winter_alloc(bytes.length);
    if (!memory || ptr < 0 || ptr + bytes.length > memory.buffer.byteLength) {
      throw new RangeError("winter: the module allocated outside its own memory");
    }
    const view = new Uint8Array(memory.buffer, ptr, bytes.length);
    for (let i = 0; i < bytes.length; i++) view[i] = bytes[i];
    return { ptr: ptr, len: bytes.length };
  }

  // Writes `bytes` at `ptr` into the module's memory, at most `cap` of them,
  // and answers how many the value needs — the `snprintf` convention, so a
  // module can ask with an empty buffer first and allocate what it is told.
  function writeBytes(ptr, cap, bytes) {
    if (!memory) {
      throw new Error("winter: the module's memory is not in hand yet; read from winter_init onwards, not from a start function");
    }
    if (ptr < 0 || cap < 0) {
      throw new RangeError("winter: the module pointed outside its own memory");
    }
    const written = Math.min(bytes.length, cap);
    if (ptr + written > memory.buffer.byteLength) {
      throw new RangeError("winter: the module's buffer runs past its own memory");
    }
    const view = new Uint8Array(memory.buffer, ptr, written);
    for (let i = 0; i < written; i++) view[i] = bytes[i];
    return bytes.length;
  }

  // A fresh typed array over the same bytes, so a caller cannot write through
  // to the host's copy of an asset.
  function copyBytes(buffer) {
    const source = new Uint8Array(buffer);
    const copy = new Uint8Array(source.length);
    for (let i = 0; i < source.length; i++) copy[i] = source[i];
    return copy;
  }

  function callWasmCommand(id) {
    if (!wasmExports || typeof wasmExports.winter_command !== "function") return;
    try {
      const written = writeText(id);
      wasmExports.winter_command(written.ptr, written.len);
    } catch (error) {
      report("command " + identity.id + ":" + id, error);
    }
  }

  function callWasmEvent(name, event) {
    if (!wasmExports || typeof wasmExports.winter_event !== "function") return;
    try {
      const written = writeText(name);
      const payload = writeText(JSON.stringify(event));
      wasmExports.winter_event(written.ptr, written.len, payload.ptr, payload.len);
    } catch (error) {
      report("event " + name, error);
    }
  }

  const granted = {
    // The same one picture a script handler sees, as JSON. It is `null` before
    // the first dispatch, so a module can tell that `winter_init` has no shell
    // to read yet.
    snapshot(ptr, cap) {
      return writeBytes(ptr, cap, encodeUtf8(JSON.stringify(current)));
    },
    // The typed half of the same picture, for a module that would rather not
    // carry a parser. `-1` is "no such tab" and "no focused pane"; a string
    // accessor answers the bytes it needs, like `snapshot`.
    tabs_count() {
      return current ? current.tabs.length : 0;
    },
    tabs_active() {
      if (!current) return -1;
      for (let i = 0; i < current.tabs.length; i++) {
        if (current.tabs[i].active) return current.tabs[i].index;
      }
      return -1;
    },
    tab_panes(index) {
      if (!current) return -1;
      for (let i = 0; i < current.tabs.length; i++) {
        if (current.tabs[i].index === index) return current.tabs[i].panes;
      }
      return -1;
    },
    tab_title(index, ptr, cap) {
      if (!current) return -1;
      for (let i = 0; i < current.tabs.length; i++) {
        if (current.tabs[i].index === index) {
          return writeBytes(ptr, cap, encodeUtf8(current.tabs[i].title));
        }
      }
      return -1;
    },
    pane_columns() {
      const pane = current ? current.focused : null;
      return pane ? pane.columns : 0;
    },
    pane_rows() {
      const pane = current ? current.focused : null;
      return pane ? pane.rows : 0;
    },
    pane_id(ptr, cap) {
      const pane = current ? current.focused : null;
      return pane ? writeBytes(ptr, cap, encodeUtf8(pane.id)) : -1;
    },
    pane_title(ptr, cap) {
      const pane = current ? current.focused : null;
      return pane ? writeBytes(ptr, cap, encodeUtf8(pane.title)) : -1;
    },
    pane_program(ptr, cap) {
      const pane = current ? current.focused : null;
      return pane ? writeBytes(ptr, cap, encodeUtf8(pane.program)) : -1;
    },
    // The scrollback the host gathered before this dispatch, as one string
    // separated by newlines — the same text `panes.history` trims.
    history(ptr, cap) {
      return writeBytes(ptr, cap, encodeUtf8(current && current.history ? current.history : ""));
    },
    // The bytes of a declared asset, copied into the module's own memory. `-1`
    // is "no such asset", so an empty asset and a missing one are different
    // answers.
    asset(namePtr, nameLen, ptr, cap) {
      const name = readText(namePtr, nameLen);
      const buffer = assets.get(name);
      if (buffer === undefined) {
        return -1;
      }
      return writeBytes(ptr, cap, new Uint8Array(buffer));
    },
    log(ptr, len) {
      log(readText(ptr, len));
    },
    send(ptr, len) {
      sendText(readText(ptr, len));
    },
    notify(titlePtr, titleLen, bodyPtr, bodyLen) {
      notify(readText(titlePtr, titleLen), readText(bodyPtr, bodyLen));
    },
    clipboard_write(ptr, len) {
      copyText(readText(ptr, len));
    },
    open_url(ptr, len) {
      openUrl(readText(ptr, len));
    },
    select_tab(index) {
      try {
        if (!Number.isInteger(index) || index < 0) {
          fail("wasm.select_tab", "the index must be a non-negative integer");
        }
        selectTab(index);
      } catch (error) {
        report("wasm.select_tab", error);
      }
    },
    register_command(idPtr, idLen, labelPtr, labelLen) {
      try {
        open("wasm.register_command");
        const id = readText(idPtr, idLen);
        const label = readText(labelPtr, labelLen);
        if (id === "" || id.indexOf(":") >= 0) {
          fail("wasm.register_command", "the id must be a non-empty string without `:`");
        }
        if (commands.has(id)) {
          fail("wasm.register_command", "`" + id + "` is already registered");
        }
        commands.set(id, {
          label: label,
          handler: function () {
            callWasmCommand(id);
          },
        });
        return 0;
      } catch (error) {
        report("wasm.register_command", error);
        return 1;
      }
    },
    register_event(namePtr, nameLen) {
      try {
        open("wasm.register_event");
        const name = readText(namePtr, nameLen);
        if (name === "") {
          fail("wasm.register_event", "the event name must be a non-empty string");
        }
        const list = handlers.get(name) || [];
        list.push(function (event) {
          callWasmEvent(name, event);
        });
        handlers.set(name, list);
        return 0;
      } catch (error) {
        report("wasm.register_event", error);
        return 1;
      }
    },
  };

  hidden(winter, "__wasm", function (bytes) {
    // Instantiation errors are answered as text: a thrown value reaches the
    // host as a generic `Uncaught exception`, and every failure here is the
    // host's own sentence about the module.
    try {
      const module = new WebAssembly.Module(bytes);
      for (const want of WebAssembly.Module.imports(module)) {
        if (want.module !== "winter" || want.kind !== "function" || !(want.name in granted)) {
          throw new Error(
            "winter: the module imports `" + want.module + "." + want.name + "`, which this host does not grant",
          );
        }
      }
      const instance = new WebAssembly.Instance(module, { winter: granted });
      const exports = instance.exports;
      if (!exports.memory) {
        throw new Error("winter: the module exports no memory, so the host cannot read its strings");
      }
      memory = exports.memory;
      wasmExports = exports;
      if (typeof exports.winter_abi !== "function") {
        throw new Error("winter: the module exports no winter_abi");
      }
      const abi = exports.winter_abi();
      if (abi !== 1) {
        throw new Error("winter: the module targets ABI " + abi + ", and this host implements 1");
      }
      if (typeof exports.winter_init === "function") {
        const status = exports.winter_init();
        if (status !== 0) {
          throw new Error("winter: winter_init answered " + status);
        }
      }
      return "";
    } catch (error) {
      return error && error.message ? String(error.message) : String(error);
    }
  });

  hidden(winter, "__historyTake", function () {
    historyTaken = historyRequests.slice();
    historyRequests.length = 0;
    const counts = [];
    for (let i = 0; i < historyTaken.length; i++) counts.push(historyTaken[i].lines);
    return JSON.stringify(counts);
  });

  hidden(winter, "__historyResolve", function (index, text) {
    const request = historyTaken[index];
    if (!request) return;
    invoke("panes.history", request.callback, text);
  });

  globalThis.winter = winter;
})(__IDENTITY__, __ASSETS__);
"##;

#[cfg(test)]
mod tests;
