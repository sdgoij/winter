# ADR 118 — The GTK settings window is a native panel over the shared draft

- Status: Accepted
- Date: 2026-12-17
- Related: `crates/gtk4/src/settings_panel.rs`, `crates/winter/src/config.rs`;
  ADRs 025, 028–032, 049, 072, 075, 116

## Context

The GTK shell's settings command opened a `GtkTextView` over the whole TOML
document. It could reach every setting, but it asked Linux users to edit TOML by
hand and diverged from WinUI's structured editor (ADR 049). The toolkit-free
`config::Draft` already owns the form, normalization, validation, preview and
dirty comparison. macOS had also chosen the document editor (ADR 072), and
Linux's first pass copied that layout; macOS then moved to a native AppKit
form (ADR 116), leaving GTK the only shell still editing raw TOML.

## Decision

- The GTK settings window is a native panel over `winter::config::Draft`:
  file status, Defaults (font size, default profile, scheme and theme),
  Registries, Profiles, Keybindings, Schemes, Themes, a live TOML preview,
  conflict and dirty notices, and Save, Revert and Close.
- Widgets are populated under a syncing guard so programmatic updates do not
  echo into the draft. Edits mutate the draft, and `refresh_derived()` recomputes
  validation, the preview, the notices and the button sensitivity.
- Save builds `Draft::document` and calls `shell.save_document`; Revert reloads
  the file on disk; closing discards unsaved edits. The reload poll treats a
  dirty draft as a conflict instead of overwriting it, and Save overwrites the
  file while Revert loads it.
- The panel lives in `crates/gtk4/src/settings_panel.rs`. `Shell` stores
  `Option<SettingsPanel>` so a second request raises the open window and
  `WINTER_SCREENSHOT` captures it.

## Rationale

One model with several renderers is the one-home rule applied to the editor:
`config::Draft` owns the rules, so GTK and WinUI cannot disagree about what a
document means. Native controls give Linux the same structured editing as
WinUI while the read-only TOML preview keeps the exact document a save writes
visible.

## Consequences

- The GTK shell no longer edits the document as text. A new setting must grow a
  `Draft` field and a panel control, as it must for WinUI; the preview is not an
  escape hatch for settings without a form.
- The panel is a non-modal window like the rest of the GTK chrome, so the
  terminal stays usable while it is open, and it raises itself rather than
  stacking copies.
- Colour fields are text entries with swatches, with no picker, as in WinUI.
- Validation errors block Save, list the offending rows, and leave the preview
  empty.

## Alternatives considered

- **Keep the document editor.** No new widgets, but Linux users edit TOML by
  hand and the shell falls behind WinUI parity.
- **A GTK-only draft.** Duplicates normalization, validation and the preview,
  and the models would drift.
- **A modal `GtkWindow` like WinUI's `ContentDialog`.** Modal isolation is not
  needed for parity, and the existing GTK windows are non-modal.
