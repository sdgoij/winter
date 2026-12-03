//! Cross-platform text shaping for the atlas engine.
//!
//! Upstream shapes with DirectWrite (`DWriteTextAnalysis.cpp`). This module
//! defines the trait a cross-platform shaper implements and a per-cell fallback
//! for the software path and tests.

use crate::atlas::common::{FontId, ShapedGlyph};

/// One glyph of a shaped cell run, with the cell it starts at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapedCell {
    /// The face that produced the glyph.
    pub font: FontId,
    /// The glyph and its advance in pixels.
    pub glyph: ShapedGlyph,
    /// The glyph's starting column relative to the shaped text.
    pub column: u16,
}

/// Turns text into glyphs for one font face.
pub trait ShapingBackend {
    /// Returns the face that has a glyph for `text`.
    ///
    /// The engine asks once per cell, before shaping, so a backend with
    /// fallback can name a different face for each cell (a system fallback, as
    /// DirectWrite provides, or a face chain). The default keeps every cell on
    /// the primary face, which is what a single-face backend does.
    fn face_for(&self, _text: &str) -> FontId {
        FontId(0)
    }

    /// Shapes a whole cell run at once, so features that cross a cell boundary
    /// can apply: a ligature becomes one glyph over several cells, and a
    /// combining mark stays on the cell it belongs to.
    ///
    /// `cell_width` is one cell in pixels, the unit of
    /// [`ShapedGlyph::advance`]. Returning `None` leaves the engine on the
    /// per-cell path, which is what a backend without run shaping does.
    fn shape_cells(&self, _text: &str, _cell_width: f32) -> Option<Vec<ShapedCell>> {
        None
    }

    /// Shapes `text` for `font`, returning its glyphs in display order.
    fn shape(&self, text: &str, font: FontId) -> Vec<ShapedGlyph>;
}

/// A shaper that maps each scalar to itself with a one-cell advance.
///
/// This is the monospace fallback: it performs no ligature, combining-mark or
/// bidirectional processing, and glyphs are code points rather than font
/// indices. A real shaper implements [`ShapingBackend`] instead.
#[derive(Debug, Clone, Copy, Default)]
pub struct CellShaping;

impl ShapingBackend for CellShaping {
    fn shape(&self, text: &str, _font: FontId) -> Vec<ShapedGlyph> {
        text.chars()
            .map(|ch| ShapedGlyph {
                glyph_index: u16::try_from(ch as u32).unwrap_or(0xFFFD),
                advance: 1.0,
                offset: (0.0, 0.0),
                color: None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atlas::common::ShapedRow;

    #[test]
    fn ascii_shapes_to_its_code_points() {
        let glyphs = CellShaping.shape("AB", FontId(0));

        assert_eq!(glyphs.len(), 2);
        assert_eq!(glyphs[0].glyph_index, u16::from(b'A'));
        assert_eq!(glyphs[1].glyph_index, u16::from(b'B'));
        assert_eq!(glyphs[0].advance, 1.0);
        assert!(glyphs.iter().all(|glyph| glyph.color.is_none()));
    }

    #[test]
    fn bmp_text_keeps_its_scalar() {
        let glyphs = CellShaping.shape("\u{00E9}", FontId(0));
        assert_eq!(glyphs[0].glyph_index, 0x00E9);
    }

    #[test]
    fn supplementary_text_falls_back_to_the_replacement_character() {
        let glyphs = CellShaping.shape("\u{1F600}", FontId(0));
        assert_eq!(glyphs[0].glyph_index, 0xFFFD);
    }

    #[test]
    fn empty_text_shapes_to_nothing() {
        assert!(CellShaping.shape("", FontId(0)).is_empty());
    }

    #[test]
    fn shaped_glyphs_fill_a_row() {
        let mut row = ShapedRow::default();
        row.push_glyphs(FontId(2), &CellShaping.shape("AB", FontId(2)), 0);

        assert_eq!(row.glyph_count(), 2);
        assert_eq!(row.mappings.len(), 1);
        assert_eq!(row.mappings[0].font, FontId(2));
        assert_eq!(row.mappings[0].glyphs_to, 2);
    }
}
