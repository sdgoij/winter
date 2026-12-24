//! The macOS share notice and the roster and attach windows (ADR 094).
//!
//! The transport lives in `winter_share::bridge`; this module is only AppKit
//! views. A shared pane draws a translucent card at its bottom-right with the
//! live status, a copy button and a close button. Starting a share never opens a
//! window, so a pane is never shared without the user seeing it; invoking the
//! action again on the shared pane opens the roster window.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSBezelStyle, NSButton, NSColor, NSEvent, NSFont, NSPopUpButton, NSTextField, NSView, NSWindow,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use extensions::ui;
use winter::layout::PaneId;
use winter_share::Role;
use winter_share::bridge::Hosting;

use super::shell::{Shell, share_action_id};

/// The notice's width cap, inset and height, in points.
///
/// The card sits at the pane's bottom-right: it clears the prompt, which sits at
/// the bottom-left, and stays on screen while the pane is shared (ADR 094).
const NOTICE_WIDTH: f64 = 240.0;
const NOTICE_MARGIN: f64 = 12.0;
const NOTICE_HEIGHT: f64 = 42.0;
/// How long the copy button shows its confirmation, in milliseconds.
const COPIED_MILLIS: f64 = 900.0;
/// How far the copy button grows during its confirmation, and over how long.
const COPY_PULSE: f64 = 0.12;
const COPY_GROWTH: f64 = 0.35;
/// The inner padding and the gap between the label and the buttons.
const PAD: f64 = 12.0;
const GAP: f64 = 10.0;
const BUTTON: f64 = 24.0;
/// The icon Users button needs beside Copy ticket.
const USERS_WIDTH: f64 = BUTTON;
/// Below this width the notice keeps its original Copy/Close layout.
const USERS_MIN_WIDTH: f64 = 180.0;

/// The copy and check glyphs: two overlapping squares, and a tick.
const COPY_GLYPH: &str = "\u{29c9}";
const CHECK_GLYPH: &str = "\u{2713}";
const CLOSE_GLYPH: &str = "\u{2715}";
const USERS_GLYPH: &str = "\u{1f465}";

/// What the notice shows and where it goes.
pub(crate) struct NoticeState {
    pub pane: PaneId,
    pub text: String,
    pub has_ticket: bool,
    pub copied_at: Option<Instant>,
    pub rect: NSRect,
}

/// The area a share notice covers, for the card's own frame.
///
/// It mirrors the bottom-right anchor and margin, and clamps to the pane so a
/// narrow pane shrinks the card rather than pushing it off screen.
pub(crate) fn notice_rect(pane: NSRect) -> NSRect {
    let width = (pane.size.width - 2.0 * NOTICE_MARGIN).clamp(0.0, NOTICE_WIDTH);
    let height = NOTICE_HEIGHT.min((pane.size.height - NOTICE_MARGIN).max(0.0));
    NSRect::new(
        NSPoint::new(
            pane.origin.x + pane.size.width - NOTICE_MARGIN - width,
            pane.origin.y + pane.size.height - NOTICE_MARGIN - height,
        ),
        NSSize::new(width, height),
    )
}

/// The line the notice shows. The ticket itself is never printed: it is long
/// and nobody reads it, so the copy button is the only way to get it.
pub(crate) fn notice_text(hosting: &winter_share::bridge::Hosting) -> String {
    if hosting.ticket.is_some() {
        "Sharing".to_string()
    } else if let Some(error) = hosting.error.as_deref() {
        format!("Share failed: {error}")
    } else {
        "Starting share\u{2026}".to_string()
    }
}

/// The scale the copy button takes while it confirms a click.
///
/// The shell repaints every 16 ms, so this is a two-step pulse computed from the
/// elapsed time rather than a toolkit animation: it grows quickly, settles just
/// as quickly, and then stays at 1.
fn copy_scale(elapsed: f64) -> f64 {
    if elapsed < COPY_PULSE {
        1.0 + COPY_GROWTH * (elapsed / COPY_PULSE)
    } else if elapsed < 2.0 * COPY_PULSE {
        1.0 + COPY_GROWTH * (1.0 - (elapsed - COPY_PULSE) / COPY_PULSE)
    } else {
        1.0
    }
}

/// The action a notice button performs.
#[derive(Clone, Copy)]
enum NoticeAction {
    Copy,
    Users,
    Close,
}

/// The shell a notice button calls back into.
struct TargetIvars {
    shell: Rc<RefCell<Shell>>,
    action: NoticeAction,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. The ivars hold the
    // shell's `Rc` and a plain Rust enum; the class is main-thread only.
    #[unsafe(super(objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinterShareTarget"]
    #[ivars = TargetIvars]
    struct NoticeTarget;

    impl NoticeTarget {
        #[unsafe(method(activate:))]
        fn activate(&self, _sender: Option<&AnyObject>) {
            let ivars = self.ivars();
            let Ok(mut shell) = ivars.shell.try_borrow_mut() else {
                return;
            };
            match ivars.action {
                NoticeAction::Copy => shell.copy_notice_ticket(),
                NoticeAction::Users => shell.open_notice_users(),
                NoticeAction::Close => shell.stop_notice_sharing(),
            }
        }
    }
);

impl NoticeTarget {
    fn new(shell: Rc<RefCell<Shell>>, action: NoticeAction, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars { shell, action });
        // SAFETY: NSObject's initializer on the main thread with an allocated
        // instance of this subclass.
        unsafe { msg_send![super(this), init] }
    }
}

/// The card's view: it owns a press or a wheel so neither reaches the terminal
/// behind it, exactly as an extension card does (ADR 093).
struct ViewIvars;

define_class!(
    // SAFETY: NSView has no subclassing requirements this view does not meet,
    // and the class is main-thread only, like the terminal view.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinterShareNoticeView"]
    #[ivars = ViewIvars]
    struct NoticeView;

    impl NoticeView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {}

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _event: &NSEvent) {}

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {}

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {}

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, _event: &NSEvent) {}

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, _event: &NSEvent) {}

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, _event: &NSEvent) {}

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, _event: &NSEvent) {
            // The notice has no scroller; the wheel is the notice's and must not
            // scroll the terminal behind it.
        }
    }
);

impl NoticeView {
    fn new(frame: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ViewIvars);
        // SAFETY: NSView's designated initializer, on the main thread with an
        // allocated instance of this subclass.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setBackgroundColor(Some(&background().CGColor()));
            layer.setBorderColor(Some(&border().CGColor()));
            layer.setBorderWidth(1.0);
            layer.setCornerRadius(8.0);
            layer.setMasksToBounds(true);
        }
        view
    }
}

/// The in-pane notice's views, kept so a tick can update them in place.
pub(crate) struct Notice {
    view: Retained<NoticeView>,
    label: Retained<NSTextField>,
    copy: Retained<NSButton>,
    users: Retained<NSButton>,
    close: Retained<NSButton>,
    /// The buttons' targets, kept because AppKit's own target is unretained.
    #[allow(dead_code)]
    targets: Vec<Retained<NoticeTarget>>,
    /// The status the label already shows, so a frame only rewrites on change.
    shown: String,
    /// Whether the copy button showed its check on the last frame.
    confirming: bool,
    visible: bool,
}

impl Notice {
    /// Builds the notice, hidden until a pane is shared.
    pub(crate) fn new(shell: Rc<RefCell<Shell>>, mtm: MainThreadMarker) -> Self {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(NOTICE_WIDTH, NOTICE_HEIGHT));
        let view = NoticeView::new(frame, mtm);

        let label = NSTextField::labelWithString(&NSString::from_str("Sharing"), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        label.setTextColor(Some(&text()));
        view.addSubview(&label);

        let copy_target = NoticeTarget::new(Rc::clone(&shell), NoticeAction::Copy, mtm);
        let users_target = NoticeTarget::new(Rc::clone(&shell), NoticeAction::Users, mtm);
        let close_target = NoticeTarget::new(shell, NoticeAction::Close, mtm);

        let copy = button(COPY_GLYPH, copy_target.as_ref(), mtm);
        copy.setToolTip(Some(&NSString::from_str("Copy ticket")));
        copy.setWantsLayer(true);
        view.addSubview(&copy);

        let users = button(USERS_GLYPH, users_target.as_ref(), mtm);
        users.setToolTip(Some(&NSString::from_str("Show connected users")));
        view.addSubview(&users);

        let close = button(CLOSE_GLYPH, close_target.as_ref(), mtm);
        close.setToolTip(Some(&NSString::from_str("Stop sharing")));
        view.addSubview(&close);

        view.setHidden(true);
        Self {
            view,
            label,
            copy,
            users,
            close,
            targets: vec![copy_target, users_target, close_target],
            shown: String::new(),
            confirming: false,
            visible: false,
        }
    }

    /// The view the controller adds to the window.
    pub(crate) fn view(&self) -> &NSView {
        &self.view
    }

    /// Shows, moves or hides the notice to match the shell's state.
    pub(crate) fn apply(&mut self, state: Option<&NoticeState>) {
        let Some(state) = state.filter(|state| state.rect.size.width >= 60.0 && state.rect.size.height > 0.0) else {
            if self.visible {
                self.visible = false;
                self.view.setHidden(true);
            }
            return;
        };

        if self.shown != state.text {
            self.label.setStringValue(&NSString::from_str(&state.text));
            self.shown.clone_from(&state.text);
        }
        self.copy.setHidden(!state.has_ticket);

        let elapsed = state
            .copied_at
            .map(|at| at.elapsed().as_secs_f64())
            .filter(|seconds| *seconds < COPIED_MILLIS / 1000.0);
        let confirming = elapsed.is_some();
        if self.confirming != confirming {
            self.confirming = confirming;
            self.copy
                .setTitle(&NSString::from_str(if confirming { CHECK_GLYPH } else { COPY_GLYPH }));
            paint_copy(&self.copy, confirming);
        }

        let width = state.rect.size.width;
        let height = state.rect.size.height;
        self.view.setFrame(state.rect);

        let close_x = width - PAD - BUTTON;
        let users_visible = width >= USERS_MIN_WIDTH;
        let users_x = close_x - GAP - USERS_WIDTH;
        let copy_x = if users_visible {
            users_x - GAP - BUTTON
        } else {
            close_x - GAP - BUTTON
        };
        let button_y = (height - BUTTON) / 2.0;
        let label_right = if state.has_ticket {
            copy_x - GAP
        } else if users_visible {
            users_x - GAP
        } else {
            close_x - GAP
        };
        self.label.setFrame(NSRect::new(
            NSPoint::new(PAD, (height - 18.0) / 2.0),
            NSSize::new((label_right - PAD).max(1.0), 18.0),
        ));
        self.close.setFrame(NSRect::new(
            NSPoint::new(close_x, button_y),
            NSSize::new(BUTTON, BUTTON),
        ));
        self.users.setHidden(!users_visible);
        if users_visible {
            self.users.setFrame(NSRect::new(
                NSPoint::new(users_x, button_y),
                NSSize::new(USERS_WIDTH, BUTTON),
            ));
        }

        let scale = elapsed.map_or(1.0, copy_scale);
        let size = BUTTON * scale;
        self.copy.setFrame(NSRect::new(
            NSPoint::new(copy_x - (size - BUTTON) / 2.0, (height - size) / 2.0),
            NSSize::new(size, size),
        ));

        self.visible = true;
        self.view.setHidden(false);
    }
}

fn button(title: &str, target: &NoticeTarget, mtm: MainThreadMarker) -> Retained<NSButton> {
    let button = NSButton::initWithFrame(
        NSButton::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(BUTTON, BUTTON)),
    );
    button.setTitle(&NSString::from_str(title));
    button.setBordered(false);
    button.setBezelStyle(NSBezelStyle::Push);
    button.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    // SAFETY: the target is retained by the notice and outlives the button,
    // and `activate:` is the method that target implements.
    unsafe {
        button.setTarget(Some(target));
        button.setAction(Some(sel!(activate:)));
    }
    button
}

fn paint_copy(button: &NSButton, confirming: bool) {
    let Some(layer) = button.layer() else {
        return;
    };
    let color = if confirming {
        NSColor::colorWithSRGBRed_green_blue_alpha(46.0 / 255.0, 160.0 / 255.0, 86.0 / 255.0, 0.9)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.18)
    };
    layer.setBackgroundColor(Some(&color.CGColor()));
    layer.setCornerRadius(4.0);
}

fn background() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(26.0 / 255.0, 28.0 / 255.0, 34.0 / 255.0, 0.82)
}

fn border() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(92.0 / 255.0, 94.0 / 255.0, 104.0 / 255.0, 0.75)
}

fn text() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(242.0 / 255.0, 242.0 / 255.0, 245.0 / 255.0, 1.0)
}

/// Builds the pane-bound Users side panel from the current roster.
pub(crate) fn users_panel(id: PaneId, hosting: &Hosting) -> ui::Panel {
    let mut people = Vec::new();
    for person in &hosting.roster.people {
        let role = match person.role {
            Role::Host => "host",
            Role::Driver => "can type",
            Role::Viewer => "watching",
        };
        let mut children = vec![panel_label(format!("{} ({role})", person.name))];
        if person.role != Role::Host && hosting.started && !hosting.stopped {
            let (operation, label) = typing_action(person.role);
            children.push(panel_stack(
                ui::Direction::Row,
                6,
                vec![
                    panel_button(id, operation, label, &person.endpoint),
                    panel_button(id, "kick", "Kick", &person.endpoint),
                    panel_button(id, "ban", "Ban", &person.endpoint),
                ],
            ));
        }
        people.push(panel_stack(ui::Direction::Column, 4, children));
    }
    ui::Panel {
        slot: ui::Slot::Side,
        anchor: ui::Anchor::TopRight,
        edge: ui::Edge::Right,
        title: Some("Users".to_string()),
        width: Some(360),
        root: panel_stack(ui::Direction::Column, 8, people),
    }
}

fn panel_label(text: String) -> ui::Node {
    ui::Node::Label(ui::Label {
        id: None,
        text,
        tone: ui::Tone::Normal,
        weight: ui::Weight::Normal,
        selectable: false,
    })
}

/// The label and share operation for a viewer's typing toggle.
fn typing_action(role: Role) -> (&'static str, &'static str) {
    if role == Role::Driver {
        ("revoke", "Revoke typing")
    } else {
        ("grant", "Allow typing")
    }
}

fn typing_label(role: Role) -> &'static str {
    typing_action(role).1
}

fn panel_button(id: PaneId, operation: &str, label: &str, endpoint: &str) -> ui::Node {
    ui::Node::Button(ui::Button {
        id: Some(share_action_id(id, operation, endpoint)),
        label: label.to_string(),
        command: None,
        tone: ui::Tone::Normal,
    })
}

fn panel_stack(direction: ui::Direction, gap: u32, children: Vec<ui::Node>) -> ui::Node {
    ui::Node::Stack(ui::Stack {
        id: None,
        direction,
        gap,
        padding: 0,
        align: ui::Align::Start,
        grow: false,
        children,
    })
}

/// The roster window's buttons, each of which acts on the people pop-up.
#[derive(Clone, Copy)]
enum RosterAction {
    ToggleTyping,
    Copy,
    Stop,
}

struct RosterTargetIvars {
    shell: Rc<RefCell<Shell>>,
    pane: PaneId,
    action: RosterAction,
    people: Retained<NSPopUpButton>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. The ivars hold the
    // shell's `Rc`, a pane id and AppKit objects owned by the window.
    #[unsafe(super(objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinterRosterTarget"]
    #[ivars = RosterTargetIvars]
    struct RosterTarget;

    impl RosterTarget {
        #[unsafe(method(activate:))]
        fn activate(&self, _sender: Option<&AnyObject>) {
            let ivars = self.ivars();
            let name = ivars
                .people
                .titleOfSelectedItem()
                .map(|title| title.to_string());
            let Ok(mut shell) = ivars.shell.try_borrow_mut() else {
                return;
            };
            match ivars.action {
                RosterAction::ToggleTyping => {
                    if let Some(name) = name {
                        let role = shell
                            .hosting(ivars.pane)
                            .and_then(|hosting| {
                                hosting
                                    .roster
                                    .people
                                    .iter()
                                    .find(|person| person.name == name && person.role != Role::Host)
                            })
                            .map(|person| match person.role {
                                Role::Driver => Role::Viewer,
                                _ => Role::Driver,
                            });
                        if let Some(role) = role {
                            shell.share_role(ivars.pane, &name, role);
                        }
                    }
                }
                RosterAction::Copy => shell.copy_ticket(ivars.pane),
                RosterAction::Stop => shell.stop_sharing(ivars.pane),
            }
        }
    }
);

impl RosterTarget {
    fn new(
        shell: Rc<RefCell<Shell>>,
        pane: PaneId,
        action: RosterAction,
        people: Retained<NSPopUpButton>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RosterTargetIvars {
            shell,
            pane,
            action,
            people,
        });
        // SAFETY: NSObject's initializer on the main thread with an allocated
        // instance of this subclass.
        unsafe { msg_send![super(this), init] }
    }
}

/// The roster window: who is attached, who may type, and the session's controls.
pub(crate) struct RosterWindow {
    window: Retained<NSWindow>,
    pub(crate) pane: PaneId,
    status: Retained<NSTextField>,
    people: Retained<NSPopUpButton>,
    typing: Retained<NSButton>,
    copy: Retained<NSButton>,
    stop: Retained<NSButton>,
    #[allow(dead_code)]
    targets: Vec<Retained<RosterTarget>>,
}

const ROSTER_WIDTH: f64 = 460.0;
const ROSTER_HEIGHT: f64 = 300.0;

impl RosterWindow {
    /// Builds the window for `pane` and shows it.
    pub(crate) fn open(shell: Rc<RefCell<Shell>>, pane: PaneId, mtm: MainThreadMarker) -> Self {
        // SAFETY: every window and control is created on the main thread, which
        // AppKit requires.
        unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(ROSTER_WIDTH, ROSTER_HEIGHT)),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setTitle(&NSString::from_str("Share this tab"));
            window.setReleasedWhenClosed(false);
            window.center();

            let view = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(ROSTER_WIDTH, ROSTER_HEIGHT)),
            );
            window.setContentView(Some(&view));

            let status = NSTextField::labelWithString(&NSString::from_str("Sharing"), mtm);
            status.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            status.setFrame(NSRect::new(
                NSPoint::new(20.0, 246.0),
                NSSize::new(ROSTER_WIDTH - 40.0, 36.0),
            ));
            view.addSubview(&status);

            let hint = NSTextField::labelWithString(
                &NSString::from_str(
                    "Anyone with the ticket can watch this tab. Granting typing lets them run commands as you.",
                ),
                mtm,
            );
            hint.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
            hint.setFrame(NSRect::new(
                NSPoint::new(20.0, 204.0),
                NSSize::new(ROSTER_WIDTH - 40.0, 30.0),
            ));
            view.addSubview(&hint);

            let people = NSPopUpButton::initWithFrame_pullsDown(
                NSPopUpButton::alloc(mtm),
                NSRect::new(NSPoint::new(20.0, 166.0), NSSize::new(ROSTER_WIDTH - 40.0, 26.0)),
                false,
            );
            view.addSubview(&people);

            let typing = push_button("Allow typing", mtm);
            typing.setFrame(NSRect::new(NSPoint::new(20.0, 126.0), NSSize::new(130.0, 26.0)));
            view.addSubview(&typing);

            let copy = push_button("Copy ticket", mtm);
            copy.setFrame(NSRect::new(NSPoint::new(20.0, 34.0), NSSize::new(120.0, 26.0)));
            view.addSubview(&copy);

            let stop = push_button("Stop sharing", mtm);
            stop.setFrame(NSRect::new(
                NSPoint::new(ROSTER_WIDTH - 140.0, 34.0),
                NSSize::new(120.0, 26.0),
            ));
            view.addSubview(&stop);

            let targets = vec![
                RosterTarget::new(Rc::clone(&shell), pane, RosterAction::ToggleTyping, people.clone(), mtm),
                RosterTarget::new(Rc::clone(&shell), pane, RosterAction::Copy, people.clone(), mtm),
                RosterTarget::new(shell, pane, RosterAction::Stop, people.clone(), mtm),
            ];
            for (button, target) in [&typing, &copy, &stop].into_iter().zip(&targets) {
                button.setTarget(Some(target));
                button.setAction(Some(sel!(activate:)));
            }

            window.makeKeyAndOrderFront(None);
            Self {
                window,
                pane,
                status,
                people,
                typing,
                copy,
                stop,
                targets,
            }
        }
    }

    /// Shows the window again, for a second invocation on the same pane.
    pub(crate) fn show(&self) {
        self.window.makeKeyAndOrderFront(None);
    }

    pub(crate) fn close(&self) {
        self.window.close();
    }

    /// Rewrites the status and the people pop-up from the host's current state.
    pub(crate) fn refresh(&self, hosting: Option<&Hosting>) {
        let Some(hosting) = hosting else {
            self.status.setStringValue(&NSString::from_str("Sharing has ended."));
            self.set_enabled(false, false, None);
            return;
        };
        if hosting.stopped {
            self.status
                .setStringValue(&NSString::from_str("Sharing has ended. The shell kept running."));
            self.set_enabled(false, false, None);
            return;
        }

        let people: Vec<String> = hosting.roster.people.iter().map(|person| person.name.clone()).collect();
        let shown: Vec<String> = (0..self.people.numberOfItems())
            .map(|index| self.people.itemTitleAtIndex(index).to_string())
            .collect();
        if shown != people {
            let selected = self.people.titleOfSelectedItem().map(|title| title.to_string());
            self.people.removeAllItems();
            for name in &people {
                self.people.addItemWithTitle(&NSString::from_str(name));
            }
            if let Some(selected) = selected
                && let Some(index) = people.iter().position(|name| *name == selected)
            {
                self.people.selectItemAtIndex(index as isize);
            }
        }

        let roster = hosting
            .roster
            .people
            .iter()
            .map(|person| {
                let role = match person.role {
                    Role::Host => "host",
                    Role::Driver => "can type",
                    Role::Viewer => "watching",
                };
                format!("{} ({role})", person.name)
            })
            .collect::<Vec<_>>()
            .join("  ");
        let starting = if hosting.ticket.is_some() {
            String::new()
        } else {
            " Starting\u{2026}".to_string()
        };
        let error = hosting
            .error
            .as_deref()
            .map_or(String::new(), |error| format!(" {error}"));
        self.status
            .setStringValue(&NSString::from_str(&format!("{roster}{starting}{error}")));
        let selected = self.people.titleOfSelectedItem().and_then(|title| {
            let name = title.to_string();
            hosting
                .roster
                .people
                .iter()
                .find(|person| person.name == name)
                .map(|person| person.role)
        });
        self.set_enabled(hosting.ticket.is_some(), hosting.started && !hosting.stopped, selected);
    }

    fn set_enabled(&self, copy: bool, stop: bool, selected: Option<Role>) {
        self.copy.setEnabled(copy);
        self.stop.setEnabled(stop);
        self.typing.setEnabled(selected.is_some_and(|role| role != Role::Host));
        let title = typing_label(selected.unwrap_or(Role::Viewer));
        if self.typing.title().to_string() != title {
            self.typing.setTitle(&NSString::from_str(title));
        }
        self.people.setEnabled(true);
    }
}

fn push_button(title: &str, mtm: MainThreadMarker) -> Retained<NSButton> {
    let button = NSButton::initWithFrame(
        NSButton::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(120.0, 26.0)),
    );
    button.setTitle(&NSString::from_str(title));
    button.setBezelStyle(NSBezelStyle::Push);
    button
}

struct AttachTargetIvars {
    shell: Rc<RefCell<Shell>>,
    field: Retained<NSTextField>,
    name: Retained<NSTextField>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. The ivars hold the
    // shell's `Rc` and a field the window owns.
    #[unsafe(super(objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinterAttachTarget"]
    #[ivars = AttachTargetIvars]
    struct AttachTarget;

    impl AttachTarget {
        #[unsafe(method(activate:))]
        fn activate(&self, _sender: Option<&AnyObject>) {
            let ivars = self.ivars();
            let ticket = ivars.field.stringValue().to_string();
            let name = ivars.name.stringValue().to_string();
            if let Ok(mut shell) = ivars.shell.try_borrow_mut() {
                shell.attach_join(&ticket, &name);
            }
        }
    }
);

impl AttachTarget {
    fn new(
        shell: Rc<RefCell<Shell>>,
        field: Retained<NSTextField>,
        name: Retained<NSTextField>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(AttachTargetIvars { shell, field, name });
        // SAFETY: NSObject's initializer on the main thread with an allocated
        // instance of this subclass.
        unsafe { msg_send![super(this), init] }
    }
}

/// The attach window: ticket and optional join-name fields, Join, and its status.
pub(crate) struct AttachWindow {
    window: Retained<NSWindow>,
    join: Retained<NSButton>,
    status: Retained<NSTextField>,
    #[allow(dead_code)]
    target: Retained<AttachTarget>,
}

const ATTACH_WIDTH: f64 = 420.0;
const ATTACH_HEIGHT: f64 = 180.0;

impl AttachWindow {
    /// Builds the window, prefilled from the clipboard, and shows it.
    pub(crate) fn open(shell: Rc<RefCell<Shell>>, mtm: MainThreadMarker) -> Self {
        let clipboard = arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.get_text())
            .unwrap_or_default();
        let default_name = winter_share::default_join_name();
        // SAFETY: every window and control is created on the main thread, which
        // AppKit requires.
        unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(ATTACH_WIDTH, ATTACH_HEIGHT)),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setTitle(&NSString::from_str("Attach to a shared tab"));
            window.setReleasedWhenClosed(false);
            window.center();

            let view = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(ATTACH_WIDTH, ATTACH_HEIGHT)),
            );
            window.setContentView(Some(&view));

            let hint = NSTextField::labelWithString(
                &NSString::from_str(
                    "Paste the ticket the host copied. Attaching opens the session in a new tab; you watch until the host lets you type.",
                ),
                mtm,
            );
            hint.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
            hint.setFrame(NSRect::new(
                NSPoint::new(20.0, 120.0),
                NSSize::new(ATTACH_WIDTH - 40.0, 34.0),
            ));
            view.addSubview(&hint);

            let field = NSTextField::initWithFrame(
                NSTextField::alloc(mtm),
                NSRect::new(NSPoint::new(20.0, 84.0), NSSize::new(ATTACH_WIDTH - 40.0, 24.0)),
            );
            field.setPlaceholderString(Some(&NSString::from_str("Paste a ticket")));
            field.setStringValue(&NSString::from_str(&clipboard));
            view.addSubview(&field);

            let name = NSTextField::initWithFrame(
                NSTextField::alloc(mtm),
                NSRect::new(NSPoint::new(20.0, 54.0), NSSize::new(ATTACH_WIDTH - 40.0, 24.0)),
            );
            name.setPlaceholderString(Some(&NSString::from_str("Optional join name")));
            name.setStringValue(&NSString::from_str(&default_name));
            view.addSubview(&name);

            let join = push_button("Join", mtm);
            join.setFrame(NSRect::new(
                NSPoint::new(ATTACH_WIDTH - 120.0, 20.0),
                NSSize::new(100.0, 26.0),
            ));
            view.addSubview(&join);

            let status = NSTextField::labelWithString(&NSString::from_str(""), mtm);
            status.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            status.setFrame(NSRect::new(
                NSPoint::new(20.0, 20.0),
                NSSize::new(ATTACH_WIDTH - 160.0, 18.0),
            ));
            view.addSubview(&status);

            let target = AttachTarget::new(shell, field, name, mtm);
            join.setTarget(Some(&target));
            join.setAction(Some(sel!(activate:)));

            window.makeKeyAndOrderFront(None);
            Self {
                window,
                join,
                status,
                target,
            }
        }
    }

    pub(crate) fn close(&self) {
        self.window.close();
    }

    /// Updates Join's state and the status line.
    pub(crate) fn refresh(&self, enabled: bool, status: Option<&str>) {
        self.join.setEnabled(enabled);
        self.status
            .setStringValue(&NSString::from_str(status.unwrap_or_default()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_sits_at_the_panes_bottom_right() {
        let area = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 600.0));
        let rect = notice_rect(area);
        assert_eq!(rect.origin.x, 800.0 - NOTICE_MARGIN - NOTICE_WIDTH);
        assert_eq!(rect.origin.y, 600.0 - NOTICE_MARGIN - NOTICE_HEIGHT);
        assert_eq!(rect.size.width, NOTICE_WIDTH);
        assert_eq!(rect.size.height, NOTICE_HEIGHT);
    }

    #[test]
    fn a_narrow_pane_shrinks_the_notice() {
        let pane = NSRect::new(NSPoint::new(10.0, 20.0), NSSize::new(100.0, 300.0));
        let rect = notice_rect(pane);
        assert_eq!(rect.size.width, 100.0 - 2.0 * NOTICE_MARGIN);
        assert_eq!(rect.origin.x, 10.0 + NOTICE_MARGIN);
    }

    #[test]
    fn the_copy_button_pulses_once_then_settles() {
        assert_eq!(copy_scale(0.0), 1.0);
        assert!(copy_scale(COPY_PULSE) > 1.3);
        assert!((copy_scale(2.0 * COPY_PULSE) - 1.0).abs() < f64::EPSILON);
        assert_eq!(copy_scale(100.0), 1.0);
    }

    #[test]
    fn each_viewer_row_has_one_typing_toggle() {
        let mut hosting = Hosting::starting();
        hosting.started = true;
        hosting.ticket = Some("ticket#0123456789abcdef".to_string());
        hosting.roster.joined_with_endpoint("alice", "endpoint-a");
        hosting.roster.joined_with_endpoint("bob", "endpoint-b");
        hosting.roster.set_role_endpoint("endpoint-a", Role::Driver);

        let panel = users_panel(PaneId(7), &hosting);
        let mut buttons = Vec::new();
        collect_buttons(&panel.root, &mut buttons);
        assert_eq!(
            buttons,
            vec![
                ("share:revoke:7:endpoint-a".to_string(), "Revoke typing".to_string()),
                ("share:kick:7:endpoint-a".to_string(), "Kick".to_string()),
                ("share:ban:7:endpoint-a".to_string(), "Ban".to_string()),
                ("share:grant:7:endpoint-b".to_string(), "Allow typing".to_string()),
                ("share:kick:7:endpoint-b".to_string(), "Kick".to_string()),
                ("share:ban:7:endpoint-b".to_string(), "Ban".to_string()),
            ]
        );
    }

    fn collect_buttons(node: &ui::Node, out: &mut Vec<(String, String)>) {
        match node {
            ui::Node::Stack(stack) => {
                for child in &stack.children {
                    collect_buttons(child, out);
                }
            }
            ui::Node::Button(button) => out.push((button.id.clone().unwrap_or_default(), button.label.clone())),
            _ => {}
        }
    }

    #[test]
    fn the_status_keeps_the_ticket_out_of_the_notice() {
        let mut hosting = winter_share::bridge::Hosting::starting();
        assert_eq!(notice_text(&hosting), "Starting share\u{2026}");

        hosting.ticket = Some("ticket#0123456789abcdef".to_string());
        assert_eq!(notice_text(&hosting), "Sharing");

        let mut failed = winter_share::bridge::Hosting::starting();
        failed.error = Some("no network".to_string());
        assert_eq!(notice_text(&failed), "Share failed: no network");
    }
}
