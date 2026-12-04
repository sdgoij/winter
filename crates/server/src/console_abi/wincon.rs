//! The Win32 console structures a message body embeds.
//!
//! From `wincon.h`/`winconp.h`; only the structures a console message carries
//! are here.

use crate::console_abi::conmsgl1::Coord;

/// `SMALL_RECT`, an inclusive rectangle of cells.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SmallRect {
    pub left: i16,
    pub top: i16,
    pub right: i16,
    pub bottom: i16,
}

/// The character half of a `CHAR_INFO`.
#[repr(C)]
#[derive(Clone, Copy)]
pub union CharInfoChar {
    /// The wide character.
    pub unicode_char: u16,
    /// The narrow character.
    pub ascii_char: u8,
}

/// `CHAR_INFO`, one cell's character and attribute.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CharInfo {
    pub character: CharInfoChar,
    pub attributes: u16,
}

impl CharInfo {
    /// A cell with a wide character and attributes; the union's wide arm.
    pub const fn new(character: u16, attributes: u16) -> Self {
        CharInfo {
            character: CharInfoChar {
                unicode_char: character,
            },
            attributes,
        }
    }

    /// The wide character, whichever arm a client reads.
    #[allow(unsafe_code)]
    pub const fn character(&self) -> u16 {
        // SAFETY: `new` initializes the wide arm, and both arms are plain
        // integers, so reading the wide one is defined.
        unsafe { self.character.unicode_char }
    }

    /// Writes the narrow character, for a client that asked for `A` cells.
    pub fn set_ascii(&mut self, character: u8) {
        self.character = CharInfoChar { ascii_char: character };
    }
}

/// `POINT`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// `RECT`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// `CONSOLE_SELECTION_INFO`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSelectionInfo {
    pub flags: u32,
    pub selection_anchor: Coord,
    pub selection: SmallRect,
}

/// `LF_FACESIZE`, the number of characters in a face name.
pub const LF_FACESIZE: usize = 32;

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_structures_match_the_header_sizes() {
        assert_eq!(size_of::<SmallRect>(), 8);
        assert_eq!(size_of::<CharInfo>(), 4);
        assert_eq!(size_of::<Point>(), 8);
        assert_eq!(size_of::<Rect>(), 16);
        assert_eq!(size_of::<ConsoleSelectionInfo>(), 16);
    }

    #[test]
    #[allow(unsafe_code)]
    fn a_wide_cell_carries_its_character_and_attribute() {
        let cell = CharInfo::new(0x4e2d, 0x0007);

        // SAFETY: `new` fills the union's wide arm.
        assert_eq!(unsafe { cell.character.unicode_char }, 0x4e2d);
        assert_eq!(cell.attributes, 0x0007);
    }
}
