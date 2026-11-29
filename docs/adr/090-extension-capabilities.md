# ADR 090 — Extensions grow capability modules, never internals

- Status: Proposed
- Date: 2026-11-28
- Related: `crates/extensions` (`lib.rs`, `host.rs`, `host/tests`), `crates/harness`,
  `crates/settings/src/actions.rs`,
  `crates/winter/src/{grid,term_control}.rs`, `crates/winui/src/{app,extension}.rs`,
  `crates/gtk4/src/{lib,extension}.rs`, `crates/cocoa/src/{shell,extension,panels}.rs`;
  ADRs 086, 088, 089; `docs/extensions-scope.md`

## Context

ADR 086 gave extensions a small surface: observations (`winter.events`), queued
writes (`winter.panes`, `winter.tabs`, `winter.app`) and palette rows
(`winter.commands`). The next ask is that an extension be able to change almost
anything in the application, including drawing its own UI.

"Almost anything" cannot mean handing out the application's own values. There
are three native shells — WinUI, GTK and AppKit — and each implements
`extensions::Host` itself; every capability is therefore three implementations,
and an internal that one shell stores differently is not a stable contract. The
core also never learns that extensions exist (ADR 086), so a capability has to
be expressed as a verb a shell can honour, not as a reference into a module.

Two further constraints already exist:

- **One snapshot per dispatch.** Handlers run after the shell has acted and
  read one coherent picture taken before them (ADR 086 §6).
- **Writes are queued.** A handler's calls are applied after it returns, so no
  handler re-enters the shell mid-frame.

## Decision

1. **Capability modules, semantic verbs.** A capability is a namespace with
   reads (from the snapshot) and queued calls. No extension ever names a buffer,
   a pty, a `Settings` value, another extension's realm or a path.
2. **Actions reuse the settings vocabulary.** `winter.actions.run(name)` takes
   the name the settings file already writes (`splitHorizontal`, `openSettings`,
   …), resolved by `settings::Action::from_name`. A chord, a palette row and an
   extension call therefore run the same verb, and a renamed action is a settings
   migration rather than a second list to keep in step.
3. **The first three modules.** This record covers the additive slice:
   - `winter.actions` — `run(name)`, `supports(name)`.
   - `winter.terminal` — `snapshot()` (cursor, scroll facts, input modes) and
     `rows(from, count)` (text, wrap flag, attribute runs and their resolved
     OSC 8 hyperlinks).
   - `winter.workspace` — `panes()`, `focus(id)`, `split("right" | "down")`.
4. **`Host` answers or declines.** `panes`, `cursor`, `scroll`, `modes`, `rows`,
   `actions`, `run_action` and `focus_pane` are added to the trait with empty or
   `false` defaults. A shell that cannot do something answers `false` and the
   engine logs the refusal with the extension's id; it never pretends.
5. **Rows are the visible window.** The snapshot carries the rows the screen
   shows, addressed by document row; the bounded `history` walk stays the way to
   read the scrollback. A continuation form for rows is a later slice, because it
   is the same protocol the history continuation already uses.
6. **UI is declarative and rendered natively.** An extension describes a tree of
   `stack`, `label`, `button`, `toggle`, `input`, `select`, `list`, `divider`,
   `spacer`, `image` and `link` nodes; each shell maps it to its own widgets. The
   tree is validated and capped in `extensions::ui` (depth, node count, string
   size, panel count), layout is in DIPs, styling is theme tokens rather than
   colours, and `render` is coalesced to one tree per frame. The slots are
   `overlay`, a card over the panes, and `side`, a docked column beside them that
   takes its width from the panes; `status`, `settings` and a raw `canvas` follow
   only when an extension needs them.
7. **Risky capabilities are declared.** `api` stays one integer; additive
   modules need no bump. `input` (observation, then interception) and settings
   writes are opt-in in the manifest when they land. `storage` has landed:
   `[capabilities] storage = true` keeps a capped string map in
   `extension-data/<id>/storage.json` beside the settings file, read when the
   engine starts and written after the handler returns. Input interception is the
   parked Mischief layer (ADR 086), not this surface, and gets its own record.
8. **`api` stays 1.** Every decision here adds a module or a method without
   changing a name; a name that changes meaning is a new major.
9. **The contract is proven headlessly; a shell only maps it.** `crates/harness`
   is a headless shell: a real `Control` and `View` per pane, a `Queue` as the
   program, and `Host` over them, so the snapshot, the rows, the cursor, the
   modes, the actions and the refusals are driven end to end without a window.
   The engine's `eval` seam is behind the `harness` feature, which only that
   crate enables. The loader's own cases live in `host/tests/`, split by subject;
   a native shell contributes the mapping from its widgets to the same verbs.

## Rationale

- **Three implementations set the size of the surface.** A semantic verb is one
  small method per shell; a pointer into the application is unbounded work three
  times over. The *contract* is still tested without a window — Goats' harness is
  the precedent: it substitutes the platform (a recording `rl`) and runs the
  same scene on the real engine. Winter does the same twice: a recording `Host`
  and a real terminal behind the same engine (`crates/harness`), plus a direct
  eval seam for the cases a scripted event cannot reach. What cannot be tested
  that way is a shell's mapping from its own widgets to a verb, which is why the
  mapping must stay small and mechanical.
- **The action vocabulary already exists.** `settings::Action::name` is the
  file's schema, tested round-trip; a second vocabulary would drift from it.
- **Determinism survives.** The snapshot and the queue stay the two directions,
  so a capability cannot introduce a mid-frame re-entry or a handler that sees
  half of another handler's work.
- **Native widgets keep accessibility and the platform look.** A web view adds
  an engine and loses both; drawing everything loses the controls.

## Consequences

- The snapshot grows: panes, terminal facts, the visible rows and the shell's
  supported actions. The bounded history walk already dominates it, and the rows
  are bounded by the grid, so the cost is one screen per dispatch.
- `PaneInfo` gains `tab` and `focused`; `focused()` remains the one-pane view and
  `panes()` is the whole tree.
- Grid snapshots now carry the wrap flag and each run's hyperlink URI, which the
  painter ignores and the extension surface reads (ADR 089's links reach a
  handler).
- A shell that lags a module is visible rather than silent: `supports` says what
  the window runs, and a refused call is logged.
- The UI's shared half is in: `extensions::ui` holds the nodes, the caps and
  the validation, `winter.ui.panel()` queues a tree, and `Engine::panel_event`
  returns an interaction to the handler that asked. All three shells draw it:
  WinUI keeps the panels and rebuilds each card into the pane's grid on every
  view, GTK adds a card to its overlay, and macOS builds AppKit controls into a
  card the controller rebuilds when the shell's panel revision changes. Every
  shell replaces a panel by id and drops an extension's panels when its engine
  is rebuilt. Focus inside a WinUI card is reported to the shell, so the pane's
  preview key handler does not also send the key to the terminal behind it; on
  macOS the controls are in the responder chain, and a card rebuild hands the
  keyboard back to the terminal unless the palette or the find bar is open. An
  `image` node is validated against the manifest's declared assets, and the
  engine hands their bytes over with the tree, so all three shells draw it:
  WinUI through an encoded `Image` source, GTK through a `gdk::Texture`, and
  macOS through an `NSImage`.
- The read side every shell shares — rows, cursor, scroll and modes — is in
  `readout`, the one crate above both `winter` and `extensions`, so a shell keeps
  only finding its focused pane and taking the snapshot.
- `storage` is the first capability a script can write with, so it is opt-in and
  bounded in every dimension a file can grow in. Reads come from the map the
  engine loaded; writes queue with the handler's other calls, so a handler that
  writes then reads sees the value from before its own write, and the file is
  replaced in one rename after the handler returns. A corrupt or oversized file
  starts empty with a log line rather than refusing the extension.
- A `side` panel is a widget beside the pane, not a card over it: the pane
  area shrinks by the column's width and the grid re-fits. A shell caps the
  column at the panel's width and wraps its text, so a long unbroken path
  cannot widen the dock. All three shells draw the dock as a column beside the
  panes, which shrink and re-fit the grid; macOS takes the column out of its
  pane area before a pane's cell count is computed. The tab strip stays as wide
  as the window, so `right` is the default edge: it is the edge where the first
  tab still sits above the first cell. A `left` dock offsets the pane from the
  strip's origin, which a shell may match up later rather than today.
- Tests: the contract is exercised twice without a window. The loader's suite
  substitutes the shell with a recording `Host` and runs the real `Engine` and
  bootstrap, with a direct eval seam for the cases a scripted event cannot
  reach; `crates/harness` runs the same engine and bootstrap over a real
  terminal, so rows, links, modes, splits and focus are proven against bytes a
  program wrote. What remains is each shell's mapping, covered by that shell's
  suite and a live check.

## Alternatives considered

| Alternative | Why not |
|---|---|
| Hand out mutable internals (`buffer`, `Control`, `Settings`) | Three incompatible implementations, untestable, and an extension could break a pty or a save invariant |
| A generic JSON escape hatch (`invoke(name, json)`) | Unbounded, untyped and invisible to the shells' tests; the capability would be whatever a shell happened to do |
| A webview for extension UI | Another engine, a second accessibility tree and a look that is not any platform's |
| Expose internals and lean on a headless harness, as Goats tests its scene | Goats substitutes the *platform* and evaluates the same scene; this port does the same among the semantic verbs, which is what `crates/harness` is. That proves the contract but not a shell's mapping, and it still cannot make a pointer into the application safe |
| Canvas-only UI (draw every control) | Loses native widgets, focus, IME and screen readers; kept as an option for a future slot that really needs pixels |
| A second action-name vocabulary for extensions | It would drift from the file's schema, which is already tested round-trip |
| Bumping `api` for this slice | Nothing here changes a name; the major is for renames, and a bump would strand installed extensions |
| Letting an extension close the window through `runAction("closeTab")` | The window is the shell's; `tabs.close` already refuses the last tab, and the action follows the same rule |
