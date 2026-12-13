# ADR 107 — A tab is named by its profile, and the launch title is not forwarded

- Status: Accepted
- Date: 2026-12-13
- Related: `crates/winter/src/term_settings.rs`,
  `crates/host/src/console_information.rs`, `crates/server/src/paint_loop.rs`,
  ADR 021, ADR 036, ADR 103, ADR 106

## Context

A new tab was labelled after its program's file stem, and the in-process host
mirrored the console's title to the terminal on every paint. Both show a path
rather than a name:

- A console client's **launch title** is the executable path the console
  subsystem gives it (`C:\WINDOWS\system32\wsl.exe`). `VtPaint` reported it as
  `OSC 0` on the first frame, so the pane's title became the path and
  `Tab::label` preferred it over the tab's own title.
- A profile written without a `title` was labelled with the program's stem, so
  every WSL profile a person wrote by hand was called `wsl`.

Upstream never forwards the launch title. `AllocateConsole` stores it, but
`SetConsoleTitleWImpl` is what writes `WriteWindowTitle` through the Vt writer,
so ConPTY only tells the terminal about a title the program chose. Windows
Terminal's tab shows the profile's name until that happens.

## Decision

- A tab is titled by its profile's `title` (the equivalent of Windows Terminal's
  `tabTitle`), else by the profile's `name`, else — for a command that starts a
  WSL distribution and names neither — by the distribution in
  `-d`/`--distribution`, else by the program's file stem. A terminal opened
  without a profile keeps the program's stem.
- `ConsoleInformation` records whether a client set the title with
  `SetConsoleTitle`. `VtPaint` forwards the console title only once that is
  true, so the launch title never reaches the terminal as `OSC 0`.
- A title the program sets still wins over the profile: the shell reads the
  pane's OSC title every frame and `Tab::label` prefers it (ADR 036).

## Rationale

The profile is the user's name for a tab, and the generated WSL profiles already
name themselves after their distribution. The launch title is not a name at all;
it is the path the console subsystem happened to start with, and forwarding it
made every fresh tab briefly wrong. Distinguishing "the title the program set"
from "the title the client launched with" is a fact the console has, so no
heuristic on the string is needed.

## Consequences

- A new PowerShell, Command Prompt, or WSL tab shows its profile's name, and a
  distribution tab shows the distribution's name.
- A hand-written WSL profile with no name is named after its `-d` distribution;
  one with a name keeps the name, as Windows Terminal does.
- A program that sets its console title still renames the tab, and `ssh` or a
  remote shell that sets one over OSC always did.
- The host sends one fewer sequence on the first frame; nothing else observes
  the launch title, and `GetConsoleTitle` still reports it.

## Alternatives considered

- **Suppress only a title that looks like the executable path.** It breaks on
  shortcuts, on `%SystemRoot%` expansion, and on a program that legitimately
  titles itself with a path.
- **Skip the first title the paint loop sees.** A program that titles itself
  before the first frame (`cmd /k title …`) would be ignored.
- **Keep the program stem as the fallback.** It cannot tell two distributions
  apart, and it duplicates a name the profile already carries.
