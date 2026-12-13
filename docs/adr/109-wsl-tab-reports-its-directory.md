# ADR 109 — A WSL tab reports its directory through a bash hook

- Status: Amended by ADR 110
- Date: 2026-12-13
- Related: `crates/winter/src/shell_integration.rs`,
  `crates/winter/shell-integration/winter.sh`, `crates/winter/src/term_settings.rs`,
  ADR 060, ADR 108

## Context

ADR 108 opens a new tab in the active tab's directory when the program reported
one with ConEmu's `OSC 9;9`. A WSL profile was left out: the distribution's bash
emits no such sequence, and the host cannot read a Linux process's working
directory. Every WSL tab therefore reopened at the directory the app was
launched from.

`wsl.exe --cd <path>` is the supported way to choose a distribution's starting
directory, and bash has `--init-file`, which replaces `~/.bashrc` for one
session without editing the user's dotfiles.

## Decision

- The app writes `shell-integration.sh` beside the PowerShell hook in its cache
  directory (`%LOCALAPPDATA%\winter`), refreshed when it differs.
- A plain `wsl.exe` launch is started as `wsl.exe … -e sh -c <launcher>`. Plain
  means only `-d`/`--distribution`, `-u`/`--user` and `--cd`, each with its
  value, and no command of its own; anything else is left exactly as the
  settings file wrote it.
- The launcher reads the login shell from `getent passwd "$(id -u)"`, falling
  back to `$SHELL` and then `/bin/sh`, and `exec`s it. When the shell is bash
  and the hook file exists at its `/mnt/<drive>/…` path, bash is given
  `--init-file`; any other shell is exec'd unchanged, so a zsh or fish profile
  keeps its own startup.
- The hook sources `~/.bashrc` (because `--init-file` replaces it) and prepends
  one `PROMPT_COMMAND` entry that writes `OSC 9;9;"$PWD"`. It recognises its own
  entry, so a shell nested inside the session does not add a second.
- `TerminalSettings::starting_in` treats a reported directory for a `wsl.exe`
  command as `wsl.exe --cd <path>`, inserted before any `-e`/`--exec`/`--` and
  replacing a `--cd` the profile already wrote. The Windows process's own
  working directory is not set, because the reported path names the other side
  of the boundary.

## Rationale

`--init-file` is bash's supported injection point and is what editors use for
the same purpose; it leaves `~/.bashrc` untouched. The `sh -c` chooser keeps the
user's login shell instead of forcing `-e bash`, which would take a zsh or fish
user out of their shell. Reading the reported Linux path directly avoids
translating through the `\\wsl.localhost` alias or spawning `wslpath`.

## Consequences

- A Fedora, Ubuntu or other bash distribution inherits the directory: open a tab
  after `cd /tmp` and its first prompt is `/tmp`, with
  `wsl.exe --cd /tmp -e sh -c …` as its command line.
- The tab's process tree starts as `sh`, which `exec`s the login shell in place;
  signals, exit status and the pty all belong to that shell.
- A zsh or fish distribution keeps the app's directory until a hook for that
  shell exists.
- The hook assumes the default `/mnt/<drive>` mount root. A distribution that
  remounts its drives elsewhere is skipped, because the launcher checks the
  file exists before passing it.
- A directory deleted between the report and the new tab makes `wsl.exe --cd`
  fail and the tab exit; the host's existence check cannot see inside the
  distribution.
- `WINTER_SHELL_INTEGRATION=0` disables the PowerShell and bash hooks together.

## Alternatives considered

- **Set the Windows process's working directory to `\\wsl.localhost\…`.**
  Depends on the UNC alias and on Windows translating it back to the Linux
  path; `--cd` states the intent directly.
- **Convert the path with `wslpath` when the tab opens.** An extra WSL process
  per tab, and it needs the distribution to be running to answer.
- **Append the hook to `~/.bashrc`.** Edits the user's file; `--init-file`
  leaves it alone and disappears with the session.
- **Force `-e bash`.** Ignores a user whose login shell is zsh or fish.
