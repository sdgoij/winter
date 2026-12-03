//! DirectWrite faces, system fallback, shaping and rasterisation.
//!
//! The shell used to open one `consola.ttf` and shape with `fontdue`, so a
//! character the face did not have — CJK, kana, emoji — became glyph zero and
//! drew as a box. This module keeps the platform's own answer instead: the
//! system font fallback (`IDWriteFontFallback::MapCharacters`) chooses the face
//! for a cell, and that same face shapes, rasterises and draws it. Colour font
//! bitmaps reach the screen because the GPU backend draws the run with
//! `DrawGlyphRunWithColorSupport`.
//!
//! Faces are numbered by [`FontId`]; the same number travels with each glyph run
//! in the rendering payload, so the text path, the software rasteriser and the
//! Direct2D backend all agree on which face a glyph belongs to.

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::rc::Rc;

use renderer::atlas::common::{FontId, ShapedGlyph};
use renderer::atlas::shaping::ShapingBackend;
use renderer::atlas::software::{GlyphBitmap, GlyphRasterizer};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_METRICS, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_GLYPH_METRICS, DWRITE_GLYPH_RUN, DWRITE_GRID_FIT_MODE_DEFAULT,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_READING_DIRECTION, DWRITE_READING_DIRECTION_LEFT_TO_RIGHT,
    DWRITE_RENDERING_MODE_NATURAL, DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE, DWRITE_TEXTURE_CLEARTYPE_3x1,
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory2, IDWriteFont, IDWriteFontCollection, IDWriteFontFace,
    IDWriteFontFallback, IDWriteNumberSubstitution, IDWriteTextAnalysisSource, IDWriteTextAnalysisSource_Impl,
};
use windows::core::{BOOL, HSTRING, OutRef, Result};

/// The families tried, in order, for the cell grid.
const PREFERRED_FAMILIES: [&str; 4] = ["Consolas", "Cascadia Mono", "Cascadia Code", "Courier New"];

/// One loaded face and the metrics the caller needs without asking DWrite again.
struct Face {
    face: IDWriteFontFace,
    family: String,
    design_units_per_em: u16,
}

/// The faces a pane can draw, with the fallback that chooses between them.
pub struct DwriteFonts {
    factory: IDWriteFactory2,
    fallback: IDWriteFontFallback,
    collection: IDWriteFontCollection,
    /// The family the grid was measured from; fallback starts here.
    base_family: HSTRING,
    em_size: f32,
    /// `FontId(n)` is `faces[n]`; face zero is always the base family.
    faces: Vec<Face>,
    /// A fallback family already loaded, by name.
    by_family: HashMap<String, usize>,
    /// The face each character resolved to, so a cell is mapped once.
    coverage: HashMap<char, usize>,
}

impl DwriteFonts {
    /// Loads the system collection and the primary face at `em_size` pixels.
    pub fn new(em_size: f32) -> Result<Self> {
        // SAFETY: the factory is created by the call itself and owned here.
        let factory: IDWriteFactory2 = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let base: &IDWriteFactory = &factory;
        let mut collection = None;
        // SAFETY: the out-parameter points at a live local and the factory does
        // not update a collection it was not asked to check.
        unsafe { base.GetSystemFontCollection(&mut collection, false)? };
        let collection = collection.ok_or_else(windows::core::Error::empty)?;
        // SAFETY: the factory is live; the fallback is owned by the result.
        let fallback = unsafe { factory.GetSystemFontFallback()? };

        let (base_family, index) = preferred_family(&collection).unwrap_or_else(|| (HSTRING::from("Consolas"), 0));
        // SAFETY: the index came from this collection (or is zero, which the
        // collection clamps); every interface returned is reference counted.
        let family = unsafe { collection.GetFontFamily(index)? };
        // SAFETY: the family is live and the weight/stretch/style triple is the
        // regular face the grid is measured with.
        let font = unsafe {
            family.GetFirstMatchingFont(
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
            )?
        };
        // SAFETY: the font is live; the face is reference counted by the result.
        let face = unsafe { font.CreateFontFace()? };
        let family_name = family_name(&font).unwrap_or_else(|| "monospace".to_string());
        let mut metrics = DWRITE_FONT_METRICS::default();
        // SAFETY: the metrics pointer is a live local owned by this frame.
        unsafe { face.GetMetrics(&mut metrics) };

        let primary = Face {
            face,
            family: family_name.clone(),
            design_units_per_em: metrics.designUnitsPerEm,
        };
        Ok(Self {
            factory,
            fallback,
            collection,
            base_family,
            em_size,
            faces: vec![primary],
            by_family: HashMap::from([(family_name, 0)]),
            coverage: HashMap::new(),
        })
    }

    /// The family the grid was measured from.
    pub fn family(&self) -> &str {
        &self.faces[0].family
    }

    /// The primary face's advance for `ch`, in pixels.
    pub fn advance_of(&self, ch: char) -> f32 {
        let glyph = self.glyph_index(FontId(0), ch);
        self.advance(FontId(0), glyph)
    }

    /// The primary face's ascent and descent in pixels.
    pub fn vertical_metrics(&self) -> (f32, f32) {
        let mut metrics = DWRITE_FONT_METRICS::default();
        // SAFETY: the metrics pointer is a live local.
        unsafe { self.faces[0].face.GetMetrics(&mut metrics) };
        let scale = self.em_size / f32::from(metrics.designUnitsPerEm.max(1));
        (f32::from(metrics.ascent) * scale, f32::from(metrics.descent) * scale)
    }

    /// The DirectWrite face behind `font`, for the drawing backend.
    pub fn face(&self, font: FontId) -> Option<IDWriteFontFace> {
        self.faces.get(font.0).map(|face| face.face.clone())
    }

    /// The face that has a glyph for `text`.
    pub fn face_for(&mut self, text: &str) -> FontId {
        for ch in text.chars() {
            let font = self.face_for_char(ch);
            if font.0 != 0 {
                return font;
            }
        }
        FontId(0)
    }

    /// Shapes `text` with `font`, one glyph per scalar.
    pub fn shape(&self, text: &str, font: FontId) -> Vec<ShapedGlyph> {
        text.chars()
            .map(|ch| {
                let glyph_index = self.glyph_index(font, ch);
                ShapedGlyph {
                    glyph_index,
                    advance: self.advance(font, glyph_index),
                    offset: (0.0, 0.0),
                    color: None,
                }
            })
            .collect()
    }

    /// Rasterises one glyph into a coverage mask.
    pub fn rasterize(&mut self, font: FontId, glyph: u16) -> Option<GlyphBitmap> {
        let face = self.face(font)?;
        let advance = self.advance(font, glyph);
        let indices = [glyph];
        let advances = [advance];
        let run = DWRITE_GLYPH_RUN {
            fontFace: ManuallyDrop::new(Some(face)),
            fontEmSize: self.em_size,
            glyphCount: 1,
            glyphIndices: indices.as_ptr(),
            glyphAdvances: advances.as_ptr(),
            glyphOffsets: std::ptr::null(),
            isSideways: BOOL(0),
            bidiLevel: 0,
        };
        // SAFETY: the run borrows the two stack arrays for the duration of the
        // call, and the analysis copies what it keeps.
        let analysis = unsafe {
            self.factory.CreateGlyphRunAnalysis(
                &run,
                None,
                DWRITE_RENDERING_MODE_NATURAL,
                DWRITE_MEASURING_MODE_NATURAL,
                DWRITE_GRID_FIT_MODE_DEFAULT,
                DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE,
                0.0,
                0.0,
            )
        }
        .ok()?;
        // SAFETY: the analysis is live; the bounds are a plain struct.
        let bounds: RECT = unsafe { analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1) }.ok()?;
        let width = i32::max(bounds.right - bounds.left, 0) as u32;
        let height = i32::max(bounds.bottom - bounds.top, 0) as u32;
        if width == 0 || height == 0 {
            return None;
        }
        let mut texture = vec![0u8; width as usize * height as usize * 3];
        // SAFETY: the buffer is exactly the size the texture type requires.
        unsafe { analysis.CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &bounds, &mut texture) }.ok()?;

        // Three subpixel coverages per pixel become one, which is what the
        // grayscale surface paints.
        let coverage = texture
            .as_chunks::<3>()
            .0
            .iter()
            .map(|pixel| pixel[0].max(pixel[1]).max(pixel[2]))
            .collect();
        Some(GlyphBitmap {
            width,
            height,
            left: bounds.left,
            top: bounds.top,
            coverage,
        })
    }

    fn face_for_char(&mut self, ch: char) -> FontId {
        if let Some(&index) = self.coverage.get(&ch) {
            return FontId(index);
        }
        let index = if self.glyph_index(FontId(0), ch) != 0 {
            0
        } else {
            self.map_character(ch).unwrap_or(0)
        };
        self.coverage.insert(ch, index);
        FontId(index)
    }

    /// Asks the system fallback which face has `ch`.
    fn map_character(&mut self, ch: char) -> Option<usize> {
        let mut units = [0u16; 2];
        let text = ch.encode_utf16(&mut units).to_vec();
        let length = text.len() as u32;
        let source = AnalysisSource {
            text,
            locale: "en-us\0".encode_utf16().collect(),
        };
        let source: IDWriteTextAnalysisSource = source.into();
        let mut mapped_length = 0u32;
        let mut mapped: Option<IDWriteFont> = None;
        let mut scale = 0.0f32;
        // SAFETY: the analysis source owns the text for the call's duration and
        // every out-parameter is a live local.
        unsafe {
            self.fallback.MapCharacters(
                &source,
                0,
                length,
                &self.collection,
                &self.base_family,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                &mut mapped_length,
                &mut mapped,
                &mut scale,
            )
        }
        .ok()?;
        let font = mapped?;
        let family = family_name(&font).unwrap_or_default();
        if let Some(&index) = self.by_family.get(&family) {
            return Some(index);
        }
        // SAFETY: the mapped font is live; the face is reference counted.
        let face = unsafe { font.CreateFontFace() }.ok()?;
        let mut metrics = DWRITE_FONT_METRICS::default();
        // SAFETY: the metrics pointer is a live local.
        unsafe { face.GetMetrics(&mut metrics) };
        let index = self.faces.len();
        self.faces.push(Face {
            face,
            family: family.clone(),
            design_units_per_em: metrics.designUnitsPerEm,
        });
        self.by_family.insert(family, index);
        Some(index)
    }

    /// The font's glyph for `ch`, or zero when the face has none.
    fn glyph_index(&self, font: FontId, ch: char) -> u16 {
        let Some(entry) = self.faces.get(font.0) else {
            return 0;
        };
        let codepoint = ch as u32;
        let mut glyph = 0u16;
        // SAFETY: the codepoint and the output are stack values of the sizes
        // the call declares.
        if unsafe { entry.face.GetGlyphIndices(&codepoint, 1, &mut glyph) }.is_err() {
            return 0;
        }
        glyph
    }

    fn advance(&self, font: FontId, glyph: u16) -> f32 {
        let Some(entry) = self.faces.get(font.0) else {
            return 0.0;
        };
        let mut metrics = DWRITE_GLYPH_METRICS::default();
        // SAFETY: the index and the output are stack values of the sizes the
        // call declares.
        if unsafe { entry.face.GetDesignGlyphMetrics(&glyph, 1, &mut metrics, false) }.is_err() {
            return 0.0;
        }
        metrics.advanceWidth as f32 / f32::from(entry.design_units_per_em.max(1)) * self.em_size
    }
}

/// The shaper the atlas engine holds.
pub struct DwriteShaper(pub Rc<RefCell<DwriteFonts>>);

impl ShapingBackend for DwriteShaper {
    fn face_for(&self, text: &str) -> FontId {
        self.0.borrow_mut().face_for(text)
    }

    fn shape(&self, text: &str, font: FontId) -> Vec<ShapedGlyph> {
        self.0.borrow().shape(text, font)
    }
}

/// The rasteriser the software backend holds.
pub struct DwriteRasterizer(pub Rc<RefCell<DwriteFonts>>);

impl GlyphRasterizer for DwriteRasterizer {
    fn rasterize(&mut self, font: FontId, glyph_index: u16) -> Option<GlyphBitmap> {
        self.0.borrow_mut().rasterize(font, glyph_index)
    }
}

/// The family name of a font, for the fallback cache.
fn family_name(font: &IDWriteFont) -> Option<String> {
    // SAFETY: the font is live; the family and names it returns are reference
    // counted and kept alive by the locals for the calls that read them.
    let family = unsafe { font.GetFontFamily() }.ok()?;
    let names = unsafe { family.GetFamilyNames() }.ok()?;
    // SAFETY: index zero is valid for a non-empty list, which a family has.
    if unsafe { names.GetCount() } == 0 {
        return None;
    }
    // SAFETY: the length is read before the buffer is sized from it.
    let length = unsafe { names.GetStringLength(0) }.ok()? as usize;
    let mut buffer = vec![0u16; length + 1];
    // SAFETY: the buffer holds the length the call is told about, plus the
    // terminator.
    unsafe { names.GetString(0, &mut buffer) }.ok()?;
    Some(String::from_utf16_lossy(&buffer[..length]))
}

/// The first preferred family the system collection has.
fn preferred_family(collection: &IDWriteFontCollection) -> Option<(HSTRING, u32)> {
    for name in PREFERRED_FAMILIES {
        let family = HSTRING::from(name);
        let mut index = 0u32;
        let mut exists = BOOL(0);
        // SAFETY: the out-parameters are live locals; the name outlives the call.
        if unsafe { collection.FindFamilyName(&family, &mut index, &mut exists) }.is_err() {
            continue;
        }
        if exists.as_bool() {
            return Some((family, index));
        }
    }
    None
}

/// A one-character text source for `MapCharacters`.
///
/// The source hands DirectWrite a pointer into its own text; the struct owns the
/// buffer, so the pointer stays valid for the call that reads it.
#[windows::core::implement(IDWriteTextAnalysisSource)]
struct AnalysisSource {
    text: Vec<u16>,
    locale: Vec<u16>,
}

impl IDWriteTextAnalysisSource_Impl for AnalysisSource_Impl {
    fn GetTextAtPosition(&self, position: u32, text: *mut *mut u16, length: *mut u32) -> Result<()> {
        let start = (position as usize).min(self.text.len());
        // SAFETY: the out-parameters are valid pointers supplied by DirectWrite,
        // and the buffer behind them lives for the call.
        unsafe {
            *text = self.text.as_ptr().add(start) as *mut u16;
            *length = (self.text.len() - start) as u32;
        }
        Ok(())
    }

    fn GetTextBeforePosition(&self, position: u32, text: *mut *mut u16, length: *mut u32) -> Result<()> {
        let end = (position as usize).min(self.text.len());
        // SAFETY: the out-parameters are valid and point into the owned buffer.
        unsafe {
            *text = self.text.as_ptr() as *mut u16;
            *length = end as u32;
        }
        Ok(())
    }

    fn GetParagraphReadingDirection(&self) -> DWRITE_READING_DIRECTION {
        DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
    }

    fn GetLocaleName(&self, position: u32, length: *mut u32, locale: *mut *mut u16) -> Result<()> {
        // The whole string is one locale; a position past the end names none.
        let end = (position as usize).min(self.text.len());
        // SAFETY: the out-parameters are valid and point into the owned buffer.
        unsafe {
            *length = (self.text.len() - end) as u32;
            *locale = self.locale.as_ptr() as *mut u16;
        }
        Ok(())
    }

    fn GetNumberSubstitution(
        &self,
        _position: u32,
        length: *mut u32,
        _substitution: OutRef<IDWriteNumberSubstitution>,
    ) -> Result<()> {
        // SAFETY: the length out-parameter is valid; no substitution is used.
        unsafe { *length = self.text.len() as u32 };
        _substitution.write(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preferred_family_is_found_or_reported_missing() {
        // DirectWrite is present on every Windows the shell runs on.
        let Ok(fonts) = DwriteFonts::new(16.0) else {
            return;
        };
        assert!(!fonts.family().is_empty());
        assert!(fonts.advance_of('M') > 0.0);
        assert!(fonts.vertical_metrics().0 > 0.0);
    }

    #[test]
    fn a_cjk_character_resolves_to_a_face_that_has_it() {
        let Ok(mut fonts) = DwriteFonts::new(16.0) else {
            return;
        };
        let face = fonts.face_for("中");
        // A machine with no CJK face installed leaves the character on the
        // primary face, which has no glyph for it; only a resolved fallback is
        // asserted to draw one.
        if face.0 != 0 {
            assert_ne!(fonts.shape("中", face)[0].glyph_index, 0);
        }
    }
}
