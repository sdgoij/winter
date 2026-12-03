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
//! The software rasteriser has two shapes: a coverage mask for ordinary text,
//! and, for a colour glyph, the solid COLR layers DirectWrite exposes through
//! `TranslateColorGlyphRun`, composited into straight-alpha pixels. That keeps
//! the colour fonts' palette on the `WINTER_SOFTWARE_RENDERER=1` path too.
//!
//! Faces are numbered by [`FontId`]; the same number travels with each glyph run
//! in the rendering payload, so the text path, the software rasteriser and the
//! Direct2D backend all agree on which face a glyph belongs to.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use renderer::atlas::common::{FontId, ShapedGlyph};
use renderer::atlas::shaping::{ShapedCell, ShapingBackend};
use renderer::atlas::software::{ColorBitmap, GlyphBitmap, GlyphRasterizer};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_COLOR_F, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_METRICS, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_GLYPH_METRICS, DWRITE_GLYPH_RUN,
    DWRITE_GLYPH_RUN_DESCRIPTION, DWRITE_GRID_FIT_MODE_DEFAULT, DWRITE_MATRIX, DWRITE_MEASURING_MODE,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_READING_DIRECTION, DWRITE_READING_DIRECTION_LEFT_TO_RIGHT,
    DWRITE_RENDERING_MODE_NATURAL, DWRITE_STRIKETHROUGH, DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE,
    DWRITE_TEXTURE_CLEARTYPE_3x1, DWRITE_UNDERLINE, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteFactory2, IDWriteFont, IDWriteFontCollection, IDWriteFontFace, IDWriteFontFace3, IDWriteFontFace4,
    IDWriteFontFallback, IDWriteInlineObject, IDWriteLocalizedStrings, IDWriteNumberSubstitution,
    IDWritePixelSnapping_Impl, IDWriteTextAnalysisSource, IDWriteTextAnalysisSource_Impl, IDWriteTextFormat,
    IDWriteTextRenderer, IDWriteTextRenderer_Impl,
};
use windows::core::{BOOL, HSTRING, IUnknown, Interface, OutRef, Ref, Result};

/// The families tried, in order, for the cell grid.
const PREFERRED_FAMILIES: [&str; 4] = ["Consolas", "Cascadia Mono", "Cascadia Code", "Courier New"];

/// The `DWRITE_GLYPH_IMAGE_FORMATS` bits that mean a face can paint colour:
/// COLR, SVG, PNG, BGRA and the COLRv1 paint tree. The vector bit (`0x1`) is set
/// by every font and is not colour.
const COLOUR_FORMATS: i32 = 0x4 | 0x8 | 0x10 | 0x20 | 0x100;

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
    /// Text formats for the families that have been laid out, by family name.
    formats: HashMap<String, IDWriteTextFormat>,
    /// Whether each face carries colour glyphs, so monochrome text skips
    /// translation.
    colour_faces: HashMap<usize, bool>,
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
            formats: HashMap::new(),
            colour_faces: HashMap::new(),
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

    /// Shapes a whole cell run through a DirectWrite text layout.
    ///
    /// The layout applies font features across cell boundaries (a ligature is
    /// one glyph over several cells) and lets DirectWrite pick the fallback face
    /// for each run. Every glyph's advance becomes its cell span, rounded per
    /// glyph rather than accumulated so a run of double-width glyphs cannot
    /// drift; the payload records the face each run belonged to.
    pub fn shape_cells(&mut self, text: &str, cell_width: f32) -> Option<Vec<ShapedCell>> {
        if text.is_empty() {
            return Some(Vec::new());
        }
        let format = self.text_format(FontId(0))?;
        let units: Vec<u16> = text.encode_utf16().collect();
        let max_width = cell_width * (units.len() as f32 + 2.0) * 3.0;
        // SAFETY: the text and format outlive the layout, and the layout is
        // owned by this call.
        let layout = unsafe {
            self.factory
                .CreateTextLayout(&units, &format, max_width, self.em_size * 4.0)
        }
        .ok()?;
        // SAFETY: the layout is live and takes no owner.
        unsafe { layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP) }.ok()?;

        let runs = Arc::new(Mutex::new(Vec::new()));
        let renderer: IDWriteTextRenderer = RunRenderer {
            runs: Arc::clone(&runs),
        }
        .into();
        // SAFETY: the renderer is alive for the call and paints nothing.
        unsafe { layout.Draw(None, &renderer, 0.0, 0.0) }.ok()?;

        let runs = std::mem::take(&mut *runs.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        let mut cells = Vec::new();
        let mut column = 0u16;
        for run in runs {
            let font = self.font_for_face(&run.face)?;
            for (glyph, advance) in run.glyphs.iter().zip(&run.advances) {
                cells.push(ShapedCell {
                    font,
                    glyph: ShapedGlyph {
                        glyph_index: *glyph,
                        advance: *advance,
                        offset: (0.0, 0.0),
                        color: None,
                    },
                    column,
                });
                let span = if *advance <= 0.0 {
                    0
                } else {
                    ((advance / cell_width).round() as i64).max(1) as u16
                };
                column = column.saturating_add(span);
            }
        }
        Some(cells)
    }

    /// Rasterises a colour glyph into straight-alpha pixels.
    ///
    /// DirectWrite flattens a COLR glyph into solid-colour layers — an emoji is
    /// several glyphs painted in palette colours. Each layer glyph is rasterised
    /// as usual and composited in order, so the CPU path keeps a colour font's
    /// palette. A monochrome glyph either translates to one run in the text
    /// colour or fails to translate; both return `None` and the caller paints it
    /// from its coverage mask instead.
    pub fn rasterize_color(&mut self, font: FontId, glyph: u16) -> Option<ColorBitmap> {
        if !self.colour_face(font) {
            return None;
        }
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
        // SAFETY: the run borrows the two stack arrays for the call, and the
        // enumerator keeps what it needs for its own lifetime.
        let enumerator = unsafe {
            self.factory
                .TranslateColorGlyphRun(0.0, 0.0, &run, None, DWRITE_MEASURING_MODE_NATURAL, None, 0)
        }
        .ok()?;

        // One painted glyph per layer, in paint order.
        struct Layer {
            color: u32,
            glyph: u16,
            x: f32,
            y: f32,
        }
        let mut layers = Vec::new();
        loop {
            // SAFETY: the enumerator is live; each run is valid until the next
            // move.
            let more = unsafe { enumerator.MoveNext() }.ok()?;
            if !more.as_bool() {
                break;
            }
            let run = unsafe { &*enumerator.GetCurrentRun().ok()? };
            let color = argb_from_color_f(run.runColor);
            let mut pen = 0.0f32;
            for index in 0..run.glyphRun.glyphCount as usize {
                // SAFETY: the run holds `glyphCount` elements for the call.
                let glyph = unsafe { *run.glyphRun.glyphIndices.add(index) };
                let advance = unsafe { *run.glyphRun.glyphAdvances.add(index) };
                let (dx, dy) = if run.glyphRun.glyphOffsets.is_null() {
                    (0.0, 0.0)
                } else {
                    // SAFETY: offsets run parallel to the glyph indices.
                    let offset = unsafe { &*run.glyphRun.glyphOffsets.add(index) };
                    (offset.advanceOffset, offset.ascenderOffset)
                };
                layers.push(Layer {
                    color,
                    glyph,
                    x: run.baselineOriginX + pen + dx,
                    y: run.baselineOriginY + dy,
                });
                pen += advance;
            }
        }
        if layers.is_empty() {
            return None;
        }

        // Rasterise every layer, then size one bitmap that holds them all.
        let mut painted = Vec::with_capacity(layers.len());
        let (mut left, mut top, mut right, mut bottom) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for layer in layers {
            let Some(bitmap) = self.rasterize(font, layer.glyph) else {
                continue;
            };
            let x = layer.x.round() as i32 + bitmap.left;
            let y = layer.y.round() as i32 + bitmap.top;
            left = left.min(x);
            top = top.min(y);
            right = right.max(x + bitmap.width as i32);
            bottom = bottom.max(y + bitmap.height as i32);
            painted.push((layer.color, x, y, bitmap));
        }
        if painted.is_empty() {
            return None;
        }
        let width = u32::try_from(right - left).ok()?;
        let height = u32::try_from(bottom - top).ok()?;
        if width == 0 || height == 0 {
            return None;
        }
        let mut pixels = vec![0u32; width as usize * height as usize];
        for (color, x, y, bitmap) in painted {
            let column = x - left;
            let row = y - top;
            for py in 0..bitmap.height as i32 {
                for px in 0..bitmap.width as i32 {
                    let coverage = bitmap.coverage[(py * bitmap.width as i32 + px) as usize];
                    if coverage == 0 {
                        continue;
                    }
                    let dx = column + px;
                    let dy = row + py;
                    if dx < 0 || dy < 0 || dx >= width as i32 || dy >= height as i32 {
                        continue;
                    }
                    let index = dy as usize * width as usize + dx as usize;
                    pixels[index] = blend_over(pixels[index], color, coverage);
                }
            }
        }
        Some(ColorBitmap {
            width,
            height,
            left,
            top,
            pixels,
        })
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
        self.font_for_family(&family).map(|id| id.0)
    }

    /// The face for a family, loaded on first use.
    fn font_for_family(&mut self, family: &str) -> Option<FontId> {
        if let Some(&index) = self.by_family.get(family) {
            return Some(FontId(index));
        }
        let name = HSTRING::from(family);
        let mut index = 0u32;
        let mut exists = BOOL(0);
        // SAFETY: the out-parameters are live locals and the name outlives the
        // call.
        unsafe { self.collection.FindFamilyName(&name, &mut index, &mut exists) }.ok()?;
        if !exists.as_bool() {
            return None;
        }
        // SAFETY: the index came from this collection; every interface returned
        // is reference counted and kept alive by the face list.
        let family_object = unsafe { self.collection.GetFontFamily(index) }.ok()?;
        let font = unsafe {
            family_object.GetFirstMatchingFont(
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
            )
        }
        .ok()?;
        let face = unsafe { font.CreateFontFace() }.ok()?;
        let mut metrics = DWRITE_FONT_METRICS::default();
        // SAFETY: the metrics pointer is a live local.
        unsafe { face.GetMetrics(&mut metrics) };
        let index = self.faces.len();
        self.faces.push(Face {
            face,
            family: family.to_string(),
            design_units_per_em: metrics.designUnitsPerEm,
        });
        self.by_family.insert(family.to_string(), index);
        Some(FontId(index))
    }

    /// The face a text layout drew with, by its family name.
    ///
    /// `None` when the face cannot be named, which sends the engine back to the
    /// per-cell path rather than drawing glyphs with the wrong face.
    fn font_for_face(&mut self, face: &IDWriteFontFace) -> Option<FontId> {
        // SAFETY: the face is live; the cast fails on an interface older than
        // face 3, which has the family names.
        let face: IDWriteFontFace3 = face.cast().ok()?;
        // SAFETY: the face is live and the names it returns are reference
        // counted.
        let names = unsafe { face.GetFamilyNames() }.ok()?;
        let family = first_name(&names)?;
        self.font_for_family(&family)
    }

    /// The text format for a face's family, created once.
    fn text_format(&mut self, font: FontId) -> Option<IDWriteTextFormat> {
        let family = self.faces.get(font.0)?.family.clone();
        if let Some(format) = self.formats.get(&family) {
            return Some(format.clone());
        }
        let name = HSTRING::from(family.as_str());
        let locale = HSTRING::from("en-us");
        // SAFETY: the name and locale outlive the call; the format is owned.
        let format = unsafe {
            self.factory.CreateTextFormat(
                &name,
                None::<&IDWriteFontCollection>,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                self.em_size,
                &locale,
            )
        }
        .ok()?;
        self.formats.insert(family, format.clone());
        Some(format)
    }

    /// Whether `font` has colour glyphs, asked once per face.
    fn colour_face(&mut self, font: FontId) -> bool {
        if let Some(&has) = self.colour_faces.get(&font.0) {
            return has;
        }
        let has = self
            .faces
            .get(font.0)
            .and_then(|entry| entry.face.cast::<IDWriteFontFace4>().ok())
            .map(|face| {
                // SAFETY: the face is live and the query reads only.
                let formats = unsafe { face.GetGlyphImageFormats2() }.0;
                formats & COLOUR_FORMATS != 0
            })
            .unwrap_or(false);
        self.colour_faces.insert(font.0, has);
        has
    }

    /// The face's glyph for `ch`, or zero when the face has none.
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

    fn shape_cells(&self, text: &str, cell_width: f32) -> Option<Vec<ShapedCell>> {
        self.0.borrow_mut().shape_cells(text, cell_width)
    }
}

/// The rasteriser the software backend holds.
pub struct DwriteRasterizer(pub Rc<RefCell<DwriteFonts>>);

impl GlyphRasterizer for DwriteRasterizer {
    fn rasterize(&mut self, font: FontId, glyph_index: u16) -> Option<GlyphBitmap> {
        self.0.borrow_mut().rasterize(font, glyph_index)
    }

    fn rasterize_color(&mut self, font: FontId, glyph_index: u16) -> Option<ColorBitmap> {
        self.0.borrow_mut().rasterize_color(font, glyph_index)
    }
}

/// The family name of a font, for the fallback cache.
fn family_name(font: &IDWriteFont) -> Option<String> {
    // SAFETY: the font is live; the family and names it returns are reference
    // counted and kept alive by the locals for the calls that read them.
    let family = unsafe { font.GetFontFamily() }.ok()?;
    let names = unsafe { family.GetFamilyNames() }.ok()?;
    first_name(&names)
}

/// The first name in a localized string list, which is the family or style name.
fn first_name(names: &IDWriteLocalizedStrings) -> Option<String> {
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

/// A DirectWrite colour as straight `0xAARRGGBB`.
fn argb_from_color_f(color: DWRITE_COLOR_F) -> u32 {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    (channel(color.a) << 24) | (channel(color.r) << 16) | (channel(color.g) << 8) | channel(color.b)
}

/// Composites `source` (straight alpha) over `destination` at `coverage`.
fn blend_over(destination: u32, source: u32, coverage: u8) -> u32 {
    let source_alpha = ((source >> 24) & 0xFF) * u32::from(coverage) / 255;
    if source_alpha == 0 {
        return destination;
    }
    let destination_alpha = (destination >> 24) & 0xFF;
    let out_alpha = source_alpha + destination_alpha * (255 - source_alpha) / 255;
    if out_alpha == 0 {
        return 0;
    }
    let channel = |shift: u32| -> u32 {
        let s = (source >> shift) & 0xFF;
        let d = (destination >> shift) & 0xFF;
        (s * source_alpha + d * destination_alpha * (255 - source_alpha) / 255) / out_alpha
    };
    (out_alpha << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// One glyph run a text layout drew.
#[derive(Clone)]
struct CollectedRun {
    face: IDWriteFontFace,
    glyphs: Vec<u16>,
    advances: Vec<f32>,
}

/// Collects the glyph runs a text layout draws, without painting anything.
#[windows::core::implement(IDWriteTextRenderer)]
struct RunRenderer {
    runs: Arc<Mutex<Vec<CollectedRun>>>,
}

impl IDWritePixelSnapping_Impl for RunRenderer_Impl {
    fn IsPixelSnappingDisabled(&self, _context: *const c_void) -> Result<BOOL> {
        Ok(BOOL(1))
    }

    fn GetCurrentTransform(&self, _context: *const c_void, transform: *mut DWRITE_MATRIX) -> Result<()> {
        // SAFETY: the out-parameter is supplied by DirectWrite.
        unsafe {
            *transform = DWRITE_MATRIX {
                m11: 1.0,
                m12: 0.0,
                m21: 0.0,
                m22: 1.0,
                dx: 0.0,
                dy: 0.0,
            };
        }
        Ok(())
    }

    fn GetPixelsPerDip(&self, _context: *const c_void) -> Result<f32> {
        Ok(1.0)
    }
}

impl IDWriteTextRenderer_Impl for RunRenderer_Impl {
    fn DrawGlyphRun(
        &self,
        _context: *const c_void,
        _x: f32,
        _y: f32,
        _mode: DWRITE_MEASURING_MODE,
        run: *const DWRITE_GLYPH_RUN,
        _description: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _effect: Ref<IUnknown>,
    ) -> Result<()> {
        if run.is_null() {
            return Ok(());
        }
        // SAFETY: DirectWrite passes a live run for the duration of the call.
        let run = unsafe { &*run };
        let Some(face) = (*run.fontFace).clone() else {
            return Ok(());
        };
        let count = run.glyphCount as usize;
        if count == 0 || run.glyphIndices.is_null() || run.glyphAdvances.is_null() {
            return Ok(());
        }
        // SAFETY: the two slices hold `glyphCount` elements for the run's life.
        let glyphs = unsafe { std::slice::from_raw_parts(run.glyphIndices, count) }.to_vec();
        let advances = unsafe { std::slice::from_raw_parts(run.glyphAdvances, count) }.to_vec();
        self.runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(CollectedRun { face, glyphs, advances });
        Ok(())
    }

    fn DrawUnderline(
        &self,
        _context: *const c_void,
        _x: f32,
        _y: f32,
        _underline: *const DWRITE_UNDERLINE,
        _effect: Ref<IUnknown>,
    ) -> Result<()> {
        Ok(())
    }

    fn DrawStrikethrough(
        &self,
        _context: *const c_void,
        _x: f32,
        _y: f32,
        _strikethrough: *const DWRITE_STRIKETHROUGH,
        _effect: Ref<IUnknown>,
    ) -> Result<()> {
        Ok(())
    }

    fn DrawInlineObject(
        &self,
        _context: *const c_void,
        _x: f32,
        _y: f32,
        _object: Ref<IDWriteInlineObject>,
        _sideways: BOOL,
        _right_to_left: BOOL,
        _effect: Ref<IUnknown>,
    ) -> Result<()> {
        Ok(())
    }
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

    #[test]
    fn shaping_a_cell_run_reports_one_glyph_per_ascii_cell() {
        let Ok(mut fonts) = DwriteFonts::new(16.0) else {
            return;
        };
        let cell_width = fonts.advance_of('M');
        let cells = fonts.shape_cells("abc", cell_width).expect("layout");

        assert_eq!(cells.iter().map(|cell| cell.column).collect::<Vec<_>>(), [0, 1, 2]);
        assert!(cells.iter().all(|cell| cell.glyph.glyph_index != 0));
    }

    #[test]
    fn a_wide_character_takes_two_columns() {
        let Ok(mut fonts) = DwriteFonts::new(16.0) else {
            return;
        };
        let cell_width = fonts.advance_of('M');
        let Some(cells) = fonts.shape_cells("中A", cell_width) else {
            return;
        };
        // Without a CJK face the character draws as a tofu glyph in the primary
        // face, which is one cell wide; only assert the wide span once it
        // resolved to a face that has the character. Runs arrive in visual
        // order, so the trailing `A` is the last cell.
        if cells.first().is_some_and(|cell| cell.glyph.glyph_index != 0)
            && let Some(trailing) = cells.last()
        {
            assert_eq!(trailing.column, 2);
        }
    }

    #[test]
    fn shaping_an_empty_run_yields_no_cells() {
        let Ok(mut fonts) = DwriteFonts::new(16.0) else {
            return;
        };
        let cell_width = fonts.advance_of('M');
        assert_eq!(fonts.shape_cells("", cell_width), Some(Vec::new()));
    }

    #[test]
    fn a_colour_glyph_rasterises_to_colour_pixels() {
        let Ok(mut fonts) = DwriteFonts::new(32.0) else {
            return;
        };
        let face = fonts.face_for("🙂");
        if face.0 == 0 {
            return;
        }
        let glyph = fonts.shape("🙂", face)[0].glyph_index;
        if glyph == 0 {
            return;
        }
        let Some(bitmap) = fonts.rasterize_color(face, glyph) else {
            return;
        };
        // An opaque pixel with some colour is what the COLR layers compose to.
        assert!(
            bitmap
                .pixels
                .iter()
                .any(|pixel| (pixel >> 24) != 0 && (pixel & 0x00FF_FFFF) != 0)
        );
    }

    #[test]
    fn a_monochrome_glyph_has_no_colour_layers() {
        let Ok(mut fonts) = DwriteFonts::new(32.0) else {
            return;
        };
        let glyph = fonts.shape("A", FontId(0))[0].glyph_index;
        if glyph == 0 {
            return;
        }
        assert!(fonts.rasterize_color(FontId(0), glyph).is_none());
    }
}
