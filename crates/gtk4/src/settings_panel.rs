//! The GTK settings panel: native controls over the shared settings draft.
//!
//! The model is `winter::config::Draft`, shared with the WinUI editor and the
//! other shells, so every editor writes the same document (ADR 030, ADR 049).
//! The window holds defaults, extension registries, profiles, keybindings,
//! schemes, themes and a live TOML preview; Save validates and writes the
//! draft through `settings::save`, Revert reloads the file, and closing
//! discards unsaved edits.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;

use winter::config::{BindingDraft, Draft, ProfileDraft, SchemeDraft, ThemeDraft};

use super::Shell;

/// The GTK settings panel, kept by the shell while the window exists.
#[derive(Clone)]
pub(crate) struct SettingsPanel {
    inner: Rc<Inner>,
}

struct Inner {
    window: gtk::Window,
    state: RefCell<State>,
    /// True while widgets are being populated, so their signals do not read
    /// programmatic changes back into the draft.
    syncing: Cell<bool>,
    widgets: Widgets,
}

struct State {
    draft: Draft,
    /// The settings in force when the draft was last synced, so dirtiness and
    /// conflicts are comparisons rather than flags (ADR 028).
    document: settings::Settings,
    conflict: bool,
}

struct Widgets {
    file_status: gtk::Label,
    font_size: gtk::SpinButton,
    registries: gtk::TextView,
    default_profile: gtk::DropDown,
    default_scheme: gtk::DropDown,
    theme: gtk::DropDown,
    profiles_list: gtk::Box,
    keybindings_list: gtk::Box,
    schemes_list: gtk::Box,
    themes_list: gtk::Box,
    binding_error: gtk::Label,
    scheme_errors: gtk::Label,
    theme_errors: gtk::Label,
    preview: gtk::TextView,
    preview_scroll: gtk::ScrolledWindow,
    preview_note: gtk::Label,
    conflict_label: gtk::Label,
    dirty_label: gtk::Label,
    status: gtk::Label,
    save: gtk::Button,
    revert: gtk::Button,
}

/// Shows the settings panel, raising the open one instead of stacking a second.
pub(crate) fn show_settings(shell: &Rc<RefCell<Shell>>, parent: &gtk::ApplicationWindow) {
    let existing = shell.borrow().settings_window.clone();
    if let Some(panel) = existing {
        panel.window().present();
        return;
    }
    let panel = SettingsPanel::open(shell, parent);
    shell.borrow_mut().settings_window = Some(panel);
}

impl SettingsPanel {
    pub(crate) fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    /// Builds the window and its controls, then fills them from the shell's
    /// current settings.
    pub(crate) fn open(shell: &Rc<RefCell<Shell>>, parent: &gtk::ApplicationWindow) -> Self {
        let mut builder = gtk::Window::builder()
            .title("Winter Settings")
            .transient_for(parent)
            .default_width(720)
            .default_height(680);
        if let Some(application) = parent.application() {
            builder = builder.application(&application);
        }
        let window = builder.build();

        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.set_margin_top(12);
        root.set_margin_bottom(12);
        root.set_margin_start(12);
        root.set_margin_end(12);

        let file_status = gtk::Label::new(None);
        file_status.set_xalign(0.0);
        file_status.set_wrap(true);
        file_status.add_css_class("dim-label");

        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_margin_top(4);
        content.set_margin_bottom(4);
        content.set_margin_start(4);
        content.set_margin_end(4);
        content.append(&file_status);

        content.append(&heading("Defaults"));
        let font_size = gtk::SpinButton::with_range(4.0, 100.0, 0.5);
        font_size.set_digits(2);
        font_size.set_numeric(true);
        font_size.set_width_chars(6);
        content.append(&row_box((
            label("Font size"),
            font_size.clone().upcast::<gtk::Widget>(),
        )));

        let default_profile = gtk::DropDown::from_strings(&[] as &[&str]);
        let default_scheme = gtk::DropDown::from_strings(&[] as &[&str]);
        let theme = gtk::DropDown::from_strings(&[] as &[&str]);
        default_profile.set_hexpand(true);
        default_scheme.set_hexpand(true);
        theme.set_hexpand(true);
        content.append(&row_box((
            label("Default profile"),
            default_profile.clone().upcast::<gtk::Widget>(),
        )));
        content.append(&row_box((
            label("Scheme"),
            default_scheme.clone().upcast::<gtk::Widget>(),
        )));
        content.append(&row_box((label("Theme"), theme.clone().upcast::<gtk::Widget>())));

        content.append(&heading("Registries"));
        content.append(&note(
            "Extension registries, one URL per line. Leave empty for the built-in registry; `off` disables them.",
        ));
        let registries = gtk::TextView::new();
        registries.set_wrap_mode(gtk::WrapMode::WordChar);
        registries.set_left_margin(8);
        registries.set_right_margin(8);
        registries.set_top_margin(8);
        registries.set_bottom_margin(8);
        let registries_scroll = gtk::ScrolledWindow::builder()
            .child(&registries)
            .height_request(90)
            .has_frame(true)
            .build();
        content.append(&registries_scroll);

        content.append(&heading("Profiles"));
        content.append(&note("Arguments are split on spaces; quote an argument in the file."));
        let profiles_list = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.append(&profiles_list);

        content.append(&heading("Keybindings"));
        content.append(&note("A chord is [ctrl+][alt+][shift+]<key>."));
        let keybindings_list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.append(&keybindings_list);
        let binding_error = warning_label();
        content.append(&binding_error);

        content.append(&heading("Schemes"));
        content.append(&note(
            "A colour is #RGB, #RRGGBB or rgb:r/g/b. An empty field keeps the built-in colour.",
        ));
        let schemes_list = gtk::Box::new(gtk::Orientation::Vertical, 10);
        content.append(&schemes_list);
        let scheme_errors = warning_label();
        content.append(&scheme_errors);

        content.append(&heading("Themes"));
        content.append(&note(
            "A theme paints the tab row and its tabs. An empty field keeps the shell's colour.",
        ));
        let themes_list = gtk::Box::new(gtk::Orientation::Vertical, 10);
        content.append(&themes_list);
        let theme_errors = warning_label();
        content.append(&theme_errors);

        content.append(&heading("Preview"));
        let preview = gtk::TextView::new();
        preview.set_editable(false);
        preview.set_cursor_visible(false);
        preview.set_monospace(true);
        preview.set_wrap_mode(gtk::WrapMode::WordChar);
        preview.set_left_margin(8);
        preview.set_right_margin(8);
        preview.set_top_margin(8);
        preview.set_bottom_margin(8);
        let preview_scroll = gtk::ScrolledWindow::builder()
            .child(&preview)
            .height_request(180)
            .has_frame(true)
            .build();
        content.append(&preview_scroll);
        let preview_note = warning_label();
        preview_note.set_text("The document cannot be written while a value does not parse.");
        preview_note.set_visible(false);
        content.append(&preview_note);

        let conflict_label = warning_label();
        conflict_label.set_text("The file changed on disk. Save overwrites it; Revert loads it.");
        conflict_label.set_visible(false);
        content.append(&conflict_label);

        let dirty_label = gtk::Label::new(Some("Unsaved changes are discarded when this window closes."));
        dirty_label.set_xalign(0.0);
        dirty_label.set_wrap(true);
        dirty_label.add_css_class("dim-label");
        dirty_label.set_visible(false);
        content.append(&dirty_label);

        let scroll = gtk::ScrolledWindow::builder()
            .child(&content)
            .vexpand(true)
            .has_frame(true)
            .build();
        root.append(&scroll);

        let status = gtk::Label::new(None);
        status.set_xalign(0.0);
        status.set_wrap(true);
        status.add_css_class("dim-label");
        status.set_visible(false);

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.set_halign(gtk::Align::End);
        let close = gtk::Button::with_label("Close");
        let revert = gtk::Button::with_label("Revert");
        let save = gtk::Button::with_label("Save");
        save.add_css_class("suggested-action");
        buttons.append(&close);
        buttons.append(&revert);
        buttons.append(&save);
        root.append(&status);
        root.append(&buttons);
        window.set_child(Some(&root));

        let (draft, document) = {
            let shell = shell.borrow();
            let document = shell.document.clone();
            (Draft::from_settings(&document), document)
        };
        let panel = Self {
            inner: Rc::new(Inner {
                window,
                state: RefCell::new(State {
                    draft,
                    document,
                    conflict: false,
                }),
                syncing: Cell::new(false),
                widgets: Widgets {
                    file_status,
                    font_size,
                    registries,
                    default_profile,
                    default_scheme,
                    theme,
                    profiles_list,
                    keybindings_list,
                    schemes_list,
                    themes_list,
                    binding_error,
                    scheme_errors,
                    theme_errors,
                    preview,
                    preview_scroll,
                    preview_note,
                    conflict_label,
                    dirty_label,
                    status,
                    save,
                    revert,
                },
            }),
        };

        panel.wire_defaults();
        panel.sync_from(&shell.borrow());

        {
            let panel = panel.clone();
            let shell = Rc::clone(shell);
            let button = panel.inner.widgets.save.clone();
            button.connect_clicked(move |_| {
                let document = {
                    let state = panel.inner.state.borrow();
                    state.draft.document(&state.document)
                };
                let Some(document) = document else {
                    panel.set_status("The document cannot be written while a value does not parse.", true);
                    return;
                };
                let result = {
                    let mut shell = shell.borrow_mut();
                    shell.save_document(&document)
                };
                match result {
                    Ok(()) => panel.set_status("Saved.", false),
                    Err(error) => panel.set_status(&error, true),
                }
            });
        }
        {
            let panel = panel.clone();
            let shell = Rc::clone(shell);
            let button = panel.inner.widgets.revert.clone();
            button.connect_clicked(move |_| {
                let error = {
                    let mut shell = shell.borrow_mut();
                    shell.reload_settings();
                    shell.settings_error.clone()
                };
                match error {
                    Some(error) => panel.set_status(&error, true),
                    None => panel.set_status("Reverted to the file on disk.", false),
                }
            });
        }
        {
            let window = panel.inner.window.clone();
            close.connect_clicked(move |_| window.close());
        }
        {
            let window = panel.inner.window.clone();
            let keys = gtk::EventControllerKey::new();
            keys.connect_key_pressed(move |_controller, key, _code, _state| {
                if key == gtk::gdk::Key::Escape {
                    window.close();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            panel.inner.window.add_controller(keys);
        }
        {
            let cleared = Rc::clone(shell);
            panel.inner.window.connect_close_request(move |_window| {
                if let Ok(mut shell) = cleared.try_borrow_mut() {
                    shell.settings_window = None;
                }
                glib::Propagation::Proceed
            });
        }

        panel.inner.window.present();
        panel
    }

    /// Populates the persistent controls, without waking their callbacks.
    fn wire_defaults(&self) {
        let panel = self.clone();
        self.inner.widgets.font_size.connect_value_changed(move |spin| {
            if panel.inner.syncing.get() {
                return;
            }
            let size = spin.value().clamp(4.0, 100.0) as f32;
            {
                let mut state = panel.inner.state.borrow_mut();
                state.draft.font_size = size;
            }
            panel.refresh_derived();
        });

        let panel = self.clone();
        let buffer = self.inner.widgets.registries.buffer();
        buffer.connect_changed(move |buffer| {
            if panel.inner.syncing.get() {
                return;
            }
            let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true).to_string();
            {
                let mut state = panel.inner.state.borrow_mut();
                state.draft.registries = text;
            }
            panel.refresh_derived();
        });

        let panel = self.clone();
        self.inner
            .widgets
            .default_profile
            .connect_selected_notify(move |dropdown| {
                if panel.inner.syncing.get() {
                    return;
                }
                let selected = dropdown.selected() as usize;
                let mut state = panel.inner.state.borrow_mut();
                state.draft.default_profile = state.draft.profiles.get(selected).map(|profile| profile.name.clone());
                drop(state);
                panel.refresh_derived();
            });

        let panel = self.clone();
        self.inner
            .widgets
            .default_scheme
            .connect_selected_notify(move |dropdown| {
                if panel.inner.syncing.get() {
                    return;
                }
                let selected = dropdown.selected() as usize;
                let mut state = panel.inner.state.borrow_mut();
                state.draft.default_scheme = selected
                    .checked_sub(1)
                    .and_then(|index| state.draft.schemes.get(index).map(|scheme| scheme.name.clone()));
                drop(state);
                panel.refresh_derived();
            });

        let panel = self.clone();
        self.inner.widgets.theme.connect_selected_notify(move |dropdown| {
            if panel.inner.syncing.get() {
                return;
            }
            let selected = dropdown.selected() as usize;
            let mut state = panel.inner.state.borrow_mut();
            state.draft.theme = selected
                .checked_sub(1)
                .and_then(|index| state.draft.themes.get(index).map(|theme| theme.name.clone()));
            drop(state);
            panel.refresh_derived();
        });
    }

    /// Runs `f` with widget signals suppressed.
    fn without_callbacks(&self, f: impl FnOnce()) {
        let previous = self.inner.syncing.replace(true);
        f();
        self.inner.syncing.set(previous);
    }

    /// Replaces the draft from the settings in force after a save or reload.
    pub(crate) fn sync_from(&self, shell: &Shell) {
        let status = status_text(shell);
        let document = shell.document.clone();
        let draft = Draft::from_settings(&document);
        let font_size = draft.font_size;
        let registries_text = draft.registries.clone();

        self.without_callbacks(|| {
            {
                let mut state = self.inner.state.borrow_mut();
                state.draft = draft;
                state.document = document;
                state.conflict = false;
            }
            let widgets = &self.inner.widgets;
            widgets.file_status.set_text(&status);
            widgets.font_size.set_value(f64::from(font_size));
            widgets.registries.buffer().set_text(&registries_text);
            self.rebuild_profiles();
            self.rebuild_keybindings();
            self.rebuild_schemes();
            self.rebuild_themes();
        });
        self.refresh_derived();
    }

    /// Refreshes the file report without replacing the draft.
    pub(crate) fn refresh_status(&self, shell: &Shell) {
        self.inner.widgets.file_status.set_text(&status_text(shell));
    }

    pub(crate) fn is_dirty(&self) -> bool {
        let state = self.inner.state.borrow();
        state.draft.differs_from(&state.document)
    }

    pub(crate) fn set_conflict(&self) {
        self.inner.state.borrow_mut().conflict = true;
        self.refresh_derived();
    }

    fn set_status(&self, message: &str, error: bool) {
        let label = &self.inner.widgets.status;
        label.set_text(message);
        label.set_visible(!message.is_empty());
        label.remove_css_class("dim-label");
        label.remove_css_class("error");
        label.add_css_class(if error { "error" } else { "dim-label" });
    }

    /// Updates validation, the preview, the notices and the Save/Revert state.
    fn refresh_derived(&self) {
        let (valid, dirty, preview, invalid_bindings, scheme_errors, theme_errors, conflict) = {
            let state = self.inner.state.borrow();
            let document = state.draft.document(&state.document);
            let valid = document.is_some();
            let preview = document.map(|document| settings::to_toml(&document));
            let invalid_bindings: Vec<String> = state
                .draft
                .keybindings
                .iter()
                .filter(|binding| binding.to_binding().is_none())
                .map(|binding| binding.keys.clone())
                .collect();
            (
                valid,
                state.draft.differs_from(&state.document),
                preview,
                invalid_bindings,
                state.draft.scheme_errors(),
                state.draft.theme_errors(),
                state.conflict,
            )
        };

        let widgets = &self.inner.widgets;
        match preview {
            Some(text) => {
                widgets.preview.buffer().set_text(&text);
                widgets.preview_scroll.set_visible(true);
                widgets.preview_note.set_visible(false);
            }
            None => {
                widgets.preview_scroll.set_visible(false);
                widgets.preview_note.set_visible(true);
            }
        }
        if invalid_bindings.is_empty() {
            widgets.binding_error.set_visible(false);
        } else {
            widgets
                .binding_error
                .set_text(&format!("These chords do not parse: {}", invalid_bindings.join(", ")));
            widgets.binding_error.set_visible(true);
        }
        set_error_list(&widgets.scheme_errors, &scheme_errors);
        set_error_list(&widgets.theme_errors, &theme_errors);
        widgets.conflict_label.set_visible(conflict);
        widgets.dirty_label.set_visible(dirty);
        widgets.save.set_sensitive(dirty && valid);
        widgets.revert.set_sensitive(dirty);

        self.refresh_choices();
    }

    /// Refreshes the three default-dropdown models from the draft's names.
    fn refresh_choices(&self) {
        let (profiles, profile_index, schemes, scheme_index, themes, theme_index) = {
            let state = self.inner.state.borrow();
            let profiles: Vec<String> = state
                .draft
                .profiles
                .iter()
                .map(|profile| profile.name.clone())
                .collect();
            let profile_index = profile_position(&profiles, state.draft.default_profile.as_deref());

            let mut schemes = vec!["built-in".to_string()];
            schemes.extend(state.draft.schemes.iter().map(|scheme| scheme.name.clone()));
            let scheme_names: Vec<String> = state.draft.schemes.iter().map(|scheme| scheme.name.clone()).collect();
            let scheme_index = named_position(&scheme_names, state.draft.default_scheme.as_deref());

            let mut themes = vec!["shell".to_string()];
            themes.extend(state.draft.themes.iter().map(|theme| theme.name.clone()));
            let theme_names: Vec<String> = state.draft.themes.iter().map(|theme| theme.name.clone()).collect();
            let theme_index = named_position(&theme_names, state.draft.theme.as_deref());
            (profiles, profile_index, schemes, scheme_index, themes, theme_index)
        };

        self.without_callbacks(|| {
            set_dropdown_items(&self.inner.widgets.default_profile, &profiles, profile_index);
            set_dropdown_items(&self.inner.widgets.default_scheme, &schemes, scheme_index);
            set_dropdown_items(&self.inner.widgets.theme, &themes, theme_index);
        });
    }

    fn rebuild_profiles(&self) {
        clear_children(&self.inner.widgets.profiles_list);
        let rows: Vec<(String, String, String, String)> = {
            let state = self.inner.state.borrow();
            state
                .draft
                .profiles
                .iter()
                .map(|profile| {
                    (
                        profile.name.clone(),
                        profile.command.clone(),
                        profile.args.clone(),
                        profile.title.clone(),
                    )
                })
                .collect()
        };
        for (index, (name, command, args, title)) in rows.into_iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
            row.append(&field_row("Name", &name, self, move |panel, text| {
                let mut state = panel.inner.state.borrow_mut();
                if let Some(profile) = state.draft.profiles.get_mut(index) {
                    profile.name = text.to_string();
                }
            }));
            row.append(&field_row("Command", &command, self, move |panel, text| {
                let mut state = panel.inner.state.borrow_mut();
                if let Some(profile) = state.draft.profiles.get_mut(index) {
                    profile.command = text.to_string();
                }
            }));
            row.append(&field_row("Arguments", &args, self, move |panel, text| {
                let mut state = panel.inner.state.borrow_mut();
                if let Some(profile) = state.draft.profiles.get_mut(index) {
                    profile.args = text.to_string();
                }
            }));
            row.append(&field_row("Title", &title, self, move |panel, text| {
                let mut state = panel.inner.state.borrow_mut();
                if let Some(profile) = state.draft.profiles.get_mut(index) {
                    profile.title = text.to_string();
                }
            }));
            let panel = self.clone();
            let remove = gtk::Button::with_label("Remove");
            remove.set_halign(gtk::Align::Start);
            remove.connect_clicked(move |_| {
                {
                    let mut state = panel.inner.state.borrow_mut();
                    if index < state.draft.profiles.len() {
                        state.draft.profiles.remove(index);
                    }
                }
                panel.rebuild_profiles();
                panel.refresh_derived();
            });
            row.append(&remove);
            self.inner.widgets.profiles_list.append(&separator());
            self.inner.widgets.profiles_list.append(&row);
        }
        let panel = self.clone();
        let add = gtk::Button::with_label("Add profile");
        add.set_halign(gtk::Align::Start);
        add.connect_clicked(move |_| {
            {
                let mut state = panel.inner.state.borrow_mut();
                let mut profile = ProfileDraft::from_profile(&settings::Profile::default());
                profile.name = format!("profile {}", state.draft.profiles.len() + 1);
                state.draft.profiles.push(profile);
            }
            panel.rebuild_profiles();
            panel.refresh_derived();
        });
        self.inner.widgets.profiles_list.append(&add);
    }

    fn rebuild_keybindings(&self) {
        clear_children(&self.inner.widgets.keybindings_list);
        let rows: Vec<(String, settings::Action)> = {
            let state = self.inner.state.borrow();
            state
                .draft
                .keybindings
                .iter()
                .map(|binding| (binding.keys.clone(), binding.action))
                .collect()
        };
        let actions: Vec<&str> = settings::Action::ALL.iter().map(|action| action.name()).collect();
        for (index, (keys, action)) in rows.into_iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let entry = gtk::Entry::new();
            entry.set_text(&keys);
            entry.set_placeholder_text(Some("ctrl+alt+t"));
            entry.set_width_chars(24);
            entry.set_hexpand(true);
            {
                let panel = self.clone();
                entry.connect_changed(move |entry| {
                    if panel.inner.syncing.get() {
                        return;
                    }
                    let text = entry.text().to_string();
                    {
                        let mut state = panel.inner.state.borrow_mut();
                        if let Some(binding) = state.draft.keybindings.get_mut(index) {
                            binding.keys = text;
                        }
                    }
                    panel.refresh_derived();
                });
            }
            let action_dropdown = gtk::DropDown::from_strings(&actions);
            action_dropdown.set_width_request(220);
            let selected = settings::Action::ALL
                .iter()
                .position(|candidate| *candidate == action)
                .unwrap_or(0) as u32;
            action_dropdown.set_selected(selected);
            {
                let panel = self.clone();
                action_dropdown.connect_selected_notify(move |dropdown| {
                    if panel.inner.syncing.get() {
                        return;
                    }
                    let Some(action) = settings::Action::ALL.get(dropdown.selected() as usize).copied() else {
                        return;
                    };
                    {
                        let mut state = panel.inner.state.borrow_mut();
                        if let Some(binding) = state.draft.keybindings.get_mut(index) {
                            binding.action = action;
                        }
                    }
                    panel.refresh_derived();
                });
            }
            let panel = self.clone();
            let remove = gtk::Button::with_label("Remove");
            remove.connect_clicked(move |_| {
                {
                    let mut state = panel.inner.state.borrow_mut();
                    if index < state.draft.keybindings.len() {
                        state.draft.keybindings.remove(index);
                    }
                }
                panel.rebuild_keybindings();
                panel.refresh_derived();
            });
            row.append(&entry);
            row.append(&action_dropdown);
            row.append(&remove);
            self.inner.widgets.keybindings_list.append(&row);
        }
        let panel = self.clone();
        let add = gtk::Button::with_label("Add binding");
        add.set_halign(gtk::Align::Start);
        add.connect_clicked(move |_| {
            {
                let mut state = panel.inner.state.borrow_mut();
                state.draft.keybindings.push(BindingDraft {
                    keys: String::new(),
                    action: settings::Action::NewTab,
                });
            }
            panel.rebuild_keybindings();
            panel.refresh_derived();
        });
        self.inner.widgets.keybindings_list.append(&add);
    }

    fn rebuild_schemes(&self) {
        clear_children(&self.inner.widgets.schemes_list);
        let rows: Vec<(String, Vec<String>)> = {
            let state = self.inner.state.borrow();
            state
                .draft
                .schemes
                .iter()
                .map(|scheme| (scheme.name.clone(), scheme.colours.clone()))
                .collect()
        };
        for (index, (name, colours)) in rows.into_iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
            row.append(&field_row("Name", &name, self, move |panel, text| {
                let mut state = panel.inner.state.borrow_mut();
                if let Some(scheme) = state.draft.schemes.get_mut(index) {
                    scheme.name = text.to_string();
                }
            }));
            for (slot, color) in settings::SchemeColor::ALL.iter().enumerate() {
                let text = colours.get(slot).map_or("", String::as_str);
                let swatch = swatch_label(text, "built-in");
                let entry = gtk::Entry::new();
                entry.set_text(text);
                entry.set_width_chars(24);
                entry.set_hexpand(true);
                {
                    let panel = self.clone();
                    let swatch = swatch.clone();
                    entry.connect_changed(move |entry| {
                        if panel.inner.syncing.get() {
                            return;
                        }
                        let text = entry.text().to_string();
                        set_swatch(&swatch, &text, "built-in");
                        {
                            let mut state = panel.inner.state.borrow_mut();
                            if let Some(colour) = state
                                .draft
                                .schemes
                                .get_mut(index)
                                .and_then(|scheme| scheme.colours.get_mut(slot))
                            {
                                *colour = text;
                            }
                        }
                        panel.refresh_derived();
                    });
                }
                row.append(&row_box((
                    label(color.name()),
                    entry.upcast::<gtk::Widget>(),
                    swatch.upcast::<gtk::Widget>(),
                )));
            }
            let panel = self.clone();
            let remove = gtk::Button::with_label("Remove scheme");
            remove.set_halign(gtk::Align::Start);
            remove.connect_clicked(move |_| {
                {
                    let mut state = panel.inner.state.borrow_mut();
                    if index < state.draft.schemes.len() {
                        state.draft.schemes.remove(index);
                    }
                }
                panel.rebuild_schemes();
                panel.refresh_derived();
            });
            row.append(&remove);
            self.inner.widgets.schemes_list.append(&separator());
            self.inner.widgets.schemes_list.append(&row);
        }
        let panel = self.clone();
        let add = gtk::Button::with_label("Add scheme");
        add.set_halign(gtk::Align::Start);
        add.connect_clicked(move |_| {
            {
                let mut state = panel.inner.state.borrow_mut();
                let name = format!("scheme {}", state.draft.schemes.len() + 1);
                state.draft.schemes.push(SchemeDraft::new(name));
            }
            panel.rebuild_schemes();
            panel.refresh_derived();
        });
        self.inner.widgets.schemes_list.append(&add);
    }

    fn rebuild_themes(&self) {
        clear_children(&self.inner.widgets.themes_list);
        let rows: Vec<ThemeRow> = {
            let state = self.inner.state.borrow();
            state
                .draft
                .themes
                .iter()
                .map(|theme| ThemeRow {
                    name: theme.name.clone(),
                    tab_row_background: theme.tab_row_background.clone(),
                    tab_row_unfocused: theme.tab_row_unfocused.clone(),
                    tab_background: theme.tab_background.clone(),
                    tab_unfocused: theme.tab_unfocused.clone(),
                })
                .collect()
        };
        for (index, theme) in rows.into_iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
            row.append(&field_row("Name", &theme.name, self, move |panel, text| {
                let mut state = panel.inner.state.borrow_mut();
                if let Some(theme) = state.draft.themes.get_mut(index) {
                    theme.name = text.to_string();
                }
            }));
            let fields = [
                ("Tab row", ThemeField::TabRow, &theme.tab_row_background),
                (
                    "Tab row, unfocused",
                    ThemeField::TabRowUnfocused,
                    &theme.tab_row_unfocused,
                ),
                ("Tab", ThemeField::Tab, &theme.tab_background),
                ("Tab, unfocused", ThemeField::TabUnfocused, &theme.tab_unfocused),
            ];
            for (title, field, text) in fields {
                let swatch = swatch_label(text, "shell");
                let entry = gtk::Entry::new();
                entry.set_text(text);
                entry.set_width_chars(24);
                entry.set_hexpand(true);
                {
                    let panel = self.clone();
                    let swatch = swatch.clone();
                    entry.connect_changed(move |entry| {
                        if panel.inner.syncing.get() {
                            return;
                        }
                        let text = entry.text().to_string();
                        set_swatch(&swatch, &text, "shell");
                        {
                            let mut state = panel.inner.state.borrow_mut();
                            if let Some(theme) = state.draft.themes.get_mut(index) {
                                set_theme_field(theme, field, text);
                            }
                        }
                        panel.refresh_derived();
                    });
                }
                row.append(&row_box((
                    label(title),
                    entry.upcast::<gtk::Widget>(),
                    swatch.upcast::<gtk::Widget>(),
                )));
            }
            let panel = self.clone();
            let remove = gtk::Button::with_label("Remove theme");
            remove.set_halign(gtk::Align::Start);
            remove.connect_clicked(move |_| {
                {
                    let mut state = panel.inner.state.borrow_mut();
                    if index < state.draft.themes.len() {
                        state.draft.themes.remove(index);
                    }
                }
                panel.rebuild_themes();
                panel.refresh_derived();
            });
            row.append(&remove);
            self.inner.widgets.themes_list.append(&separator());
            self.inner.widgets.themes_list.append(&row);
        }
        let panel = self.clone();
        let add = gtk::Button::with_label("Add theme");
        add.set_halign(gtk::Align::Start);
        add.connect_clicked(move |_| {
            {
                let mut state = panel.inner.state.borrow_mut();
                let name = format!("theme {}", state.draft.themes.len() + 1);
                state.draft.themes.push(ThemeDraft::new(name));
            }
            panel.rebuild_themes();
            panel.refresh_derived();
        });
        self.inner.widgets.themes_list.append(&add);
    }
}

struct ThemeRow {
    name: String,
    tab_row_background: String,
    tab_row_unfocused: String,
    tab_background: String,
    tab_unfocused: String,
}

#[derive(Clone, Copy)]
enum ThemeField {
    TabRow,
    TabRowUnfocused,
    Tab,
    TabUnfocused,
}

fn set_theme_field(theme: &mut ThemeDraft, field: ThemeField, text: String) {
    match field {
        ThemeField::TabRow => theme.tab_row_background = text,
        ThemeField::TabRowUnfocused => theme.tab_row_unfocused = text,
        ThemeField::Tab => theme.tab_background = text,
        ThemeField::TabUnfocused => theme.tab_unfocused = text,
    }
}

fn field_row(
    title: &str,
    value: &str,
    panel: &SettingsPanel,
    update: impl Fn(&SettingsPanel, &str) + 'static,
) -> gtk::Box {
    let entry = gtk::Entry::new();
    entry.set_text(value);
    entry.set_hexpand(true);
    {
        let panel = panel.clone();
        entry.connect_changed(move |entry| {
            if panel.inner.syncing.get() {
                return;
            }
            let text = entry.text().to_string();
            update(&panel, &text);
            panel.refresh_derived();
        });
    }
    row_box((label(title), entry.upcast::<gtk::Widget>()))
}

fn heading(text: &str) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_markup(&format!("<b>{}</b>", glib::markup_escape_text(text)));
    label.set_xalign(0.0);
    label.set_margin_top(8);
    label
}

fn note(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.add_css_class("dim-label");
    label
}

fn label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_size_request(150, -1);
    label
}

fn warning_label() -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.add_css_class("error");
    label.set_visible(false);
    label
}

fn row_box(children: impl IntoRowChildren) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    children.append_to(&row);
    row
}

trait IntoRowChildren {
    fn append_to(self, row: &gtk::Box);
}

impl IntoRowChildren for (gtk::Label, gtk::Widget) {
    fn append_to(self, row: &gtk::Box) {
        row.append(&self.0);
        row.append(&self.1);
    }
}

impl IntoRowChildren for (gtk::Label, gtk::Widget, gtk::Widget) {
    fn append_to(self, row: &gtk::Box) {
        row.append(&self.0);
        row.append(&self.1);
        row.append(&self.2);
    }
}

fn separator() -> gtk::Separator {
    gtk::Separator::new(gtk::Orientation::Horizontal)
}

fn clear_children(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn set_dropdown_items(dropdown: &gtk::DropDown, items: &[String], selected: u32) {
    let references: Vec<&str> = items.iter().map(String::as_str).collect();
    let model = gtk::StringList::new(&references);
    dropdown.set_model(Some(&model));
    let selected = if selected == gtk::INVALID_LIST_POSITION || selected as usize >= items.len() {
        gtk::INVALID_LIST_POSITION
    } else {
        selected
    };
    dropdown.set_selected(selected);
}

fn set_error_list(label: &gtk::Label, errors: &[String]) {
    if errors.is_empty() {
        label.set_visible(false);
    } else {
        label.set_text(&errors.join("\n"));
        label.set_visible(true);
    }
}

fn swatch_label(text: &str, empty: &str) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_width_chars(8);
    label.set_xalign(0.0);
    set_swatch(&label, text, empty);
    label
}

fn set_swatch(label: &gtk::Label, text: &str, empty: &str) {
    match settings::Color::parse(text) {
        Ok(color) => {
            let color = color.text_color();
            label.set_markup(&format!(
                "<span foreground=\"#{:02x}{:02x}{:02x}\">██</span>",
                color.get_r(),
                color.get_g(),
                color.get_b()
            ));
        }
        Err(_) if text.trim().is_empty() => {
            label.set_markup(&format!(
                "<span alpha=\"60%\">{}</span>",
                glib::markup_escape_text(empty)
            ));
        }
        Err(_) => label.set_text(""),
    }
}

fn status_text(shell: &Shell) -> String {
    winter::config::status_text(
        shell.settings_path(),
        shell.migrated_from(),
        shell.settings_error(),
        shell.warnings(),
    )
}

/// The dropdown position for a profile name, or no selection.
fn profile_position(names: &[String], name: Option<&str>) -> u32 {
    name.and_then(|name| names.iter().position(|candidate| candidate == name))
        .map_or(gtk::INVALID_LIST_POSITION, |index| index as u32)
}

/// The dropdown position for a named scheme or theme.
///
/// Index 0 is the built-in choice; a missing name falls back to it.
fn named_position(names: &[String], name: Option<&str>) -> u32 {
    match name {
        None => 0,
        Some(name) => names
            .iter()
            .position(|candidate| candidate == name)
            .map_or(0, |index| (index + 1) as u32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_dropdown_has_no_built_in_row() {
        let names = ["one".to_string(), "two".to_string()];
        assert_eq!(profile_position(&names, Some("two")), 1);
        assert_eq!(profile_position(&names, None), gtk::INVALID_LIST_POSITION);
        assert_eq!(profile_position(&names, Some("missing")), gtk::INVALID_LIST_POSITION);
        assert_eq!(profile_position(&[], Some("one")), gtk::INVALID_LIST_POSITION);
    }

    #[test]
    fn a_scheme_or_theme_dropdown_counts_the_built_in_row() {
        let names = ["night".to_string(), "day".to_string()];
        assert_eq!(named_position(&names, None), 0);
        assert_eq!(named_position(&names, Some("night")), 1);
        assert_eq!(named_position(&names, Some("day")), 2);
        assert_eq!(named_position(&names, Some("missing")), 0);
    }

    #[test]
    fn the_editing_helpers_round_trip_a_theme_fill() {
        let mut theme = ThemeDraft::new("Mine".to_string());
        set_theme_field(&mut theme, ThemeField::TabRow, "#112233".to_string());
        set_theme_field(&mut theme, ThemeField::TabUnfocused, "".to_string());
        assert_eq!(theme.tab_row_background, "#112233");
        assert_eq!(theme.tab_unfocused, "");
        assert_eq!(theme.name, "Mine");
    }
}
