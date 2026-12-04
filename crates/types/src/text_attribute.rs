//! `TextAttribute` — character rendering attributes.
//!
//! Ported from `TextAttribute` in the Windows Terminal C++ buffer module.

use crate::{CharacterAttributes, MarkKind, TextColor, UnderlineStyle};

/// Controls how text attributes are applied during rendering.
///
/// Ported from `TextAttributeBehavior` in the C++ codebase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextAttributeBehavior {
    /// Use the stored text attribute directly.
    Stored,
    /// Use the text attribute of the cell being written to.
    Current,
    /// Only use the stored text attribute and skip insertion of other attributes.
    StoredOnly,
}

/// Text rendering attributes for a terminal cell.
///
/// Ported from `TextAttribute` in the Windows Terminal C++ buffer module.
/// Stores foreground/background colors, character attributes, underline style,
/// hyperlink ID, and mark kind in a RLE-friendly layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextAttribute {
    /// Character attributes (intensity, italics, underline, etc.)
    attrs: CharacterAttributes,
    /// Hyperlink ID (0 = no hyperlink)
    hyperlink_id: u16,
    /// Foreground color
    foreground: TextColor,
    /// Background color
    background: TextColor,
    /// Underline color
    underline_color: TextColor,
    /// Mark kind for semantic cell marking
    mark_kind: MarkKind,
}

impl Default for TextAttribute {
    fn default() -> Self {
        Self::new()
    }
}

/// `FG_ATTRS`, the legacy foreground colour bits.
const FG_ATTRS: u16 = 0x000f;
/// `BG_ATTRS`, the legacy background colour bits.
const BG_ATTRS: u16 = 0x00f0;
/// `USED_META_ATTRS`, the legacy `COMMON_LVB_*` meta bits the attribute keeps;
/// the lead and trail byte bits are dropped.
const USED_META_ATTRS: u16 = 0xf400;

/// The palette colour a legacy index names, or the default colour when the
/// index is the default one.
const fn legacy_colour(index: u16, default_index: u16) -> TextColor {
    if index == default_index {
        return TextColor::new();
    }
    TextColor::index16(transpose_legacy_index(index as u8))
}

/// `TextColor::TransposeLegacyIndex`: the legacy order swaps bits 0 and 2, but
/// only when exactly one of them is set.
const fn transpose_legacy_index(index: u8) -> u8 {
    let one_bit_set = (index ^ (index >> 2)) & 1;
    index ^ one_bit_set ^ (one_bit_set << 2)
}

impl TextAttribute {
    /// Creates a default text attribute (normal, no color).
    pub const fn new() -> Self {
        TextAttribute {
            attrs: CharacterAttributes::Normal,
            hyperlink_id: 0,
            foreground: TextColor::new(),
            background: TextColor::new(),
            underline_color: TextColor::new(),
            mark_kind: MarkKind::None,
        }
    }

    /// Creates a text attribute from legacy WORD attributes.
    ///
    /// The meta bits are kept as they are, as upstream's constructor keeps
    /// them: the legacy grid and reverse-video bits share their values with the
    /// attribute flags. The colour nibbles are transposed from the legacy bit
    /// order to the ANSI one, and the default foreground (`7`) and background
    /// (`0`) become the default colours rather than palette entries.
    pub const fn from_legacy_word(word: u16) -> Self {
        TextAttribute {
            attrs: CharacterAttributes::from_bits_truncate(word & USED_META_ATTRS),
            hyperlink_id: 0,
            foreground: legacy_colour(word & FG_ATTRS, 7),
            background: legacy_colour((word & BG_ATTRS) >> 4, 0),
            underline_color: TextColor::new(),
            mark_kind: MarkKind::None,
        }
    }

    /// `GetLegacyAttributes`: the legacy `WORD` this attribute came from.
    ///
    /// The palette indices are transposed back to the legacy bit order, a
    /// non-palette colour falls back to the default nibble, and `Intense`
    /// brightens a low palette index, as upstream's `GetLegacyAttributes` does.
    pub const fn to_legacy_word(&self) -> u16 {
        let foreground = if self.foreground.is_index16() {
            transpose_legacy_index(self.foreground.get_index())
        } else {
            7
        };
        let background = if self.background.is_index16() {
            transpose_legacy_index(self.background.get_index()) & 0x0f
        } else {
            0
        };
        let meta = self.attrs.bits() & USED_META_ATTRS;
        let brighten = self.attrs.contains(CharacterAttributes::Intense)
            && self.foreground.is_index16()
            && self.foreground.get_index() < 8;
        (foreground as u16) | ((background as u16) << 4) | meta | if brighten { 0x08 } else { 0 }
    }

    /// Creates a text attribute from RGB colors.
    pub const fn from_rgb(fg_rgb: u32, bg_rgb: u32, underline_rgb: Option<u32>) -> Self {
        let underline_color = if let Some(rgb) = underline_rgb {
            TextColor::rgb(
                ((rgb >> 16) & 0xFF) as u8,
                ((rgb >> 8) & 0xFF) as u8,
                (rgb & 0xFF) as u8,
            )
        } else {
            TextColor::new()
        };
        TextAttribute {
            attrs: CharacterAttributes::Normal,
            hyperlink_id: 0,
            foreground: TextColor::rgb(
                ((fg_rgb >> 16) & 0xFF) as u8,
                ((fg_rgb >> 8) & 0xFF) as u8,
                (fg_rgb & 0xFF) as u8,
            ),
            background: TextColor::rgb(
                ((bg_rgb >> 16) & 0xFF) as u8,
                ((bg_rgb >> 8) & 0xFF) as u8,
                (bg_rgb & 0xFF) as u8,
            ),
            underline_color,
            mark_kind: MarkKind::None,
        }
    }

    /// Returns the character attributes.
    pub const fn get_attrs(&self) -> CharacterAttributes {
        self.attrs
    }

    /// Sets the character attributes.
    pub fn set_attrs(&mut self, attrs: CharacterAttributes) {
        self.attrs = attrs;
    }

    /// Returns the mark attributes.
    pub const fn get_mark_attrs(&self) -> MarkKind {
        self.mark_kind
    }

    /// Sets the mark attributes.
    pub fn set_mark_attrs(&mut self, mark: MarkKind) {
        self.mark_kind = mark;
    }

    /// Returns the foreground color.
    pub const fn get_foreground(&self) -> TextColor {
        self.foreground
    }

    /// Returns the background color.
    pub const fn get_background(&self) -> TextColor {
        self.background
    }

    /// Returns the hyperlink ID.
    pub const fn get_hyperlink_id(&self) -> u16 {
        self.hyperlink_id
    }

    /// Returns whether this attribute carries a hyperlink.
    pub const fn is_hyperlink(&self) -> bool {
        self.hyperlink_id != 0
    }

    /// Returns the underline color.
    pub const fn get_underline_color(&self) -> TextColor {
        self.underline_color
    }

    /// Returns the underline style.
    pub const fn get_underline_style(&self) -> UnderlineStyle {
        match UnderlineStyle::from_u8(self.attrs.get_underline_style()) {
            Some(style) => style,
            None => UnderlineStyle::NoUnderline,
        }
    }

    /// Sets the foreground color.
    pub fn set_foreground(&mut self, fg: TextColor) {
        self.foreground = fg;
    }

    /// Sets the background color.
    pub fn set_background(&mut self, bg: TextColor) {
        self.background = bg;
    }

    /// Sets the underline color.
    pub fn set_underline_color(&mut self, color: TextColor) {
        self.underline_color = color;
    }

    /// Sets the hyperlink ID.
    pub fn set_hyperlink_id(&mut self, id: u16) {
        self.hyperlink_id = id;
    }

    /// Sets indexed foreground (16-color palette).
    pub fn set_indexed_foreground(&mut self, index: u8) {
        self.foreground = TextColor::index16(index);
    }

    /// Sets indexed background (16-color palette).
    pub fn set_indexed_background(&mut self, index: u8) {
        self.background = TextColor::index16(index);
    }

    /// Sets the foreground to default.
    pub fn set_default_foreground(&mut self) {
        self.foreground = TextColor::new();
    }

    /// Sets the background to default.
    pub fn set_default_background(&mut self) {
        self.background = TextColor::new();
    }

    /// Sets the underline color to default.
    pub fn set_default_underline_color(&mut self) {
        self.underline_color = TextColor::new();
    }

    /// Clears the rendition attributes, leaving colours and protection alone.
    ///
    /// Ported from `TextAttribute::SetDefaultRenditionAttributes`, which masks
    /// out `Rendition` — everything except `Protected` — and leaves the
    /// hyperlink and mark fields untouched.
    pub fn set_default_rendition_attributes(&mut self) {
        self.attrs &= !CharacterAttributes::Rendition;
    }

    /// Sets standard erase attributes.
    ///
    /// Only the rendition flags go; the colours stay, which is what makes
    /// erasing a coloured background fill the line with that colour. Ported from
    /// `TextAttribute::SetStandardErase`, which clears the attrs, the hyperlink
    /// and the mark kind and nothing else.
    pub fn set_standard_erase(&mut self) {
        self.attrs = CharacterAttributes::Normal;
        self.hyperlink_id = 0;
        self.mark_kind = MarkKind::None;
    }

    /// Returns whether the text is bold/intense.
    pub const fn is_intense(&self) -> bool {
        self.attrs.contains(CharacterAttributes::Intense)
    }

    /// Returns whether the text is bold for rendering.
    ///
    /// Ported from `TextAttribute::IsBold`: intensity is only drawn as bold
    /// when the caller asks for it, or when the foreground is an indexed colour
    /// that cannot be brightened.
    pub const fn is_bold(&self, intense_is_bold: bool) -> bool {
        self.is_intense() && (intense_is_bold || !self.get_foreground().can_be_brightened())
    }

    /// Returns whether the text is faint/dim.
    pub const fn is_faint(&self) -> bool {
        self.attrs.contains(CharacterAttributes::Faint)
    }

    /// Returns whether the text is italic.
    pub const fn is_italic(&self) -> bool {
        self.attrs.contains(CharacterAttributes::Italics)
    }

    /// Returns whether the text is blinking.
    pub const fn is_blinking(&self) -> bool {
        self.attrs.contains(CharacterAttributes::Blinking)
    }

    /// Returns whether the text is invisible.
    pub const fn is_invisible(&self) -> bool {
        self.attrs.contains(CharacterAttributes::Invisible)
    }

    /// Returns whether the text is struck through.
    pub const fn is_crossed_out(&self) -> bool {
        self.attrs.contains(CharacterAttributes::CrossedOut)
    }

    /// Returns whether the colours are reversed.
    pub const fn is_reverse_video(&self) -> bool {
        self.attrs.contains(CharacterAttributes::ReverseVideo)
    }

    /// Returns whether the top border is drawn.
    pub const fn is_top_horizontal_displayed(&self) -> bool {
        self.attrs.contains(CharacterAttributes::TopGridline)
    }

    /// Returns whether the bottom border is drawn.
    pub const fn is_bottom_horizontal_displayed(&self) -> bool {
        self.attrs.contains(CharacterAttributes::BottomGridline)
    }

    /// Returns whether the left border is drawn.
    pub const fn is_left_vertical_displayed(&self) -> bool {
        self.attrs.contains(CharacterAttributes::LeftGridline)
    }

    /// Returns whether the right border is drawn.
    pub const fn is_right_vertical_displayed(&self) -> bool {
        self.attrs.contains(CharacterAttributes::RightGridline)
    }

    /// Returns whether any of the four borders is drawn.
    pub const fn is_any_grid_line_enabled(&self) -> bool {
        self.attrs.has_any_gridline()
    }

    /// Turns the intense (bright) attribute on or off.
    pub fn set_intense(&mut self, enabled: bool) {
        self.update(CharacterAttributes::Intense, enabled);
    }

    /// Turns the faint attribute on or off.
    pub fn set_faint(&mut self, enabled: bool) {
        self.update(CharacterAttributes::Faint, enabled);
    }

    /// Turns italics on or off.
    pub fn set_italic(&mut self, enabled: bool) {
        self.update(CharacterAttributes::Italics, enabled);
    }

    /// Turns blinking on or off.
    pub fn set_blinking(&mut self, enabled: bool) {
        self.update(CharacterAttributes::Blinking, enabled);
    }

    /// Turns invisibility on or off.
    pub fn set_invisible(&mut self, enabled: bool) {
        self.update(CharacterAttributes::Invisible, enabled);
    }

    /// Turns strike-through on or off.
    pub fn set_crossed_out(&mut self, enabled: bool) {
        self.update(CharacterAttributes::CrossedOut, enabled);
    }

    /// Turns reverse video on or off.
    pub fn set_reverse_video(&mut self, enabled: bool) {
        self.update(CharacterAttributes::ReverseVideo, enabled);
    }

    /// Turns the overline on or off.
    ///
    /// Upstream reuses the top-gridline bit for this (`TextAttribute::SetOverlined`).
    pub fn set_overlined(&mut self, enabled: bool) {
        self.update(CharacterAttributes::TopGridline, enabled);
    }

    /// Marks the attribute as protected (DECSCA).
    pub fn set_protected(&mut self, enabled: bool) {
        self.update(CharacterAttributes::Protected, enabled);
    }

    /// Returns whether the attribute is protected.
    pub const fn is_protected(&self) -> bool {
        self.attrs.contains(CharacterAttributes::Protected)
    }

    /// Sets the underline style, replacing the two style bits.
    pub fn set_underline_style(&mut self, style: UnderlineStyle) {
        let shifted = (style as u16) << CharacterAttributes::UNDERLINE_STYLE_SHIFT;
        self.attrs =
            (self.attrs & !CharacterAttributes::UnderlineStyleMask) | CharacterAttributes::from_bits_truncate(shifted);
    }

    /// Sets an xterm-256 foreground index.
    pub fn set_indexed_foreground_256(&mut self, index: u8) {
        self.foreground = TextColor::index256(index);
    }

    /// Sets an xterm-256 background index.
    pub fn set_indexed_background_256(&mut self, index: u8) {
        self.background = TextColor::index256(index);
    }

    fn update(&mut self, flag: CharacterAttributes, enabled: bool) {
        if enabled {
            self.attrs |= flag;
        } else {
            self.attrs &= !flag;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_legacy_word_is_the_default_attribute() {
        assert_eq!(TextAttribute::from_legacy_word(0x0007), TextAttribute::new());
    }

    #[test]
    fn the_legacy_colour_nibbles_are_transposed_to_the_ansi_order() {
        // Foreground 4 is legacy blue, ANSI 1.
        let red = TextAttribute::from_legacy_word(0x0004);
        assert_eq!(red.get_foreground(), TextColor::index16(1));

        // Background 1 is legacy blue, ANSI 4.
        let blue = TextAttribute::from_legacy_word(0x0010);
        assert_eq!(blue.get_background(), TextColor::index16(4));

        // 15 is symmetric under the transposition and stays bright white.
        let bright = TextAttribute::from_legacy_word(0x000f);
        assert_eq!(bright.get_foreground(), TextColor::index16(15));
    }

    #[test]
    fn a_legacy_word_round_trips_through_the_attribute() {
        for word in [0x0007u16, 0x0004, 0x001e, 0x0070, 0x000f, 0x4007] {
            assert_eq!(
                TextAttribute::from_legacy_word(word).to_legacy_word(),
                word,
                "word {word:#06x} did not round-trip"
            );
        }
    }

    #[test]
    fn a_non_palette_colour_falls_back_to_the_default_nibble() {
        let attribute = TextAttribute::from_rgb(0xff0000, 0, None);
        // Default foreground 7, default background 0.
        assert_eq!(attribute.to_legacy_word(), 0x0007);
    }

    #[test]
    fn the_legacy_meta_bits_are_kept() {
        let reverse = TextAttribute::from_legacy_word(0x4007);
        assert!(reverse.get_attrs().contains(CharacterAttributes::ReverseVideo));

        let bottom = TextAttribute::from_legacy_word(0x8007);
        assert!(bottom.get_attrs().contains(CharacterAttributes::BottomGridline));
    }

    #[test]
    fn the_lead_and_trail_byte_bits_are_dropped() {
        let attribute = TextAttribute::from_legacy_word(0x0307);

        assert_eq!(attribute.get_attrs(), CharacterAttributes::Normal);
    }

    #[test]
    fn test_default_is_none() {
        let attr = TextAttribute::new();
        assert!(attr.foreground.is_default());
        assert!(attr.background.is_default());
        assert!(!attr.is_intense());
        assert!(!attr.is_faint());
        assert!(!attr.is_italic());
        assert!(!attr.is_blinking());
    }

    #[test]
    fn intensity_is_bold_when_asked_or_when_the_colour_cannot_brighten() {
        let mut attr = TextAttribute::new();
        assert!(!attr.is_bold(true));

        attr.set_intense(true);
        assert!(attr.is_bold(true));
        // The default and RGB foregrounds cannot be brightened, so intensity
        // alone already draws as bold.
        assert!(attr.is_bold(false));
        attr.set_foreground(TextColor::rgb(1, 2, 3));
        assert!(attr.is_bold(false));

        // An indexed-16 foreground can be brightened, so bold needs the mode.
        attr.set_indexed_foreground(4);
        assert!(!attr.is_bold(false));
        assert!(attr.is_bold(true));
    }

    #[test]
    fn standard_erase_clears_rendition_but_keeps_colours() {
        let mut attr = TextAttribute::new();
        attr.set_attrs(CharacterAttributes::Intense);
        attr.set_foreground(TextColor::rgb(1, 2, 3));
        attr.set_background(TextColor::rgb(4, 5, 6));

        attr.set_standard_erase();

        assert_eq!(attr.get_attrs(), CharacterAttributes::Normal);
        assert_eq!(attr.get_foreground(), TextColor::rgb(1, 2, 3));
        assert_eq!(attr.get_background(), TextColor::rgb(4, 5, 6));
    }

    #[test]
    fn default_rendition_keeps_protection_and_hyperlink() {
        let mut attr = TextAttribute::new();
        attr.set_attrs(CharacterAttributes::All);
        attr.set_hyperlink_id(7);

        attr.set_default_rendition_attributes();

        assert!(attr.is_protected());
        assert_eq!(
            attr.get_attrs() & !CharacterAttributes::Protected,
            CharacterAttributes::Normal
        );
        assert_eq!(attr.get_hyperlink_id(), 7);
    }

    #[test]
    fn test_set_attrs() {
        let mut attr = TextAttribute::new();
        attr.set_attrs(CharacterAttributes::Intense);
        assert!(attr.is_intense());

        attr.set_attrs(CharacterAttributes::Normal);
        assert!(!attr.is_intense());
    }
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;

    prop_compose! {
        fn any_text_attribute()(
            fg_rgb in any::<u32>(),
            bg_rgb in any::<u32>(),
            underline_rgb in prop::option::of(any::<u32>()),
        ) -> TextAttribute {
            TextAttribute::from_rgb(fg_rgb, bg_rgb, underline_rgb)
        }
    }

    proptest! {
        #[test]
        fn test_equality_reflexive(attr in any_text_attribute()) {
            prop_assert_eq!(attr, attr);
        }

        #[test]
        fn test_equality_symmetric(attr1 in any_text_attribute(), attr2 in any_text_attribute()) {
            if attr1 == attr2 {
                prop_assert_eq!(attr2, attr1);
            }
        }

        #[test]
        fn test_equality_transitive(
            attr1 in any_text_attribute(),
            attr2 in any_text_attribute(),
            attr3 in any_text_attribute(),
        ) {
            if attr1 == attr2 && attr2 == attr3 {
                prop_assert_eq!(attr1, attr3);
            }
        }

        #[test]
        fn test_set_unset_attribute_returns_to_default(mut attr in any_text_attribute()) {
            let original = attr;

            // Set all attributes
            attr.set_attrs(CharacterAttributes::All);
            prop_assert_ne!(attr, original);

            // Reset to default
            attr.set_default_rendition_attributes();
            attr.set_default_foreground();
            attr.set_default_background();
            attr.set_default_underline_color();

            // Protection is not a rendition attribute and survives the reset.
            prop_assert_eq!(
                attr.attrs & !CharacterAttributes::Protected,
                CharacterAttributes::Normal
            );
            prop_assert!(attr.attrs.contains(CharacterAttributes::Protected));
        }

        #[test]
        fn test_equality_field_by_field(fg1 in any::<u32>(), bg1 in any::<u32>(),
                                         fg2 in any::<u32>(), bg2 in any::<u32>()) {
            let attr1 = TextAttribute::from_rgb(fg1, bg1, None);
            let attr2 = TextAttribute::from_rgb(fg2, bg2, None);

            // Equal if and only if all fields are equal
            if fg1 == fg2 && bg1 == bg2 {
                prop_assert_eq!(attr1, attr2);
            }
        }
    }
}
