//! The GTK share and attach windows (ADR 094).
//!
//! The transport lives in `winter_share::bridge`; this module is only widgets.
//! A share window is bound to the pane it was opened for, so switching tabs
//! does not move it, and the shell refreshes it once a tick (the roster changes
//! while the window is up). The attach window is one entry, one Join button and
//! the line that says what the join said.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{ApplicationWindow, gdk, glib};
use gtk4 as gtk;

use winter::find::FindBar;
use winter::input::ModifierSides;
use winter::layout::{Layout, PaneId};
use winter::view::View;
use winter_share::bridge as sharing_ui;
use winter_share::{Person, Role, TeeHandle};

use super::{Control, Pane, Shell, Tab, Tabs, fonts, remote_cells, renderer_for};

/// The share window's opening size in logical pixels; the height fits the hint,
/// the ticket and a roster row without scrolling.
const SHARE_WIDTH: i32 = 520;
const SHARE_HEIGHT: i32 = 320;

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
        join.connect_clicked(move |_| {
            if let Some(shell) = owner.upgrade()
                && let Ok(mut shell) = shell.try_borrow_mut()
            {
                shell.attach_join(&field.text());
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

impl ShareWindow {
    /// Updates the widgets from a snapshot, rebuilding the roster only when it
    /// changed.
    fn refresh(&mut self, snapshot: &Snapshot) {
        let mut dirty = false;
        let state = if let Some(error) = &snapshot.error {
            error.clone()
        } else if !snapshot.hosting {
            if snapshot.remote {
                "This tab is someone else's session, so there is nothing on this side to share.".to_string()
            } else {
                "This pane cannot be shared in this session.".to_string()
            }
        } else if snapshot.stopped {
            "Sharing has ended. The shell kept running; a pane is shared once per run, so a new \
             session needs a new tab."
                .to_string()
        } else if !snapshot.started {
            "Starting\u{2026}".to_string()
        } else {
            String::new()
        };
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

        let mut signature = String::new();
        for person in &snapshot.people {
            signature.push_str(&person.name);
            signature.push(':');
            signature.push_str(role_name(person.role));
            signature.push('|');
        }
        signature.push_str(if snapshot.stopped { "stopped" } else { "live" });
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
                let name = person.name.clone();
                button.connect_clicked(move |_| {
                    if let Some(shell) = owner.upgrade()
                        && let Ok(mut shell) = shell.try_borrow_mut()
                    {
                        shell.share_role(pane, &name, role);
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
    /// Starts a host on the focused pane if it has none, and reports whether a
    /// shareable pane was found.
    pub(crate) fn start_sharing(&mut self) -> bool {
        let Some(pane) = self.tabs.active_mut().and_then(|tab| tab.focused_pane_mut()) else {
            return false;
        };
        // A remote pane is already someone else's pty; re-sharing it is not in
        // this milestone.
        if pane.remote {
            return false;
        }
        if pane.hosting.is_none() {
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

    /// Grants or revokes one viewer's driver role.
    pub(crate) fn share_role(&mut self, id: PaneId, name: &str, role: Role) {
        for index in 0..self.tabs.len() {
            let Some(tab) = self.tabs.get_mut(index) else {
                continue;
            };
            let Some(pane) = tab.pane_mut(id) else {
                continue;
            };
            if let Some(hosting) = pane.hosting.as_mut() {
                hosting.roster.set_role(name, role);
            }
            if let Some(tee) = pane.tee.as_ref() {
                tee.set_role(name, role);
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
    pub(crate) fn attach_join(&mut self, ticket: &str) {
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
        sharing.attach(ticket, "viewer");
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
                        winter_share::Event::Join { id, name, .. } => {
                            hosting.roster.joined(&name);
                            pane.pending_joins.push(id);
                        }
                        winter_share::Event::Left { name } => hosting.roster.left(&name),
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
                Ok(_) if hosting.stopped => handle.stop(),
                Ok(ticket) => {
                    hosting.ticket = Some(ticket);
                    pane.tee = Some(handle);
                }
                Err(error) => hosting.error = Some(error),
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
