# ADR 108 — A new tab starts in the active tab's directory

- Status: Amended by ADR 109
- Date: 2026-12-13
- Related: `crates/host/src/passthrough.rs`,
  `crates/winter/src/term_control.rs`, `crates/winter/src/term_settings.rs`,
  `crates/winter/shell-integration/winter.ps1`, `crates/server/src/host_routines.rs`,
  `crates/server/src/paint_loop.rs`, ADR 055, ADR 060, ADR 106, ADR 107

## Context

A new tab was started with the app's own working directory, so a person who had
changed directory in the active tab opened the next one back at the launch
directory. Windows Terminal starts a tab in the active tab's directory when the
program has reported one, and ConEmu's `OSC 9;9;"<path>"` is how a shell tells
the console where it is.

The terminal's own parser already handles that sequence
(`Control::note_working_directory` reads `take_conemu_working_directory`), and
the OSC 7 `file://` URI gives a second report. Neither reaches the terminal in
the default configuration, and an OSC 7 URI is not a path a process can be
started in:

- The in-process host parses the client's `WriteConsole` output itself. Its
  console layer consumes `OSC 9;9` into `pending_conemu_working_directory`
  (`do_conemu_action`), so the bytes never reach the terminal's parser.
- Upstream conhost's `SetWorkingDirectory` is a no-op, so the headless
  `OpenConsole.exe` path (ADR 055) does not forward the report either.
- Only a PowerShell profile gets the shell-integration hook (ADR 060), which is
  what emits the sequence; `cmd.exe`, WSL and bash report nothing native.

So the report has to be forwarded past the console the same way the image
sequences are (ADR 055), and the terminal must keep the native path apart from
the URI.

## Decision

- `host::passthrough::Passthrough` (formerly `ImagePassthrough`) splits the
  working-directory report out of `WriteConsole` text alongside the sixel DCS
  and kitty APC strings, across write boundaries, and `VtPaint` forwards it
  verbatim to the terminal's pty. Every other OSC string is returned as text,
  so the console still parses titles and hyperlinks.
- `Control` records the `OSC 9;9` payload as `native_working_directory`, apart
  from `working_directory`, which keeps its OSC 7 fallback. The new accessor
  `working_directory_path()` returns only the native path.
- `TerminalSettings::starting_in(directory)` sets the command's `current_dir`
  when the directory still exists, and does nothing otherwise: a process started
  in a missing directory fails to spawn, and the app's directory is the working
  fallback.
- Every shell's new-tab path (WinUI's `add_tab`, GTK's `open_tab`, macOS's
  `add_tab`) reads the focused pane's `working_directory_path()` and passes it
  to `starting_in`.
- `winter.ps1` emits `OSC 9;9;"$PWD.Path"` at each prompt when `$PWD.Provider`
  is the filesystem. A non-filesystem location (the registry, a certificate
  store) has no directory to report.

## Rationale

The native path is the only value a process can be started in; the URI is a
different type and is deliberately not converted. Keeping the two reports in
separate fields lets the events that already carry `working_directory` (OSC 7
or 9;9) stay as they are, while the new-tab path uses the stricter value.

Forwarding in the host is the same seam the image protocols use, so there is one
scanner and one queue rather than a second parser between the console and the
terminal. A sequence that straddles two writes is joined by the existing state
machine, which the split image tests already exercise.

## Consequences

- A PowerShell tab opened with `cd` in the active tab starts in that directory;
  `pwd` in the new tab shows it.
- A shell that reports no native directory (WSL, `cmd.exe`, bash without a hook)
  keeps the previous behaviour: the app's directory. A profile that later gains
  a starting-directory setting can prefer it without changing this decision.
- `working_directory()` still reports the OSC 7 URI when that is all a program
  sends, so the tab-title and extension consumers see no change.
- The `image_passthrough` module name is gone; the one home is `passthrough`,
  and the plan and conhost notes name it.

## Alternatives considered

- **Use the OSC 7 URI as the starting directory.** It is a URI, not a path, and
  converting it would need percent-decoding, host and drive rules on three
  platforms.
- **Forward every OSC string from the host.** That takes titles and hyperlinks
  away from the console parser, which is what maintains the console's own state.
- **Track the directory in the host and expose it through the console API.**
  Upstream's `SetWorkingDirectory` is a no-op, so there is no console state to
  read back; the terminal's parser is already the right owner.
