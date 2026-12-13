//! The terminal's view: AppKit events in, our chrome and pixels out.
//!
//! The view is the window's content view. It is flipped, so the strip is at
//! `y = 0` and the pane below it; AppKit reports pointer positions in the same
//! space once converted from the window. Every event is translated into a
//! [`winter::input`] record or one of [`Shell`]'s pointer methods, which are the
//! same rules the WinUI shell uses.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{AnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAccessibilityRole, NSAccessibilityTextAreaRole, NSCursor, NSDragOperation, NSDraggingDestination, NSDraggingInfo,
    NSEvent, NSEventModifierFlags, NSPasteboardTypeFileURL, NSTextInputClient, NSTrackingArea, NSTrackingAreaOptions,
    NSView, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSNotFound, NSObjectProtocol, NSPoint, NSRange, NSRect, NSSize,
    NSString, NSUInteger, NSURL,
};

use term::input::Key;
use winter::input::{self, Modifiers};
use winter::layout::Axis;

use super::chrome::{self, ChromeState, STRIP_HEIGHT};
use super::keys;
use super::shell::{INITIAL_GRID, Shell};

/// What the pointer's tooltip says over a link.
const LINK_TOOLTIP: &str = "Command-click to follow the link";

/// The view's instance state.
pub struct Ivars {
    /// The shell the view paints and feeds.
    pub(crate) shell: Rc<RefCell<Shell>>,
    /// The tracking area that delivers `mouseMoved`, replaced on every resize.
    tracking: RefCell<Option<Retained<NSTrackingArea>>>,
    /// The input method's marked text, as AppKit reported it.
    marked: RefCell<String>,
    /// `insertText:` committed a composition during the current key press.
    committed: Cell<bool>,
    /// The window draws the content and its overlays as layers, so the view
    /// leaves them to them.
    layered: Cell<bool>,
    /// `WINTER_SCREENSHOT` is capturing, so the content is painted here even
    /// when the layers would otherwise have it.
    capturing: Cell<bool>,
    /// The pointer is drawn as a hand, so a motion that does not change it does
    /// not set the cursor again.
    link_cursor: Cell<bool>,
    /// The axis of the divider the pointer is over, so the resize cursor is not
    /// set again on every motion.
    divider_cursor: Cell<Option<Axis>>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements this view does not meet,
    // and `Ivars` holds a plain `Rc` for the shell plus the tracking area. The
    // class is main-thread only, which matches AppKit's own contract.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinterTerminalView"]
    #[ivars = Ivars]
    pub struct TerminalView;

    impl TerminalView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            // A non-opaque view defaults to letting AppKit drag the window from
            // a press; in the title-bar strip that happens before a tab press
            // reaches `mouseDown:`, so the tab is never grabbed. The empty strip
            // drags the window itself in `press`.
            false
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            // SAFETY: `self` is an NSView; calling its inherited implementation
            // is what lets AppKit keep its own tracking state.
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }

            if let Some(previous) = self.ivars().tracking.borrow_mut().take() {
                self.removeTrackingArea(&previous);
            }

            let options = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::ActiveInKeyWindow
                | NSTrackingAreaOptions::InVisibleRect;
            // SAFETY: the owner is this view, which outlives the area, and the
            // user info is null, which the initializer allows.
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    self.bounds(),
                    options,
                    Some(self.as_ref()),
                    None,
                )
            };
            self.addTrackingArea(&area);
            *self.ivars().tracking.borrow_mut() = Some(area);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Ok(shell) = self.ivars().shell.try_borrow() else {
                return;
            };
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let bounds = self.bounds();
            let layered = self.ivars().layered.get();
            let capturing = self.ivars().capturing.get();
            let panes = shell.pane_paints(std::time::Instant::now(), layered, capturing);
            let splits = shell.splits();
            let state = ChromeState {
                strip: shell.strip(),
                active: shell.active_index(),
                titles: shell.titles(),
                programs: shell.programs(),
                hovered_tab: shell.hovered_tab(),
                hovered_close: shell.hovered_close(),
                tab_drag: shell.tab_drag(),
                hovered_new: shell.hovered_new(),
                hovered_menu: shell.hovered_menu(),
                colors: shell.strip_colors(),
                panes: &panes,
                splits: &splits,
                hovered_split: shell.hovered_divider().map(|(path, _)| path),
                overlays: !layered || capturing,
            };
            chrome::paint(bounds, &state, mtm);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            // The palette's field is the first responder while it shows; a key
            // that still reaches the view must not reach the terminal.
            if self.palette_open() {
                return;
            }
            // AppKit's text system turns the key into marked text or a commit;
            // anything it leaves alone the shell's own mapping handles below.
            let events = NSArray::from_slice(&[event]);
            self.interpretKeyEvents(&events);
            let committed = self.ivars().committed.replace(false);
            let marked = !self.ivars().marked.borrow().is_empty();

            let mut shell = self.ivars().shell.borrow_mut();
            if committed || marked {
                // The commit already reached the shell through `insertText:`,
                // and marked text is the preview; neither is a key to send.
                drop(shell);
                self.setNeedsDisplay(true);
                return;
            }

            let modifiers = modifiers(event.modifierFlags());
            let characters = event.characters().map(|text| text.to_string());
            let ignoring = event.charactersIgnoringModifiers().map(|text| text.to_string());
            let Some(key) = keys::key_of(event.keyCode(), ignoring.as_deref()) else {
                if let Some(text) = characters {
                    shell.text_input(text);
                }
                drop(shell);
                self.setNeedsDisplay(true);
                return;
            };

            shell.key_down(key, modifiers, event.isARepeat(), characters);
            drop(shell);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, event: &NSEvent) {
            if self.palette_open() {
                return;
            }
            let mut shell = self.ivars().shell.borrow_mut();
            let modifiers = modifiers(event.modifierFlags());
            let ignoring = event.charactersIgnoringModifiers().map(|text| text.to_string());
            if let Some(key) = keys::key_of(event.keyCode(), ignoring.as_deref()) {
                shell.key_up(key, modifiers);
            }
            drop(shell);
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            let Some(key) = keys::modifier_key(event.keyCode()) else {
                return;
            };
            let flags = event.modifierFlags();
            let pressed = match key {
                Key::LeftShift | Key::RightShift => flags.contains(NSEventModifierFlags::Shift),
                Key::LeftControl | Key::RightControl => flags.contains(NSEventModifierFlags::Control),
                Key::LeftAlt | Key::RightAlt => flags.contains(NSEventModifierFlags::Option),
                Key::LeftSuper | Key::RightSuper => flags.contains(NSEventModifierFlags::Command),
                Key::CapsLock => flags.contains(NSEventModifierFlags::CapsLock),
                _ => false,
            };
            let mut shell = self.ivars().shell.borrow_mut();
            shell.flags_changed(key, pressed, modifiers(flags));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.press(event, 0);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.press(event, 1);
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            self.press(event, event.buttonNumber());
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.drag(event, 0);
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            self.drag(event, 1);
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_mouse_dragged(&self, event: &NSEvent) {
            self.drag(event, event.buttonNumber());
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.release(event, 0);
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            self.release(event, 1);
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            self.release(event, event.buttonNumber());
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let point = self.point(event);
            let modifiers = modifiers(event.modifierFlags());
            let mut shell = self.ivars().shell.borrow_mut();
            shell.wheel(
                point,
                event.scrollingDeltaY(),
                event.hasPreciseScrollingDeltas(),
                modifiers.shift,
            );
            drop(shell);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.move_pointer(event);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.move_pointer(event);
        }

        #[unsafe(method(copy:))]
        fn copy(&self, _sender: Option<&AnyObject>) {
            self.ivars().shell.borrow_mut().copy_selection();
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(paste:))]
        fn paste(&self, _sender: Option<&AnyObject>) {
            self.ivars().shell.borrow_mut().paste_clipboard();
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.show_pointer(false, None);
            self.ivars().shell.borrow_mut().pointer_left();
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            true
        }

        #[unsafe(method_id(accessibilityRole))]
        fn accessibility_role(&self) -> Option<Retained<NSAccessibilityRole>> {
            // SAFETY: AppKit's accessibility role constants live for the
            // process, so retaining one is a no-op increment.
            unsafe {
                let role = NSAccessibilityTextAreaRole;
                Retained::retain(role as *const NSAccessibilityRole as *mut NSAccessibilityRole)
            }
        }

        #[unsafe(method_id(accessibilityRoleDescription))]
        fn accessibility_role_description(&self) -> Option<Retained<NSString>> {
            Some(NSString::from_str("terminal"))
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            let title = self.ivars().shell.borrow().title().to_string();
            Some(NSString::from_str(&title))
        }

        #[unsafe(method_id(accessibilityValue))]
        fn accessibility_value(&self) -> Option<Retained<NSString>> {
            // The visible screen is the value VoiceOver reads; the terminal's
            // own cells are not an `NSTextView`, so there is no per-cell tree.
            let text = self.ivars().shell.borrow().accessible_text();
            Some(NSString::from_str(&text))
        }

        #[unsafe(method(accessibilityFrame))]
        fn accessibility_frame(&self) -> NSRect {
            let bounds = self.bounds();
            self.window()
                .map(|window| window.convertRectToScreen(self.convertRect_toView(bounds, None)))
                .unwrap_or(bounds)
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn accessibility_children(&self) -> Option<Retained<NSArray<AnyObject>>> {
            // The pane draws no subviews, so an empty tree is the truth.
            Some(NSArray::new())
        }
    }

    unsafe impl NSTextInputClient for TerminalView {
        #[unsafe(method(hasMarkedText))]
        fn has_marked_text(&self) -> bool {
            !self.ivars().marked.borrow().is_empty()
        }

        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            let length = self.ivars().marked.borrow().encode_utf16().count();
            if length > 0 {
                NSRange::new(0, length)
            } else {
                // Documented to return `{NSNotFound, 0}` when there is none.
                NSRange::new(NSNotFound as NSUInteger, 0)
            }
        }

        #[unsafe(method(selectedRange))]
        fn selected_range(&self) -> NSRange {
            // The terminal has no text selection the input method can address.
            NSRange::new(NSNotFound as NSUInteger, 0)
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(&self, string: &AnyObject, selected_range: NSRange, _replacement_range: NSRange) {
            let text = ime_text(string);
            self.ivars().marked.replace(text.clone());
            self.ivars()
                .shell
                .borrow_mut()
                .set_composition(&text, selected_range.location);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            self.ivars().marked.borrow_mut().clear();
            self.ivars().shell.borrow_mut().set_composition("", 0);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, string: &AnyObject, _replacement_range: NSRange) {
            // Without marked text this is plain typing, which the shell's key
            // path sends; committing here too would type every character twice.
            if self.ivars().marked.borrow().is_empty() {
                return;
            }

            let text = ime_text(string);
            self.ivars().marked.borrow_mut().clear();
            self.ivars().committed.set(true);
            let mut shell = self.ivars().shell.borrow_mut();
            shell.set_composition("", 0);
            if !text.chars().any(char::is_control) {
                shell.text_input(text);
            }
            drop(shell);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(doCommandBySelector:))]
        fn do_command_by_selector(&self, _selector: Sel) {
            // Required by the protocol; the shell's key mapping owns commands,
            // so an unhandled selector falls through to `keyDown:`'s tail.
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn valid_attributes_for_marked_text(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            NSArray::new()
        }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        fn attributed_substring_for_proposed_range(
            &self,
            _range: NSRange,
            _actual_range: *mut NSRange,
        ) -> Option<Retained<NSAttributedString>> {
            None
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn character_index_for_point(&self, _point: NSPoint) -> NSUInteger {
            0
        }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect_for_character_range(&self, _range: NSRange, _actual_range: *mut NSRange) -> NSRect {
            let (x, y, width, height) = self.ivars().shell.borrow().caret_rect();
            let local = NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
            // AppKit wants the candidate window's anchor in screen coordinates.
            self.window()
                .map(|window| window.convertRectToScreen(self.convertRect_toView(local, None)))
                .unwrap_or(local)
        }
    }

    unsafe impl NSObjectProtocol for TerminalView {}

    unsafe impl NSDraggingDestination for TerminalView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if dragged_path(sender).is_some() {
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let Some(path) = dragged_path(sender) else {
                return false.into();
            };
            self.ivars().shell.borrow_mut().drop_path(&path);
            self.setNeedsDisplay(true);
            true
        }
    }
);

/// The path of the first local file or folder a drag carries.
fn dragged_path(sender: &ProtocolObject<dyn NSDraggingInfo>) -> Option<PathBuf> {
    let classes = NSArray::from_slice(&[NSURL::class()]);
    // SAFETY: `classes` names `NSURL`, which conforms to `NSPasteboardReading`,
    // and nil options are allowed.
    let objects = unsafe {
        sender
            .draggingPasteboard()
            .readObjectsForClasses_options(&classes, None)
    }?;
    let object = objects.firstObject()?;
    let url = object.downcast_ref::<NSURL>()?;
    let path = url.isFileURL().then(|| url.path()).flatten()?;
    Some(PathBuf::from(path.to_string()))
}

/// The palette's instance state.
pub struct PaletteIvars {
    /// The shell whose rows and selection the card draws.
    pub(crate) shell: Rc<RefCell<Shell>>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements this view does not meet,
    // and the class is main-thread only, like the terminal view.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WinterPaletteView"]
    #[ivars = PaletteIvars]
    pub struct PaletteView;

    impl PaletteView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Ok(shell) = self.ivars().shell.try_borrow() else {
                return;
            };
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let rows = shell.palette_rows();
            let selected = shell.palette_selected();
            let state = chrome::PalettePaint {
                rows: &rows,
                selected,
                first: chrome::palette_first_visible(rows.len(), selected),
                colors: shell.strip_colors(),
            };
            chrome::paint_palette(self.bounds(), &state, mtm);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            self.ivars()
                .shell
                .borrow_mut()
                .palette_clicked((point.x, point.y));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            // The pointer is over the card, so the terminal never sees this
            // event; the card's selection is the window the wheel moves
            // (ADR 093).
            let mut shell = self.ivars().shell.borrow_mut();
            if shell.palette_open() {
                shell.wheel(
                    (0.0, 0.0),
                    event.scrollingDeltaY(),
                    event.hasPreciseScrollingDeltas(),
                    false,
                );
            }
            drop(shell);
            self.setNeedsDisplay(true);
        }
    }
);

impl PaletteView {
    /// Creates the card the controller shows over the pane.
    pub(crate) fn new(shell: Rc<RefCell<Shell>>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PaletteIvars { shell });
        // SAFETY: NSView's designated initializer, on the main thread with an
        // allocated instance of this subclass; the controller sets the frame.
        unsafe { msg_send![super(this), initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0))] }
    }
}

impl TerminalView {
    /// Creates the view the window shows.
    pub(crate) fn new(frame: NSRect, shell: Rc<RefCell<Shell>>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            shell,
            tracking: RefCell::new(None),
            marked: RefCell::new(String::new()),
            committed: Cell::new(false),
            layered: Cell::new(false),
            capturing: Cell::new(false),
            link_cursor: Cell::new(false),
            divider_cursor: Cell::new(None),
        });
        // SAFETY: NSView's designated initializer, called on the main thread
        // with an allocated instance of this subclass.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        // A file or folder drag names a directory a tab can open in (ADR 115).
        // SAFETY: `NSPasteboardTypeFileURL` is AppKit's file-URL type, a
        // constant `NSString` that lives for the process.
        let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
        view.registerForDraggedTypes(&types);
        view
    }

    /// Tells the view that the content and its overlays are layers above it.
    pub(crate) fn set_layered(&self, layered: bool) {
        self.ivars().layered.set(layered);
        self.setNeedsDisplay(true);
    }

    /// Makes the next `drawRect:` paint the content the layers normally show,
    /// which is what the screenshot path needs once it hides them.
    pub(crate) fn set_capturing(&self, capturing: bool) {
        self.ivars().capturing.set(capturing);
        self.setNeedsDisplay(true);
    }

    /// Whether the palette owns the keyboard and pointer.
    fn palette_open(&self) -> bool {
        self.ivars().shell.borrow().palette_open()
    }

    /// Closes the palette and gives the keyboard back, if it was open.
    fn dismiss_palette(&self) -> bool {
        let mut shell = self.ivars().shell.borrow_mut();
        if !shell.palette_open() {
            return false;
        }
        shell.close_palette();
        drop(shell);
        self.window().map(|window| window.makeFirstResponder(Some(self)));
        self.setNeedsDisplay(true);
        true
    }

    /// The point an event names, in this view's flipped coordinates.
    fn point(&self, event: &NSEvent) -> (f64, f64) {
        let window_point = event.locationInWindow();
        let point = self.convertPoint_fromView(window_point, None);
        (point.x, point.y)
    }

    fn press(&self, event: &NSEvent, button: isize) {
        // A press outside the card dismisses the palette and starts nothing, as
        // the GTK shell does; a press on the card is the card view's.
        if self.dismiss_palette() {
            return;
        }
        self.window().map(|window| window.makeFirstResponder(Some(self)));
        let point = self.point(event);
        let modifiers = modifiers(event.modifierFlags());
        let button = mouse_button(button);
        let buttons = event_buttons();
        let click_count = event.clickCount();
        let (handled, over, divider) = {
            let mut shell = self.ivars().shell.borrow_mut();
            let handled = shell.pointer_pressed(point, button, buttons, modifiers, click_count);
            let over = shell.link_hovered();
            let divider = shell.hovered_divider().map(|(_, axis)| axis);
            (handled, over, divider)
        };
        self.show_pointer(over, divider);
        // A press spent on a link raises the open request; the shell does not
        // call AppKit itself.
        if let Some(url) = self.ivars().shell.borrow_mut().take_open_request() {
            open_url(&url);
        }
        if !handled {
            // Empty strip: the title bar's own drag, so the window still moves
            // where there is no tab.
            if let Some(window) = self.window() {
                window.performWindowDragWithEvent(event);
            }
        }
        self.setNeedsDisplay(true);
    }

    fn drag(&self, event: &NSEvent, _button: isize) {
        if self.palette_open() {
            return;
        }
        let point = self.point(event);
        let modifiers = modifiers(event.modifierFlags());
        let buttons = event_buttons();
        let mut shell = self.ivars().shell.borrow_mut();
        shell.pointer_moved(point, buttons, modifiers);
        let over = shell.link_hovered();
        let divider = shell.hovered_divider().map(|(_, axis)| axis);
        drop(shell);
        self.show_pointer(over, divider);
        self.setNeedsDisplay(true);
    }

    fn move_pointer(&self, event: &NSEvent) {
        if self.palette_open() {
            return;
        }
        let point = self.point(event);
        // A subview under the pointer owns the move: an extension card or a find
        // control must not hover a link in the pane behind it or report the move
        // to a tracking program (ADR 093).
        if self.subview_at(point) {
            let mut shell = self.ivars().shell.borrow_mut();
            shell.pointer_left();
            drop(shell);
            self.show_pointer(false, None);
            self.setNeedsDisplay(true);
            return;
        }
        let modifiers = modifiers(event.modifierFlags());
        let buttons = event_buttons();
        let mut shell = self.ivars().shell.borrow_mut();
        shell.pointer_moved(point, buttons, modifiers);
        let over = shell.link_hovered();
        let divider = shell.hovered_divider().map(|(_, axis)| axis);
        drop(shell);
        self.show_pointer(over, divider);
        self.setNeedsDisplay(true);
    }

    /// Whether a subview, rather than the terminal, holds `point`.
    fn subview_at(&self, point: (f64, f64)) -> bool {
        self.hitTest(NSPoint::new(point.0, point.1)).is_some_and(|hit| {
            let hit = Retained::as_ptr(&hit) as *const ();
            let own = self as *const Self as *const ();
            hit != own
        })
    }

    /// Draws the pointer as a resize handle over a divider, a hand over a link,
    /// or the arrow, and keeps the link's tooltip with the hand.
    fn show_pointer(&self, link: bool, divider: Option<Axis>) {
        // A divider sits over the pane's edge and takes the press first, so it
        // also takes the cursor and drops the link's tooltip.
        let link = link && divider.is_none();
        let ivars = self.ivars();
        if ivars.link_cursor.get() == link && ivars.divider_cursor.get() == divider {
            return;
        }
        ivars.link_cursor.set(link);
        ivars.divider_cursor.set(divider);
        if let Some(axis) = divider {
            // A column cursor resizes horizontally and a row cursor vertically;
            // these replace the deprecated left-right/up-down resize cursors.
            match axis {
                Axis::Horizontal => NSCursor::columnResizeCursor().set(),
                Axis::Vertical => NSCursor::rowResizeCursor().set(),
            }
        } else if link {
            NSCursor::pointingHandCursor().set();
        } else {
            NSCursor::arrowCursor().set();
        }
        if link {
            self.setToolTip(Some(&NSString::from_str(LINK_TOOLTIP)));
        } else {
            self.setToolTip(None);
        }
    }

    fn release(&self, event: &NSEvent, button: isize) {
        if self.palette_open() {
            return;
        }
        let point = self.point(event);
        let modifiers = modifiers(event.modifierFlags());
        // The button that raised this event is no longer held.
        let buttons = event_buttons();
        let mut shell = self.ivars().shell.borrow_mut();
        shell.pointer_released(point, mouse_button(button), buttons, modifiers);
        drop(shell);
        self.setNeedsDisplay(true);
    }
}

/// Opens `url` with the system handler, the same opener the About menu uses.
fn open_url(url: &str) -> bool {
    let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return false;
    };
    NSWorkspace::sharedWorkspace().openURL(&url)
}

fn mouse_button(number: isize) -> term::input::MouseButton {
    match number {
        1 => term::input::MouseButton::Right,
        2 => term::input::MouseButton::Middle,
        _ => term::input::MouseButton::Left,
    }
}

fn event_buttons() -> term::input::MouseButtons {
    let pressed = NSEvent::pressedMouseButtons();
    let left = pressed & 0b001 != 0;
    let right = pressed & 0b010 != 0;
    let middle = pressed & 0b100 != 0;
    input::mouse_buttons(left, middle, right)
}

/// The text of an `insertText:`/`setMarkedText:` argument.
///
/// AppKit documents the argument as either an `NSString` or an
/// `NSAttributedString`; anything else contributes no text.
fn ime_text(string: &AnyObject) -> String {
    if let Some(attributed) = string.downcast_ref::<NSAttributedString>() {
        return attributed.string().to_string();
    }
    string
        .downcast_ref::<NSString>()
        .map(ToString::to_string)
        .unwrap_or_default()
}

fn modifiers(flags: NSEventModifierFlags) -> Modifiers {
    Modifiers {
        shift: flags.contains(NSEventModifierFlags::Shift),
        ctrl: flags.contains(NSEventModifierFlags::Control),
        alt: flags.contains(NSEventModifierFlags::Option),
        command: flags.contains(NSEventModifierFlags::Command),
    }
}

/// The size the view reports for an unscaled terminal.
///
/// `cell` is in physical pixels at `scale`, so the opening window is the
/// initial grid plus the pane's left inset and the scrollbar, in points. The
/// half-point slack keeps the first grid computation from rounding a whole cell
/// away and resizing the pty after the shell has started.
pub(crate) fn default_size(cell: (u16, u16), scale: f64) -> NSSize {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let insets = chrome::PANE_LEFT + f64::from(winter::scrollbar::WIDTH);
    NSSize::new(
        f64::from(cell.0) * f64::from(INITIAL_GRID.0) / scale + insets + 0.5,
        f64::from(cell.1) * f64::from(INITIAL_GRID.1) / scale + STRIP_HEIGHT + 0.5,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_window_is_exactly_the_initial_grid() {
        let cases = [
            ((8u16, 16u16), 1.0f64),
            ((16, 32), 2.0),
            ((17, 33), 2.0),
            ((9, 18), 1.5),
        ];
        for (cell, scale) in cases {
            let size = default_size(cell, scale);
            let bounds = NSRect::new(NSPoint::new(0.0, 0.0), size);
            assert_eq!(
                chrome::grid_for(bounds, scale, cell),
                INITIAL_GRID,
                "{cell:?} at {scale}"
            );
        }
    }
}
