# Extensions — scope and shape

Status: the loader (`crates/extensions`: `manifest`, `discover`), the `host`
feature, a `Host` plus extensions screen in each native shell — macOS, WinUI
and GTK — and the registry schema, search index, fetcher, cache and installer
(`crates/registry`) are implemented, behind `WINTER_EXT=1`. The published
registry, the Search/Installed screens and the live engine reload are in every
shell (ADR 088), and the first capability modules are in `winter.actions`,
`winter.terminal` and `winter.workspace` (ADR 090). This records the
exploration of the Goat and Noctis systems and the surface this repository
offers; ADR 086 is the host decision, ADR 088 the registry and install one, and
ADR 090 the capability model.
Related: ADRs 038 and 080 (the shell split), ADR 082 (the embedding surface), ADR
083 (the frame server) and ADR 084 (the Node addon) for the host boundary;
`docs/plan.md`'s parked chaos layer for the "bugs", which are a separate surface
rather than extensions.

## The runtime: Slag, JavaScript and WASM

Extensions are **JavaScript and WebAssembly only**, both executed by
[Slag](https://github.com/sdgoij/slag): one `slag::Context` per extension, each
with its own realm and its own `winter` global, and the engine's own
`WebAssembly` surface for the compiled half. There is no compile-time Rust
extension path and no second wasm runtime. A JavaScript extension's entry is an
**ES module**, compiled and evaluated in that realm, so its top-level bindings
are private by construction and an extension can split itself across files.

That choice is the one both reference projects made:

- [Goats](https://github.com/sdgoij/goats) loads **mods**: a `mod.json` beside a
  JavaScript entry, discovered from a directory or a zip, sorted by id and
  `loadAfter`, evaluated one per wrapper, and talking to the scene through a
  single `goats` global. Worth keeping:
  - `goats.on(event, handler)` returns an unsubscribe, and a handler's hooks are
    dropped with its mod; `goats.command(name, handler)` extends the console.
  - Registration is open while the mods load and closed by `goats.freeze()`.
  - A throwing handler is logged against its mod and does not stop the frame or
    another mod's handlers.
  - `goats.api` is one integer, additive within a major.
  - Assets are opaque names read by the Rust host; JavaScript never sees a path.
  - `side`/compatibility digest and the tuning tree are Goat-specific and do not
    carry over.
- [Noctis](https://github.com/sdgoij/noctis) adds the two ideas this repository
  needs most: **one context (realm) per extension**, so one extension cannot see
  another's globals, and **a managed edit path** for commands that change state.
  It also has a manifest, a user enablement file, `--watch` reload, and WASM as a
  default-deny sandbox whose import list *is* the API. Its docked panels and
  project files are editor concepts a terminal does not have.

Winter differs from Goats in one place: the entry is an ES module rather than a
wrapped script, so a multi-file extension needs neither a bundler nor a global
wrapper. Goats parked module syntax as a possible v2; Slag already has source
text module records, so the cost here is one host resolver rather than a syntax
design.

## The ergonomic difference

The Goat and Noctis globals are flat bags of members. The Winter global is
**namespaced into modules**, so an extension's surface reads like an API rather
than like a dump of functions:

```js
import { summarize } from "./util.js";   // a sibling file, resolved from this file

winter.events.on("commandFinished", (event) => { ... });
winter.commands.add("git.status", "Git status", () => { ... });

winter.panes.focused()        // { id, tab, focused, title, program, columns, rows }
winter.panes.text()           // the focused pane's visible screen
winter.panes.history(200)     // rows above it, as far back as the host gathered
winter.panes.history(5000, (text) => { ... });   // the whole scrollback, continued
winter.panes.send("ls\n")     // into the focused pty
winter.tabs.list()            // [{ index, title, active, panes }]
winter.tabs.select(2)
winter.tabs.open()
winter.tabs.close(2)

winter.actions.run("splitHorizontal")   // the settings file's own verbs
winter.actions.supports("find")         // what this shell will run
winter.terminal.snapshot()              // { cursor, scroll, modes }
winter.terminal.rows(10, 5)             // visible rows, with their attribute runs
winter.workspace.panes()                // every pane in every tab
winter.workspace.focus("3")             // focus a pane by id, across tabs
winter.workspace.split("down")          // `right` side by side, `down` stacked

const panel = winter.ui.panel({ title: "Git", width: 320,
  onEvent: (event) => { /* { kind, id, value } */ } });
panel.render({ type: "stack", direction: "column",
  children: [{ type: "label", text: "Branch: main" },
             { type: "button", id: "refresh", label: "Refresh" }] });
panel.close();

// A docked column instead of a card over the panes.
const side = winter.ui.panel({ slot: "side", edge: "left", width: 240 });

winter.app.notify("Winter", "done");   // a desktop notification
winter.app.clipboard.write(text);
winter.app.openUrl("https://...");
winter.app.log("...");                 // prefixed with the extension id
winter.assets.get("icon")              // the opaque name of a declared asset
winter.assets.bytes("icon")            // its bytes, as a fresh Uint8Array

// Only with `[capabilities] storage = true` in the manifest.
winter.storage.get("note")             // null, or the value kept from an earlier run
winter.storage.set("note", "hello")    // committed after this handler returns
winter.storage.remove("note")
```

| Module | Surface |
|---|---|
| `winter.events` | `on(name, handler)` → unsubscribe; the names are the table below |
| `winter.commands` | `add(id, label, handler)` → a command palette row; `run(id)` |
| `winter.panes` | the focused pane's identity, text, scrollback and pty writes |
| `winter.tabs` | the tab list, selection, and opening or closing a tab |
| `winter.actions` | `run(name)`, `supports(name)` — the window's own command vocabulary |
| `winter.terminal` | the cursor, scroll facts, input modes and the visible rows |
| `winter.workspace` | every pane, focus by id, and splitting the focused one |
| `winter.ui` | `panel(options)` → a `render(tree)` / `close()` handle; an `overlay` card or a `side` dock, theme tokens, DIPs, capped and validated |
| `winter.app` | notifications, clipboard, URLs and logging |
| `winter.assets` | a manifest-declared asset's opaque name |
| `winter.storage` | `get`, `set`, `remove` — the persisted state the manifest opts into, capped |
| `winter.extension` | this extension's `{ id, name, version }`; `winter.api` |

The names, the shapes and the events are the contract; each module is independent
so a new one is an additive change within an `api` major.

## What Winter already has to hook

| Source | Event |
|---|---|
| `Control::take_events` (`TerminalEvent`) | `bell`, `notification { title, body }`, `paneExited { tab, pane }` |
| `Control::scroll_facts` / `MarkTick` (ADR 059) | `commandFinished { row, error }` when a new mark appears |
| `Control::title` | `titleChanged { title }` |
| The shell's tab/pane commands | `tabOpened { index }`, `tabClosed { index }`, `paneFocused`, `paneSplit { tab, pane }` |
| `Shell::poll_settings` | `settingsReloaded` |

`paneExited` and `paneSplit` name the pane with the same identifier
`panes.focused()` reports; `paneSplit`'s is the new pane. An extension cannot
close the last tab — that is the window — so `tabs.close` answers by leaving it
alone and logging the refusal.

Events are **observations**: handlers run after the shell has acted, so a slow or
broken extension cannot change the terminal's own behaviour. The parked "bugs"
layer is the opposite — it wants input before the terminal sees it, timing,
rendering and the cursor — and must not share this surface; it gets a separate
`Mischief` trait and its own ADR so the core stays deterministic.

## The crate

One crate, `crates/extensions`, with the engine behind a feature:

```
crates/extensions/src/
  manifest.rs   the manifest type, strict parsing, the API major
  discover.rs   search path, caps, enablement, id and `load_after` order
  host/         slag::Context per extension, the winter modules, dispatch
                (feature = "host")
```

`manifest` and `discover` are pure Rust: they parse, validate, cap and order
without an engine and without a window, and that is where the unit tests live.
`host` is the only place Slag appears and it is behind the crate's `host`
feature, so a build that only needs the loader (a list command, the settings
screen, a test) links no JavaScript engine. Cargo features are additive, so two
shells enabling `host` still build Slag once.

The core `winter` crate never depends on `extensions`; the embedding surface (ADR
082), the Node addon (ADR 084) and a shell that hosts no extensions stay free of
a JavaScript engine. `crates/app` is what enables `host` and hands the loaded set
to the chosen shell.

The shell implements a Rust `Host` trait, which is the *internal* half of
the contract (never exposed to extensions). The trait sits at the crate root,
outside the feature, so a shell can implement it without enabling the engine.
The first eight methods are the original surface; the rest are ADR 090's
capability modules, and each has an empty or `false` default so a shell adopts
them one at a time:

```rust
pub trait Host {
    fn tabs(&self) -> Vec<TabInfo>;
    fn focused(&self) -> Option<PaneInfo>;
    fn visible_text(&self) -> String;
    fn select_tab(&mut self, index: usize);
    fn send_text(&mut self, text: &str);
    fn copy(&mut self, text: &str);
    fn notify(&mut self, title: &str, body: &str);
    fn open_url(&mut self, url: &str) -> bool;

    fn panes(&self) -> Vec<PaneInfo>;                       // defaults to `focused()`
    fn cursor(&mut self) -> Option<CursorInfo>;
    fn scroll(&mut self) -> Option<ScrollInfo>;
    fn modes(&mut self) -> Option<ModesInfo>;
    fn rows(&mut self, from: i32, count: i32) -> Vec<RowInfo>;
    fn actions(&self) -> Vec<String>;
    fn run_action(&mut self, action: &str) -> bool;
    fn focus_pane(&mut self, id: &str) -> bool;
}
```

The host translates each `winter` member into one method; a shell that cannot do
something (no URL opener, no clipboard) answers `false` and the extension sees a
normal failure rather than a crash.

## The manifest and the loader

`extension.toml`, parsed strictly, in a directory with the manifest at its root.
TOML because the file is meant to be edited: it takes comments, and the settings
file beside it is TOML already. Unknown keys are errors, so a typo is reported
with its line rather than ignored.

```toml
# The fixture the live check runs.
id = "com.example.failed-command"
name = "Failed command"
version = "0.1.0"
api = 1
description = "Says when a command above the prompt exited non-zero."
author = "example"
load_after = ["com.example.gridkit"]
entry = "extension.js"
module = "extension.wasm"

[capabilities]
storage = true

[assets]
icon = "assets/icon.png"
```

A capability is opt-in and named in `[capabilities]`; an unknown key is an
error, so a manifest that asks for something this build does not have fails
instead of running without it. `storage` is the one implemented today.

An extension may have `entry`, `module`, both, or neither (a data-only extension
of assets). `version` is semver — `major.minor.patch`, with optional prerelease
and build metadata — and a registry release must repeat it exactly. There is no
script/module switch: `entry` is always an ES module,
and every other `.js` or `.json` file under the directory is importable beside
it, at any depth. Discovery, in order, is the union of: an explicit
directory (CLI or `$WINTER_EXTENSIONS`), the user's config directory, and
`extensions/` beside the executable or in the working directory. Enablement is
the settings file's `[extensions]` table: `enabled` turns the engine on at all,
and `disabled` lists the identifiers to skip. The table is read when the window
opens and again whenever a running shell sees the file change; a change rebuilds
the engine without a restart (ADR 088), and the extensions window writes it. The
loader validates ids and paths, caps the manifest,
each JavaScript file and their total, the wasm module and the assets, and
refuses a path that escapes the extension's directory; a broken extension is
reported and skipped, never fatal.

Ordering is id with `load_after` honoured topologically. Loading is all-or-nothing
per extension.

## Loading and isolation

One `slag::Context` per extension. The host first defines `winter` in that realm
(its modules backed by host functions), then compiles the entry with
`slag::api::Module::compile` and evaluates it. Module scope already keeps the
extension's top-level declarations private, so there is no wrapper to write and
no globals to leak; a reload drops the whole realm.

Imports are **local and resolved from the importing file**. Every `.js` and
`.json` file anywhere under the extension's directory, other than the entry, is
registered with the agent under its plain root path — `lib/util.js` — and the
host installs a `HostHooks::resolve_imported_specifier` that turns
`(./util.js, lib/a.js)` into `lib/util.js`. A tree of any depth is ordinary, and
`./util.js` means the sibling a reader expects, as in every other JavaScript
environment.

The loader makes a miss visible at load rather than at first evaluation: before
evaluating, it compiles every module once and resolves each declared specifier
the same way the engine will. A specifier that names no shipped file fails with
the key it resolved to; a bare specifier (`lodash`), a `file:` or `node:` URL,
or a path that climbs out of the directory fails with the rule spelled out; and
importing the entry itself is refused by name. Re-exports take the same path.

Identity is the resolved key, so two importers of the same sibling share one
record and its side effects run once. Dynamic `import()` resolves from the same
names. `import data from "./data.json" with { type: "json" }` is the way to ship
structured data — `.json` files register as JSON modules — and binary assets
stay opaque `winter.assets` names.

The identity is `winter.extension` (`{ id, name, version }`) plus `winter.api`,
and `import.meta` is still empty. Slag's hook now hands the host its embed types
(`JsModule`, `JsObject`) and a property setter, so flat properties such as
`import.meta.url` could be filled; a nested identity object would need an
allocator the hook does not receive. If that lands, `import.meta.extension` is an
additive addition rather than a rename.

Top-level `await` is legal. The host drains the job queue after evaluation and
installs no timers, so a module can only await promises that are already
settled; an evaluation still stalled after the drain is reported and that
extension is dropped. A stuck extension cannot block a shell task.

A read that needs the whole buffer arrives as a continuation: `history(lines)`
answers from the snapshot up to what the host gathered, and `history(lines, cb)`
has the host walk for exactly `lines` rows and call `cb` before the dispatch ends.
The host serves the continuations after the handler returns, so the shell is still
never entered from inside a callback; a continuation that asks again is answered
again, up to a bounded number of rounds.

### The compiled half

A manifest may name a `module` beside or instead of an `entry`. The host reads the
bytes, hands them to the bootstrap as an `ArrayBuffer`, and the bootstrap builds
`WebAssembly.Module` and `WebAssembly.Instance` — so a compiled extension is
instantiated by the same realm, against the same registries, and frozen by the
same `freeze` as a script one. An extension may ship both halves.

**The import list is the API.** Every import must be a function from the `winter`
namespace in the table below; anything else is refused by name before
instantiation, so a module that wants a clock fails to load rather than being
policed at call time.

| Import | Signature | Meaning |
|---|---|---|
| `log` | `(ptr, len)` | a log line under the extension's id |
| `send` | `(ptr, len)` | text into the focused pty |
| `notify` | `(tptr, tlen, bptr, blen)` | a desktop notification |
| `clipboard_write` | `(ptr, len)` | the clipboard |
| `open_url` | `(ptr, len)` | the user's browser |
| `select_tab` | `(index)` | the tab strip |
| `register_command` | `(idptr, idlen, lptr, llen) -> i32` | a palette row; `0` accepted, `1` refused and logged |
| `register_event` | `(nameptr, namelen) -> i32` | a subscription; the same answer |
| `snapshot` | `(ptr, cap) -> i32` | the shell's one picture, as JSON; answers how many bytes it needs |
| `asset` | `(nptr, nlen, ptr, cap) -> i32` | a declared asset's bytes; `-1` when the name is not declared |
| `tabs_count`, `tabs_active` | `() -> i32` | how many tabs, and which is active (`-1` for none) |
| `tab_panes`, `tab_title` | `(index) -> i32`, `(index, ptr, cap) -> i32` | one tab's pane count and title; `-1` for no such tab |
| `pane_columns`, `pane_rows` | `() -> i32` | the focused pane's grid, or `0` |
| `pane_id`, `pane_title`, `pane_program` | `(ptr, cap) -> i32` | the focused pane's strings, or `-1` |
| `history` | `(ptr, cap) -> i32` | the gathered scrollback, newline-separated |

| Export | Signature | Meaning |
|---|---|---|
| `memory` | — | required: the host reads and writes it |
| `winter_abi` | `() -> i32` | required; must be `1`, the ABI this build implements |
| `winter_alloc` | `(len) -> i32` | required to receive a string; the module's own arena |
| `winter_init` | `() -> i32` | optional, called once; `0` is success. Registration goes here — a start function runs before the host owns the memory |
| `winter_command` | `(idptr, idlen) -> i32` | optional, called for each command the module registered |
| `winter_event` | `(nptr, nlen, pptr, plen) -> i32` | optional; the payload is the event's JSON |

Every string crosses as UTF-8 at a `(pointer, length)` pair into the module's own
memory: the module's strings arrive through the imports, and the host writes its
strings through `winter_alloc`. The host refuses a pointer outside the memory and
refuses invalid UTF-8, so a module cannot make it read out of bounds, and a
module that answers a non-zero status is reported like a throwing handler.

**A compiled module reads the same picture a script handler is handed.**
`snapshot` writes the JSON of
`{ tabs, panes, focused, terminal, rows, actions, text, history }` — the exact
payload `winter.panes`, `winter.workspace`, `winter.terminal`, `winter.tabs.list`
and the event handlers see — and answers the length it needs rather than the
length it wrote, so a module asks with an empty buffer, calls `winter_alloc(len)`,
and asks again: the `snprintf` convention, and
no second record layout in the ABI. Before the first dispatch the snapshot is
`null`, which is how a module tells `winter_init` (no shell to read yet) from a
callback. The typed imports beside it are the same picture field by field, for a
module that would rather not carry a JSON parser: strings answer the bytes they
need, counts answer `0` or `-1` for "nothing there", and a tab or pane that does
not exist is `-1` rather than an empty answer.

**A compiled module reads its assets as bytes.** `asset` copies a declared
asset's bytes into the module's memory by the same convention, and answers `-1`
for a name the manifest does not declare, so an empty asset and a missing one
are different answers. The host reads the bytes once at load rather than inside a
callback, capped per asset and in total, so a file that grows or vanishes later
is an extension that does not load rather than a trap in a handler. A script
extension reads the same bytes with `winter.assets.bytes(name)` (a fresh copy)
and names an asset with `winter.assets.get(name)`; neither ever carries a path,
and so the filesystem stays out of extension code.

Failure isolation: `HostCallbacks` reports `console` output and unhandled
rejections against the extension's id; a throw inside a handler is caught by the
host and logged; a module that fails to instantiate fails that extension only.
Handlers run on the shell's thread, like the pty pump; the host is not `Send`, and
the API does not pretend a handler can block cheaply.

Registration freezes after every extension has been evaluated. A duplicate
command id is a load failure for the later extension, not a shadow. A command may
run another extension's command; the host keeps a small depth guard and logs a
cycle rather than recursing. This is the same shape as Goat's console.

## Commands in the palette, and on a chord

Each extension command is a palette row. The shared `palette::Command` grows one
variant:

```rust
pub enum Command {
    Action(settings::Action),
    Profile(String),
    Extension(String),   // "<extension id>:<command id>"
}
```

The macOS and GTK shells already dispatch `Action`/`Profile`; each gains the third
arm and the host lookup.

A command can also be bound to a chord, in the settings file rather than in the
command's own manifest:

```toml
[[extensions.commands]]
keys = "ctrl+g"
command = "winter.failed-command:where-am-i"
```

The window's own bindings are checked first, so an extension cannot shadow a chord
the window already runs, and the first matching entry in the file wins. The
settings screen's action vocabulary stays strict: this is a table of its own, not
a new `action` value, so a typo inside it is an error and `Action` stays a plain
copyable enum.

## Safety

- **No filesystem and no network.** Slag's `fs` feature stays off; the host reads
  an extension's manifest, sources, wasm module and assets and hands back opaque
  names — and, to a compiled module, the asset bytes it asked for by name.
  A path is never the extension's.
- **No ambient capabilities beyond `Host`.** The `winter` modules are the whole
  surface; a new capability is a deliberate host method with a test on every
  shell.
- **Trusted code, controlled surface.** Extensions are not sandboxed from the
  terminal (they run in its process); the I/O wall and the per-extension realm are
  the containment. WASM is the sandbox for the compiled half, because its import
  list is default-deny by construction.
- **Additive versioning.** `winter.api` is one integer. Within a major, new events
  and modules are additive; a name that changes meaning is a new major.
- **Enablement is remembered**, in the settings file's `[extensions]` table
  rather than in a session: `enabled` and `disabled` are read when the window
  opens, and each shell's extensions screen edits them.

## What is here

1. `crates/extensions` — `manifest` and `discover`: parsing, caps, enablement
   and ordering, pure Rust and tested. No engine, no window.
2. Its `host` feature — the `winter` global, the module loader (registration,
   specifier validation), event and command dispatch, and a headless suite
   driving multi-file fixture extensions through Slag. The suite substitutes the
   shell with a recording `Host`, is split by subject under `host/tests/`, and
   can evaluate a snippet in an extension's realm directly, so a capability is
   asked for its answer rather than inferred from a log line (the seam Goats'
   harness uses).
3. Each native shell — macOS, WinUI and GTK — implements `Host for Shell`
   (including opening and closing tabs from a handler), offers the extension
   commands as palette rows and matches their chords after the window's own,
   opens a URL through its platform's opener (`NSWorkspace`, `gio::AppInfo`,
   `ShellExecuteW`), and reports `commandFinished`, `titleChanged`,
   `paneFocused`, `tabOpened`, `tabClosed`, `bell`, `notification`,
   `paneExited`, `paneSplit` and `settingsReloaded`, with the compiled fixture
   in `crates/extensions/fixtures`; the script notifier is the published
   extension under `extensions/`.
4. An extensions screen in each shell — `⌘⇧E` on macOS, the profile menu on
   WinUI and GTK: every extension on disk with a switch, the master switch
   that turns the engine on, and the reason a row is not running. Saving writes
   the `[extensions]` table and rebuilds the engine at once. Each shell's window
   also adds the `Installed` / `Search` tabs: Search lists each registry's rows
   (the same identifier from two registries is two rows) with a version picker
   and an Install button, and Installed shows a registry row's provenance and a
   Remove button. The registry list is edited in WinUI's settings dialog and in
   the settings file on macOS and GTK; an empty list uses the built-in default
   and `off` disables registries.
5. `crates/registry` — the strict registry schema: semver releases, a tagged
   source union whose one implemented adapter is a checksummed archive, the
   per-release `api`, and the caps; the merged search index that keeps the same
   identifier from two registries as two rows; the fetcher and cache; and
   `Screen`, the Search tab's state (a lazy open, the picked version per row,
   and install/uninstall workers the tick polls).
6. Registry fetching — `[extensions] registries` (`None` means the built-in
   default, `[]` means none; `WINTER_REGISTRY` overrides for one run), `https`
   through `ureq`/rustls and `file://` for a mirror, a 1 MiB cap, and a per-URL
   last-good cache under `registry-cache/` beside `settings.toml`. A `Job` runs
   one worker per URL and is polled from the tick; a failed or malformed fetch
   answers the cached copy with the reason attached. Nothing fetches until the
   Search panel is opened.
7. Archive installation — a release's `.zip` is fetched under a 64 MiB cap and
   hashed against the registry's checksum, then unpacked into a hidden
   `extensions/.staging/` tree with `..`, absolute names and symlinks refused
   and the unpacked bytes capped. The staged manifest must repeat the row's id,
   version and `api`; only then is the tree renamed into `extensions/<id>/`, with
   a `winter-installed.toml` beside the manifest recording the registry,
   release, archive and checksum. An update moves the old copy aside first; a
   directory with no provenance file, or one from another registry, is refused
   rather than replaced. `uninstall` removes only what a registry wrote, and
   `uninstall_any` is the explicit override.
8. Live reload — the engine is rebuilt (old realms dropped, discovery re-run, a
   frozen engine swapped in) when the `[extensions]` table changes, when a
   switch is saved, when a screen installs or removes a directory, and — with
   `[extensions] watch = true` or `WINTER_WATCH` for one run — when a file the
   loader read changes. `Stamps` in `crates/extensions` is that opt-in watcher:
   a per-second metadata poll over the roots and the loaded manifests, entries,
   modules and assets. A reload keeps the marks the shell already reported, so
   `commandFinished` is not replayed, resets the focus and title so the new
   engine sees the current pane once, and logs and skips an extension that no
   longer loads while the rest keep running.
9. Publishing — `extensions/` holds each extension unpackaged under its id,
   with one source `registry.toml` whose checksums are placeholders. The `pages`
   job runs `registry-publish`, which zips each directory, hashes it, rewrites
   the registry and stages the result to
   `https://sdgoij.github.io/winter/extensions/`. `cargo test -p registry
   --test published` runs the same packaging into a temporary directory, so a
   directory whose manifest does not match its row fails the gate.
10. The first capability modules (ADR 090) — `winter.actions` runs a window
    command by the name the settings file writes and answers whether the shell
    supports it; `winter.terminal` reads the cursor, the scroll facts, the input
    modes and the visible rows, each row carrying its wrap flag, attribute runs
    and resolved OSC 8 hyperlinks; `winter.workspace` lists every pane (not just
    the focused one), focuses one by its id and splits the focused one. A shell
    that cannot answer returns empty or `false`, and the engine logs the
    refusal. The snapshot also carries the action names the shell will run. The
    declarative tree, its validation and the event path are in
    `extensions::ui` and `winter.ui`, and its renderers are §12 below.
11. A headless shell, `crates/harness` — the contract over a real terminal: a
    `Control` and `View` per pane, a `Queue` as each program, and `Host` over
    them, so a test feeds bytes a program would write and reads the rows, links,
    cursor and modes back. Actions, splits, focus, the last-tab refusal and the
    engine's dispatch are all exercised without a window, and a snippet is
    evaluated in an extension's realm through the `harness` feature's seam (ADR
    090). `cargo test -p harness`.
12. The declarative UI's shared half — `extensions::ui` is the node tree (stack,
    label, button, toggle, input, select, list, divider, spacer, image, link),
    the DIP width, the theme tokens and the caps; it validates depth, node and
    string counts, identifiers, interactive requirements, list picks and image
    assets before anything is drawn. `winter.ui.panel()` returns a `render` /
    `close` handle, the engine queues the tree as `Panel`/`ClosePanel`, refuses
    the invalid and the fifth panel with a log line, and `Engine::panel_event`
    delivers `{ kind, id, value }` back to the handler that asked. The harness
    records panels so the path is proven. All three shells draw them: a panel is
    a card in the pane's overlay, replaced by id, and dropped when the owning
    extension's engine is rebuilt. WinUI reports a card's focus so its fields
    keep the keys from the terminal behind it; macOS puts AppKit controls in the
    responder chain and hands the keyboard back to the terminal after a rebuild.
    An `image` node is validated against the manifest's declared assets, and the
    engine hands their bytes over with the tree, so every shell draws it. The
    four read mappings every shell shared — rows, cursor, scroll and modes —
    live in `readout`, the one crate above both `winter` and `extensions`. A
    panel is an `overlay` card or a `side` dock: all three shells draw the dock
    as a column beside the panes, which shrink and re-fit the grid, and cap the
    column at the panel's width so a long path wraps instead of widening it.
    The tab strip spans the window, so a dock defaults to the right edge, where
    the first tab stays aligned with the first cell; a left dock sits outside
    the strip's origin.
13. Persistent state, `winter.storage` — a manifest opts in with
    `[capabilities] storage = true`. The engine keeps a capped map (64-byte keys,
    16 KiB values, 256 entries, 256 KiB total) in
    `extension-data/<id>/storage.json` beside the settings file, so an extension
    update keeps it. A read is served from the map loaded with the engine, and a
    write is queued with the handler's other calls and applied after it returns;
    the file is replaced in one rename. A call without the capability is a
    `TypeError`, and a corrupt or oversized file starts empty with a log line.
    The panel demo persists its note, and the harness reloads it to prove the
    round trip.

What is not here: a continuation form for a compiled module's history — it reads
the bounded walk through its typed accessor instead. `cargo test -p extensions
--features host`, `cargo test -p registry`, `cargo test -p harness`,
`cargo test -p winter-cocoa`, `cargo test -p winter-winui` and
`cargo test -p winter-gtk4` are the suites.

## Open questions

- **A live history walk for a compiled module.** A script continues through a
  callback the host calls after the handler; a module would need an export the
  host could call with a pointer, which is a second protocol for a read that
  `history(ptr, cap)` already covers up to the gathered bound.
- **Namespace names.** `winter.panes` / `winter.tabs` / `winter.app` are the
  names; `winter.terminal` or `winter.ui` would have read better for the first,
  and renaming one is a new `api` major rather than an edit.
