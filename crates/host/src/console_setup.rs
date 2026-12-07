//! `SetUpConsole` — the settings pipeline a new console runs before its buffers
//! exist.
//!
//! Ported from `host/srvinit.cpp`. The precedence is upstream's: the registry
//! and a shortcut first, the client's `STARTUPINFO` next, and the command line
//! last, each overriding what came before.
//!
//! The registry and the shortcut are the host's providers. This module keeps
//! the order they are consulted in and the rules that layer over them, with the
//! answers arriving through [`SettingsSource`].

use crate::console_arguments::ConsoleArguments;
use crate::registry::ConsoleSettings;
use crate::settings::Settings;

/// What `GetSettingsFromLink` found in the client's shortcut.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinkSettings {
    /// The settings the shortcut carries.
    pub settings: ConsoleSettings,
    /// The title the shortcut names, if it names one.
    pub title: Option<String>,
}

/// The registry's and the shortcut's answers.
///
/// Upstream reaches both through `Registry` and
/// `SystemConfigurationProvider`; taking them as a source keeps this module
/// portable and lets a caller supply its own store.
pub trait SettingsSource {
    /// `Registry::LoadGlobalsFromRegistry`, the values under the console's own
    /// key.
    fn globals(&mut self) -> ConsoleSettings;

    /// `Registry::LoadDefaultFromRegistry`, the values a new console starts
    /// from.
    fn defaults(&mut self) -> ConsoleSettings;

    /// `SystemConfigurationProvider::GetSettingsFromLink`.
    ///
    /// `startup_flags` is handed over because a shortcut is only looked for when
    /// `STARTF_TITLEISLINKNAME` is set; a source that does not care may ignore
    /// it.
    fn link(&mut self, title: &str, startup_flags: u32) -> Option<LinkSettings>;

    /// `Registry::LoadFromRegistry(title)`, the per-title values.
    fn for_title(&mut self, title: &str) -> ConsoleSettings;
}

/// `SetUpConsole`'s settings half. A shortcut may replace `title`.
///
/// Creating the buffers, the renderer and the input thread that follow is the
/// host's, and lands with them.
pub fn set_up_console_settings(
    settings: &mut Settings,
    startup: &Settings,
    launch: &ConsoleArguments,
    on_desktop: bool,
    in_conpty_mode: bool,
    source: &mut dyn SettingsSource,
    title: &mut String,
) {
    // 4b. Desktop defaults come first, because they are better than the
    // constructor's OneCore values.
    if on_desktop {
        settings.apply_desktop_specific_defaults();
    }

    if !in_conpty_mode {
        // 3. The registry's globals, then its defaults.
        settings.apply_registry(&source.globals());
        settings.apply_registry(&source.defaults());

        // A shortcut is only looked for when the process was started with
        // STARTF_TITLEISLINKNAME, so the flags go on before the lookup.
        settings.set_startup_flags(startup.startup_flags());

        settings.set_startup_title_is_link_name(false);
        if let Some(link) = source.link(title, startup.startup_flags()) {
            settings.apply_registry(&link.settings);
            if let Some(link_title) = link.title {
                *title = link_title;
            }
            settings.set_startup_title_is_link_name(true);
        }

        // 2. Without a shortcut, the key is looked up by title.
        if !settings.startup_title_is_link_name() {
            settings.apply_registry(&source.for_title(title));
        }
    } else {
        // microsoft/terminal#1965: a pty client gets VT processing whatever the
        // user's registry says, so no registry values are loaded at all.
        settings.set_virt_term_level(1);

        // The shortcut is still opened, for its title only; everything else it
        // carries is discarded.
        if let Some(link) = source.link(title, startup.startup_flags())
            && let Some(link_title) = link.title
        {
            *title = link_title;
        }
    }

    // 1. The client's startup information, then
    // 0. the command line, which overrides everything.
    settings.apply_startup_info(startup);
    settings.apply_command_line_size(i32::from(launch.width()), i32::from(launch.height()), in_conpty_mode);

    settings.validate();

    // Keep the chosen face name: the renderer compares it on the way out.
    if settings.is_face_name_set() {
        let face_name = settings.face_name().to_string();
        settings.set_launch_face_name(&face_name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use utils::Size;

    fn launch(arguments: &str) -> ConsoleArguments {
        let mut arguments = ConsoleArguments::new(arguments, 0, 0);
        assert_eq!(arguments.parse_commandline(), types::HResult::S_OK);
        arguments
    }

    #[derive(Default)]
    struct RecordingSource {
        calls: Vec<String>,
        globals: ConsoleSettings,
        defaults: ConsoleSettings,
        link: Option<LinkSettings>,
        by_title: ConsoleSettings,
    }

    impl SettingsSource for RecordingSource {
        fn globals(&mut self) -> ConsoleSettings {
            self.calls.push("globals".to_string());
            self.globals.clone()
        }

        fn defaults(&mut self) -> ConsoleSettings {
            self.calls.push("defaults".to_string());
            self.defaults.clone()
        }

        fn link(&mut self, title: &str, _: u32) -> Option<LinkSettings> {
            self.calls.push(format!("link:{title}"));
            self.link.clone()
        }

        fn for_title(&mut self, title: &str) -> ConsoleSettings {
            self.calls.push(format!("title:{title}"));
            self.by_title.clone()
        }
    }

    #[test]
    fn the_registry_layers_under_the_startup_information() {
        let mut settings = Settings::new();
        let mut source = RecordingSource {
            globals: ConsoleSettings {
                insert_mode: Some(false),
                ..ConsoleSettings::default()
            },
            defaults: ConsoleSettings {
                quick_edit: Some(false),
                ..ConsoleSettings::default()
            },
            ..RecordingSource::default()
        };
        let mut title = "Console".to_string();

        set_up_console_settings(
            &mut settings,
            &Settings::new(),
            &launch(""),
            false,
            false,
            &mut source,
            &mut title,
        );

        assert!(!settings.insert_mode(), "the globals are applied");
        assert!(!settings.quick_edit(), "the defaults are applied");
        assert_eq!(
            source.calls,
            vec![
                "globals".to_string(),
                "defaults".to_string(),
                "link:Console".to_string(),
                "title:Console".to_string()
            ]
        );
    }

    #[test]
    fn a_shortcut_replaces_the_title_and_stops_the_title_lookup() {
        let mut settings = Settings::new();
        let mut source = RecordingSource {
            link: Some(LinkSettings {
                settings: ConsoleSettings::default(),
                title: Some("Link Title".to_string()),
            }),
            ..RecordingSource::default()
        };
        let mut title = "Console".to_string();

        set_up_console_settings(
            &mut settings,
            &Settings::new(),
            &launch(""),
            false,
            false,
            &mut source,
            &mut title,
        );

        assert_eq!(title, "Link Title");
        assert!(settings.startup_title_is_link_name());
        assert!(
            !source.calls.iter().any(|call| call.starts_with("title:")),
            "the title lookup is skipped when the shortcut named it"
        );
    }

    #[test]
    fn a_pty_skips_the_registry_and_defaults_to_vt() {
        let mut settings = Settings::new();
        let mut source = RecordingSource {
            globals: ConsoleSettings {
                insert_mode: Some(false),
                ..ConsoleSettings::default()
            },
            link: Some(LinkSettings {
                settings: ConsoleSettings {
                    quick_edit: Some(false),
                    ..ConsoleSettings::default()
                },
                title: None,
            }),
            ..RecordingSource::default()
        };
        let mut title = "Console".to_string();

        set_up_console_settings(
            &mut settings,
            &Settings::new(),
            &launch(""),
            true,
            true,
            &mut source,
            &mut title,
        );

        assert_eq!(settings.virt_term_level(), 1);
        assert!(settings.insert_mode(), "no registry value is loaded");
        assert!(settings.quick_edit(), "the shortcut's settings are discarded");
        assert_eq!(source.calls, vec!["link:Console".to_string()]);
    }

    #[test]
    fn the_startup_information_overrides_the_registry() {
        let mut settings = Settings::new();
        let mut startup = Settings::new();
        startup.set_startup_flags(crate::settings::STARTF_USECOUNTCHARS);
        startup.set_screen_buffer_size(Size::new(40, 10));
        let mut source = RecordingSource {
            globals: ConsoleSettings {
                screen_buffer_size: Some(Size::new(200, 100)),
                window_size: Some(Size::new(40, 10)),
                ..ConsoleSettings::default()
            },
            ..RecordingSource::default()
        };
        let mut title = "Console".to_string();

        set_up_console_settings(
            &mut settings,
            &startup,
            &launch(""),
            false,
            false,
            &mut source,
            &mut title,
        );

        assert_eq!(settings.screen_buffer_size(), Size::new(40, 10));
        assert_eq!(settings.window_size(), Size::new(40, 10));
    }

    #[test]
    fn the_command_line_size_overrides_everything() {
        let mut settings = Settings::new();
        let mut source = RecordingSource::default();
        let mut title = "Console".to_string();

        set_up_console_settings(
            &mut settings,
            &Settings::new(),
            &launch("conhost --width 100 --height 30"),
            false,
            false,
            &mut source,
            &mut title,
        );

        assert_eq!(settings.screen_buffer_size(), Size::new(100, 30));
        assert_eq!(settings.window_size(), Size::new(100, 30));
    }

    #[test]
    fn the_desktop_defaults_are_applied_on_a_desktop() {
        let mut settings = Settings::new();
        let mut source = RecordingSource::default();
        let mut title = "Console".to_string();

        set_up_console_settings(
            &mut settings,
            &Settings::new(),
            &launch(""),
            true,
            false,
            &mut source,
            &mut title,
        );

        assert_eq!(settings.screen_buffer_size(), Size::new(120, 9001));
        assert_eq!(settings.window_size(), Size::new(120, 30));
    }

    #[test]
    fn a_chosen_face_name_is_kept_for_the_renderer() {
        let mut settings = Settings::new();
        let mut source = RecordingSource {
            globals: ConsoleSettings {
                face_name: Some("Consolas".to_string()),
                ..ConsoleSettings::default()
            },
            ..RecordingSource::default()
        };
        let mut title = "Console".to_string();

        set_up_console_settings(
            &mut settings,
            &Settings::new(),
            &launch(""),
            false,
            false,
            &mut source,
            &mut title,
        );

        assert_eq!(settings.launch_face_name(), "Consolas");
    }

    #[test]
    fn the_pty_size_outranks_the_clients_startup_information() {
        // A pty client that names no size leaves its startup information at the
        // client's own default window. The console must be the size the pty was
        // created with instead, because the host paints its first frame at the
        // window size before any resize can reach the terminal.
        let mut startup = Settings::new();
        startup.set_screen_buffer_size(Size::new(120, 30));
        startup.set_window_size(Size::new(120, 30));

        let mut launch = launch("");
        launch.set_size(80, 24);

        let mut settings = Settings::new();
        let mut title = "Console".to_string();
        set_up_console_settings(
            &mut settings,
            &startup,
            &launch,
            false,
            true,
            &mut RecordingSource::default(),
            &mut title,
        );

        assert_eq!(settings.window_size(), Size::new(80, 24));
        assert_eq!(settings.screen_buffer_size(), Size::new(80, 24));
    }
}
