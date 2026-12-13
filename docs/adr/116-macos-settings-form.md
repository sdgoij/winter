# ADR 116 — The macOS settings window is a form over the shared draft

- Status: Accepted
- Date: 2026-12-13
- Related: `crates/cocoa/src/settings.rs`, `crates/winter/src/config.rs`,
  `crates/settings/src/`; ADRs 028, 030–032, 049, 072

## Context

ADR 072 made the macOS settings window an editable `NSTextView` over the whole
TOML file. That kept every section reachable without a second schema UI, but it
also made macOS the only desktop shell whose settings are not a form: WinUI has
edited `config::Draft` through native controls since ADR 049, and the macOS
window could not show which defaults are in force or offer a safe way to add a
profile, chord, scheme or theme.

`config::Draft` already owns the fields a settings editor may change, the
validation that decides whether it can be saved, and the document a save writes.
A form over it is the same one-model rule the other shells follow; a second
schema UI is what ADR 002 forbids.

## Decision

- The macOS window draws `config::Draft` with AppKit controls: labels, editable
  text fields, pop-up buttons, add/remove buttons and a scrolling document view.
  The sections match WinUI's — File status, Defaults, Profiles, Keybindings,
  Schemes, Themes and Preview — so the two shells edit the same values.
- A text field's tag names the draft field it edits. `controlTextDidChange:`
  applies the edit and recomputes dirty/valid; the registries text view and the
  preview are `NSTextView`s, the registries one identified by identity because
  `NSTextView` has no settable tag.
- Add and remove rebuild the form, because they change the document's height and
  its rows. A plain text edit does not rebuild, so it does not steal the field's
  focus.
- Save builds `Draft::document`, writes it through `Shell::save_document` (which
  reloads the file) and takes a fresh draft from the settings in force. Revert
  reloads the file. Save is enabled only when the draft is dirty and valid;
  Revert only when it is dirty.
- The window keeps the settings it started from. When the shell's poll notices
  a file change, a clean draft is replaced by the new settings; a dirty draft is
  kept and the window says that Save overwrites the file and Revert loads it
  (ADR 028's rule).
- The TOML preview and the bottom message update on every edit, not only on a
  rebuild. The preview is read-only, so it is a report rather than a second
  editor.
- The window is a fixed-size native window with one vertical scroller; a form
  with twenty scheme colours and several schemes is taller than the screen.

## Rationale

- **One model, two renderers.** The draft, its validation and its document stay
  in `winter::config`; this module is only the AppKit drawing of them.
- **Native controls, not a text editor.** A form can say which scheme is
  built-in, show a colour swatch, add a row and disable Save while a chord does
  not parse. A document editor can do none of those without becoming a parser.
- **A draft, not live editing.** Every keystroke would otherwise re-apply the
  scheme and resize every pane.
- **The file is the source of truth.** Save and Revert both go through the
  reader startup uses, so what runs is the normalized file (ADRs 025, 027).

## Consequences

- `compatibility.ambiguous_width` and the `[extensions]` enable/disable table
  remain file and extensions-window settings; WinUI's dialog does not edit them
  either. Everything the draft names is now reachable without a text editor.
- There is no colour picker: a colour is text plus a swatch, as in WinUI.
- Add and remove need a form rebuild, which drops the focus from the control
  that was being edited; a plain edit keeps it.
- The window does not embed a raw TOML editor, so an expert edit that the draft
  cannot express needs the file.
- The form is laid out with frames rather than Auto Layout, like the rest of
  this shell; a new field is a row in `rebuild`.

## Alternatives considered

- **Keep the document editor.** It is the reason the shell has no structured
  settings; it also cannot validate a row or preview the file it will write.
- **Embed a second `NSTextView` page for raw TOML.** Two editors over one file
  would disagree about what is in force, and the preview already reports the
  document Save will write.
- **Map WinUI's `SettingsMessage` in `winter`.** The messages are toolkit
  events, not a model; moving them would put AppKit tags and WinUI senders in a
  shared crate. `config::Draft` is the shared part.
