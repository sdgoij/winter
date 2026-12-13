//! Shell integration: the hook that makes PowerShell send FinalTerm marks.
//!
//! Windows PowerShell emits no `OSC 133` of its own, and conhost cannot forward
//! one, so a PowerShell profile is started with a small script that emits the
//! marks behind the scrollbar's ticks and their red error state (ADR 060). The
//! script is embedded in the binary and written to the app's cache directory,
//! so an installed binary needs no data files.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use server::pty::PtyCommand;

/// The script, embedded so the hook never depends on the install layout.
const SCRIPT: &str = include_str!("../shell-integration/winter.ps1");

/// The bash hook a WSL distribution loads with `--init-file` (ADRs 109, 110).
const BASH: &str = include_str!("../shell-integration/winter.sh");

/// The zsh startup files a WSL distribution reads through `ZDOTDIR` (ADR 110).
const ZSH_FILES: [(&str, &str); 3] = [
    (".zshenv", include_str!("../shell-integration/zsh/.zshenv")),
    (".zprofile", include_str!("../shell-integration/zsh/.zprofile")),
    (".zshrc", include_str!("../shell-integration/zsh/.zshrc")),
];

/// The hook paths a launch can be given.
///
/// A shell reads its own; the two WSL hooks are picked inside the distribution
/// by the launcher, because the host cannot see which login shell a profile
/// has.
#[derive(Debug, Clone, Copy, Default)]
pub struct Hooks<'a> {
    pub powershell: Option<&'a Path>,
    pub bash: Option<&'a Path>,
    pub zsh: Option<&'a Path>,
}

/// The variable that keeps the hook off a shell; `0` turns it off.
pub const OPT_OUT: &str = "WINTER_SHELL_INTEGRATION";

/// The switches that already decide what PowerShell runs. `-File` and
/// `-Command` take everything after them, so a hook appended there would
/// either be ignored or steal the user's own.
const OWN_COMMAND: [&str; 9] = [
    "command",
    "c",
    "file",
    "f",
    "encodedcommand",
    "e",
    "ec",
    "noninteractive",
    "noni",
];

/// The path the hook was written to, or `None` when it could not be written.
///
/// Called once per process: the second tab reuses the first one's answer.
pub fn installed() -> Option<PathBuf> {
    static WRITTEN: OnceLock<Option<PathBuf>> = OnceLock::new();
    WRITTEN
        .get_or_init(|| {
            if opted_out() {
                return None;
            }
            let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
            write_script(&base.join("winter")).ok()
        })
        .clone()
}

/// The path the bash hook was written to, or `None` when it could not be.
///
/// Worth writing beside the PowerShell hook: the shell already writes that one
/// whether or not a profile uses it, so the two hooks share one cache directory
/// and one refresh rule.
pub fn installed_for_bash() -> Option<PathBuf> {
    static WRITTEN: OnceLock<Option<PathBuf>> = OnceLock::new();
    WRITTEN
        .get_or_init(|| {
            if opted_out() {
                return None;
            }
            let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
            write_named(&base.join("winter"), "shell-integration.sh", BASH).ok()
        })
        .clone()
}

/// The directory the zsh startup wrappers were written to, or `None`.
///
/// The launcher points `ZDOTDIR` at it; every file is refreshed like the other
/// hooks, so an upgrade cannot leave a wrapper that names a missing bash hook.
pub fn installed_for_zsh() -> Option<PathBuf> {
    static WRITTEN: OnceLock<Option<PathBuf>> = OnceLock::new();
    WRITTEN
        .get_or_init(|| {
            if opted_out() {
                return None;
            }
            let directory = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)?
                .join("winter")
                .join("zsh");
            for (name, text) in ZSH_FILES {
                write_named(&directory, name, text).ok()?;
            }
            Some(directory)
        })
        .clone()
}

/// Whether the user turned the hooks off with `WINTER_SHELL_INTEGRATION=0`.
fn opted_out() -> bool {
    std::env::var_os(OPT_OUT).is_some_and(|value| value == "0")
}

/// Writes the PowerShell script into `directory`, keeping an up-to-date copy.
fn write_script(directory: &Path) -> std::io::Result<PathBuf> {
    write_named(directory, "shell-integration.ps1", SCRIPT)
}

/// Writes `text` to `directory/name`, keeping an up-to-date copy.
fn write_named(directory: &Path, name: &str, text: &str) -> std::io::Result<PathBuf> {
    let path = directory.join(name);
    if std::fs::read_to_string(&path).ok().as_deref() != Some(text) {
        std::fs::create_dir_all(directory)?;
        std::fs::write(&path, text)?;
    }
    Ok(path)
}

/// Returns `command` with the hook attached when it is a PowerShell that can
/// carry one.
///
/// `script` is where the hook was written. `None` returns every command as the
/// settings file wrote it.
pub fn attach(command: PtyCommand, script: Option<&Path>) -> PtyCommand {
    let Some(script) = script else {
        return command;
    };
    if !is_powershell(command.program()) || chooses_its_own_command(&command) {
        return command;
    }

    let arguments: Vec<OsString> = command.arguments().map(OsStr::to_os_string).collect();
    let no_exit = arguments.iter().any(|argument| switch_is(argument, "noexit"));
    let mut hooked = PtyCommand::new(command.program()).args(arguments);
    if !no_exit {
        hooked = hooked.arg("-NoExit");
    }
    hooked.arg("-File").arg(script.as_os_str())
}

/// Attaches the WSL hooks to a plain `wsl.exe` launch.
///
/// The distribution starts `sh`, which reads the login shell and execs it as a
/// login shell. Bash loads `bash` (its `--init-file`), zsh reads `zsh` through
/// `ZDOTDIR`, and any other shell is exec'd unchanged, so a fish profile keeps
/// working (ADRs 109, 110).
pub fn attach_wsl(command: PtyCommand, bash: Option<&Path>, zsh: Option<&Path>) -> PtyCommand {
    if !is_wsl_shell(&command) {
        return command;
    }
    let bash = bash.and_then(wsl_path);
    let zsh = zsh.and_then(wsl_path);
    if bash.is_none() && zsh.is_none() {
        return command;
    }
    let launch = wsl_launch(bash.as_deref(), zsh.as_deref());
    command.arg("-e").arg("sh").arg("-c").arg(launch)
}

/// Whether `command` plainly starts a distribution's shell: `wsl.exe` with only
/// a distribution, user or starting-directory option, and no command of its
/// own.
pub(crate) fn is_wsl_shell(command: &PtyCommand) -> bool {
    if !is_wsl_program(command) {
        return false;
    }
    let mut arguments = command.arguments();
    while let Some(argument) = arguments.next() {
        let Some(text) = argument.to_str() else {
            return false;
        };
        if matches!(text, "-d" | "--distribution" | "-u" | "--user" | "--cd") {
            if arguments.next().is_none() {
                return false;
            }
        } else if text.starts_with("--distribution=") || text.starts_with("--user=") || text.starts_with("--cd=") {
            // The value is part of the argument.
        } else {
            return false;
        }
    }
    true
}

/// The file name of a program line, without its directory or extension.
///
/// A settings file can name a Windows path on any platform, and a program can be
/// a Unix path on Windows, so both separators are honoured rather than the
/// host's own path rules. A trailing dot-extension is dropped, as
/// `Path::file_stem` would on its own platform.
pub(crate) fn program_stem(program: &OsStr) -> Option<&str> {
    let text = program.to_str()?;
    let name = text.rsplit(['\\', '/']).next().unwrap_or(text);
    Some(match name.rsplit_once('.') {
        // A dotfile such as `.bashrc` has no extension.
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => name,
    })
}

/// Whether `command` runs a WSL distribution.
pub(crate) fn is_wsl_program(command: &PtyCommand) -> bool {
    program_stem(command.program()).is_some_and(|program| program.eq_ignore_ascii_case("wsl"))
}

/// `path` as the distribution sees it, when it is on a mounted drive.
///
/// The default mount root is `/mnt`; a distribution that remounts its drives
/// elsewhere is not supported, so the hook is skipped rather than guessed
/// wrong.
fn wsl_path(path: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        let text = path.to_str()?;
        let mut characters = text.chars();
        let drive = characters.next()?;
        if characters.next()? != ':' || !drive.is_ascii_alphabetic() {
            return None;
        }
        let rest = characters.as_str().replace('\\', "/");
        Some(format!("/mnt/{}{}", drive.to_ascii_lowercase(), rest))
    }
    #[cfg(not(windows))]
    {
        path.to_str().map(str::to_string)
    }
}

/// The `sh -c` program that starts the user's shell with the matching hook.
///
/// A login shell is preserved (`-l`): WSL starts one, so `~/.bash_profile` and
/// `~/.zprofile` must still run (ADR 110).
fn wsl_launch(bash: Option<&str>, zsh: Option<&str>) -> String {
    let mut launch = String::from(
        "winter_shell=$(getent passwd \"$(id -u)\" 2>/dev/null | cut -d: -f7)\n\
         [ -n \"$winter_shell\" ] || winter_shell=$SHELL\n\
         [ -n \"$winter_shell\" ] || winter_shell=/bin/sh\n\
         case \"${winter_shell##*/}\" in\n",
    );
    if let Some(bash) = bash {
        let bash = shell_quote(bash);
        // A login shell reads no init file, and it must still run for
        // ~/.bash_profile. So the login shell execs an interactive non-login
        // one, which reads the hook and sources ~/.bashrc (ADR 110).
        launch.push_str(&format!(
            "  bash) if [ -f '{bash}' ]; then exec \"$winter_shell\" -l -c \"exec '$winter_shell' --init-file '{bash}'\"; fi ;;\n"
        ));
    }
    if let Some(zsh) = zsh {
        let zsh = shell_quote(zsh);
        launch.push_str(&format!(
            "  zsh) if [ -d '{zsh}' ]; then WINTER_USER_ZDOTDIR=${{ZDOTDIR:-$HOME}}; export WINTER_USER_ZDOTDIR; ZDOTDIR='{zsh}'; export ZDOTDIR; fi ;;\n"
        ));
    }
    launch.push_str("esac\nexec \"$winter_shell\" -l");
    launch
}

/// `text` quoted for a POSIX shell's single-quoted string.
fn shell_quote(text: &str) -> String {
    text.replace('\'', r"'\''")
}

/// The switches whose next argument is their value, not a command.
const VALUE_SWITCHES: [&str; 6] = [
    "executionpolicy",
    "ep",
    "workingdirectory",
    "wd",
    "windowstyle",
    "configurationname",
];

/// Whether `program` is one of PowerShell's executables.
fn is_powershell(program: &OsStr) -> bool {
    let name = Path::new(program)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    stem == "powershell" || stem == "pwsh"
}

/// Whether the arguments already name what to run.
fn chooses_its_own_command(command: &PtyCommand) -> bool {
    let mut expects_value = false;
    for argument in command.arguments() {
        let Some(text) = argument.to_str() else {
            return true;
        };
        if expects_value {
            expects_value = false;
            continue;
        }
        match text.strip_prefix('-').or_else(|| text.strip_prefix('/')) {
            Some(flag) => {
                if OWN_COMMAND.iter().any(|known| flag.eq_ignore_ascii_case(known)) {
                    return true;
                }
                expects_value = VALUE_SWITCHES.iter().any(|known| flag.eq_ignore_ascii_case(known));
            }
            // A bare word is a script or a command of its own.
            None => return true,
        }
    }
    false
}

/// Whether `argument` is the switch `name`, in any case and either prefix.
fn switch_is(argument: &OsStr, name: &str) -> bool {
    argument
        .to_str()
        .and_then(|text| text.strip_prefix('-').or_else(|| text.strip_prefix('/')))
        .is_some_and(|flag| flag.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hook_reads_utf8_files() {
        // Windows PowerShell 5.1 decodes a BOM-less UTF-8 file with the system
        // ANSI code page; the hook names UTF-8 so `cat` is readable.
        assert!(SCRIPT.contains("$PSDefaultParameterValues['Get-Content:Encoding'] = 'UTF8'"));
    }

    fn script() -> PathBuf {
        PathBuf::from(r"C:\cache\winter\shell-integration.ps1")
    }

    fn arguments(command: PtyCommand) -> Vec<String> {
        command
            .arguments()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_powershell_profile_is_started_with_the_hook() {
        let hooked = attach(PtyCommand::new("powershell.exe"), Some(&script()));

        assert_eq!(hooked.program(), "powershell.exe");
        assert_eq!(
            arguments(hooked),
            vec![
                "-NoExit".to_string(),
                "-File".to_string(),
                script().to_string_lossy().into_owned()
            ]
        );
    }

    #[test]
    fn a_pwsh_profile_is_hooked_the_same_way() {
        for program in ["pwsh", "pwsh.exe", "PWSH.EXE"] {
            let hooked = attach(PtyCommand::new(program), Some(&script()));
            assert_eq!(hooked.program(), program);
            assert_eq!(arguments(hooked)[0], "-NoExit", "{program}");
        }
    }

    #[test]
    fn a_shell_named_by_an_absolute_path_is_still_a_pwsh() {
        // `Path::file_name` reads the host's separator, so the path has to be
        // one the host would actually use to start a shell.
        #[cfg(windows)]
        let installed = r"C:\Program Files\PowerShell\7\pwsh.exe";
        #[cfg(unix)]
        let installed = "/usr/bin/pwsh";

        let hooked = attach(PtyCommand::new(installed), Some(&script()));
        assert_eq!(arguments(hooked).first().map(String::as_str), Some("-NoExit"));
    }

    #[test]
    fn the_user_s_own_arguments_come_first() {
        let hooked = attach(
            PtyCommand::new("powershell.exe").args(["-NoLogo", "-WorkingDirectory", "C:\\"]),
            Some(&script()),
        );

        assert_eq!(
            arguments(hooked),
            vec![
                "-NoLogo".to_string(),
                "-WorkingDirectory".to_string(),
                "C:\\".to_string(),
                "-NoExit".to_string(),
                "-File".to_string(),
                script().to_string_lossy().into_owned(),
            ]
        );
    }

    #[test]
    fn an_existing_no_exit_is_not_repeated() {
        let hooked = attach(PtyCommand::new("powershell.exe").args(["-NoExit"]), Some(&script()));

        assert_eq!(arguments(hooked).iter().filter(|arg| *arg == "-NoExit").count(), 1);
    }

    #[test]
    fn a_shell_the_hook_cannot_help_is_left_alone() {
        for program in ["cmd.exe", "bash", "zsh", "wsl.exe", "sh"] {
            let command = PtyCommand::new(program).args(["-l"]);
            let attached = attach(command.clone(), Some(&script()));
            assert_eq!(attached, command, "{program}");
        }
    }

    #[test]
    fn a_profile_that_names_its_own_command_is_left_alone() {
        for args in [
            vec!["-Command", "Get-Date"],
            vec!["-c", "Get-Date"],
            vec!["-File", "setup.ps1"],
            vec!["-f", "setup.ps1"],
            vec!["-EncodedCommand", "AA=="],
            vec!["-NonInteractive"],
            vec!["setup.ps1"],
        ] {
            let command = PtyCommand::new("powershell.exe").args(args.clone());
            let attached = attach(command.clone(), Some(&script()));
            assert_eq!(attached, command, "{args:?}");
        }
    }

    #[test]
    fn with_no_script_every_command_is_left_alone() {
        let command = PtyCommand::new("powershell.exe");
        assert_eq!(attach(command.clone(), None), command);
    }

    #[test]
    fn the_script_lands_in_its_directory_and_is_refreshed() {
        let directory =
            std::env::temp_dir().join(format!("winter-shell-integration-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&directory);

        let path = write_script(&directory).expect("write");
        assert_eq!(path, directory.join("shell-integration.ps1"));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), SCRIPT);

        // A stale copy is replaced, so an upgrade does not keep an old script.
        std::fs::write(&path, "old").expect("replace");
        write_script(&directory).expect("rewrite");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), SCRIPT);

        std::fs::remove_dir_all(&directory).expect("clean up");
    }

    #[test]
    fn the_bash_hook_is_written_beside_the_powershell_one() {
        let directory = std::env::temp_dir().join(format!("winter-bash-hook-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&directory);

        let path = write_named(&directory, "shell-integration.sh", BASH).expect("write");
        assert_eq!(path, directory.join("shell-integration.sh"));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), BASH);

        std::fs::write(&path, "old").expect("replace");
        write_named(&directory, "shell-integration.sh", BASH).expect("rewrite");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), BASH);

        std::fs::remove_dir_all(&directory).expect("clean up");
    }

    #[cfg(windows)]
    #[test]
    fn a_wsl_profile_is_started_through_the_bash_hook() {
        let command = PtyCommand::new("wsl.exe").args(["-d", "Fedora"]);

        let hooked = attach_wsl(command, Some(Path::new(r"C:\cache\winter\shell-integration.sh")), None);

        let arguments = arguments(hooked);
        assert_eq!(&arguments[..2], &["-d", "Fedora"]);
        assert_eq!(&arguments[2..5], &["-e", "sh", "-c"]);
        assert!(
            arguments[5].contains("--init-file '/mnt/c/cache/winter/shell-integration.sh'"),
            "{}",
            arguments[5]
        );
    }

    #[test]
    fn a_wsl_command_of_its_own_is_left_alone() {
        for args in [
            vec!["-d", "Fedora", "-e", "vim"],
            vec!["--shutdown"],
            vec!["-d", "Fedora", "uname"],
            vec!["-d", "Fedora", "--"],
        ] {
            let command = PtyCommand::new("wsl.exe").args(args.clone());
            assert_eq!(
                attach_wsl(command.clone(), Some(Path::new("hook.sh")), None),
                command,
                "{args:?}"
            );
        }
    }

    #[test]
    fn a_program_that_is_not_wsl_gets_no_bash_hook() {
        let command = PtyCommand::new("bash").args(["-l"]);
        assert_eq!(attach_wsl(command.clone(), Some(Path::new("hook.sh")), None), command);
    }

    #[test]
    fn the_launch_script_picks_the_users_shell() {
        let launch = wsl_launch(Some("/mnt/c/cache/winter/shell-integration.sh"), None);

        assert!(launch.contains("getent passwd"));
        assert!(launch.contains("  bash) "));
        assert!(launch.contains(
            "exec \"$winter_shell\" -l -c \"exec '$winter_shell' --init-file '/mnt/c/cache/winter/shell-integration.sh'\""
        ));
        assert!(launch.ends_with("exec \"$winter_shell\" -l"));
        assert!(!launch.contains("ZDOTDIR"), "a bash hook does not name zsh");
        assert!(!launch.contains("{{"), "accounting braces must not reach the shell");
    }

    #[test]
    fn a_zsh_launch_points_zdotdir_at_the_wrappers() {
        let launch = wsl_launch(None, Some("/mnt/c/cache/winter/zsh"));

        assert!(launch.contains("  zsh) "));
        assert!(launch.contains("ZDOTDIR='/mnt/c/cache/winter/zsh'"));
        assert!(launch.contains("export WINTER_USER_ZDOTDIR"));
        assert!(launch.ends_with("exec \"$winter_shell\" -l"));
        assert!(!launch.contains("--init-file"), "zsh gets no init file");
    }

    #[test]
    fn a_quote_in_the_hook_path_does_not_end_the_quoting() {
        let launch = wsl_launch(Some("/mnt/c/it's here/hook.sh"), None);

        assert!(launch.contains(r"--init-file '/mnt/c/it'\''s here/hook.sh'"));
    }

    #[test]
    fn the_zsh_wrappers_are_written() {
        let directory = std::env::temp_dir().join(format!("winter-zsh-hooks-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&directory);

        for (name, text) in ZSH_FILES {
            let path = write_named(&directory, name, text).expect("write");
            assert_eq!(std::fs::read_to_string(&path).expect("read"), text, "{name}");
        }

        assert!(
            std::fs::read_to_string(directory.join(".zshrc"))
                .expect("read")
                .contains("precmd_functions")
        );

        std::fs::remove_dir_all(&directory).expect("clean up");
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_path_becomes_the_distros_mount_path() {
        let path = Path::new(r"C:\Users\T\AppData\Local\winter\shell-integration.sh");

        assert_eq!(
            wsl_path(path).as_deref(),
            Some("/mnt/c/Users/T/AppData/Local/winter/shell-integration.sh")
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_path_without_a_drive_is_not_a_mount_path() {
        assert_eq!(wsl_path(Path::new(r"\\server\share\hook.sh")), None);
    }
}
