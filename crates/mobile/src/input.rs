use crate::dto::Cell;

/// A platform-neutral key identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Key {
    Unidentified,
    Char(char),
    Space,
    Backspace,
    Tab,
    Enter,
    Escape,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    Clear,
    Function(u8),
    Numpad(u8),
    NumpadEnter,
    NumpadDecimal,
    NumpadDivide,
    NumpadMultiply,
    NumpadSubtract,
    NumpadAdd,
    NumpadSeparator,
    Shift,
    LeftShift,
    RightShift,
    Control,
    LeftControl,
    RightControl,
    Alt,
    LeftAlt,
    RightAlt,
    Super,
    LeftSuper,
    RightSuper,
    CapsLock,
    NumLock,
    ScrollLock,
    PrintScreen,
    Pause,
    Menu,
    MediaPlayPause,
    MediaStop,
    MediaNextTrack,
    MediaPreviousTrack,
    VolumeUp,
    VolumeDown,
    VolumeMute,
}

/// Collapsed modifier state supplied by a host toolkit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub command: bool,
}

/// A key event with only the information Winter's portable input needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KeyEvent {
    pub key: Key,
    pub pressed: bool,
    pub repeat: bool,
    pub modifiers: Modifiers,
    pub virtual_key: u16,
    pub scan_code: u16,
    pub repeat_count: u16,
    pub codepoint: Option<char>,
}

impl KeyEvent {
    pub fn down(key: Key) -> Self {
        Self {
            key,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::default(),
            virtual_key: 0,
            scan_code: 0,
            repeat_count: 1,
            codepoint: None,
        }
    }

    pub fn up(key: Key) -> Self {
        Self {
            pressed: false,
            ..Self::down(key)
        }
    }
}

/// A mouse button in the portable input vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

/// The wheel axis used by a mouse event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WheelAxis {
    Vertical,
    Horizontal,
}

/// The pointer action delivered to the terminal owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MouseEventKind {
    Move,
    Press(MouseButton),
    Release(MouseButton),
    DoubleClick(MouseButton),
    Wheel(WheelAxis),
}

/// Which mouse buttons are held during an event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MouseButtons {
    pub left: bool,
    pub middle: bool,
    pub right: bool,
}

/// A mouse event in screen-cell coordinates, without Winter's packed types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MouseEvent {
    pub position: Cell,
    pub kind: MouseEventKind,
    pub buttons: MouseButtons,
    pub modifiers: Modifiers,
    pub delta: i32,
}

/// Input delivered to the terminal owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    Text(String),
    Paste(String),
    Bytes(Vec<u8>),
    Key(KeyEvent),
}

pub(crate) fn track_key_event(sides: &mut winter::input::ModifierSides, event: KeyEvent) {
    winter::input::track_modifier(sides, key_to_winter(event.key), event.pressed);
}

pub(crate) fn key_event_to_winter(event: KeyEvent) -> winter::input::Event {
    winter::input::Event::Key {
        key: key_to_winter(event.key),
        pressed: event.pressed,
        repeat: event.repeat,
        modifiers: modifiers_to_winter(event.modifiers),
        virtual_key: event.virtual_key,
        scan_code: event.scan_code,
        repeat_count: event.repeat_count,
        codepoint: event.codepoint,
    }
}

fn modifiers_to_winter(modifiers: Modifiers) -> winter::input::Modifiers {
    winter::input::Modifiers {
        shift: modifiers.shift,
        ctrl: modifiers.ctrl,
        alt: modifiers.alt,
        command: modifiers.command,
    }
}

pub(crate) fn mouse_event_to_winter(
    event: MouseEvent,
    sides: &winter::input::ModifierSides,
) -> winter::input::MouseEvent {
    let position = (event.position.column, event.position.row);
    let mut winter_event = match event.kind {
        MouseEventKind::Move => winter::input::MouseEvent::moved(position),
        MouseEventKind::Press(button) | MouseEventKind::DoubleClick(button) => {
            // Press and DoubleClick have the same wire encoding; Winter's
            // public constructor exposes only Press.
            winter::input::MouseEvent::press(position, mouse_button_to_winter(button))
        }
        MouseEventKind::Release(button) => winter::input::MouseEvent::release(position, mouse_button_to_winter(button)),
        MouseEventKind::Wheel(axis) => {
            winter::input::MouseEvent::wheel(position, wheel_axis_to_winter(axis), event.delta)
        }
    };
    winter_event.buttons = mouse_buttons_to_winter(event.buttons);
    winter_event.modifiers =
        winter::input::key_modifiers(modifiers_to_winter(event.modifiers), sides.right_alt, sides.right_ctrl);
    winter_event.delta = if matches!(event.kind, MouseEventKind::Wheel(_)) {
        event.delta
    } else {
        0
    };
    winter_event
}

fn mouse_button_to_winter(button: MouseButton) -> winter::input::MouseButton {
    match button {
        MouseButton::Left => winter::input::MouseButton::Left,
        MouseButton::Middle => winter::input::MouseButton::Middle,
        MouseButton::Right => winter::input::MouseButton::Right,
    }
}

fn mouse_buttons_to_winter(buttons: MouseButtons) -> winter::input::MouseButtons {
    winter::input::MouseButtons {
        left: buttons.left,
        middle: buttons.middle,
        right: buttons.right,
    }
}

fn wheel_axis_to_winter(axis: WheelAxis) -> winter::input::WheelAxis {
    match axis {
        WheelAxis::Vertical => winter::input::WheelAxis::Vertical,
        WheelAxis::Horizontal => winter::input::WheelAxis::Horizontal,
    }
}

fn key_to_winter(key: Key) -> winter::input::Key {
    match key {
        Key::Unidentified => winter::input::Key::Unidentified,
        Key::Char(character) => winter::input::Key::Char(character),
        Key::Space => winter::input::Key::Space,
        Key::Backspace => winter::input::Key::Backspace,
        Key::Tab => winter::input::Key::Tab,
        Key::Enter => winter::input::Key::Enter,
        Key::Escape => winter::input::Key::Escape,
        Key::Left => winter::input::Key::Left,
        Key::Right => winter::input::Key::Right,
        Key::Up => winter::input::Key::Up,
        Key::Down => winter::input::Key::Down,
        Key::Home => winter::input::Key::Home,
        Key::End => winter::input::Key::End,
        Key::PageUp => winter::input::Key::PageUp,
        Key::PageDown => winter::input::Key::PageDown,
        Key::Insert => winter::input::Key::Insert,
        Key::Delete => winter::input::Key::Delete,
        Key::Clear => winter::input::Key::Clear,
        Key::Function(number) => winter::input::Key::Function(number),
        Key::Numpad(number) => winter::input::Key::Numpad(number),
        Key::NumpadEnter => winter::input::Key::NumpadEnter,
        Key::NumpadDecimal => winter::input::Key::NumpadDecimal,
        Key::NumpadDivide => winter::input::Key::NumpadDivide,
        Key::NumpadMultiply => winter::input::Key::NumpadMultiply,
        Key::NumpadSubtract => winter::input::Key::NumpadSubtract,
        Key::NumpadAdd => winter::input::Key::NumpadAdd,
        Key::NumpadSeparator => winter::input::Key::NumpadSeparator,
        Key::Shift => winter::input::Key::Shift,
        Key::LeftShift => winter::input::Key::LeftShift,
        Key::RightShift => winter::input::Key::RightShift,
        Key::Control => winter::input::Key::Control,
        Key::LeftControl => winter::input::Key::LeftControl,
        Key::RightControl => winter::input::Key::RightControl,
        Key::Alt => winter::input::Key::Alt,
        Key::LeftAlt => winter::input::Key::LeftAlt,
        Key::RightAlt => winter::input::Key::RightAlt,
        Key::Super => winter::input::Key::Super,
        Key::LeftSuper => winter::input::Key::LeftSuper,
        Key::RightSuper => winter::input::Key::RightSuper,
        Key::CapsLock => winter::input::Key::CapsLock,
        Key::NumLock => winter::input::Key::NumLock,
        Key::ScrollLock => winter::input::Key::ScrollLock,
        Key::PrintScreen => winter::input::Key::PrintScreen,
        Key::Pause => winter::input::Key::Pause,
        Key::Menu => winter::input::Key::Menu,
        Key::MediaPlayPause => winter::input::Key::MediaPlayPause,
        Key::MediaStop => winter::input::Key::MediaStop,
        Key::MediaNextTrack => winter::input::Key::MediaNextTrack,
        Key::MediaPreviousTrack => winter::input::Key::MediaPreviousTrack,
        Key::VolumeUp => winter::input::Key::VolumeUp,
        Key::VolumeDown => winter::input::Key::VolumeDown,
        Key::VolumeMute => winter::input::Key::VolumeMute,
    }
}
