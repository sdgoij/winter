//! What one terminal starts with, ported from `TerminalSettings.cpp`.
//!
//! Upstream's `TerminalSettings` is the resolved copy of every core and control
//! setting a profile names, inherited from the profile defaults and handed to
//! the connection and the control when a tab opens. This port resolves the
//! subset the shell consumes at that moment — the command, the tab's title and
//! the colour scheme — and leaves the rest of the file where the window reads it
//! (ADR 036).

use std::path::Path;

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
    /// and the app's own directory is the working fallback.
    pub fn starting_in(mut self, directory: Option<&str>) -> Self {
        if let Some(directory) = directory.filter(|directory| Path::new(directory).is_dir()) {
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
    /// shell-integration hook (ADR 060).
    pub fn for_profile(settings: &Settings, profile: Option<&settings::Profile>) -> Self {
        Self::with_script(settings, profile, shell_integration::installed().as_deref())
    }

    /// Resolves one profile's terminal with the shell hook's location given.
    ///
    /// `script` is where the hook lives, or `None` to start the profile exactly
    /// as the file wrote it. Tests pass a path of their own so they never touch
    /// the user's cache directory.
    fn with_script(settings: &Settings, profile: Option<&settings::Profile>, script: Option<&Path>) -> Self {
        // The width policy is process-wide: the console host and the renderer
        // must agree on a cell's columns, so set it before either shapes a cell.
        types::codepoint_width::set_ambiguous_is_wide(settings.compatibility.ambiguous_width);

        let template = profile.cloned().unwrap_or_default();
        let command = PtyCommand::new(&template.command).args(template.args.iter().cloned());
        let command = shell_integration::attach(command, script);
        let title = profile.map_or_else(|| command_title(&command), |profile| profile_title(profile, &command));

        Self {
            command,
            title,
            scheme: settings.scheme().cloned(),
        }
    }
}

/// The tab title for a command: its program's name without the extension.
fn command_title(command: &PtyCommand) -> String {
    Path::new(command.program())
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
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
    let program = Path::new(command.program())
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)?;
    if !program.eq_ignore_ascii_case("wsl") {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(toml: &str) -> Settings {
        settings::parse(toml).expect("settings")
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
}
