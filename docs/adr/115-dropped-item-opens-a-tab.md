# ADR 115 — A dropped file or folder opens a tab in its directory

- Status: Accepted
- Date: 2026-12-13
- Related: `crates/winui/src/app.rs`, `crates/gtk4/src/lib.rs`, `crates/cocoa/src/view.rs`, `crates/winter/src/term_settings.rs`, ADR 108, ADR 114

## Context

A new tab opens where the active one is, when its program reported a directory
with ConEmu's `OSC 9;9` (ADR 108). A drag-and-drop does not need a report: the
dropped item's path names the place the user wants, and Windows Terminal opens a
tab there.

The WinUI binding (`windows-reactor-pre` 0.108) exposes `DragEnter`, `DragOver`,
`DragLeave` and `Drop` on `Border` only. It has no `AllowDrop` setter on `Border`
— that property is generated for `ListView`/`GridView` — but setting the
`DropPolicy` property casts the border to `IUIElement` and calls
`SetAllowDrop(true)` itself, and its drop event reads the storage items into
`DroppedData::StorageItems`. GTK offers a file manager's drag as a
`gdk::FileList` through a `DropTarget`, and a remote file has no local path.

## Decision

- The window's root `Border` is the drop target. Its `DropPolicy` accepts
  storage items as a copy, which is also what enables `AllowDrop` on the root,
  so a drop anywhere in the window (pane or strip) reaches it.
- `on_drop` takes the first dropped item's path. A folder is its own directory;
  a file's parent is, so dropping either opens the shell where the user pointed.
  The rule is `winter::term_settings::dropped_directory`, so both shells agree.
- The tab opens on the current template through the same `add_tab_in`/`open_tab_in`
  the new-tab chord uses, so profile, font and scheme are unchanged; the named
  directory only replaces the active tab's as the starting directory.
- GTK adds a `DropTarget` for `gdk::FileList` to the window (so a drop on the
  strip works too) and refuses a file with no local path.
- macOS registers `NSPasteboardTypeFileURL` on the content view (which covers
  the strip and every pane) and implements `NSDraggingDestination`:
  `performDragOperation:` reads the first `NSURL`, ignores a non-file URL, and
  opens the tab through the same path.

## Rationale

A drop is a pointer gesture naming a location; there is nothing else to infer.
A file's parent is the only directory it implies, and a whole file path would
name no valid working directory at all.

## Consequences

- Only storage items are accepted. A text drop is reported as unsupported and
  opens nothing, because the policy names no text action.
- Several items use the first; the window opens one tab per drop.
- A directory that has since disappeared is ignored by
  `TerminalSettings::starting_in`, which checks `is_dir` before setting the
  process's working directory, so the tab still opens.
- The root `Border` exists for the preview key handler (ADR 052); the drop
  policy is the second reason it is a `Border` rather than a bare `Grid`.
- A GTK drop whose first file is remote (no `gio::File::path`) opens nothing,
  rather than resolving the URI to some local folder. A macOS drop of a
  non-file URL is refused for the same reason.

## Alternatives considered

- **Reuse the active tab's directory.** That is what a new-tab chord does, and
  it ignores what the user dropped.
- **Open the dropped file in an editor.** A terminal opens a shell; the file the
  user dropped is only a pointer to its folder.
- **Put the drop target on the pane.** A drop on the tab strip would then be
  lost, and the pane's swap chain is not a `Border` with drop events.
