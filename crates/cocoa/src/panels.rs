//! The extension panels: a card over the panes or a dock beside them.
//!
//! The tree is the extension's; this module turns it into AppKit controls and
//! sends each interaction back through the shell, which delivers it to the
//! extension that owns the panel (ADR 090). The card reuses the palette's
//! colours, so a panel sits on the same surface as the command palette.
//!
//! Layout is manual, in points, because the rest of this shell frames its views
//! by hand. Each node is measured once, while it is built, and those sizes are
//! written into frames; nothing here uses Auto Layout. The card is a flipped
//! view, so a stack lays its children out from the top down.
//!
//! An `image` node is drawn from the asset bytes the engine hands over with the
//! tree; validation refuses a name the manifest does not declare, so a missing
//! image is only the defensive fallback (ADR 090).

use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBezelStyle, NSButton, NSButtonType, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSFont,
    NSImage, NSImageScaling, NSImageView, NSPopUpButton, NSTextAlignment, NSTextField, NSView,
};
use objc2_foundation::{
    NSAttributedString, NSAttributedStringKey, NSData, NSMutableDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString,
};

use extensions::ui;

#[cfg(feature = "share")]
use winter::layout::PaneId;

use super::chrome;
#[cfg(feature = "share")]
use super::shell::SHARE_USERS_PANEL_ID;
#[cfg(feature = "share")]
use super::shell::ShareOperation;
use super::shell::Shell;

/// The card's padding, in points.
const PAD: f64 = 12.0;
/// The gap between the title and the tree, in points.
const TITLE_GAP: f64 = 8.0;
/// A list row's height, in points.
const ROW: f64 = 22.0;
/// The gap between list rows, in points.
const ROW_GAP: f64 = 2.0;
/// The width a card takes when the panel names none.
const CARD_WIDTH: f64 = 360.0;
/// The space between an anchor and the pane area's edge, in points.
const MARGIN: f64 = 16.0;
/// What a spacer occupies, matching WinUI's fixed gap.
const SPACER: f64 = 8.0;

/// The colours a panel paints with, taken from the theme's strip palette.
struct Colors {
    card: (u8, u8, u8),
    text: (u8, u8, u8),
    muted: (u8, u8, u8),
    accent: (u8, u8, u8),
    danger: (u8, u8, u8),
    rule: (u8, u8, u8),
}

impl Colors {
    fn new(shell: &Shell) -> Self {
        let colors = shell.strip_colors();
        let card = colors.row.unwrap_or(colors.active);
        let text = colors.active_text;
        Self {
            card,
            text,
            muted: chrome::blend(text, card, 0.45),
            accent: (96, 170, 255),
            danger: (220, 80, 80),
            rule: chrome::blend(text, card, 0.55),
        }
    }

    fn tone(&self, tone: ui::Tone) -> (u8, u8, u8) {
        match tone {
            ui::Tone::Normal => self.text,
            ui::Tone::Muted => self.muted,
            ui::Tone::Accent => self.accent,
            ui::Tone::Danger => self.danger,
        }
    }
}

/// What an interaction with a card asks the shell to do.
enum Action {
    /// A fixed event, for a button that carries its own value or none.
    Event {
        kind: ui::EventKind,
        id: String,
        value: Option<String>,
    },
    /// A toggle's `change`, read from the button's state.
    Toggle(String),
    /// An input's `change`, read from the field's text.
    Input(String),
    /// A select's `change`, read from the pop-up's picked row.
    Select { id: String, values: Vec<String> },
    /// A list row's `select`, with the row's own value.
    List { id: String, value: String },
    /// An extension command, run the way a palette row runs it.
    Command(String),
    /// A share-panel operation targeting one authenticated viewer.
    #[cfg(feature = "share")]
    Share {
        pane: PaneId,
        operation: ShareOperation,
        target: String,
    },
    /// A link: open the URL the tree names.
    Url(String),
}

#[cfg(feature = "share")]
fn share_action(id: &str) -> Option<Action> {
    let mut parts = id.splitn(4, ':');
    if parts.next() != Some("share") {
        return None;
    }
    let operation = match parts.next()? {
        "grant" => ShareOperation::Grant,
        "revoke" => ShareOperation::Revoke,
        "kick" => ShareOperation::Kick,
        "ban" => ShareOperation::Ban,
        _ => return None,
    };
    let pane = PaneId(parts.next()?.parse().ok()?);
    let target = parts.next()?.to_string();
    Some(Action::Share {
        pane,
        operation,
        target,
    })
}

/// The target every control in a card shares, so one class handles them all.
pub(crate) struct TargetIvars {
    shell: Rc<RefCell<Shell>>,
    panel: String,
    action: Action,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. The ivars hold the
    // shell's `Rc` and a plain Rust enum; the class is main-thread only.
    #[unsafe(super(objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinterPanelTarget"]
    #[ivars = TargetIvars]
    pub(crate) struct ActionTarget;

    impl ActionTarget {
        #[unsafe(method(activate:))]
        fn activate(&self, sender: Option<&AnyObject>) {
            let ivars = self.ivars();
            let event = match &ivars.action {
                Action::Event { kind, id, value } => ui::Event {
                    kind: *kind,
                    id: id.clone(),
                    value: value.clone(),
                },
                Action::Toggle(id) => {
                    let on = sender
                        .and_then(|sender| sender.downcast_ref::<NSButton>())
                        .is_some_and(|button| button.state() == NSControlStateValueOn);
                    ui::Event {
                        kind: ui::EventKind::Change,
                        id: id.clone(),
                        value: Some(on.to_string()),
                    }
                }
                Action::Input(id) => {
                    let text = sender
                        .and_then(|sender| sender.downcast_ref::<NSTextField>())
                        .map(|field| field.stringValue().to_string())
                        .unwrap_or_default();
                    ui::Event {
                        kind: ui::EventKind::Change,
                        id: id.clone(),
                        value: Some(text),
                    }
                }
                Action::Select { id, values } => {
                    let Some(value) = sender
                        .and_then(|sender| sender.downcast_ref::<NSPopUpButton>())
                        .and_then(|popup| values.get(popup.indexOfSelectedItem().max(0) as usize))
                    else {
                        return;
                    };
                    ui::Event {
                        kind: ui::EventKind::Change,
                        id: id.clone(),
                        value: Some(value.clone()),
                    }
                }
                Action::List { id, value } => ui::Event {
                    kind: ui::EventKind::Select,
                    id: id.clone(),
                    value: Some(value.clone()),
                },
                Action::Command(key) => {
                    ivars.shell.borrow_mut().run_extension(key);
                    return;
                }
                #[cfg(feature = "share")]
                Action::Share {
                    pane,
                    operation,
                    target,
                } => {
                    ivars
                        .shell
                        .borrow_mut()
                        .share_operation(*pane, *operation, target);
                    return;
                }
                Action::Url(url) => {
                    let mut shell = ivars.shell.borrow_mut();
                    // The extension host's own opener: NSWorkspace, refused
                    // rather than guessed when the URL cannot be made.
                    extensions::Host::open_url(&mut *shell, url);
                    return;
                }
            };
            ivars.shell.borrow_mut().deliver_panel_event(&ivars.panel, event);
        }
    }
);

impl ActionTarget {
    fn new(shell: Rc<RefCell<Shell>>, panel: &str, action: Action, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars {
            shell,
            panel: panel.to_string(),
            action,
        });
        // SAFETY: NSObject's initializer on the main thread with an allocated
        // instance of this subclass.
        unsafe { msg_send![super(this), init] }
    }
}

/// The shell a panel's views call back into: a background press dismisses the
/// palette that covers the card (ADR 093).
pub(crate) struct TreeIvars {
    shell: Rc<RefCell<Shell>>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements this view does not meet,
    // and the class is main-thread only, like the terminal view.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinterPanelView"]
    #[ivars = TreeIvars]
    pub(crate) struct PanelView;

    impl PanelView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            // The card owns the press; the pane behind must not select. A press
            // on the part of a card the palette covers dismisses the palette,
            // like a press outside its card (ADR 093).
            let mut shell = self.ivars().shell.borrow_mut();
            if shell.palette_open() {
                shell.close_palette();
            }
        }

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
            // A panel card has no scroller, and a side dock's card is drawn at
            // its column's width; either way the wheel is the panel's and must
            // not scroll the terminal behind it (ADR 093).
        }
    }
);

impl PanelView {
    fn new(frame: NSRect, shell: Rc<RefCell<Shell>>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TreeIvars { shell });
        // SAFETY: NSView's designated initializer, on the main thread with an
        // allocated instance of this subclass.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

/// Upcasts a control to the `NSView` the card stores.
///
/// Every control this module builds is an `NSView` subclass: the AppKit
/// buttons, fields, pop-up buttons and image views, and this module's own
/// `PanelView`.
fn ns_view<T: Message>(control: Retained<T>) -> Retained<NSView> {
    // SAFETY: see the function's contract; every caller passes an NSView.
    unsafe { Retained::cast_unchecked(control) }
}

/// How a built node is measured and where its children go.
enum Kind {
    Stack {
        direction: ui::Direction,
        gap: f64,
        padding: f64,
        align: ui::Align,
    },
    /// A label, field or select: the width a column offers, and a height
    /// measured at that width while it was built.
    Fill(f64),
    /// A button, toggle or link: its own size in both directions.
    Fixed(NSSize),
    /// A divider: full width, one point tall.
    Rule,
    /// The space a spacer takes, matching WinUI's fixed gap.
    Spacer,
    /// An image at the size the tree named, or its own.
    Image(NSSize),
    /// A vertical list of row buttons.
    List,
}

/// One built node: its view, how to lay it out, and its children.
struct Item {
    view: Retained<NSView>,
    kind: Kind,
    children: Vec<Item>,
}

/// What a card asks the controller to draw: the card itself, and for a side
/// panel the scroller that holds it.
pub(crate) struct Open {
    pub(crate) slot: ui::Slot,
    pub(crate) edge: ui::Edge,
    pub(crate) anchor: ui::Anchor,
    pub(crate) width: f64,
    pub(crate) card: Retained<PanelView>,
    /// Every control's target, kept because AppKit's own target is unretained.
    /// The card's views point at these, so the vec is live even though nothing
    /// reads it.
    #[allow(dead_code)]
    pub(crate) targets: Vec<Retained<ActionTarget>>,
    /// The size the card's content asks for, before the controller anchors it.
    pub(crate) desired: NSSize,
}

impl Open {
    /// The view the controller adds to the window.
    pub(crate) fn view(&self) -> &NSView {
        &self.card
    }
}

/// Builds one panel's card at `width` points.
pub(crate) fn open(
    shell: Rc<RefCell<Shell>>,
    id: &str,
    panel: &ui::Panel,
    assets: &ui::Assets,
    width: f64,
    mtm: MainThreadMarker,
) -> Open {
    let colors = Colors::new(&shell.borrow());
    let extension = id.split_once(":panel").map_or(id, |(extension, _)| extension);
    let card = PanelView::new(
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, 1.0)),
        Rc::clone(&shell),
        mtm,
    );
    paint_card(&card, &colors);

    let mut targets = Vec::new();
    let mut y = PAD;
    let content = (width - 2.0 * PAD).max(1.0);

    if let Some(title) = &panel.title {
        let heading = heading(title, &colors, mtm);
        let height = heading.sizeThatFits(NSSize::new(content, f64::MAX)).height.max(1.0);
        heading.setFrame(NSRect::new(NSPoint::new(PAD, y), NSSize::new(content, height)));
        card.addSubview(&heading);
        y += height + TITLE_GAP;
    }

    let mut build = Build {
        shell,
        panel: id,
        extension,
        assets,
        colors: &colors,
        mtm,
        targets: &mut targets,
    };
    let root = build.node(&panel.root, content);
    let height = measure(&root);
    layout(&root, NSRect::new(NSPoint::new(PAD, y), NSSize::new(content, height)));
    card.addSubview(&root.view);

    let desired = NSSize::new(width, y + height + PAD);
    card.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), desired));

    Open {
        slot: panel.slot,
        edge: panel.edge,
        anchor: panel.anchor,
        width,
        card,
        targets,
        desired,
    }
}

/// The width a panel asks for, clamped where the contract allows.
pub(crate) fn width(panel: &ui::Panel) -> f64 {
    match panel.slot {
        ui::Slot::Overlay => f64::from(
            panel
                .width
                .unwrap_or(CARD_WIDTH as u32)
                .clamp(ui::WIDTH_MIN, ui::WIDTH_MAX),
        ),
        ui::Slot::Side => f64::from(panel.width.unwrap_or(ui::SIDE_WIDTH).clamp(ui::SIDE_MIN, ui::SIDE_MAX)),
    }
}

/// The frame an overlay card takes in a pane area, for the anchor it names.
pub(crate) fn anchor_rect(area: NSRect, size: NSSize, anchor: ui::Anchor) -> NSRect {
    let x = match anchor {
        ui::Anchor::TopLeft | ui::Anchor::BottomLeft => area.origin.x + MARGIN,
        ui::Anchor::TopRight | ui::Anchor::BottomRight => area.origin.x + area.size.width - size.width - MARGIN,
        ui::Anchor::Center => area.origin.x + (area.size.width - size.width) / 2.0,
    };
    let y = match anchor {
        ui::Anchor::TopLeft | ui::Anchor::TopRight => area.origin.y + MARGIN,
        ui::Anchor::BottomLeft | ui::Anchor::BottomRight => area.origin.y + area.size.height - size.height - MARGIN,
        ui::Anchor::Center => area.origin.y + (area.size.height - size.height) / 2.0,
    };
    NSRect::new(NSPoint::new(x.max(area.origin.x), y.max(area.origin.y)), size)
}

/// The band of a dock column one panel takes when several share the edge.
pub(crate) fn band(rect: NSRect, index: usize, count: usize) -> NSRect {
    let count = count.max(1);
    let height = rect.size.height / count as f64;
    NSRect::new(
        NSPoint::new(rect.origin.x, rect.origin.y + index as f64 * height),
        NSSize::new(rect.size.width, height),
    )
}

/// Builds the tree, one node at a time. `available` is the width the node's
/// parent offers, which a wrapping label needs before it can be measured.
struct Build<'a> {
    shell: Rc<RefCell<Shell>>,
    panel: &'a str,
    extension: &'a str,
    assets: &'a ui::Assets,
    colors: &'a Colors,
    mtm: MainThreadMarker,
    targets: &'a mut Vec<Retained<ActionTarget>>,
}

impl Build<'_> {
    fn target(&mut self, action: Action) -> Retained<ActionTarget> {
        let target = ActionTarget::new(Rc::clone(&self.shell), self.panel, action, self.mtm);
        self.targets.push(target.clone());
        target
    }

    fn button_action(&self, button: &ui::Button) -> Action {
        #[cfg(feature = "share")]
        if self.panel == SHARE_USERS_PANEL_ID
            && let Some(action) = button.id.as_deref().and_then(share_action)
        {
            return action;
        }
        match (&button.command, &button.id) {
            (Some(command), _) => Action::Command(format!("{}:{}", self.extension, command)),
            (None, Some(id)) => Action::Event {
                kind: ui::EventKind::Invoke,
                id: id.clone(),
                value: None,
            },
            // Validation refuses a button with neither; the empty id is
            // the defensive answer.
            (None, None) => Action::Event {
                kind: ui::EventKind::Invoke,
                id: String::new(),
                value: None,
            },
        }
    }

    fn node(&mut self, node: &ui::Node, available: f64) -> Item {
        match node {
            ui::Node::Stack(stack) => {
                let view = PanelView::new(
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
                    Rc::clone(&self.shell),
                    self.mtm,
                );
                let inner = (available - 2.0 * f64::from(stack.padding)).max(1.0);
                let children: Vec<Item> = stack.children.iter().map(|child| self.node(child, inner)).collect();
                for child in &children {
                    view.addSubview(&child.view);
                }
                Item {
                    view: ns_view(view),
                    kind: Kind::Stack {
                        direction: stack.direction,
                        gap: f64::from(stack.gap),
                        padding: f64::from(stack.padding),
                        align: stack.align,
                    },
                    children,
                }
            }
            ui::Node::Label(label) => {
                let view = NSTextField::wrappingLabelWithString(&NSString::from_str(&label.text), self.mtm);
                view.setSelectable(label.selectable);
                view.setMaximumNumberOfLines(0);
                view.setPreferredMaxLayoutWidth(available);
                view.setFont(Some(&font(label.weight)));
                view.setTextColor(Some(&color(self.colors.tone(label.tone))));
                let height = view.sizeThatFits(NSSize::new(available, f64::MAX)).height.max(1.0);
                Item {
                    view: ns_view(view),
                    kind: Kind::Fill(height),
                    children: Vec::new(),
                }
            }
            ui::Node::Button(button) => {
                let view = NSButton::initWithFrame(
                    NSButton::alloc(self.mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
                );
                view.setTitle(&NSString::from_str(&button.label));
                view.setBezelStyle(NSBezelStyle::Push);
                if button.tone != ui::Tone::Normal {
                    view.setContentTintColor(Some(&color(self.colors.tone(button.tone))));
                }
                let action = self.button_action(button);
                let target = self.target(action);
                // SAFETY: the target is retained by the card for as long as the
                // control, and `activate:` is the method `ActionTarget` defines.
                unsafe {
                    view.setTarget(Some(target.as_ref()));
                    view.setAction(Some(sel!(activate:)));
                }
                let size = view.sizeThatFits(NSSize::new(f64::MAX, f64::MAX));
                Item {
                    view: ns_view(view),
                    kind: Kind::Fixed(size),
                    children: Vec::new(),
                }
            }
            ui::Node::Toggle(toggle) => {
                let view = NSButton::initWithFrame(
                    NSButton::alloc(self.mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
                );
                view.setButtonType(NSButtonType::Switch);
                view.setTitle(&NSString::from_str(&toggle.label));
                view.setState(if toggle.value {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                let target = self.target(Action::Toggle(toggle.id.clone()));
                // SAFETY: the target outlives the control, and `activate:` is
                // the method `ActionTarget` defines.
                unsafe {
                    view.setTarget(Some(target.as_ref()));
                    view.setAction(Some(sel!(activate:)));
                }
                let size = view.sizeThatFits(NSSize::new(f64::MAX, f64::MAX));
                Item {
                    view: ns_view(view),
                    kind: Kind::Fixed(size),
                    children: Vec::new(),
                }
            }
            ui::Node::Input(input) => {
                let view = NSTextField::initWithFrame(
                    NSTextField::alloc(self.mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 22.0)),
                );
                view.setStringValue(&NSString::from_str(&input.value));
                if let Some(placeholder) = &input.placeholder {
                    view.setPlaceholderString(Some(&NSString::from_str(placeholder)));
                }
                view.setFont(Some(&NSFont::systemFontOfSize(13.0)));
                let target = self.target(Action::Input(input.id.clone()));
                // SAFETY: the target outlives the field, and `activate:` is the
                // method `ActionTarget` defines. Enter is the commit.
                unsafe {
                    view.setTarget(Some(target.as_ref()));
                    view.setAction(Some(sel!(activate:)));
                }
                let height = view.sizeThatFits(NSSize::new(available, f64::MAX)).height.max(1.0);
                Item {
                    view: ns_view(view),
                    kind: Kind::Fill(height),
                    children: Vec::new(),
                }
            }
            ui::Node::Select(select) => {
                let view = NSPopUpButton::initWithFrame_pullsDown(
                    NSPopUpButton::alloc(self.mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 24.0)),
                    false,
                );
                for option in &select.options {
                    view.addItemWithTitle(&NSString::from_str(&option.label));
                }
                if let Some(index) = select
                    .value
                    .as_ref()
                    .and_then(|value| select.options.iter().position(|option| &option.value == value))
                {
                    view.selectItemAtIndex(index as isize);
                }
                let values: Vec<String> = select.options.iter().map(|option| option.value.clone()).collect();
                let target = self.target(Action::Select {
                    id: select.id.clone(),
                    values,
                });
                // SAFETY: the target outlives the control, and `activate:` is
                // the method `ActionTarget` defines.
                unsafe {
                    view.setTarget(Some(target.as_ref()));
                    view.setAction(Some(sel!(activate:)));
                }
                let height = view.sizeThatFits(NSSize::new(available, f64::MAX)).height.max(1.0);
                Item {
                    view: ns_view(view),
                    kind: Kind::Fill(height),
                    children: Vec::new(),
                }
            }
            ui::Node::List(list) => {
                let view = PanelView::new(
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
                    Rc::clone(&self.shell),
                    self.mtm,
                );
                let mut children = Vec::with_capacity(list.items.len());
                for (index, item) in list.items.iter().enumerate() {
                    let row = NSButton::initWithFrame(
                        NSButton::alloc(self.mtm),
                        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, ROW)),
                    );
                    row.setTitle(&NSString::from_str(&item.label));
                    row.setBordered(false);
                    row.setAlignment(NSTextAlignment::Left);
                    let tone = if list.selected == Some(index) {
                        self.colors.accent
                    } else {
                        self.colors.text
                    };
                    row.setAttributedTitle(&plain_title(&item.label, tone));
                    let target = self.target(Action::List {
                        id: list.id.clone(),
                        value: item.id.clone(),
                    });
                    // SAFETY: the target outlives the row, and `activate:` is
                    // the method `ActionTarget` defines.
                    unsafe {
                        row.setTarget(Some(target.as_ref()));
                        row.setAction(Some(sel!(activate:)));
                    }
                    children.push(Item {
                        view: ns_view(row),
                        kind: Kind::Fixed(NSSize::new(0.0, ROW)),
                        children: Vec::new(),
                    });
                }
                for child in &children {
                    view.addSubview(&child.view);
                }
                Item {
                    view: ns_view(view),
                    kind: Kind::List,
                    children,
                }
            }
            ui::Node::Divider(_) => {
                let view = PanelView::new(
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0)),
                    Rc::clone(&self.shell),
                    self.mtm,
                );
                paint_rule(&view, self.colors);
                Item {
                    view: ns_view(view),
                    kind: Kind::Rule,
                    children: Vec::new(),
                }
            }
            ui::Node::Spacer(_) => Item {
                view: ns_view(PanelView::new(
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, SPACER)),
                    Rc::clone(&self.shell),
                    self.mtm,
                )),
                kind: Kind::Spacer,
                children: Vec::new(),
            },
            ui::Node::Image(image) => {
                let Some(bytes) = self.assets.get(&image.asset) else {
                    return self.missing_image(&image.asset);
                };
                let data = NSData::with_bytes(bytes);
                // SAFETY: `data` is an NSData over the asset's bytes; the
                // initializer copies what it needs, so the bytes may live on.
                let Some(decoded) = NSImage::initWithData(NSImage::alloc(), &data) else {
                    return self.missing_image(&image.asset);
                };
                let natural = decoded.size();
                let size = NSSize::new(
                    image.width.map_or(natural.width, f64::from),
                    image.height.map_or(natural.height, f64::from),
                );
                let view =
                    NSImageView::initWithFrame(NSImageView::alloc(self.mtm), NSRect::new(NSPoint::new(0.0, 0.0), size));
                view.setImage(Some(&decoded));
                view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                Item {
                    view: ns_view(view),
                    kind: Kind::Image(size),
                    children: Vec::new(),
                }
            }
            ui::Node::Link(link) => {
                let view = NSButton::initWithFrame(
                    NSButton::alloc(self.mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
                );
                view.setBordered(false);
                let attributed = linked(&link.label, self.colors.accent);
                view.setAttributedTitle(&attributed);
                let target = self.target(Action::Url(link.href.clone()));
                // SAFETY: the target outlives the control, and `activate:` is
                // the method `ActionTarget` defines.
                unsafe {
                    view.setTarget(Some(target.as_ref()));
                    view.setAction(Some(sel!(activate:)));
                }
                let size = view.sizeThatFits(NSSize::new(f64::MAX, f64::MAX));
                Item {
                    view: ns_view(view),
                    kind: Kind::Fixed(size),
                    children: Vec::new(),
                }
            }
        }
    }

    fn missing_image(&mut self, asset: &str) -> Item {
        let view = NSTextField::wrappingLabelWithString(&NSString::from_str(&format!("image: {asset}")), self.mtm);
        view.setTextColor(Some(&color(self.colors.muted)));
        view.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        Item {
            view: ns_view(view),
            kind: Kind::Fill(16.0),
            children: Vec::new(),
        }
    }
}

/// A node's height, from the sizes it was built with.
fn measure(item: &Item) -> f64 {
    match &item.kind {
        Kind::Stack {
            direction,
            gap,
            padding,
            ..
        } => match direction {
            ui::Direction::Column => {
                let gaps = gap * item.children.len().saturating_sub(1) as f64;
                let total: f64 = item.children.iter().map(measure).sum();
                2.0 * padding + total + gaps
            }
            ui::Direction::Row => {
                let tallest = item.children.iter().map(measure).fold(0.0, f64::max);
                2.0 * padding + tallest
            }
        },
        Kind::Fill(height) => *height,
        Kind::Fixed(size) => size.height.max(1.0),
        Kind::Rule => 1.0,
        Kind::Spacer => SPACER,
        Kind::Image(size) => size.height.max(1.0),
        Kind::List => {
            let rows = item.children.len();
            let gaps = ROW_GAP * rows.saturating_sub(1) as f64;
            rows as f64 * ROW + gaps
        }
    }
}

/// The widths a row's children take: their own size, with what is left shared
/// by the ones that can grow.
fn row_widths(item: &Item, width: f64) -> Vec<f64> {
    let Kind::Stack { gap, padding, .. } = &item.kind else {
        return item.children.iter().map(|child| item_width(child, width)).collect();
    };
    let inner = (width - 2.0 * padding).max(1.0);
    let gaps = gap * item.children.len().saturating_sub(1) as f64;
    let mut widths: Vec<f64> = item
        .children
        .iter()
        .map(|child| if flexible(child) { 0.0 } else { item_width(child, inner) })
        .collect();
    let fixed: f64 = widths.iter().sum();
    let flexible_count = item.children.iter().filter(|child| flexible(child)).count();
    if flexible_count > 0 {
        let share = ((inner - gaps - fixed) / flexible_count as f64).max(1.0);
        for (width, child) in widths.iter_mut().zip(&item.children) {
            if flexible(child) {
                *width = share;
            }
        }
    }
    widths
}

fn flexible(item: &Item) -> bool {
    matches!(
        &item.kind,
        Kind::Fill(_)
            | Kind::List
            | Kind::Stack {
                direction: ui::Direction::Column,
                ..
            }
    )
}

/// A node's preferred width, before a row shares out the room it has left.
fn item_width(item: &Item, available: f64) -> f64 {
    match &item.kind {
        Kind::Fixed(size) => size.width.max(1.0).min(available),
        Kind::Image(size) => size.width.max(1.0).min(available),
        Kind::Rule => 1.0,
        Kind::Spacer => SPACER,
        Kind::Fill(_) | Kind::List | Kind::Stack { .. } => available,
    }
}

/// The width a column offers a child.
fn column_widths(item: &Item, available: f64) -> Vec<f64> {
    item.children
        .iter()
        .map(|child| match &child.kind {
            // A rule and a spacer cross the whole column; only a button or an
            // image keeps its own width.
            Kind::Rule | Kind::Spacer => available,
            _ => item_width(child, available),
        })
        .collect()
}

/// Writes a node's size and its descendants' frames.
fn layout(item: &Item, rect: NSRect) {
    item.view.setFrame(rect);
    match &item.kind {
        Kind::Stack {
            direction,
            gap,
            padding,
            align,
        } => match direction {
            ui::Direction::Column => {
                let inner = (rect.size.width - 2.0 * padding).max(1.0);
                let widths = column_widths(item, inner);
                let mut y = *padding;
                for (child, width) in item.children.iter().zip(widths) {
                    let height = measure(child);
                    let offset = match align {
                        ui::Align::Start => 0.0,
                        ui::Align::Center => (inner - width) / 2.0,
                        ui::Align::End => inner - width,
                    };
                    let frame = NSRect::new(NSPoint::new(*padding + offset.max(0.0), y), NSSize::new(width, height));
                    layout(child, frame);
                    y += height + gap;
                }
            }
            ui::Direction::Row => {
                let inner = (rect.size.height - 2.0 * padding).max(1.0);
                let widths = row_widths(item, rect.size.width);
                let mut x = *padding;
                for (child, width) in item.children.iter().zip(widths) {
                    let height = measure(child);
                    let offset = match align {
                        ui::Align::Start => 0.0,
                        ui::Align::Center => (inner - height) / 2.0,
                        ui::Align::End => inner - height,
                    };
                    let frame = NSRect::new(NSPoint::new(x, *padding + offset.max(0.0)), NSSize::new(width, height));
                    layout(child, frame);
                    x += width + gap;
                }
            }
        },
        Kind::List => {
            for (index, row) in item.children.iter().enumerate() {
                let frame = NSRect::new(
                    NSPoint::new(0.0, index as f64 * (ROW + ROW_GAP)),
                    NSSize::new(rect.size.width, ROW),
                );
                layout(row, frame);
            }
        }
        _ => {}
    }
}

fn heading(text: &str, colors: &Colors, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let label = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
    label.setFont(Some(&NSFont::boldSystemFontOfSize(15.0)));
    label.setTextColor(Some(&color(colors.text)));
    label.setMaximumNumberOfLines(0);
    label
}

fn font(weight: ui::Weight) -> Retained<NSFont> {
    match weight {
        ui::Weight::Normal => NSFont::systemFontOfSize(13.0),
        ui::Weight::Strong => NSFont::boldSystemFontOfSize(13.0),
    }
}

/// A plain control title: the font and a colour, with no underline.
fn plain_title(text: &str, tint: (u8, u8, u8)) -> Retained<NSAttributedString> {
    let attributes = NSMutableDictionary::<NSAttributedStringKey, AnyObject>::new();
    let font = NSFont::systemFontOfSize(13.0);
    // SAFETY: the two keys are AppKit's attribute names and the values are the
    // object types they name.
    unsafe {
        attributes.insert(objc2_app_kit::NSFontAttributeName, &*font);
        attributes.insert(objc2_app_kit::NSForegroundColorAttributeName, &*color(tint));
    }
    // SAFETY: `text` becomes an NSString and the dictionary is keyed by the
    // AppKit attribute names the initializer expects.
    unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(text),
            Some(&attributes),
        )
    }
}

/// A link's label: the accent colour and a single underline.
fn linked(text: &str, accent: (u8, u8, u8)) -> Retained<NSAttributedString> {
    let attributes = NSMutableDictionary::<NSAttributedStringKey, AnyObject>::new();
    let font = NSFont::systemFontOfSize(13.0);
    // SAFETY: the three keys are AppKit's attribute names and the values are
    // the object types they name (NSNumber 1 is a single underline).
    unsafe {
        attributes.insert(objc2_app_kit::NSFontAttributeName, &*font);
        attributes.insert(objc2_app_kit::NSForegroundColorAttributeName, &*color(accent));
        attributes.insert(
            objc2_app_kit::NSUnderlineStyleAttributeName,
            &*NSNumber::numberWithInt(1),
        );
    }
    // SAFETY: `text` becomes an NSString and the dictionary is keyed by the
    // AppKit attribute names the initializer expects.
    unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(text),
            Some(&attributes),
        )
    }
}

fn paint_card(view: &PanelView, colors: &Colors) {
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setBackgroundColor(Some(&color(colors.card).CGColor()));
        layer.setBorderColor(Some(&color(chrome::blend(colors.card, colors.text, 0.18)).CGColor()));
        layer.setBorderWidth(1.0);
        layer.setCornerRadius(8.0);
        layer.setMasksToBounds(true);
    }
}

fn paint_rule(view: &PanelView, colors: &Colors) {
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setBackgroundColor(Some(&color(colors.rule).CGColor()));
    }
}

fn color(value: (u8, u8, u8)) -> Retained<NSColor> {
    let channel = |value: u8| f64::from(value) / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(channel(value.0), channel(value.1), channel(value.2), 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> NSRect {
        NSRect::new(NSPoint::new(0.0, 34.0), NSSize::new(800.0, 600.0))
    }

    fn size() -> NSSize {
        NSSize::new(340.0, 200.0)
    }

    #[test]
    fn an_overlay_anchors_inside_the_pane_area() {
        let top_right = anchor_rect(area(), size(), ui::Anchor::TopRight);
        assert_eq!(top_right.origin, NSPoint::new(800.0 - 340.0 - MARGIN, 34.0 + MARGIN));

        let bottom_left = anchor_rect(area(), size(), ui::Anchor::BottomLeft);
        assert_eq!(bottom_left.origin, NSPoint::new(MARGIN, 34.0 + 600.0 - 200.0 - MARGIN));

        let center = anchor_rect(area(), size(), ui::Anchor::Center);
        assert_eq!(
            center.origin,
            NSPoint::new((800.0 - 340.0) / 2.0, 34.0 + (600.0 - 200.0) / 2.0)
        );
    }

    #[test]
    fn a_shared_dock_splits_its_height_between_panels() {
        let dock = NSRect::new(NSPoint::new(0.0, 34.0), NSSize::new(280.0, 600.0));
        let first = band(dock, 0, 2);
        let second = band(dock, 1, 2);
        assert_eq!(first.origin, dock.origin);
        assert_eq!(first.size, NSSize::new(280.0, 300.0));
        assert_eq!(second.origin, NSPoint::new(0.0, 334.0));
        assert_eq!(second.size, NSSize::new(280.0, 300.0));
    }

    #[cfg(feature = "share")]
    #[test]
    fn share_actions_keep_the_full_endpoint_target() {
        let action = share_action("share:kick:7:endpoint:with:colon").expect("share action");
        match action {
            Action::Share {
                pane,
                operation,
                target,
            } => {
                assert_eq!(pane, PaneId(7));
                assert!(matches!(operation, ShareOperation::Kick));
                assert_eq!(target, "endpoint:with:colon");
            }
            _ => panic!("expected a share action"),
        }
    }
}
