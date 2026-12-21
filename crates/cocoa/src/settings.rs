//! The settings window: native AppKit controls over the shared draft.
//!
//! `config::Draft` is the model WinUI's dialog edits (ADR 049); this window
//! draws the same fields with AppKit labels, text fields and pop-up buttons, so
//! both shells save the same document and neither keeps a second schema UI.
//! Save writes through `settings::save` and reloads, Revert reads the file, and
//! a clean draft follows an external save while a dirty one reports a conflict
//! (ADR 028). ADR 116 records why the document editor of ADR 072 was replaced.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSBezelStyle, NSBezierPath, NSBorderType, NSButton, NSColor, NSControl,
    NSControlTextEditingDelegate, NSFont, NSLineBreakMode, NSPopUpButton, NSScrollView, NSTextDelegate, NSTextField,
    NSTextFieldDelegate, NSTextView, NSTextViewDelegate, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSArray, NSNotification, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use winter::config::{BindingDraft, Draft, ProfileDraft, SchemeDraft, ThemeDraft};

use super::shell::Shell;

const WIDTH: f64 = 820.0;
const HEIGHT: f64 = 700.0;
const MARGIN: f64 = 20.0;
/// The scroll view leaves this much below it for the message and buttons.
const BOTTOM: f64 = 74.0;
const ROW: f64 = 30.0;
const FIELD_H: f64 = 22.0;
const LABEL_W: f64 = 170.0;
const FIELD_X: f64 = 180.0;
const FIELD_W: f64 = 300.0;
const BUTTON_W: f64 = 110.0;
const BUTTON_H: f64 = 26.0;
const PREVIEW_H: f64 = 240.0;
const REGISTRIES_H: f64 = 80.0;

/// A single-line text field's tag.
const TAG_FONT: isize = 10;
const TAG_PROFILE_POPUP: isize = 11;
const TAG_SCHEME_POPUP: isize = 12;
const TAG_THEME_POPUP: isize = 13;
/// Profile rows: `base + index * stride + field`.
const TAG_PROFILE_BASE: isize = 1_000;
const PROFILE_STRIDE: isize = 8;
/// Binding rows: `base + index * stride + (0 keys, 1 action)`.
const TAG_BINDING_BASE: isize = 10_000;
const BINDING_STRIDE: isize = 4;
/// Scheme rows: `base + index * stride + (0 name, 1 + slot colour)`.
const TAG_SCHEME_BASE: isize = 20_000;
const SCHEME_STRIDE: isize = 32;
/// Theme rows: `base + index * stride + (0 name, 1 + slot fill)`.
const TAG_THEME_BASE: isize = 40_000;
const THEME_STRIDE: isize = 8;

/// One field of a profile row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProfileField {
    Name,
    Command,
    Args,
    Title,
}

impl ProfileField {
    const fn slot(self) -> isize {
        match self {
            Self::Name => 0,
            Self::Command => 1,
            Self::Args => 2,
            Self::Title => 3,
        }
    }

    const fn from_slot(slot: isize) -> Option<Self> {
        match slot {
            0 => Some(Self::Name),
            1 => Some(Self::Command),
            2 => Some(Self::Args),
            3 => Some(Self::Title),
            _ => None,
        }
    }
}

/// One fill of a theme row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThemeField {
    TabRow,
    TabRowUnfocused,
    Tab,
    TabUnfocused,
}

impl ThemeField {
    const fn slot(self) -> isize {
        match self {
            Self::TabRow => 1,
            Self::TabRowUnfocused => 2,
            Self::Tab => 3,
            Self::TabUnfocused => 4,
        }
    }

    const fn from_slot(slot: isize) -> Option<Self> {
        match slot {
            1 => Some(Self::TabRow),
            2 => Some(Self::TabRowUnfocused),
            3 => Some(Self::Tab),
            4 => Some(Self::TabUnfocused),
            _ => None,
        }
    }
}

fn profile_tag(index: usize, field: ProfileField) -> isize {
    TAG_PROFILE_BASE + index as isize * PROFILE_STRIDE + field.slot()
}

fn decode_profile_tag(tag: isize) -> Option<(usize, ProfileField)> {
    let offset = tag - TAG_PROFILE_BASE;
    if !(0..TAG_BINDING_BASE - TAG_PROFILE_BASE).contains(&offset) || offset % PROFILE_STRIDE >= 4 {
        return None;
    }
    Some((
        (offset / PROFILE_STRIDE) as usize,
        ProfileField::from_slot(offset % PROFILE_STRIDE)?,
    ))
}

fn binding_keys_tag(index: usize) -> isize {
    TAG_BINDING_BASE + index as isize * BINDING_STRIDE
}

fn binding_action_tag(index: usize) -> isize {
    binding_keys_tag(index) + 1
}

/// The binding row and whether the tag is its action pop-up.
fn decode_binding_tag(tag: isize) -> Option<(usize, bool)> {
    let offset = tag - TAG_BINDING_BASE;
    if !(0..TAG_SCHEME_BASE - TAG_BINDING_BASE).contains(&offset) || offset % BINDING_STRIDE >= 2 {
        return None;
    }
    Some(((offset / BINDING_STRIDE) as usize, offset % BINDING_STRIDE == 1))
}

fn scheme_name_tag(index: usize) -> isize {
    TAG_SCHEME_BASE + index as isize * SCHEME_STRIDE
}

fn scheme_colour_tag(index: usize, slot: usize) -> isize {
    scheme_name_tag(index) + 1 + slot as isize
}

/// The scheme row and its field: `0` is the name, `1 + slot` a colour.
fn decode_scheme_tag(tag: isize) -> Option<(usize, isize)> {
    let offset = tag - TAG_SCHEME_BASE;
    if !(0..TAG_THEME_BASE - TAG_SCHEME_BASE).contains(&offset) {
        return None;
    }
    Some(((offset / SCHEME_STRIDE) as usize, offset % SCHEME_STRIDE))
}

fn theme_name_tag(index: usize) -> isize {
    TAG_THEME_BASE + index as isize * THEME_STRIDE
}

fn theme_field_tag(index: usize, field: ThemeField) -> isize {
    theme_name_tag(index) + field.slot()
}

fn decode_theme_tag(tag: isize) -> Option<(usize, isize)> {
    let offset = tag - TAG_THEME_BASE;
    if offset < 0 || offset % THEME_STRIDE >= 5 {
        return None;
    }
    Some(((offset / THEME_STRIDE) as usize, offset % THEME_STRIDE))
}

/// Applies a text field's edit to the draft.
fn apply_text(draft: &mut Draft, tag: isize, text: String) {
    if let Some((index, field)) = decode_profile_tag(tag) {
        if let Some(profile) = draft.profiles.get_mut(index) {
            match field {
                ProfileField::Name => profile.name = text,
                ProfileField::Command => profile.command = text,
                ProfileField::Args => profile.args = text,
                ProfileField::Title => profile.title = text,
            }
        }
    } else if let Some((index, action)) = decode_binding_tag(tag) {
        if !action && let Some(binding) = draft.keybindings.get_mut(index) {
            binding.keys = text;
        }
    } else if let Some((index, offset)) = decode_scheme_tag(tag) {
        if let Some(scheme) = draft.schemes.get_mut(index) {
            if offset == 0 {
                scheme.name = text;
            } else if let Some(colour) = scheme.colours.get_mut((offset - 1) as usize) {
                *colour = text;
            }
        }
    } else if let Some((index, offset)) = decode_theme_tag(tag)
        && let Some(theme) = draft.themes.get_mut(index)
    {
        if offset == 0 {
            theme.name = text;
        } else {
            match ThemeField::from_slot(offset) {
                Some(ThemeField::TabRow) => theme.tab_row_background = text,
                Some(ThemeField::TabRowUnfocused) => theme.tab_row_unfocused = text,
                Some(ThemeField::Tab) => theme.tab_background = text,
                Some(ThemeField::TabUnfocused) => theme.tab_unfocused = text,
                None => {}
            }
        }
    }
}

/// Applies a pop-up button's selection to the draft.
fn apply_popup(draft: &mut Draft, tag: isize, index: isize) {
    if tag == TAG_PROFILE_POPUP {
        draft.default_profile = if index <= 0 {
            None
        } else {
            draft
                .profiles
                .get((index - 1) as usize)
                .map(|profile| profile.name.clone())
        };
    } else if tag == TAG_SCHEME_POPUP {
        draft.default_scheme = if index <= 0 {
            None
        } else {
            draft
                .schemes
                .get((index - 1) as usize)
                .map(|scheme| scheme.name.clone())
        };
    } else if tag == TAG_THEME_POPUP {
        draft.theme = if index <= 0 {
            None
        } else {
            draft.themes.get((index - 1) as usize).map(|theme| theme.name.clone())
        };
    } else if let Some((binding, is_action)) = decode_binding_tag(tag)
        && is_action
        && let Some(action) = settings::Action::ALL.get(index.max(0) as usize).copied()
        && let Some(binding) = draft.keybindings.get_mut(binding)
    {
        binding.action = action;
    }
}

fn add_profile(draft: &mut Draft) {
    let mut profile = ProfileDraft::from_profile(&settings::Profile::default());
    profile.name = format!("profile {}", draft.profiles.len() + 1);
    draft.profiles.push(profile);
}

fn add_binding(draft: &mut Draft) {
    draft.keybindings.push(BindingDraft {
        keys: String::new(),
        action: settings::Action::NewTab,
    });
}

fn add_scheme(draft: &mut Draft) {
    draft
        .schemes
        .push(SchemeDraft::new(format!("scheme {}", draft.schemes.len() + 1)));
}

fn add_theme(draft: &mut Draft) {
    draft
        .themes
        .push(ThemeDraft::new(format!("theme {}", draft.themes.len() + 1)));
}

fn remove<T>(items: &mut Vec<T>, index: usize) {
    if index < items.len() {
        items.remove(index);
    }
}

/// The chord rows that do not parse, as the window names them.
fn invalid_chords(draft: &Draft) -> Vec<&str> {
    draft
        .keybindings
        .iter()
        .filter(|binding| binding.to_binding().is_none())
        .map(|binding| binding.keys.as_str())
        .collect()
}

/// Why the draft cannot be written, or None when it can.
fn validation_error(draft: &Draft, font_error: bool) -> Option<String> {
    let mut problems = Vec::new();
    if font_error {
        problems.push("Font size must be a number between 4 and 100.".to_string());
    }
    let chords = invalid_chords(draft);
    if !chords.is_empty() {
        problems.push(format!("These chords do not parse: {}", chords.join(", ")));
    }
    problems.extend(draft.scheme_errors());
    problems.extend(draft.theme_errors());
    (!problems.is_empty()).then(|| problems.join("\n"))
}

/// The combo index for a profile name, or 0 for the automatic choice.
fn profile_selection(draft: &Draft) -> isize {
    draft
        .default_profile
        .as_deref()
        .and_then(|name| draft.profiles.iter().position(|profile| profile.name == name))
        .map_or(0, |index| index as isize + 1)
}

/// The combo index for a scheme: 0 is the built-in palette.
fn scheme_selection(draft: &Draft) -> isize {
    draft
        .default_scheme
        .as_deref()
        .and_then(|name| draft.schemes.iter().position(|scheme| scheme.name == name))
        .map_or(0, |index| index as isize + 1)
}

/// The combo index for a theme: 0 is the shell's colours.
fn theme_selection(draft: &Draft) -> isize {
    draft
        .theme
        .as_deref()
        .and_then(|name| draft.themes.iter().position(|theme| theme.name == name))
        .map_or(0, |index| index as isize + 1)
}

/// What an external settings reload does to the window's draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reload {
    /// The file did not change.
    Ignore,
    /// The draft was clean and is replaced by the new settings.
    Replace,
    /// The draft has edits; Save overwrites and Revert loads.
    Conflict,
}

fn reload_action(base: &settings::Settings, draft: &Draft, settings: &settings::Settings) -> Reload {
    if base == settings {
        Reload::Ignore
    } else if draft.differs_from(base) {
        Reload::Conflict
    } else {
        Reload::Replace
    }
}

/// The controls the window owns once it has been built.
struct Built {
    window: Retained<NSWindow>,
    form: Retained<FormView>,
    registries: Option<Retained<NSTextView>>,
    preview: Option<Retained<NSTextView>>,
    message: Retained<NSTextField>,
    save: Retained<NSButton>,
    revert: Retained<NSButton>,
}

/// The settings window's instance state.
pub struct Ivars {
    shell: Rc<RefCell<Shell>>,
    built: RefCell<Option<Built>>,
    draft: RefCell<Option<Draft>>,
    /// The settings the draft was built from, for conflict detection.
    base: RefCell<Option<settings::Settings>>,
    conflict: Cell<bool>,
    /// The font field holds text that is not a number in range.
    font_error: Cell<bool>,
    message: RefCell<String>,
}

/// The flipped document view the form's controls sit in.
pub struct FormIvars;

define_class!(
    // SAFETY: NSView has no subclassing requirements this view does not meet,
    // and the class is main-thread only, like every control it holds.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinterSettingsForm"]
    #[ivars = FormIvars]
    pub struct FormView;

    impl FormView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl FormView {
    fn new(frame: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(FormIvars);
        // SAFETY: NSView's designated initializer, on the main thread with an
        // allocated instance of this subclass.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

/// The window's background. AppKit paints the window behind the content view,
/// which `cacheDisplayInRect` does not include; drawing it here keeps the
/// controls legible in a capture and gives the form one surface.
pub struct BackdropIvars;

define_class!(
    // SAFETY: NSView has no subclassing requirements this view does not meet.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinterSettingsBackdrop"]
    #[ivars = BackdropIvars]
    pub struct BackdropView;

    impl BackdropView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            NSColor::windowBackgroundColor().setFill();
            NSBezierPath::fillRect(self.bounds());
        }
    }
);

impl BackdropView {
    fn new(frame: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(BackdropIvars);
        // SAFETY: NSView's designated initializer, on the main thread with an
        // allocated instance of this subclass.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class is main
    // thread only, which is where every control it owns must be touched.
    #[unsafe(super(objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinterSettingsWindow"]
    #[ivars = Ivars]
    pub struct SettingsWindow;

    impl SettingsWindow {
        #[unsafe(method(save:))]
        fn save(&self, _sender: Option<&AnyObject>) {
            self.save_draft();
        }

        #[unsafe(method(revert:))]
        fn revert(&self, _sender: Option<&AnyObject>) {
            self.revert_draft();
        }

        #[unsafe(method(closeWindow:))]
        fn close_window(&self, _sender: Option<&AnyObject>) {
            if let Some(built) = &*self.ivars().built.borrow() {
                built.window.orderOut(None);
            }
        }

        #[unsafe(method(popupChanged:))]
        fn popup_changed(&self, sender: Option<&AnyObject>) {
            let Some(popup) = sender.and_then(|sender| sender.downcast_ref::<NSPopUpButton>()) else {
                return;
            };
            let tag = popup.tag();
            let index = popup.indexOfSelectedItem();
            self.edit_quiet(|draft| apply_popup(draft, tag, index));
        }

        #[unsafe(method(addProfile:))]
        fn add_profile(&self, _sender: Option<&AnyObject>) {
            self.edit_rebuild(add_profile);
        }

        #[unsafe(method(removeProfile:))]
        fn remove_profile(&self, sender: Option<&AnyObject>) {
            if let Some(index) = sender_index(sender) {
                self.edit_rebuild(|draft| remove(&mut draft.profiles, index));
            }
        }

        #[unsafe(method(addBinding:))]
        fn add_binding(&self, _sender: Option<&AnyObject>) {
            self.edit_rebuild(add_binding);
        }

        #[unsafe(method(removeBinding:))]
        fn remove_binding(&self, sender: Option<&AnyObject>) {
            if let Some(index) = sender_index(sender) {
                self.edit_rebuild(|draft| remove(&mut draft.keybindings, index));
            }
        }

        #[unsafe(method(addScheme:))]
        fn add_scheme(&self, _sender: Option<&AnyObject>) {
            self.edit_rebuild(add_scheme);
        }

        #[unsafe(method(removeScheme:))]
        fn remove_scheme(&self, sender: Option<&AnyObject>) {
            if let Some(index) = sender_index(sender) {
                self.edit_rebuild(|draft| remove(&mut draft.schemes, index));
            }
        }

        #[unsafe(method(addTheme:))]
        fn add_theme(&self, _sender: Option<&AnyObject>) {
            self.edit_rebuild(add_theme);
        }

        #[unsafe(method(removeTheme:))]
        fn remove_theme(&self, sender: Option<&AnyObject>) {
            if let Some(index) = sender_index(sender) {
                self.edit_rebuild(|draft| remove(&mut draft.themes, index));
            }
        }
    }

    unsafe impl NSObjectProtocol for SettingsWindow {}

    unsafe impl NSControlTextEditingDelegate for SettingsWindow {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, notification: &NSNotification) {
            let Some(field) = notification
                .object()
                .and_then(|object| object.downcast::<NSTextField>().ok())
            else {
                return;
            };
            let tag = field.tag();
            let text = field.stringValue().to_string();
            if tag == TAG_FONT {
                match text.trim().parse::<f32>() {
                    Ok(size) if (4.0..=100.0).contains(&size) => {
                        self.ivars().font_error.set(false);
                        self.edit_quiet(|draft| draft.font_size = size);
                    }
                    _ => {
                        self.ivars().font_error.set(true);
                        self.refresh();
                    }
                }
                return;
            }
            self.edit_quiet(|draft| apply_text(draft, tag, text));
        }
    }

    unsafe impl NSTextFieldDelegate for SettingsWindow {}

    unsafe impl NSTextDelegate for SettingsWindow {
        #[unsafe(method(textDidChange:))]
        fn text_did_change(&self, notification: &NSNotification) {
            let Some(view) = notification.object().and_then(|object| object.downcast::<NSTextView>().ok()) else {
                return;
            };
            let is_registries = {
                let built = self.ivars().built.borrow();
                built
                    .as_ref()
                    .and_then(|built| built.registries.as_ref())
                    .is_some_and(|registries| std::ptr::eq(&**registries, &*view))
            };
            if !is_registries {
                return;
            }
            let text = view.string().to_string();
            self.edit_quiet(|draft| draft.registries = text);
        }
    }

    unsafe impl NSTextViewDelegate for SettingsWindow {}
);

impl SettingsWindow {
    /// Creates the window object; the controls appear on the first open.
    pub(crate) fn new(shell: Rc<RefCell<Shell>>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            shell,
            built: RefCell::new(None),
            draft: RefCell::new(None),
            base: RefCell::new(None),
            conflict: Cell::new(false),
            font_error: Cell::new(false),
            message: RefCell::new(String::new()),
        });
        // SAFETY: NSObject's designated initializer, on the main thread.
        unsafe { msg_send![super(this), init] }
    }

    /// Shows the window, building it and taking a fresh draft on the first call
    /// or after it has been closed.
    pub(crate) fn open(&self, mtm: MainThreadMarker) {
        if let Some(built) = &*self.ivars().built.borrow()
            && built.window.isVisible()
        {
            built.window.makeKeyAndOrderFront(None);
            return;
        }
        if self.ivars().built.borrow().is_none() {
            *self.ivars().built.borrow_mut() = Some(self.build(mtm));
        }
        self.ivars().message.borrow_mut().clear();
        self.load_draft();
        self.rebuild(mtm);
        self.refresh();
        if let Some(built) = &*self.ivars().built.borrow() {
            built.window.makeKeyAndOrderFront(None);
        }
    }

    /// Follows a settings reload the shell noticed outside this window.
    ///
    /// A clean draft is replaced by the file's settings; a dirty one is kept and
    /// the window reports that Save overwrites the file and Revert loads it.
    pub(crate) fn poll(&self, mtm: MainThreadMarker) {
        let visible = self
            .ivars()
            .built
            .borrow()
            .as_ref()
            .is_some_and(|built| built.window.isVisible());
        if !visible {
            return;
        }
        let settings = self.ivars().shell.borrow().settings().clone();
        let Some(base) = self.ivars().base.borrow().clone() else {
            return;
        };
        let action = if base == settings {
            Reload::Ignore
        } else if self.ivars().font_error.get() {
            Reload::Conflict
        } else {
            let draft = self.ivars().draft.borrow();
            draft
                .as_ref()
                .map_or(Reload::Replace, |draft| reload_action(&base, draft, &settings))
        };
        match action {
            Reload::Ignore => {}
            Reload::Conflict => {
                self.ivars().conflict.set(true);
                self.refresh();
            }
            Reload::Replace => {
                self.ivars().message.borrow_mut().clear();
                self.ivars().conflict.set(false);
                self.load_draft();
                self.rebuild(mtm);
                self.refresh();
            }
        }
    }

    /// Captures the settings window's content, for `WINTER_SCREENSHOT`.
    pub(crate) fn capture(&self, path: &Path) -> bool {
        let Some(built) = &*self.ivars().built.borrow() else {
            return false;
        };
        let Some(view) = built.window.contentView() else {
            return false;
        };
        super::capture_view(&view, path)
    }

    fn build(&self, mtm: MainThreadMarker) -> Built {
        // SAFETY: the window and its controls are created on the main thread,
        // which AppKit requires, and this object owns every one of them.
        unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, HEIGHT)),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setTitle(&NSString::from_str("Winter Settings"));
            window.setReleasedWhenClosed(false);
            window.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
            window.center();

            let content = window.contentView().expect("a window has a content view");
            let backdrop = BackdropView::new(content.bounds(), mtm);
            backdrop.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                    | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            content.addSubview(&backdrop);
            let scroll = NSScrollView::initWithFrame(
                NSScrollView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(MARGIN, BOTTOM),
                    NSSize::new(WIDTH - 2.0 * MARGIN, HEIGHT - BOTTOM - 16.0),
                ),
            );
            scroll.setHasVerticalScroller(true);
            scroll.setAutohidesScrollers(true);
            scroll.setBorderType(NSBorderType::BezelBorder);

            let form_width = scroll.contentSize().width;
            let form = FormView::new(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(form_width, 100.0)), mtm);
            scroll.setDocumentView(Some(&form));

            let message = wrapped_label("", MARGIN, 14.0, WIDTH - 2.0 * MARGIN - 340.0, 11.0, mtm);
            message.setFrameSize(NSSize::new(message.frame().size.width, 44.0));

            let save = button("Save", self, sel!(save:), mtm, 0);
            save.setFrame(NSRect::new(
                NSPoint::new(WIDTH - MARGIN - 90.0, 20.0),
                NSSize::new(90.0, 28.0),
            ));
            let revert = button("Revert", self, sel!(revert:), mtm, 0);
            revert.setFrame(NSRect::new(
                NSPoint::new(WIDTH - MARGIN - 190.0, 20.0),
                NSSize::new(90.0, 28.0),
            ));
            let close = button("Close", self, sel!(closeWindow:), mtm, 0);
            close.setFrame(NSRect::new(
                NSPoint::new(WIDTH - MARGIN - 290.0, 20.0),
                NSSize::new(90.0, 28.0),
            ));

            content.addSubview(&scroll);
            content.addSubview(&message);
            content.addSubview(&save);
            content.addSubview(&revert);
            content.addSubview(&close);

            Built {
                window,
                form,
                registries: None,
                preview: None,
                message,
                save,
                revert,
            }
        }
    }

    fn load_draft(&self) {
        let settings = self.ivars().shell.borrow().settings().clone();
        *self.ivars().base.borrow_mut() = Some(settings.clone());
        *self.ivars().draft.borrow_mut() = Some(Draft::from_settings(&settings));
        self.ivars().conflict.set(false);
        self.ivars().font_error.set(false);
    }

    fn save_draft(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        if self.ivars().font_error.get() {
            self.set_message("Font size must be a number between 4 and 100.");
            return;
        }
        let settings = self.ivars().shell.borrow().settings().clone();
        let document = {
            let draft = self.ivars().draft.borrow();
            let Some(draft) = draft.as_ref() else {
                return;
            };
            match draft.document(&settings) {
                Some(document) => document,
                None => {
                    let message =
                        validation_error(draft, false).unwrap_or_else(|| "The document is not valid.".to_string());
                    self.set_message(&message);
                    return;
                }
            }
        };
        // The borrow must end before `load_draft` reads the shell again.
        let saved = self.ivars().shell.borrow_mut().save_document(&document);
        match saved {
            Ok(()) => {
                self.ivars().message.borrow_mut().clear();
                self.load_draft();
                self.rebuild(mtm);
                self.set_message("Saved.");
            }
            Err(error) => self.set_message(&format!("Could not save: {error}")),
        }
        self.refresh();
    }

    fn revert_draft(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        self.ivars().shell.borrow_mut().reload_settings();
        self.load_draft();
        self.rebuild(mtm);
        self.set_message("Reverted to the file on disk.");
        self.refresh();
    }

    fn edit_quiet(&self, edit: impl FnOnce(&mut Draft)) {
        {
            let mut draft = self.ivars().draft.borrow_mut();
            let Some(draft) = draft.as_mut() else {
                return;
            };
            edit(draft);
        }
        self.ivars().message.borrow_mut().clear();
        self.refresh();
    }

    fn edit_rebuild(&self, edit: impl FnOnce(&mut Draft)) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        {
            let mut draft = self.ivars().draft.borrow_mut();
            let Some(draft) = draft.as_mut() else {
                return;
            };
            edit(draft);
        }
        self.ivars().message.borrow_mut().clear();
        self.rebuild(mtm);
        self.refresh();
    }

    fn set_message(&self, message: &str) {
        *self.ivars().message.borrow_mut() = message.to_string();
        if let Some(built) = &*self.ivars().built.borrow() {
            built.message.setStringValue(&NSString::from_str(message));
        }
    }

    fn refresh(&self) {
        let Some(built) = &*self.ivars().built.borrow() else {
            return;
        };
        let (dirty, valid, conflict, font_error, preview_text) = {
            let draft = self.ivars().draft.borrow();
            let shell = self.ivars().shell.borrow();
            let Some(draft) = draft.as_ref() else {
                return;
            };
            let font_error = self.ivars().font_error.get();
            (
                font_error || draft.differs_from(shell.settings()),
                !font_error && draft.document(shell.settings()).is_some(),
                self.ivars().conflict.get(),
                font_error,
                draft
                    .preview(shell.settings())
                    .unwrap_or_else(|| "The document cannot be written while a value does not parse.".to_string()),
            )
        };
        built.save.setEnabled(dirty && valid);
        built.revert.setEnabled(dirty);
        if let Some(preview) = &built.preview {
            preview.setString(&NSString::from_str(&preview_text));
        }
        let message = if font_error {
            "Font size must be a number between 4 and 100.".to_string()
        } else if conflict {
            "The file changed on disk. Save overwrites it; Revert loads it.".to_string()
        } else if !self.ivars().message.borrow().is_empty() {
            self.ivars().message.borrow().clone()
        } else if dirty {
            "Unsaved changes are discarded when this window closes.".to_string()
        } else {
            String::new()
        };
        built.message.setStringValue(&NSString::from_str(&message));
    }

    fn rebuild(&self, mtm: MainThreadMarker) {
        let Some(built) = &mut *self.ivars().built.borrow_mut() else {
            return;
        };
        for view in built.form.subviews().iter() {
            view.removeFromSuperview();
        }
        let shell = self.ivars().shell.borrow();
        let draft = self.ivars().draft.borrow();
        let width = built.form.frame().size.width;

        let status = winter::config::status_text(
            shell.settings_path(),
            shell.migrated_from(),
            shell.settings_error(),
            shell.warnings(),
        );
        let mut form = Form::new(Retained::clone(&built.form), self, mtm, width);
        let status = wrapped_label(&status, 0.0, form.y, width, 11.0, mtm);
        form.y += status.frame().size.height + 10.0;
        form.view.addSubview(&status);

        if let Some(draft) = draft.as_ref() {
            form.heading("Defaults");
            form.note("A new tab starts with these settings unless its profile names others.");
            let font = form.text_field(&format!("{}", draft.font_size), TAG_FONT, 90.0);
            form.row("Font size", &font);

            form.note(
                "Extension registries, one URL per line. Leave empty for the built-in registry; `off` disables them.",
            );
            let (registries_scroll, registries) = text_view(&draft.registries, width, REGISTRIES_H, true, self, mtm);
            form.add_sized(&registries_scroll, width, REGISTRIES_H);
            form.registries = Some(registries);

            let mut profiles = vec!["Automatic".to_string()];
            profiles.extend(draft.profiles.iter().map(|profile| profile.name.clone()));
            let popup = form.popup(&profiles, profile_selection(draft), TAG_PROFILE_POPUP, 260.0);
            form.row("Default profile", &popup);

            let mut schemes = vec!["built-in".to_string()];
            schemes.extend(draft.schemes.iter().map(|scheme| scheme.name.clone()));
            let popup = form.popup(&schemes, scheme_selection(draft), TAG_SCHEME_POPUP, 260.0);
            form.row("Scheme", &popup);

            let mut themes = vec!["shell".to_string()];
            themes.extend(draft.themes.iter().map(|theme| theme.name.clone()));
            let popup = form.popup(&themes, theme_selection(draft), TAG_THEME_POPUP, 260.0);
            form.row("Theme", &popup);

            form.heading("Profiles");
            form.note("Arguments are split on spaces; quote an argument in the file.");
            for (index, profile) in draft.profiles.iter().enumerate() {
                let name = form.text_field(&profile.name, profile_tag(index, ProfileField::Name), FIELD_W);
                form.row("Name", &name);
                let command = form.text_field(&profile.command, profile_tag(index, ProfileField::Command), FIELD_W);
                form.row("Command", &command);
                let args = form.text_field(&profile.args, profile_tag(index, ProfileField::Args), FIELD_W);
                form.row("Arguments", &args);
                let title = form.text_field(&profile.title, profile_tag(index, ProfileField::Title), FIELD_W);
                form.row("Title", &title);
                let remove = form.button("Remove profile", index as isize, sel!(removeProfile:));
                form.button_row(&remove);
            }
            let add = form.button("Add profile", 0, sel!(addProfile:));
            form.button_row(&add);

            form.heading("Keybindings");
            form.note("A chord is [ctrl+][alt+][shift+]<key>.");
            let actions: Vec<String> = settings::Action::ALL
                .iter()
                .map(|action| action.name().to_string())
                .collect();
            for (index, binding) in draft.keybindings.iter().enumerate() {
                let keys = form.text_field(&binding.keys, binding_keys_tag(index), 180.0);
                keys.setFrameOrigin(NSPoint::new(FIELD_X, form.y + 2.0));
                let selected = settings::Action::ALL
                    .iter()
                    .position(|action| *action == binding.action)
                    .map_or(0, |slot| slot as isize);
                let action = form.popup(&actions, selected, binding_action_tag(index), 200.0);
                action.setFrameOrigin(NSPoint::new(FIELD_X + 190.0, form.y + 2.0));
                let remove = form.button("Remove", index as isize, sel!(removeBinding:));
                remove.setFrame(NSRect::new(
                    NSPoint::new(FIELD_X + 400.0, form.y + 2.0),
                    NSSize::new(BUTTON_W, BUTTON_H),
                ));
                form.view.addSubview(&keys);
                form.view.addSubview(&action);
                form.view.addSubview(&remove);
                form.y += ROW;
            }
            let chords = invalid_chords(draft);
            if !chords.is_empty() {
                let error = format!("These chords do not parse: {}", chords.join(", "));
                let label = wrapped_label(&error, FIELD_X, form.y, width - FIELD_X, 11.0, mtm);
                form.y += label.frame().size.height + 4.0;
                form.view.addSubview(&label);
            }
            let add = form.button("Add binding", 0, sel!(addBinding:));
            form.button_row(&add);

            form.heading("Schemes");
            form.note("A colour is #RGB, #RRGGBB or rgb:r/g/b. An empty field keeps the built-in colour.");
            for (index, scheme) in draft.schemes.iter().enumerate() {
                let name = form.text_field(&scheme.name, scheme_name_tag(index), FIELD_W);
                form.row("Name", &name);
                for (slot, colour) in settings::SchemeColor::ALL.iter().enumerate() {
                    let text = scheme.colours.get(slot).map_or("", String::as_str);
                    let field = form.text_field(text, scheme_colour_tag(index, slot), 200.0);
                    field.setFrameOrigin(NSPoint::new(160.0, form.y + 2.0));
                    let label = text_label(colour.name(), 8.0, form.y + 3.0, 140.0, 12.0, false, mtm);
                    let swatch = swatch(text, "built-in", mtm);
                    swatch.setFrame(NSRect::new(NSPoint::new(370.0, form.y + 3.0), NSSize::new(60.0, 18.0)));
                    form.view.addSubview(&label);
                    form.view.addSubview(&field);
                    form.view.addSubview(&swatch);
                    form.y += ROW;
                }
                let remove = form.button("Remove scheme", index as isize, sel!(removeScheme:));
                form.button_row(&remove);
            }
            let add = form.button("Add scheme", 0, sel!(addScheme:));
            form.button_row(&add);
            for error in draft.scheme_errors() {
                let label = wrapped_label(&error, FIELD_X, form.y, width - FIELD_X, 11.0, mtm);
                form.y += label.frame().size.height + 4.0;
                form.view.addSubview(&label);
            }

            form.heading("Themes");
            form.note("A theme paints the tab row and its tabs. An empty field keeps the shell's colour.");
            for (index, theme) in draft.themes.iter().enumerate() {
                let name = form.text_field(&theme.name, theme_name_tag(index), FIELD_W);
                form.row("Name", &name);
                let fills = [
                    ("Tab row", ThemeField::TabRow, theme.tab_row_background.as_str()),
                    (
                        "Tab row, unfocused",
                        ThemeField::TabRowUnfocused,
                        theme.tab_row_unfocused.as_str(),
                    ),
                    ("Tab", ThemeField::Tab, theme.tab_background.as_str()),
                    ("Tab, unfocused", ThemeField::TabUnfocused, theme.tab_unfocused.as_str()),
                ];
                for (label_text, field, text) in fills {
                    let input = form.text_field(text, theme_field_tag(index, field), 200.0);
                    input.setFrameOrigin(NSPoint::new(160.0, form.y + 2.0));
                    let label = text_label(label_text, 8.0, form.y + 3.0, 140.0, 12.0, false, mtm);
                    let swatch = swatch(text, "shell", mtm);
                    swatch.setFrame(NSRect::new(NSPoint::new(370.0, form.y + 3.0), NSSize::new(60.0, 18.0)));
                    form.view.addSubview(&label);
                    form.view.addSubview(&input);
                    form.view.addSubview(&swatch);
                    form.y += ROW;
                }
                let remove = form.button("Remove theme", index as isize, sel!(removeTheme:));
                form.button_row(&remove);
            }
            let add = form.button("Add theme", 0, sel!(addTheme:));
            form.button_row(&add);
            for error in draft.theme_errors() {
                let label = wrapped_label(&error, FIELD_X, form.y, width - FIELD_X, 11.0, mtm);
                form.y += label.frame().size.height + 4.0;
                form.view.addSubview(&label);
            }

            form.heading("Preview");
            match draft.preview(shell.settings()) {
                Some(text) => {
                    let (scroll, view) = text_view(&text, width, PREVIEW_H, false, self, mtm);
                    form.add_sized(&scroll, width, PREVIEW_H);
                    form.preview = Some(view);
                }
                None => form.note("The document cannot be written while a value does not parse."),
            }
        }

        let height = form.y + 12.0;
        let registries = form.registries.take();
        let preview = form.preview.take();
        drop(form);
        built.form.setFrameSize(NSSize::new(width, height));
        built.registries = registries;
        built.preview = preview;
    }
}

/// Builds the form's controls top to bottom and tracks the next free y.
struct Form<'a> {
    view: Retained<FormView>,
    target: &'a SettingsWindow,
    mtm: MainThreadMarker,
    width: f64,
    y: f64,
    registries: Option<Retained<NSTextView>>,
    preview: Option<Retained<NSTextView>>,
}

impl<'a> Form<'a> {
    fn new(view: Retained<FormView>, target: &'a SettingsWindow, mtm: MainThreadMarker, width: f64) -> Self {
        Self {
            view,
            target,
            mtm,
            width,
            y: 8.0,
            registries: None,
            preview: None,
        }
    }

    fn heading(&mut self, text: &str) {
        let label = text_label(text, 0.0, self.y, self.width, 13.0, true, self.mtm);
        self.view.addSubview(&label);
        self.y += 26.0;
    }

    fn note(&mut self, text: &str) {
        let label = wrapped_label(text, 0.0, self.y, self.width, 11.0, self.mtm);
        self.y += label.frame().size.height + 4.0;
        self.view.addSubview(&label);
    }

    fn row(&mut self, text: &str, control: &NSControl) {
        let label = text_label(text, 0.0, self.y + 3.0, LABEL_W, 12.0, false, self.mtm);
        control.setFrameOrigin(NSPoint::new(FIELD_X, self.y + 2.0));
        self.view.addSubview(&label);
        self.view.addSubview(control);
        self.y += ROW;
    }

    fn button_row(&mut self, button: &NSButton) {
        button.setFrameOrigin(NSPoint::new(FIELD_X, self.y + 2.0));
        self.view.addSubview(button);
        self.y += ROW;
    }

    fn add_sized(&mut self, view: &NSView, width: f64, height: f64) {
        view.setFrame(NSRect::new(NSPoint::new(0.0, self.y), NSSize::new(width, height)));
        self.view.addSubview(view);
        self.y += height + 6.0;
    }

    fn text_field(&self, value: &str, tag: isize, width: f64) -> Retained<NSTextField> {
        let field = NSTextField::initWithFrame(
            NSTextField::alloc(self.mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, FIELD_H)),
        );
        field.setStringValue(&NSString::from_str(value));
        field.setTag(tag);
        field.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        field.setEditable(true);
        field.setSelectable(true);
        field.setBezeled(true);
        field.setDrawsBackground(true);
        // SAFETY: the delegate is this window, which outlives every field, and
        // `setDelegate:` is a weak property.
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self.target))) };
        field
    }

    fn popup(&self, titles: &[String], selected: isize, tag: isize, width: f64) -> Retained<NSPopUpButton> {
        // SAFETY: the pop-up and its target live on the main thread, and the
        // selector is one this class implements.
        unsafe {
            let popup = NSPopUpButton::initWithFrame_pullsDown(
                NSPopUpButton::alloc(self.mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, FIELD_H + 2.0)),
                false,
            );
            let items: Vec<Retained<NSString>> = titles.iter().map(|title| NSString::from_str(title)).collect();
            popup.addItemsWithTitles(&NSArray::from_retained_slice(&items));
            popup.selectItemAtIndex(selected);
            popup.setTag(tag);
            popup.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            popup.setTarget(Some(self.target.as_ref()));
            popup.setAction(Some(sel!(popupChanged:)));
            popup
        }
    }

    fn button(&self, title: &str, tag: isize, action: Sel) -> Retained<NSButton> {
        button(title, self.target, action, self.mtm, tag)
    }
}

/// Creates the window's standard buttons; the form's add/remove rows pass their
/// index as the tag.
fn button(title: &str, target: &SettingsWindow, action: Sel, mtm: MainThreadMarker, tag: isize) -> Retained<NSButton> {
    // SAFETY: the button and its target live on the main thread, and the
    // selector is one this class implements.
    let button = unsafe {
        let button = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(BUTTON_W, BUTTON_H)),
        );
        button.setTarget(Some(target.as_ref()));
        button.setAction(Some(action));
        button
    };
    button.setTitle(&NSString::from_str(title));
    button.setBezelStyle(NSBezelStyle::Push);
    button.setTag(tag);
    button
}

/// A label with the system font at `size`.
fn text_label(
    text: &str,
    x: f64,
    y: f64,
    width: f64,
    size: f64,
    bold: bool,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    label.setFont(Some(&font));
    label.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(width, size + 6.0)));
    label
}

/// A label that wraps to `width`, sized to its text.
fn wrapped_label(text: &str, x: f64, y: f64, width: f64, size: f64, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let label = text_label(text, x, y, width, size, false, mtm);
    label.setUsesSingleLineMode(false);
    label.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    label.setMaximumNumberOfLines(0);
    // Measure against the width the field will have; `sizeToFit` measures the
    // unwrapped text and would clip a note longer than the form.
    let height = label
        .cell()
        .map(|cell| cell.cellSizeForBounds(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, f64::MAX))))
        .map_or(size + 6.0, |measured| measured.height);
    label.setFrame(NSRect::new(
        NSPoint::new(x, y),
        NSSize::new(width, height.max(size + 6.0)),
    ));
    label
}

/// The swatch after a colour field: the colour, the built-in marker for an
/// empty field, or nothing while the text does not parse.
fn swatch(text: &str, empty: &str, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let parsed = settings::Color::parse(text).ok();
    let shown = if parsed.is_some() {
        "██"
    } else if text.trim().is_empty() {
        empty
    } else {
        "!"
    };
    let label = NSTextField::labelWithString(&NSString::from_str(shown), mtm);
    label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    if let Some(color) = parsed {
        let color = color.text_color();
        let channel = |value: u8| f64::from(value) / 255.0;
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(
            channel(color.get_r()),
            channel(color.get_g()),
            channel(color.get_b()),
            1.0,
        );
        label.setTextColor(Some(&color));
    } else if parsed.is_none() && !text.trim().is_empty() {
        label.setTextColor(Some(&NSColor::systemOrangeColor()));
    }
    label
}

/// A plain text view in a scroller, for the registries list and the preview.
fn text_view(
    text: &str,
    width: f64,
    height: f64,
    editable: bool,
    target: &SettingsWindow,
    mtm: MainThreadMarker,
) -> (Retained<NSScrollView>, Retained<NSTextView>) {
    // SAFETY: the controls are created on the main thread and this object owns
    // them; the text view owns its container for as long as it lives.
    unsafe {
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height)),
        );
        scroll.setHasVerticalScroller(true);
        scroll.setBorderType(NSBorderType::BezelBorder);

        let view = NSTextView::initWithFrame(NSTextView::alloc(mtm), scroll.contentView().bounds());
        view.setMinSize(NSSize::new(0.0, 0.0));
        view.setMaxSize(NSSize::new(f64::MAX, f64::MAX));
        view.setVerticallyResizable(true);
        view.setHorizontallyResizable(false);
        view.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
        view.setEditable(editable);
        view.setSelectable(true);
        view.setRichText(false);
        view.setAutomaticQuoteSubstitutionEnabled(false);
        view.setAutomaticDashSubstitutionEnabled(false);
        view.setAutomaticTextReplacementEnabled(false);
        view.setAutomaticSpellingCorrectionEnabled(false);
        if let Some(font) = NSFont::userFixedPitchFontOfSize(11.0) {
            view.setFont(Some(&font));
        }
        view.setString(&NSString::from_str(text));
        if editable {
            view.setDelegate(Some(ProtocolObject::from_ref(target)));
        }
        if let Some(container) = view.textContainer() {
            container.setContainerSize(NSSize::new(scroll.contentSize().width, f64::MAX));
            container.setWidthTracksTextView(true);
        }
        scroll.setDocumentView(Some(&view));
        (scroll, view)
    }
}

/// The row a control's tag names, for a remove button.
fn sender_index(sender: Option<&AnyObject>) -> Option<usize> {
    sender
        .and_then(|sender| sender.downcast_ref::<NSButton>())
        .map(|button| button.tag())
        .filter(|tag| *tag >= 0)
        .map(|tag| tag as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document() -> settings::Settings {
        settings::parse(
            r#"
                [[profiles]]
                name = "one"
                command = "one.exe"

                [font]
                size = 14
            "#,
        )
        .expect("settings")
    }

    fn draft(settings: &settings::Settings) -> Draft {
        Draft::from_settings(settings)
    }

    #[test]
    fn a_tag_round_trips_to_its_row() {
        assert_eq!(
            decode_profile_tag(profile_tag(2, ProfileField::Args)),
            Some((2, ProfileField::Args))
        );
        assert_eq!(decode_binding_tag(binding_action_tag(3)), Some((3, true)));
        assert_eq!(decode_binding_tag(binding_keys_tag(3)), Some((3, false)));
        assert_eq!(decode_scheme_tag(scheme_colour_tag(1, 7)), Some((1, 8)));
        assert_eq!(decode_theme_tag(theme_field_tag(0, ThemeField::Tab)), Some((0, 3)));
        assert_eq!(decode_profile_tag(TAG_PROFILE_BASE + 5), None, "field 5 is not one");
        assert_eq!(decode_profile_tag(0), None);
        assert_eq!(decode_profile_tag(binding_keys_tag(30)), None);
        assert_eq!(decode_profile_tag(scheme_name_tag(0)), None);
        assert_eq!(decode_profile_tag(theme_name_tag(0)), None);
        assert_eq!(decode_binding_tag(scheme_name_tag(0)), None);
        assert_eq!(decode_binding_tag(theme_name_tag(0)), None);
        assert_eq!(decode_scheme_tag(theme_name_tag(0)), None);
    }

    #[test]
    fn a_text_edit_reaches_the_draft_and_the_document() {
        let settings = document();
        let mut draft = draft(&settings);

        apply_text(&mut draft, profile_tag(0, ProfileField::Command), "zsh".to_string());
        apply_text(&mut draft, scheme_name_tag(0), "night".to_string());
        let document = draft.document(&settings).expect("a document");
        assert_eq!(document.profiles[0].command, "zsh");
    }

    #[test]
    fn a_profile_can_be_added_and_removed() {
        let settings = document();
        let mut draft = draft(&settings);

        add_profile(&mut draft);
        assert_eq!(draft.profiles.len(), 2);
        remove(&mut draft.profiles, 0);
        let document = draft.document(&settings).expect("a document");
        assert_eq!(document.profiles.len(), 1);
        assert_eq!(document.profiles[0].name, "profile 2");
    }

    #[test]
    fn a_bad_chord_names_the_row_that_blocks_saving() {
        let settings = document();
        let mut draft = draft(&settings);

        add_binding(&mut draft);
        let index = draft.keybindings.len() - 1;
        apply_text(&mut draft, binding_keys_tag(index), "not a chord".to_string());

        assert!(draft.document(&settings).is_none());
        assert_eq!(invalid_chords(&draft), vec!["not a chord"]);
        let error = validation_error(&draft, false).expect("a problem");
        assert!(error.contains("not a chord"), "{error}");
    }

    #[test]
    fn the_combos_count_their_built_in_row() {
        let settings = document();
        let mut draft = draft(&settings);
        // The parser may have filled an unset default from the first profile.
        draft.default_profile = None;
        draft.default_scheme = None;
        draft.theme = None;

        assert_eq!(profile_selection(&draft), 0);
        assert_eq!(scheme_selection(&draft), 0);
        assert_eq!(theme_selection(&draft), 0);

        draft.default_profile = Some("one".to_string());
        draft.schemes.push(SchemeDraft::new("night".to_string()));
        draft.default_scheme = Some("night".to_string());
        draft.themes.push(ThemeDraft::new("dark".to_string()));
        draft.theme = Some("dark".to_string());

        assert_eq!(profile_selection(&draft), 1);
        assert_eq!(scheme_selection(&draft), 1);
        assert_eq!(theme_selection(&draft), 1);

        apply_popup(&mut draft, TAG_PROFILE_POPUP, 0);
        apply_popup(&mut draft, TAG_SCHEME_POPUP, 0);
        apply_popup(&mut draft, TAG_THEME_POPUP, 0);
        assert_eq!(draft.default_profile, None);
        assert_eq!(draft.default_scheme, None);
        assert_eq!(draft.theme, None);
    }

    #[test]
    fn a_font_that_does_not_parse_is_a_problem() {
        let settings = document();
        let draft = draft(&settings);
        let error = validation_error(&draft, true).expect("a problem");
        assert!(error.contains("Font size"), "{error}");
    }

    #[test]
    fn an_external_save_replaces_a_clean_draft_and_conflicts_with_a_dirty_one() {
        let settings = document();
        let mut changed = settings.clone();
        changed.font.size = 20.0;
        let clean = Draft::from_settings(&settings);

        assert_eq!(reload_action(&settings, &clean, &settings), Reload::Ignore);
        assert_eq!(reload_action(&settings, &clean, &changed), Reload::Replace);

        let mut dirty = Draft::from_settings(&settings);
        dirty.profiles[0].command = "zsh".to_string();
        assert_eq!(reload_action(&settings, &dirty, &changed), Reload::Conflict);
    }
}
