# ADR 110 — WSL hooks keep the login shell and cover zsh

- Status: Accepted
- Date: 2026-12-13
- Related: `crates/winter/src/shell_integration.rs`,
  `crates/winter/shell-integration/winter.sh`,
  `crates/winter/shell-integration/zsh/`, `crates/winter/src/term_settings.rs`,
  ADR 109

## Context

ADR 109 started a WSL distribution's shell as `bash --init-file <hook>`, a
non-login shell. That lost the login environment: `/etc/profile` and
`~/.bash_profile` never ran, so the tab's `PATH` was missing the directories
those files add (`~/.cargo/bin`, `~/.local/bin`, `~/bin` on the machine it was
tested on). WSL itself starts the distribution's shell as a login shell
(`argv0` is `-bash`), so the hook changed how the tab starts.

Adding `-l` is not a fix: a login shell never reads `--init-file`, even when
interactive, so the hook silently disappeared. Bash has no `ZDOTDIR`-style
directory, and its only startup-file override (`--init-file`) belongs to the
non-login path.

ADR 109 also left zsh profiles unhooked, so a zsh distribution still reopened
at the app's directory.

## Decision

- The launcher execs the user's shell as a login shell, as WSL does, so
  `/etc/profile`, `~/.bash_profile` and `~/.zprofile` still run.
- **bash**: the login shell `exec`s an interactive non-login shell with
  `--init-file <hook>`, which replaces `~/.bashrc` and reads it exactly as a
  non-login interactive shell would. The login environment is inherited across
  the `exec`, so one bash process remains.
- **zsh**: the launcher exports `WINTER_USER_ZDOTDIR` (the user's `ZDOTDIR`, or
  `$HOME`) and points `ZDOTDIR` at `%LOCALAPPDATA%\winter\zsh`. Its `.zshenv`
  and `.zprofile` wrappers source the user's files with `ZDOTDIR` temporarily
  set back; `.zshrc` sources the user's `.zshrc`, appends
  `__winter_report_directory` to `precmd_functions`, and restores `ZDOTDIR`.
  `.zlogin` and `.zlogout` are then read from the user's directory.
- Either hook writes `OSC 9;9;"$PWD"`, and `TerminalSettings::starting_in`
  turns the next tab's report into `wsl.exe --cd`, as ADR 109 has it.
- Any other login shell is exec'd with `-l` and no hook.

## Rationale

The login shell must run for the environment, and the interactive shell must
read the hook; splitting the two across one `exec` keeps both without editing a
dotfile. The zsh wrapper directory is the same `ZDOTDIR` technique editors use
and works for login shells, which is where bash's `--init-file` does not reach.

## Consequences

- A WSL tab keeps the login `PATH` and profile environment. Verified by reading
  `/home/t/.cargo/bin` from the tab after `cd /tmp` and opening another tab,
  which started at `/tmp`.
- Bash runs `~/.bashrc` once in the interactive shell. On the common distros
  `~/.bash_profile` also sources it, but a `.bashrc` that begins with the usual
  `case $- in *i*) ;; *) return;; esac` guard is a no-op in that first,
  non-interactive run.
- The shell that the terminal interacts with is a non-login shell
  (`shopt login_shell` is false); startup files behave as they do for an
  interactive terminal shell, not as for `su -`.
- A zsh login shell reads the user's `.zshenv`, `.zprofile`, `.zshrc`, `.zlogin`
  and `.zlogout` once, from the wrapper or the restored directory, and sees its
  own `ZDOTDIR` while those files run.
- A fish or other login shell is started as before, with no hook.

## Alternatives considered

- **Add `-l` to ADR 109's `--init-file` launch.** A login shell ignores
  `--init-file`, so the hook stops existing.
- **Keep the non-login shell for the hook.** Loses `/etc/profile` and
  `~/.bash_profile`; a tab's `PATH` was measurably shorter.
- **A `ZDOTDIR` equivalent for bash.** Bash has none; `--init-file` is the only
  startup-file override, and it is the non-login path.
- **Append the hook to `~/.bashrc` and `~/.zshrc`.** Edits the user's files and
  survives uninstallation.
