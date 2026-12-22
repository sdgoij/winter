# Notes

The historical knowledgebase for the port: what was decided, what was tried,
what it cost, and where the work stands. `CONTRIBUTING.md` holds the directions every
change obeys; `.agents/skills/` holds the procedures that have been walked. This
directory keeps the record — the *why* and the *when*.

| Document | Purpose |
|----------|---------|
| [plan.md](plan.md) | The fourteen-phase porting plan, milestone status, test targets, and what to build next. The reference for what to build next. |
| [adr/](adr/README.md) | Architecture decision records. A decision that constrains future code gets one; a decision that a test already enforces does not. |
| [linux-shell-scope.md](linux-shell-scope.md) | The scope the GTK host was built against, now the shipping Linux shell (ADR 075), with the Wayland traps and the named gaps (primary selection, an accessible text tree, tab icons, sound). |
| [macos-shell-scope.md](macos-shell-scope.md) | The macOS shell's scope, its module map, the AppKit traps that cost time, and the named follow-ups (ADR 072). |
| [extensions-scope.md](extensions-scope.md) | The extension surface: what exists, how a script and a compiled module reach the shell, and what is still open (ADR 086). |
| [tab-sharing-scope.md](tab-sharing-scope.md) | A proposal to share a tab with other users: the byte-stream replication decision, the keyframe for a late joiner, roles, tickets, and what it borrows from the `goats` multiplayer milestone. |
| [mobile-plan.md](mobile-plan.md) | The Android-first mobile terminal host plan: KMP/Compose Multiplatform, platform-neutral FFI, Engine snapshots, backend validation, packaging and graphics follow-up (ADR 123). |
| [kitty-frame-headroom.md](kitty-frame-headroom.md) | A plan for more kitty frame headroom: larger pty reads, PNG (`f=100`) decoding in the terminal, and a PNG encoder in `tmplay`. |
| [slag-static-import-resolution.md](slag-static-import-resolution.md) | A proposal to the engine: a host resolver for static import specifiers, so an extension's imports can be relative to the importing file. |
| [copy-line-padding.md](copy-line-padding.md) | The investigation of a copied line selection keeping its row padding: the hand-built copy request that skipped trimming, and the test that had blessed it. |
| [../.agents/skills/](../.agents/skills/) | Not part of this record: procedures that have been walked — porting a module, testing, the WinUI, macOS and Linux shells, commit messages. |

The C++ source being ported is Microsoft's Windows Terminal. It is not vendored;
`/.design/refs` is the local checkout when one is present, and the module path in
each Rust file's doc comment names the upstream file it came from.

## Conventions

- A document here is either a plan (what to build, in what order), an ADR (a
  decision and its consequences), or a note (an investigation and its findings).
  If it is none of those, it belongs in a code comment or does not belong.
- An entry is a record, not an instruction. A step someone must follow is a
  skill; a line every change must obey is a rule in `CONTRIBUTING.md`.
- Status lines are dated. A status that has been overtaken by the code is a bug
  in the document, not in the code.
- Nothing here restates what a test already proves. The test is the record.
