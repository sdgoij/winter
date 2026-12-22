//! The GTK share notice and attach window (ADR 094).
//!
//! The transport lives in `winter_share::bridge`; this module is only widgets.
//! A shared pane draws a translucent notice at its bottom-right with the status,
//! a copy button and a close button; the palette action that starts a share
//! never opens a window, so a share is always visible. Pressing the action again
//! on an already-shared pane opens the roster window, which stays bound to the
//! pane it was opened for. The attach window is one entry, one Join button and
//! the line that says what the join said.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{ApplicationWindow, gdk, glib};
use gtk4 as gtk;

use winter::find::FindBar;
use winter::input::ModifierSides;
use winter::layout::{Layout, PaneId};
use winter::view::View;
use winter_share::bridge as sharing_ui;
use winter_share::{Person, Role, TeeHandle};

use super::{Control, Pane, PaneRect, Shell, Tab, Tabs, fonts, remote_cells, renderer_for};

/// The share window's opening size in logical pixels; the height fits the hint,
/// the ticket and a roster row without scrolling.
const SHARE_WIDTH: i32 = 520;
const SHARE_HEIGHT: i32 = 320;
/// The connected-user side panel's width in logical pixels.
const USERS_WIDTH: i32 = 280;
/// The inset between a pane's edge and its share notice, in logical pixels.
const NOTICE_MARGIN: i32 = 12;
/// How long the copy button shows its check, in milliseconds.
const NOTICE_COPIED: Duration = Duration::from_millis(900);
/// The copy button's crossfade between the copy and check glyphs, in ms.
const NOTICE_FADE: u32 = 150;

/// The in-pane notice that a pane is shared.
pub(crate) struct ShareNotice {
    /// The card over the pane, at the shared pane's bottom-right.
    widget: gtk::Box,
    /// The status: `Sharing`, `Starting share…` or a failure.
    label: gtk::Label,
    /// The copy button's two glyphs, crossfaded on a copy.
    icons: gtk::Stack,
    /// Puts the ticket on the clipboard.
    copy: gtk::Button,
    /// Opens the connected-user side panel for this pane.
    users: gtk::Button,
    /// Ends the session.
    close: gtk::Button,
    /// The pane the notice describes, while it is visible.
    pane: Option<PaneId>,
    /// When the ticket was last copied, for the check.
    copied_at: Option<Instant>,
    /// The status the label already shows, so a frame only rewrites on change.
    shown: String,
}

impl ShareNotice {
    /// Wires the buttons to the shell; called once the window's `Rc` exists.
    pub(crate) fn connect(&self, owner: Weak<RefCell<Shell>>) {
        let copy_owner = owner.clone();
        self.copy.connect_clicked(move |_| {
            if let Some(shell) = copy_owner.upgrade()
                && let Ok(mut shell) = shell.try_borrow_mut()
            {
                shell.copy_notice_ticket();
            }
        });
        let users_owner = owner.clone();
        self.users.connect_clicked(move |_| {
            let Some(shell) = users_owner.upgrade() else {
                return;
            };
            let pane = {
                let borrowed = shell.borrow();
                borrowed.share_notice.pane
            };
            if let Some(pane) = pane {
                toggle_users(&shell, pane);
            }
        });
        self.close.connect_clicked(move |_| {
            if let Some(shell) = owner.upgrade()
                && let Ok(mut shell) = shell.try_borrow_mut()
            {
                shell.stop_notice_sharing();
            }
        });
    }

    /// Whether `point` is over the visible notice.
    pub(crate) fn contains(&self, overlay: &gtk::Overlay, point: (f64, f64)) -> bool {
        self.widget.is_visible() && super::contains(&self.widget, overlay, point)
    }
}

/// Builds the share notice, hidden until a pane is shared.
pub(crate) fn notice_view(overlay: &gtk::Overlay) -> ShareNotice {
    let label = gtk::Label::new(Some("Sharing"));
    label.set_xalign(0.0);

    let copy_glyph = gtk::Image::from_icon_name("edit-copy-symbolic");
    let check_glyph = gtk::Image::from_icon_name("object-select-symbolic");
    let icons = gtk::Stack::new();
    icons.set_transition_type(gtk::StackTransitionType::Crossfade);
    icons.set_transition_duration(NOTICE_FADE);
    icons.add_named(&copy_glyph, Some("copy"));
    icons.add_named(&check_glyph, Some("check"));
    icons.set_visible_child_name("copy");

    let copy = gtk::Button::new();
    copy.set_child(Some(&icons));
    copy.add_css_class("flat");
    copy.set_tooltip_text(Some("Copy ticket"));
    copy.set_focus_on_click(false);

    let users = gtk::Button::from_icon_name("system-users-symbolic");
    users.add_css_class("flat");
    users.set_tooltip_text(Some("Show connected users"));
    users.set_focus_on_click(false);

    let close = gtk::Button::from_icon_name("window-close-symbolic");
    close.add_css_class("flat");
    close.set_tooltip_text(Some("Stop sharing"));
    close.set_focus_on_click(false);

    let card = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    card.add_css_class("winter-share-notice");
    card.set_halign(gtk::Align::End);
    card.set_valign(gtk::Align::End);
    card.set_margin_end(NOTICE_MARGIN);
    card.set_margin_bottom(NOTICE_MARGIN);
    card.append(&label);
    card.append(&copy);
    card.append(&users);
    card.append(&close);
    card.set_visible(false);
    overlay.add_overlay(&card);

    ShareNotice {
        widget: card,
        label,
        icons,
        copy,
        users,
        close,
        pane: None,
        copied_at: None,
        shown: String::new(),
    }
}

/// Runs the share action: starts a share on the focused pane, or opens the
/// roster window when that pane already shares.
pub(crate) fn share_command(shell: &Rc<RefCell<Shell>>, parent: &ApplicationWindow) {
    let shared = shell
        .borrow()
        .tabs
        .active()
        .and_then(|tab| tab.focused_pane())
        .is_some_and(notice_visible);
    if shared {
        show_share(shell, parent);
        return;
    }
    shell.borrow_mut().start_sharing();
}

/// Whether `pane` should draw its notice.
fn notice_visible(pane: &Pane) -> bool {
    pane.hosting.as_ref().is_some_and(|hosting| !hosting.stopped)
}

/// The status line the notice shows.
fn notice_text(hosting: &sharing_ui::Hosting) -> String {
    if hosting.ticket.is_some() {
        "Sharing".to_string()
    } else if let Some(error) = &hosting.error {
        format!("Share failed: {error}")
    } else {
        "Starting share\u{2026}".to_string()
    }
}

/// The margins from the overlay's bottom-right to `pane`'s, in logical pixels.
fn notice_margins(area: PaneRect, pane: PaneRect) -> (i32, i32) {
    let end = (area.x + area.width - (pane.x + pane.width)).max(0.0);
    let bottom = (area.y + area.height - (pane.y + pane.height)).max(0.0);
    (
        end.round() as i32 + NOTICE_MARGIN,
        bottom.round() as i32 + NOTICE_MARGIN,
    )
}

/// A share window's widgets, kept so a tick can update them in place.
pub(crate) struct ShareWindow {
    pub(crate) window: gtk::Window,
    /// The pane this window belongs to, even after the focus moves elsewhere.
    pub(crate) pane: PaneId,
    owner: Weak<RefCell<Shell>>,
    ticket: gtk::Entry,
    copy: gtk::Button,
    roster: gtk::Box,
    status: gtk::Label,
    stop: gtk::Button,
    /// What the roster box currently shows, so a frame only rebuilds on change.
    shown: String,
}

/// An attach window's widgets.
pub(crate) struct AttachWindow {
    pub(crate) window: gtk::Window,
    pub(crate) join: gtk::Button,
    pub(crate) status: gtk::Label,
}

/// The connected-user side panel, bound to one pane's host session.
pub(crate) struct UsersPanel {
    /// The scroller added to the window's right dock.
    widget: gtk::Widget,
    /// The pane this panel describes, even after the focus moves elsewhere.
    pub(crate) pane: PaneId,
    owner: Weak<RefCell<Shell>>,
    roster: gtk::Box,
    status: gtk::Label,
    /// What the rows currently show, so a frame only rebuilds on change.
    shown: String,
}

/// What the share window shows, copied out of the pane so no borrow is held
/// while the widgets are updated.
struct Snapshot {
    ticket: Option<String>,
    error: Option<String>,
    started: bool,
    stopped: bool,
    remote: bool,
    hosting: bool,
    people: Vec<Person>,
}

impl Snapshot {
    fn of(pane: &Pane) -> Self {
        let hosting = pane.hosting.as_ref();
        Self {
            ticket: hosting.and_then(|hosting| hosting.ticket.clone()),
            error: hosting.and_then(|hosting| hosting.error.clone()),
            started: hosting.is_some_and(|hosting| hosting.started),
            stopped: hosting.is_some_and(|hosting| hosting.stopped),
            remote: pane.remote,
            hosting: hosting.is_some(),
            people: hosting.map(|hosting| hosting.roster.people.clone()).unwrap_or_default(),
        }
    }
}

fn snapshot_status(snapshot: &Snapshot) -> String {
    if let Some(error) = &snapshot.error {
        error.clone()
    } else if !snapshot.hosting {
        if snapshot.remote {
            "This tab is someone else's session, so there is nothing on this side to share.".to_string()
        } else {
            "This pane cannot be shared in this session.".to_string()
        }
    } else if snapshot.stopped {
        "Sharing has ended. The shell kept running; the Share action starts a new session \
         for this pane."
            .to_string()
    } else if !snapshot.started {
        "Starting\u{2026}".to_string()
    } else {
        String::new()
    }
}

fn roster_signature(snapshot: &Snapshot) -> String {
    let mut signature = String::new();
    signature.push_str(&snapshot.hosting.to_string());
    signature.push('|');
    signature.push_str(&snapshot.remote.to_string());
    signature.push('|');
    signature.push_str(&snapshot.started.to_string());
    signature.push('|');
    signature.push_str(&snapshot.stopped.to_string());
    for person in &snapshot.people {
        signature.push('|');
        signature.push_str(&person.name);
        signature.push(':');
        signature.push_str(role_name(person.role));
        signature.push(':');
        signature.push_str(&person.endpoint);
    }
    signature
}

/// Shows the share window for the focused pane, starting its host if needed.
pub(crate) fn show_share(shell: &Rc<RefCell<Shell>>, parent: &ApplicationWindow) {
    let Some(pane) = shell
        .borrow()
        .tabs
        .active()
        .and_then(|tab| tab.focused_pane())
        .map(|pane| pane.id)
    else {
        return;
    };

    if let Some(existing) = shell.borrow().share_window.as_ref() {
        if existing.pane == pane {
            existing.window.present();
            return;
        }
        existing.window.close();
    }

    // The host starts before the window is built, so the panel has a session to
    // describe and the endpoint binds while the user reads the window.
    shell.borrow_mut().start_sharing();
    let window = build_share_window(shell, parent, pane);
    shell.borrow_mut().share_window = Some(window);
    // The roster and the ticket are filled before the first present: a window
    // mapped while they are empty keeps that height and clips the rows.
    shell.borrow_mut().refresh_share();
    if let Some(window) = shell.borrow().share_window.as_ref() {
        window.window.present();
    }
}

/// Shows the attach window, or brings the open one forward.
pub(crate) fn show_attach(shell: &Rc<RefCell<Shell>>, parent: &ApplicationWindow) {
    if let Some(existing) = shell.borrow().attach_window.as_ref() {
        existing.window.present();
        return;
    }
    let window = build_attach_window(shell, parent);
    shell.borrow_mut().attach_window = Some(window);
    shell.borrow_mut().refresh_attach();
}

fn build_share_window(shell: &Rc<RefCell<Shell>>, parent: &ApplicationWindow, pane: PaneId) -> ShareWindow {
    let mut builder = gtk::Window::builder()
        .title("Share this tab")
        .transient_for(parent)
        .modal(false)
        .resizable(true)
        .default_width(SHARE_WIDTH)
        .default_height(SHARE_HEIGHT);
    if let Some(application) = parent.application() {
        builder = builder.application(&application);
    }
    let window = builder.build();

    let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(16);
    root.set_margin_end(16);

    let hint = gtk::Label::new(Some(
        "Anyone with this ticket can watch this tab. Granting typing lets them run commands as you.",
    ));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    root.append(&hint);

    let ticket = gtk::Entry::new();
    ticket.set_editable(false);
    ticket.set_hexpand(true);
    ticket.set_visible(false);
    root.append(&ticket);

    let copy_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let copy = gtk::Button::with_label("Copy ticket");
    copy.set_sensitive(false);
    {
        let owner = Rc::downgrade(shell);
        copy.connect_clicked(move |_| {
            if let Some(shell) = owner.upgrade()
                && let Ok(mut shell) = shell.try_borrow_mut()
            {
                shell.copy_ticket(pane);
            }
        });
    }
    copy_row.append(&copy);
    root.append(&copy_row);

    let roster = gtk::Box::new(gtk::Orientation::Vertical, 6);
    root.append(&roster);

    let status = gtk::Label::new(None);
    status.set_wrap(true);
    status.set_xalign(0.0);
    root.append(&status);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let stop = gtk::Button::with_label("Stop sharing");
    stop.set_sensitive(false);
    {
        let owner = Rc::downgrade(shell);
        stop.connect_clicked(move |_| {
            if let Some(shell) = owner.upgrade()
                && let Ok(mut shell) = shell.try_borrow_mut()
            {
                shell.stop_sharing(pane);
            }
        });
    }
    let close = gtk::Button::with_label("Close");
    close.set_hexpand(true);
    close.set_halign(gtk::Align::End);
    {
        let closer = window.clone();
        close.connect_clicked(move |_| closer.close());
    }
    actions.append(&stop);
    actions.append(&close);
    root.append(&actions);

    window.set_child(Some(&root));

    {
        let keys = gtk::EventControllerKey::new();
        let closer = window.clone();
        keys.connect_key_pressed(move |_controller, key, _code, _state| {
            if key == gdk::Key::Escape {
                closer.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(keys);
    }
    {
        // The shell looks this window up by pane id; a closed window must not be
        // presented again with a stale roster.
        let owner = Rc::downgrade(shell);
        window.connect_destroy(move |window| {
            if let Some(shell) = owner.upgrade()
                && let Ok(mut shell) = shell.try_borrow_mut()
                && shell.share_window.as_ref().is_some_and(|held| held.window == *window)
            {
                shell.share_window = None;
            }
        });
    }

    ShareWindow {
        window,
        pane,
        owner: Rc::downgrade(shell),
        ticket,
        copy,
        roster,
        status,
        stop,
        shown: String::new(),
    }
}

fn build_attach_window(shell: &Rc<RefCell<Shell>>, parent: &ApplicationWindow) -> AttachWindow {
    let mut builder = gtk::Window::builder()
        .title("Attach to a shared tab")
        .transient_for(parent)
        .modal(true)
        .resizable(false)
        .default_width(520);
    if let Some(application) = parent.application() {
        builder = builder.application(&application);
    }
    let window = builder.build();

    let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(16);
    root.set_margin_end(16);

    let hint = gtk::Label::new(Some(
        "Paste the ticket the host copied. Attaching opens the session in a new tab; you watch until \
         the host lets you type.",
    ));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    root.append(&hint);

    let name_label = gtk::Label::new(Some("Join name (optional)"));
    name_label.set_xalign(0.0);
    root.append(&name_label);
    let join_name = gtk::Entry::new();
    join_name.set_placeholder_text(Some("Join name"));
    join_name.set_text(&winter_share::default_join_name());
    join_name.set_hexpand(true);
    root.append(&join_name);

    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some("Paste a ticket"));
    entry.set_hexpand(true);
    root.append(&entry);

    // A copied ticket is one click away; the read is asynchronous like paste.
    if let Some(display) = gdk::Display::default() {
        let clipboard = display.clipboard();
        let field = entry.clone();
        glib::spawn_future_local(async move {
            if let Ok(Some(text)) = clipboard.read_text_future().await
                && field.text().is_empty()
            {
                field.set_text(text.trim());
            }
        });
    }

    let status = gtk::Label::new(None);
    status.set_wrap(true);
    status.set_xalign(0.0);
    root.append(&status);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let join = gtk::Button::with_label("Join");
    join.add_css_class("suggested-action");
    {
        let owner = Rc::downgrade(shell);
        let field = entry.clone();
        let name_field = join_name.clone();
        join.connect_clicked(move |_| {
            if let Some(shell) = owner.upgrade()
                && let Ok(mut shell) = shell.try_borrow_mut()
            {
                shell.attach_join(&field.text(), &name_field.text());
            }
        });
    }
    let cancel = gtk::Button::with_label("Cancel");
    {
        let closer = window.clone();
        cancel.connect_clicked(move |_| closer.close());
    }
    actions.append(&join);
    actions.append(&cancel);
    root.append(&actions);

    window.set_child(Some(&root));

    {
        let keys = gtk::EventControllerKey::new();
        let closer = window.clone();
        keys.connect_key_pressed(move |_controller, key, _code, _state| {
            if key == gdk::Key::Escape {
                closer.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(keys);
    }
    {
        let owner = Rc::downgrade(shell);
        window.connect_destroy(move |window| {
            if let Some(shell) = owner.upgrade()
                && let Ok(mut shell) = shell.try_borrow_mut()
                && shell.attach_window.as_ref().is_some_and(|held| held.window == *window)
            {
                shell.attach_window = None;
                shell.attaching = false;
                shell.attach_error = None;
            }
        });
    }

    window.present();
    entry.grab_focus();
    AttachWindow { window, join, status }
}

fn build_users_panel(shell: &Rc<RefCell<Shell>>, pane: PaneId) -> UsersPanel {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.add_css_class("card");
    card.add_css_class("winter-palette");
    card.set_hexpand(true);
    card.set_margin_top(12);
    card.set_margin_bottom(12);
    card.set_margin_start(12);
    card.set_margin_end(12);

    let heading = gtk::Label::new(Some("Connected users"));
    heading.add_css_class("heading");
    heading.set_xalign(0.0);
    card.append(&heading);

    let roster = gtk::Box::new(gtk::Orientation::Vertical, 6);
    card.append(&roster);

    let status = gtk::Label::new(None);
    status.set_wrap(true);
    status.set_xalign(0.0);
    card.append(&status);

    let close = gtk::Button::with_label("Close");
    close.set_halign(gtk::Align::End);
    {
        let owner = Rc::downgrade(shell);
        close.connect_clicked(move |_| {
            if let Some(shell) = owner.upgrade()
                && let Ok(mut shell) = shell.try_borrow_mut()
            {
                shell.close_share_users();
            }
        });
    }
    card.append(&close);

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_width(true)
        .max_content_width(USERS_WIDTH)
        .child(&card)
        .build();
    scroller.set_width_request(USERS_WIDTH);
    scroller.set_hexpand(false);
    scroller.set_vexpand(true);

    UsersPanel {
        widget: scroller.upcast(),
        pane,
        owner: Rc::downgrade(shell),
        roster,
        status,
        shown: String::new(),
    }
}

/// Opens the user panel for `pane`, or closes it when the same button is used
/// again. A different pane replaces the old panel rather than retargeting it.
pub(crate) fn toggle_users(shell: &Rc<RefCell<Shell>>, pane: PaneId) {
    let existing = {
        let borrowed = shell.borrow();
        borrowed.share_users.as_ref().map(|panel| panel.pane)
    };
    if existing == Some(pane) {
        shell.borrow_mut().close_share_users();
        return;
    }
    shell.borrow_mut().close_share_users();

    let panel = build_users_panel(shell, pane);
    let mut borrowed = shell.borrow_mut();
    borrowed.side_right.append(&panel.widget);
    borrowed.side_right.set_visible(true);
    borrowed.share_users = Some(panel);
    borrowed.refresh_users();
}

impl UsersPanel {
    fn refresh(&mut self, snapshot: &Snapshot) {
        let state = snapshot_status(snapshot);
        if self.status.text().as_str() != state {
            self.status.set_text(&state);
        }

        let signature = roster_signature(snapshot);
        if signature == self.shown {
            return;
        }
        self.shown = signature;
        while let Some(child) = self.roster.first_child() {
            self.roster.remove(&child);
        }

        for person in &snapshot.people {
            let row = gtk::Box::new(gtk::Orientation::Vertical, 6);
            row.set_hexpand(true);
            let label = gtk::Label::new(Some(&format!("{}  ({})", person.name, role_name(person.role))));
            label.set_xalign(0.0);
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            row.append(&label);

            if person.role != Role::Host && snapshot.started && !snapshot.stopped {
                let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                let role = if person.role == Role::Driver {
                    Role::Viewer
                } else {
                    Role::Driver
                };
                let role_button = gtk::Button::with_label(if role == Role::Driver {
                    "Allow typing"
                } else {
                    "Revoke typing"
                });
                role_button.add_css_class("flat");
                let owner = self.owner.clone();
                let pane = self.pane;
                let endpoint = person.endpoint.clone();
                role_button.connect_clicked(move |_| {
                    if let Some(shell) = owner.upgrade()
                        && let Ok(mut shell) = shell.try_borrow_mut()
                    {
                        shell.share_role(pane, &endpoint, role);
                    }
                });
                actions.append(&role_button);

                let kick = gtk::Button::with_label("Kick");
                kick.add_css_class("flat");
                let owner = self.owner.clone();
                let pane = self.pane;
                let endpoint = person.endpoint.clone();
                kick.connect_clicked(move |_| {
                    if let Some(shell) = owner.upgrade()
                        && let Ok(mut shell) = shell.try_borrow_mut()
                    {
                        shell.share_kick(pane, &endpoint);
                    }
                });
                actions.append(&kick);

                let ban = gtk::Button::with_label("Ban");
                ban.add_css_class("flat");
                let owner = self.owner.clone();
                let pane = self.pane;
                let endpoint = person.endpoint.clone();
                ban.connect_clicked(move |_| {
                    if let Some(shell) = owner.upgrade()
                        && let Ok(mut shell) = shell.try_borrow_mut()
                    {
                        shell.share_ban(pane, &endpoint);
                    }
                });
                actions.append(&ban);
                row.append(&actions);
            }
            self.roster.append(&row);
        }
    }
}

impl ShareWindow {
    /// Updates the widgets from a snapshot, rebuilding the roster only when it
    /// changed.
    fn refresh(&mut self, snapshot: &Snapshot) {
        let mut dirty = false;
        let state = snapshot_status(snapshot);
        if self.status.text() != state {
            self.status.set_text(&state);
            dirty = true;
        }

        match &snapshot.ticket {
            Some(ticket) => {
                if self.ticket.text().as_str() != ticket.as_str() {
                    self.ticket.set_text(ticket);
                    dirty = true;
                }
                if !WidgetExt::is_visible(&self.ticket) {
                    self.ticket.set_visible(true);
                    dirty = true;
                }
                self.copy.set_sensitive(true);
            }
            None => {
                if WidgetExt::is_visible(&self.ticket) {
                    self.ticket.set_visible(false);
                    dirty = true;
                }
                self.copy.set_sensitive(false);
            }
        }
        let may_stop = snapshot.started && !snapshot.stopped;
        if self.stop.is_sensitive() != may_stop {
            self.stop.set_sensitive(may_stop);
            dirty = true;
        }

        let signature = roster_signature(snapshot);
        if signature == self.shown {
            if dirty {
                self.grow();
            }
            return;
        }
        self.shown = signature;
        dirty = true;

        while let Some(child) = self.roster.first_child() {
            self.roster.remove(&child);
        }
        for person in &snapshot.people {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let label = gtk::Label::new(Some(&format!("{}  ({})", person.name, role_name(person.role))));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            row.append(&label);

            if person.role != Role::Host && snapshot.started && !snapshot.stopped {
                let role = if person.role == Role::Driver {
                    Role::Viewer
                } else {
                    Role::Driver
                };
                let button = gtk::Button::with_label(if role == Role::Driver {
                    "Allow typing"
                } else {
                    "Revoke typing"
                });
                let owner = self.owner.clone();
                let pane = self.pane;
                let endpoint = person.endpoint.clone();
                button.connect_clicked(move |_| {
                    if let Some(shell) = owner.upgrade()
                        && let Ok(mut shell) = shell.try_borrow_mut()
                    {
                        shell.share_role(pane, &endpoint, role);
                    }
                });
                row.append(&button);
            }
            self.roster.append(&row);
        }

        if dirty {
            self.grow();
        }
    }

    /// Raises the window's default height to fit a roster that grew after the
    /// window was mapped.
    ///
    /// GTK does not grow a mapped toplevel by itself: the ticket appearing and
    /// a viewer joining both make the content taller, and the first version
    /// clipped its own buttons until the height was negotiated again.
    fn grow(&self) {
        if !WidgetExt::is_mapped(&self.window) {
            return;
        }
        let (minimum, _) = self.window.preferred_size();
        let height = minimum.height().max(SHARE_HEIGHT);
        if self.window.height() < height {
            self.window.set_default_size(SHARE_WIDTH, height);
        }
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Host => "host",
        Role::Driver => "can type",
        Role::Viewer => "watching",
    }
}

/// The pane with `id`, wherever it is in the tab list.
fn pane_in(tabs: &Tabs<Tab>, id: PaneId) -> Option<&Pane> {
    (0..tabs.len())
        .filter_map(|index| tabs.get(index))
        .find_map(|tab| tab.pane(id))
}

impl Shell {
    /// Starts a host on the focused pane, restarts one that stopped, and reports
    /// whether a shareable pane was found.
    pub(crate) fn start_sharing(&mut self) -> bool {
        let Some(pane) = self.tabs.active_mut().and_then(|tab| tab.focused_pane_mut()) else {
            return false;
        };
        // A remote pane is already someone else's pty; re-sharing it is not in
        // this milestone.
        if pane.remote {
            return false;
        }
        let restart = pane.hosting.as_ref().is_some_and(|hosting| hosting.stopped);
        if pane.hosting.is_none() || restart {
            let Some(handle) = pane.tee.take() else {
                return false;
            };
            let Some(sharing) = self.sharing.as_ref() else {
                pane.tee = Some(handle);
                return false;
            };
            let (columns, rows) = pane.control.size();
            sharing.start_host(
                pane.id,
                handle,
                winter_share::Reach::Wan,
                "host",
                u16::try_from(columns).unwrap_or(80),
                u16::try_from(rows).unwrap_or(24),
            );
            pane.hosting = Some(sharing_ui::Hosting::starting());
        }
        true
    }

    /// Puts the pane's session ticket on the clipboard.
    pub(crate) fn copy_ticket(&mut self, id: PaneId) {
        let ticket = pane_in(&self.tabs, id)
            .and_then(|pane| pane.hosting.as_ref())
            .and_then(|hosting| hosting.ticket.clone());
        let (Some(ticket), Some(display)) = (ticket, gdk::Display::default()) else {
            return;
        };
        display.clipboard().set_text(&ticket);
    }

    /// Grants or revokes one viewer's driver role by its authenticated endpoint.
    pub(crate) fn share_role(&mut self, id: PaneId, endpoint: &str, role: Role) {
        for index in 0..self.tabs.len() {
            let Some(tab) = self.tabs.get_mut(index) else {
                continue;
            };
            let Some(pane) = tab.pane_mut(id) else {
                continue;
            };
            if let Some(hosting) = pane.hosting.as_mut() {
                hosting.roster.set_role_endpoint(endpoint, role);
            }
            if let Some(tee) = pane.tee.as_ref() {
                tee.set_role_endpoint(endpoint, role);
            }
            return;
        }
    }

    /// Kicks one viewer by its authenticated endpoint key.
    pub(crate) fn share_kick(&mut self, id: PaneId, endpoint: &str) {
        for index in 0..self.tabs.len() {
            let Some(tab) = self.tabs.get_mut(index) else {
                continue;
            };
            let Some(pane) = tab.pane_mut(id) else {
                continue;
            };
            if let Some(tee) = pane.tee.as_ref() {
                tee.kick(endpoint);
            }
            return;
        }
    }

    /// Bans one viewer's endpoint for the current host session.
    pub(crate) fn share_ban(&mut self, id: PaneId, endpoint: &str) {
        for index in 0..self.tabs.len() {
            let Some(tab) = self.tabs.get_mut(index) else {
                continue;
            };
            let Some(pane) = tab.pane_mut(id) else {
                continue;
            };
            if let Some(tee) = pane.tee.as_ref() {
                tee.ban(endpoint);
            }
            return;
        }
    }

    /// Ends the pane's session; the pty keeps running.
    pub(crate) fn stop_sharing(&mut self, id: PaneId) {
        for index in 0..self.tabs.len() {
            let Some(tab) = self.tabs.get_mut(index) else {
                continue;
            };
            let Some(pane) = tab.pane_mut(id) else {
                continue;
            };
            if let Some(tee) = pane.tee.as_ref() {
                tee.stop();
            }
            if let Some(hosting) = pane.hosting.as_mut() {
                hosting.stop();
            }
            return;
        }
    }

    /// Dials a ticket in the background; the outcome arrives on the tick.
    pub(crate) fn attach_join(&mut self, ticket: &str, name: &str) {
        if self.attaching {
            return;
        }
        let ticket = ticket.trim();
        if ticket.is_empty() {
            self.attach_error = Some("Paste a ticket first.".to_string());
            return;
        }
        let Some(sharing) = self.sharing.as_ref() else {
            self.attach_error = Some("The sharing runtime did not start.".to_string());
            return;
        };
        self.attaching = true;
        self.attach_error = None;
        sharing.attach(ticket, name.trim());
    }

    /// Drains host and attachment news, and serves keyframes at a boundary.
    pub(crate) fn pump_share(&mut self) {
        let mut events = Vec::new();
        if let Some(sharing) = self.sharing.as_mut() {
            while let Some(event) = sharing.try_event() {
                events.push(event);
            }
        }
        for event in events {
            match event {
                sharing_ui::ShareEvent::HostStarted { pane, handle, result } => {
                    self.host_started(pane, handle, result);
                }
                sharing_ui::ShareEvent::Attached(attached) => {
                    self.attaching = false;
                    self.attach_error = None;
                    if let Some(window) = self.attach_window.take() {
                        window.window.close();
                    }
                    self.add_remote_tab(attached);
                }
                sharing_ui::ShareEvent::AttachFailed(reason) => {
                    self.attaching = false;
                    self.attach_error = Some(reason);
                }
                sharing_ui::ShareEvent::Notice(text) => eprintln!("winter: share: {text}"),
            }
        }

        for index in 0..self.tabs.len() {
            let Some(tab) = self.tabs.get_mut(index) else {
                continue;
            };
            for pane in &mut tab.panes {
                let Some(hosting) = pane.hosting.as_mut() else {
                    continue;
                };
                let Some(tee) = pane.tee.as_mut() else {
                    continue;
                };
                while let Some(event) = tee.try_event() {
                    match event {
                        winter_share::Event::Join { id, name, endpoint, .. } => {
                            hosting.roster.joined_with_endpoint(&name, &endpoint);
                            pane.pending_joins.push(id);
                        }
                        winter_share::Event::Left { name } => {
                            let endpoint = hosting
                                .roster
                                .people
                                .iter()
                                .find(|person| person.name == name && person.role != Role::Host)
                                .map(|person| person.endpoint.clone());
                            match endpoint {
                                Some(endpoint) if !endpoint.is_empty() => {
                                    hosting.roster.left_endpoint(&endpoint);
                                }
                                _ => hosting.roster.left(&name),
                            }
                        }
                        winter_share::Event::Failed(reason) => hosting.error = Some(reason),
                    }
                }
                // A keyframe may only be taken at a parser boundary, so a join
                // that lands mid-sequence waits for a later tick (ADR 094).
                if !pane.pending_joins.is_empty() && pane.control.is_at_boundary() {
                    let keyframe = pane.control.rehydration();
                    for join in pane.pending_joins.drain(..) {
                        tee.serve_keyframe(join, &keyframe);
                    }
                }
            }
        }
    }

    /// Takes a pane's tee back once its host has bound, or records the failure.
    fn host_started(&mut self, id: PaneId, handle: TeeHandle, result: Result<String, String>) {
        for index in 0..self.tabs.len() {
            let Some(tab) = self.tabs.get_mut(index) else {
                continue;
            };
            let Some(pane) = tab.pane_mut(id) else {
                continue;
            };
            let Some(hosting) = pane.hosting.as_mut() else {
                // The pane stopped being a host while the endpoint was binding;
                // dropping the handle closes it.
                return;
            };
            hosting.started = true;
            match result {
                Ok(_) if hosting.stopped => {
                    // The user stopped while the endpoint was binding. Keep the
                    // handle: the tee yields a new session on the next start.
                    handle.stop();
                    pane.tee = Some(handle);
                }
                Ok(ticket) => {
                    hosting.ticket = Some(ticket);
                    pane.tee = Some(handle);
                }
                Err(error) => {
                    hosting.error = Some(error);
                    pane.tee = Some(handle);
                }
            }
            return;
        }
    }

    /// Opens a tab over a joined session, sized to the host's grid.
    fn add_remote_tab(&mut self, attached: sharing_ui::Attached) {
        let sharing_ui::Attached {
            remote,
            size,
            host,
            viewer,
        } = attached;
        let cells = remote_cells(size);
        let id = PaneId(self.next_pane);
        let mut control = Control::new(Box::new(remote), cells);
        // Only the host answers the program; a viewer's reply would be a second
        // answer (ADR 094).
        control.set_answer_queries(false);
        let Some(pane_fonts) = fonts(self.font_size, cells, self.scale) else {
            return;
        };
        let (renderer, shared) = renderer_for(pane_fonts, cells, self.gl.clone());
        self.next_pane += 1;

        self.tabs.add(Tab {
            panes: vec![Pane {
                id,
                control,
                view: View::new(),
                sides: ModifierSides::default(),
                title: Some(host.clone()),
                program: "winter".to_string(),
                find: FindBar::default(),
                renderer,
                shared,
                gl: self.gl.clone(),
                grid: cells,
                remote: true,
                tee: None,
                hosting: None,
                viewer: Some(viewer),
                pending_joins: Vec::new(),
            }],
            layout: Layout::leaf(id),
            focused: id,
            terminal: self.template.clone(),
            title: host,
        });
        self.focus_active();
    }

    /// Closes the connected-user panel and hides its dock if no other panel
    /// remains there.
    pub(crate) fn close_share_users(&mut self) {
        if let Some(panel) = self.share_users.take() {
            self.side_right.remove(&panel.widget);
        }
        self.side_right.set_visible(self.side_right.first_child().is_some());
    }

    /// Refreshes the connected-user panel, or closes it when its pane or
    /// session ends.
    pub(crate) fn refresh_users(&mut self) {
        let Some(pane) = self.share_users.as_ref().map(|panel| panel.pane) else {
            return;
        };
        let snapshot = pane_in(&self.tabs, pane).map(Snapshot::of);
        match snapshot {
            Some(snapshot) if snapshot.hosting && !snapshot.stopped => {
                if let Some(panel) = self.share_users.as_mut() {
                    panel.refresh(&snapshot);
                }
            }
            _ => self.close_share_users(),
        }
    }

    /// The shared pane the notice and palette describe: the focused host, or
    /// the tab's first host when focus is elsewhere.
    pub(crate) fn active_shared_pane(&self) -> Option<&Pane> {
        let tab = self.tabs.active()?;
        tab.focused_pane()
            .filter(|pane| notice_visible(pane))
            .or_else(|| tab.panes.iter().find(|pane| notice_visible(pane)))
    }

    /// Rebuilds an open palette when the active shared pane's roster changes.
    pub(crate) fn refresh_palette_share(&mut self) {
        let signature = self
            .active_shared_pane()
            .map(|pane| {
                let snapshot = Snapshot::of(pane);
                let mut signature = pane.id.0.to_string();
                signature.push('|');
                signature.push_str(&roster_signature(&snapshot));
                signature
            })
            .unwrap_or_default();
        if signature == self.share_palette_signature {
            return;
        }
        self.share_palette_signature = signature;
        if self.commands.open {
            self.rebuild_commands();
        }
    }

    /// Refreshes the open share window, or closes it when its pane is gone.
    pub(crate) fn refresh_share(&mut self) {
        let Some(pane) = self.share_window.as_ref().map(|window| window.pane) else {
            return;
        };
        let snapshot = pane_in(&self.tabs, pane).map(Snapshot::of);
        match snapshot {
            Some(snapshot) => {
                if let Some(window) = self.share_window.as_mut() {
                    window.refresh(&snapshot);
                }
            }
            None => {
                if let Some(window) = self.share_window.take() {
                    window.window.close();
                }
            }
        }
    }

    /// Refreshes the attach window's button and status line.
    pub(crate) fn refresh_attach(&mut self) {
        let Some(window) = self.attach_window.as_ref() else {
            return;
        };
        window.join.set_sensitive(!self.attaching);
        let status = match (&self.attach_error, self.attaching) {
            (Some(error), _) => error.clone(),
            (None, true) => "Connecting\u{2026}".to_string(),
            (None, false) => String::new(),
        };
        if window.status.text().as_str() != status {
            window.status.set_text(&status);
        }
    }
}

impl Shell {
    /// Updates the in-pane share notice from the active tab.
    pub(crate) fn refresh_notice(&mut self) {
        let Some((id, text, has_ticket)) = self.notice_state() else {
            self.hide_notice();
            return;
        };
        self.share_notice.pane = Some(id);
        if self.share_notice.shown != text {
            self.share_notice.label.set_text(&text);
            self.share_notice.shown = text;
        }
        self.share_notice.copy.set_visible(has_ticket);
        if let Some(rect) = self.pane_rect(id) {
            let (end, bottom) = notice_margins(self.pane_area(), rect);
            self.share_notice.widget.set_margin_end(end);
            self.share_notice.widget.set_margin_bottom(bottom);
        }
        let confirming = self
            .share_notice
            .copied_at
            .is_some_and(|at| at.elapsed() < NOTICE_COPIED);
        self.share_notice
            .icons
            .set_visible_child_name(if confirming { "check" } else { "copy" });
        if confirming {
            self.share_notice.copy.add_css_class("copied");
        } else {
            self.share_notice.copy.remove_css_class("copied");
        }
        self.share_notice.widget.set_visible(true);
    }

    /// The pane the notice describes: the focused pane when it is the host,
    /// else the tab's first host.
    fn notice_state(&self) -> Option<(PaneId, String, bool)> {
        let pane = self.active_shared_pane()?;
        let hosting = pane.hosting.as_ref()?;
        Some((pane.id, notice_text(hosting), hosting.ticket.is_some()))
    }

    /// Hides the notice and forgets the pane it described.
    fn hide_notice(&mut self) {
        self.share_notice.pane = None;
        self.share_notice.copied_at = None;
        self.share_notice.widget.set_visible(false);
    }

    /// Copies the noticed pane's ticket and starts the check.
    fn copy_notice_ticket(&mut self) {
        let Some(id) = self.share_notice.pane else {
            return;
        };
        let has_ticket = pane_in(&self.tabs, id)
            .and_then(|pane| pane.hosting.as_ref())
            .is_some_and(|hosting| hosting.ticket.is_some());
        if !has_ticket {
            return;
        }
        self.copy_ticket(id);
        self.share_notice.copied_at = Some(Instant::now());
    }

    /// Ends the noticed pane's session and hides the notice.
    fn stop_notice_sharing(&mut self) {
        let Some(id) = self.share_notice.pane else {
            return;
        };
        self.stop_sharing(id);
        self.hide_notice();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_sits_at_the_panes_bottom_right() {
        let area = PaneRect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        };
        assert_eq!(notice_margins(area, area), (NOTICE_MARGIN, NOTICE_MARGIN));

        let left = PaneRect {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 600.0,
        };
        assert_eq!(notice_margins(area, left), (400 + NOTICE_MARGIN, NOTICE_MARGIN));

        let top = PaneRect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 300.0,
        };
        assert_eq!(notice_margins(area, top), (NOTICE_MARGIN, 300 + NOTICE_MARGIN));
    }

    #[test]
    fn the_status_keeps_the_ticket_out_of_the_notice() {
        let mut hosting = sharing_ui::Hosting::starting();
        assert_eq!(notice_text(&hosting).as_str(), "Starting share\u{2026}");

        hosting.ticket = Some("ticket#0123456789abcdef".to_string());
        assert_eq!(notice_text(&hosting).as_str(), "Sharing");

        let mut failed = sharing_ui::Hosting::starting();
        failed.error = Some("no network".to_string());
        assert_eq!(notice_text(&failed).as_str(), "Share failed: no network");
    }
}
