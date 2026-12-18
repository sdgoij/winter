//! What one terminal starts with, ported from `TerminalSettings.cpp`.
//!
//! Upstream's `TerminalSettings` is the resolved copy of every core and control
//! setting a profile names, inherited from the profile defaults and handed to
//! the connection and the control when a tab opens. This port resolves the
//! subset the shell consumes at that moment — the command, the tab's title and
//! the colour scheme — and leaves the rest of the file where the window reads it
//! (ADR 036).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use server::pty::PtyCommand;
use settings::Settings;

use crate::shell_integration;

/// The command, title and colours a new terminal starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSettings {
    /// The shell the connection runs.
    pub command: PtyCommand,
    /// The title the tab shows until the program sets one with OSC 0/2.
    pub title: String,
    /// The scheme the pane's palette starts from.
    pub scheme: Option<settings::Scheme>,
}

impl TerminalSettings {
    /// Resolves the default profile's terminal.
    pub fn resolve(settings: &Settings) -> Self {
        Self::for_profile(settings, settings.profile())
    }

    /// Starts the terminal in `directory`, when the active pane named one that
    /// still exists.
    ///
    /// A program reports its directory with ConEmu's OSC 9;9 (ADR 108). A
    /// missing directory is ignored: a process started in one fails to spawn,
    /// and the app's own directory is the working fallback. A WSL shell reports
    /// a Linux path the host cannot check, so it becomes `wsl.exe --cd` instead
    /// of the process's own working directory (ADR 109).
    pub fn starting_in(mut self, directory: Option<&str>) -> Self {
        let Some(directory) = directory.filter(|directory| !directory.is_empty()) else {
            return self;
        };
        if shell_integration::is_wsl_program(&self.command) {
            self.command = wsl_starting_in(self.command.clone(), directory);
        } else if Path::new(directory).is_dir() {
            self.command = self.command.clone().current_dir(directory);
        }
        self
    }

    /// Resolves one profile's terminal.
    ///
    /// The tab is titled by the profile's `title` when it names one, else by the
    /// profile's `name`, which is what a shell's profile has always been called.
    /// A command that starts a WSL distribution without a name uses the
    /// distribution's, and a terminal with no profile at all is titled after the
    /// program (ADR 107). A PowerShell profile is also given the
    /// shell-integration hook (ADR 060), and a plain WSL profile the bash or
    /// zsh hook (ADRs 109, 110).
    pub fn for_profile(settings: &Settings, profile: Option<&settings::Profile>) -> Self {
        Self::with_scripts(
            settings,
            profile,
            shell_integration::Hooks {
                powershell: shell_integration::installed().as_deref(),
                bash: shell_integration::installed_for_bash().as_deref(),
                zsh: shell_integration::installed_for_zsh().as_deref(),
            },
        )
    }

    /// Resolves one profile's terminal with the PowerShell hook's location
    /// given and no WSL hook, which is what the shell tests use.
    #[cfg(test)]
    fn with_script(settings: &Settings, profile: Option<&settings::Profile>, script: Option<&Path>) -> Self {
        Self::with_scripts(
            settings,
            profile,
            shell_integration::Hooks {
                powershell: script,
                ..Default::default()
            },
        )
    }

    /// Resolves one profile's terminal with the hooks' locations given.
    ///
    /// Each path is where that hook lives, or `None` to leave the matching
    /// shell alone. Tests pass paths of their own so they never touch the
    /// user's cache directory.
    fn with_scripts(
        settings: &Settings,
        profile: Option<&settings::Profile>,
        hooks: shell_integration::Hooks<'_>,
    ) -> Self {
        // The width policy is process-wide: the console host and the renderer
        // must agree on a cell's columns, so set it before either shapes a cell.
        types::codepoint_width::set_ambiguous_is_wide(settings.compatibility.ambiguous_width);

        let template = profile.cloned().unwrap_or_default();
        let command = PtyCommand::new(&template.command).args(template.args.iter().cloned());
        let command = shell_integration::attach(command, hooks.powershell);
        let command = shell_integration::attach_wsl(command, hooks.bash, hooks.zsh);
        let command = without_build_environment(command);
        let title = profile.map_or_else(|| command_title(&command), |profile| profile_title(profile, &command));

        Self {
            command,
            title,
            scheme: settings.scheme().cloned(),
        }
    }
}

/// The directory a dropped file or folder names.
///
/// A folder is its own directory; a file's parent is, so a drop opens the shell
/// where the user pointed (ADR 115).
#[must_use]
pub fn dropped_directory(path: &Path) -> PathBuf {
    if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf())
    }
}

/// The tab title for a command: its program's name without the extension.
fn command_title(command: &PtyCommand) -> String {
    shell_integration::program_stem(command.program())
        .unwrap_or("shell")
        .to_string()
}

/// The title a profile gives its tab, or the program's when it names none.
fn profile_title(profile: &settings::Profile, command: &PtyCommand) -> String {
    profile
        .title
        .clone()
        .filter(|title| !title.is_empty())
        .or_else(|| (!profile.name.is_empty()).then_some(profile.name.clone()))
        .or_else(|| wsl_distribution(command))
        .unwrap_or_else(|| command_title(command))
}

/// The WSL distribution a command starts, when it names one.
///
/// The generated WSL profiles carry the distribution as their name already;
/// this is for a profile a person wrote by hand, whose command is
/// `wsl.exe -d <name>`.
fn wsl_distribution(command: &PtyCommand) -> Option<String> {
    if !shell_integration::is_wsl_program(command) {
        return None;
    }

    let mut arguments = command.arguments();
    while let Some(argument) = arguments.next() {
        let argument = argument.to_string_lossy();
        if argument == "-d" || argument == "--distribution" {
            return arguments.next().map(|name| name.to_string_lossy().into_owned());
        }
        if let Some(name) = argument.strip_prefix("--distribution=") {
            return Some(name.to_string());
        }
    }
    None
}

/// Returns `command` with WSL's `--cd` set to `directory`, before any command
/// the launch starts.
///
/// `--cd` is how a distribution changes directory: setting the Windows process's
/// own directory would name a path on the wrong side of the boundary (ADR 109).
fn wsl_starting_in(command: PtyCommand, directory: &str) -> PtyCommand {
    let arguments: Vec<OsString> = command.arguments().map(std::ffi::OsStr::to_os_string).collect();
    let end = arguments
        .iter()
        .position(|argument| matches!(argument.to_str(), Some("-e" | "--exec" | "--")))
        .unwrap_or(arguments.len());

    let mut rebuilt = Vec::with_capacity(arguments.len() + 2);
    let mut index = 0;
    while index < end {
        let text = arguments[index].to_string_lossy();
        if text == "--cd" {
            index += 2;
            continue;
        }
        if text.starts_with("--cd=") {
            index += 1;
            continue;
        }
        rebuilt.push(arguments[index].clone());
        index += 1;
    }
    rebuilt.push(OsString::from("--cd"));
    rebuilt.push(OsString::from(directory));
    rebuilt.extend(arguments[end..].iter().cloned());

    command.with_arguments(rebuilt)
}

/// Removes the build-tool variables this process inherited from `cargo run`.
///
/// A shell started from a development build must not inherit the toolchain that
/// launched Winter: `RUSTUP_TOOLCHAIN` overrides the project's own
/// `rust-toolchain.toml` in every build the user starts from the terminal.
fn without_build_environment(mut command: PtyCommand) -> PtyCommand {
    const REMOVED: &[&str] = &[
        "RUSTUP_TOOLCHAIN",
        "RUSTUP_TOOLCHAIN_SOURCE",
        "CARGO",
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
        "CARGO_CRATE_NAME",
        "CARGO_BIN_NAME",
        "CARGO_PRIMARY_PACKAGE",
        "CARGO_MAKEFLAGS",
        "OUT_DIR",
        "RUST_RECURSION_COUNT",
    ];
    for key in REMOVED {
        command = command.env_remove(*key);
    }
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("CARGO_PKG_")
            || name.starts_with("CARGO_CFG_")
            || name.starts_with("CARGO_FEATURE_")
            || name.starts_with("CARGO_BIN_EXE_")
        {
            command = command.env_remove(key);
        }
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(toml: &str) -> Settings {
        settings::parse(toml).expect("settings")
    }

    #[test]
    fn a_terminal_does_not_inherit_the_build_environment() {
        let resolved = TerminalSettings::resolve(&Settings::default());
        let removed: Vec<&std::ffi::OsStr> = resolved.command.removed_environment().collect();

        assert!(removed.contains(&std::ffi::OsStr::new("RUSTUP_TOOLCHAIN")));
        assert!(removed.contains(&std::ffi::OsStr::new("CARGO_MANIFEST_DIR")));
    }

    #[test]
    fn a_wsl_tab_keeps_the_build_environment_removed() {
        let settings =
            settings("[[profiles]]\nname = \"Fedora\"\ncommand = \"wsl.exe\"\nargs = [\"-d\", \"Fedora\"]\n");
        let resolved = TerminalSettings::with_scripts(
            &settings,
            settings.profile(),
            shell_integration::Hooks {
                bash: Some(hook_path()),
                ..Default::default()
            },
        )
        .starting_in(Some("/tmp"));

        let removed: Vec<&std::ffi::OsStr> = resolved.command.removed_environment().collect();
        assert!(removed.contains(&std::ffi::OsStr::new("RUSTUP_TOOLCHAIN")));
    }

    #[test]
    fn a_dropped_path_names_its_own_or_its_parents_directory() {
        let root = std::env::temp_dir().join(format!("winter-drop-{}", std::process::id()));
        let folder = root.join("folder");
        std::fs::create_dir_all(&folder).expect("folder");
        let file = folder.join("file.txt");
        std::fs::write(&file, b"x").expect("file");

        assert_eq!(dropped_directory(&folder), folder);
        assert_eq!(dropped_directory(&file), folder);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_default_profile_resolves_its_command_and_title() {
        let settings = settings(
            r##"
                [[profiles]]
                name = "only"
                command = "zsh"
                args = ["-l"]
            "##,
        );
        let resolved = TerminalSettings::resolve(&settings);

        assert_eq!(resolved.command.program(), "zsh");
        assert_eq!(resolved.title, "only");
        assert_eq!(resolved.scheme, None);
    }

    #[test]
    fn a_profile_title_wins_over_its_name() {
        let settings = settings(
            r##"
                [[profiles]]
                name = "only"
                command = "pwsh.exe"
                title = "Shell"
            "##,
        );
        assert_eq!(
            TerminalSettings::with_script(&settings, settings.profile(), None).title,
            "Shell"
        );
    }

    #[test]
    fn a_powershell_profile_is_resolved_with_the_shell_hook() {
        let settings = settings("[[profiles]]\nname = \"only\"\ncommand = \"pwsh.exe\"\n");
        let resolved = TerminalSettings::with_script(&settings, settings.profile(), Some(Path::new("hook.ps1")));

        let arguments: Vec<&std::ffi::OsStr> = resolved.command.arguments().collect();
        assert!(arguments.contains(&std::ffi::OsStr::new("-NoExit")));
        assert!(arguments.contains(&std::ffi::OsStr::new("-File")));
        assert_eq!(arguments.last(), Some(&std::ffi::OsStr::new("hook.ps1")));
    }

    #[test]
    fn the_scheme_is_resolved_with_the_settings() {
        let settings = settings(
            r##"
                default_scheme = "night"

                [[profiles]]
                name = "only"
                command = "sh"

                [[schemes]]
                name = "night"
                background = "#101010"
            "##,
        );
        let resolved = TerminalSettings::resolve(&settings);
        assert_eq!(resolved.scheme.map(|scheme| scheme.name), Some("night".to_string()));
    }

    #[test]
    fn a_named_profile_is_resolved_by_name() {
        let settings = settings(
            r##"
                [[profiles]]
                name = "one"
                command = "one.exe"

                [[profiles]]
                name = "two"
                command = "two.exe"
            "##,
        );
        let resolved = TerminalSettings::for_profile(&settings, settings.profile_named("two"));
        assert_eq!(resolved.command.program(), "two.exe");
        assert_eq!(resolved.title, "two");
    }

    #[test]
    fn a_program_without_a_name_is_still_titled() {
        let profile = settings::Profile {
            name: String::new(),
            command: "sh".to_string(),
            ..settings::Profile::default()
        };
        let resolved = TerminalSettings::with_script(&Settings::default(), Some(&profile), None);
        assert_eq!(resolved.title, "sh");
    }

    fn wsl_profile(command: &str, args: &[&str]) -> settings::Profile {
        settings::Profile {
            name: String::new(),
            command: command.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            title: None,
        }
    }

    #[test]
    fn a_wsl_profile_without_a_name_is_titled_by_its_distribution() {
        let profile = wsl_profile("wsl.exe", &["-d", "FedoraLinux-45"]);
        let resolved = TerminalSettings::with_script(&Settings::default(), Some(&profile), None);
        assert_eq!(resolved.title, "FedoraLinux-45");
    }

    #[test]
    fn a_long_distribution_option_names_the_tab_too() {
        let profile = wsl_profile("C:\\WINDOWS\\system32\\wsl.exe", &["--distribution=Debian"]);
        let resolved = TerminalSettings::with_script(&Settings::default(), Some(&profile), None);
        assert_eq!(resolved.title, "Debian");
    }

    #[test]
    fn a_windows_program_path_is_titled_by_its_name() {
        let profile = settings::Profile {
            name: String::new(),
            command: "C:\\WINDOWS\\system32\\cmd.exe".to_string(),
            ..settings::Profile::default()
        };
        let resolved = TerminalSettings::with_script(&Settings::default(), Some(&profile), None);
        assert_eq!(resolved.title, "cmd");
    }

    #[test]
    fn a_wsl_profile_with_a_name_keeps_the_name() {
        let profile = settings::Profile {
            name: "Fedora".to_string(),
            ..wsl_profile("wsl.exe", &["-d", "FedoraLinux-45"])
        };
        let resolved = TerminalSettings::with_script(&Settings::default(), Some(&profile), None);
        assert_eq!(resolved.title, "Fedora");
    }

    #[test]
    fn a_new_tab_starts_in_the_directory_the_active_one_named() {
        let settings = settings("[[profiles]]\nname = \"only\"\ncommand = \"sh\"\n");
        let directory = env!("CARGO_MANIFEST_DIR");

        let resolved = TerminalSettings::resolve(&settings).starting_in(Some(directory));

        assert_eq!(resolved.command.working_directory(), Some(Path::new(directory)));
    }

    #[test]
    fn a_missing_directory_leaves_the_command_in_place() {
        let settings = settings("[[profiles]]\nname = \"only\"\ncommand = \"sh\"\n");

        for directory in [Some("Z:\\definitely\\not\\here"), None] {
            let resolved = TerminalSettings::resolve(&settings).starting_in(directory);
            assert_eq!(resolved.command.working_directory(), None, "{directory:?}");
        }
    }

    /// A hook path this platform can hand to a WSL launch.
    fn hook_path() -> &'static Path {
        #[cfg(windows)]
        {
            Path::new(r"C:\cache\winter\shell-integration.sh")
        }
        #[cfg(not(windows))]
        {
            Path::new("/mnt/c/cache/winter/shell-integration.sh")
        }
    }

    #[test]
    fn a_wsl_tab_starts_in_the_reported_linux_directory() {
        let settings =
            settings("[[profiles]]\nname = \"Fedora\"\ncommand = \"wsl.exe\"\nargs = [\"-d\", \"Fedora\"]\n");

        let resolved = TerminalSettings::with_scripts(
            &settings,
            settings.profile(),
            shell_integration::Hooks {
                bash: Some(hook_path()),
                ..Default::default()
            },
        )
        .starting_in(Some("/tmp"));

        let arguments: Vec<String> = resolved
            .command
            .arguments()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert_eq!(&arguments[..4], &["-d", "Fedora", "--cd", "/tmp"]);
        assert_eq!(&arguments[4..7], &["-e", "sh", "-c"]);
        assert_eq!(resolved.command.working_directory(), None, "wsl.exe resolves the path");
    }

    #[test]
    fn a_profiles_own_wsl_directory_is_replaced() {
        for arguments in [vec!["-d", "Fedora", "--cd", "~"], vec!["-d", "Fedora", "--cd=~"]] {
            let quoted: Vec<String> = arguments.iter().map(|argument| format!("\"{argument}\"")).collect();
            let settings = settings(&format!(
                "[[profiles]]\nname = \"Fedora\"\ncommand = \"wsl.exe\"\nargs = [{}]\n",
                quoted.join(", ")
            ));

            let resolved =
                TerminalSettings::with_script(&settings, settings.profile(), None).starting_in(Some("/home/t"));

            let arguments: Vec<String> = resolved
                .command
                .arguments()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect();
            assert_eq!(arguments, ["-d", "Fedora", "--cd", "/home/t"]);
        }
    }
}
