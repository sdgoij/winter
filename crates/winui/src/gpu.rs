//! The Direct2D painter behind a `SwapChainPanel`.
//!
//! The software backend rasterises the pane on the CPU and the surface blits the
//! result; this backend keeps the frame on the GPU. Cell backgrounds, grid lines
//! and the cursor are solid brushes, and text is a DirectWrite glyph run per
//! colour change, drawn with `DrawGlyphRun` on the pane's device context
//! (ADR 063).
//!
//! Every `unsafe` call carries a `SAFETY:` note, as the rest of `winui` does.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use renderer::IBackend;
use renderer::atlas::common::{
    RenderingPayload, argb_from_colorref, baseline, cell_colors, cell_rect, grid_line_rects,
};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap1, ID2D1SolidColorBrush};

use super::surface::Surface;
use crate::font::DwriteFonts;

/// Cell metrics used when the payload carries none.
const DEFAULT_CELL_WIDTH: u32 = 8;
const DEFAULT_CELL_HEIGHT: u32 = 16;

/// The GPU backend: the pane's D3D device, one brush and the face set the
/// shaper resolved.
pub struct GpuBackend {
    surface: Rc<RefCell<Option<Surface>>>,
    /// Where this pane's grid sits in the swap chain, in device pixels.
    offset: Rc<Cell<(i32, i32)>>,
    /// The faces the shaper used, so a run is drawn with the face that shaped
    /// it; fallback faces live here too.
    fonts: Rc<RefCell<DwriteFonts>>,
    brush: Option<ID2D1SolidColorBrush>,
    images: HashMap<u64, ID2D1Bitmap1>,
}

impl GpuBackend {
    /// Creates a backend that paints into `surface` once the panel has one.
    pub fn new(
        surface: Rc<RefCell<Option<Surface>>>,
        offset: Rc<Cell<(i32, i32)>>,
        fonts: Rc<RefCell<DwriteFonts>>,
    ) -> Self {
        Self {
            surface,
            offset,
            fonts,
            brush: None,
            images: HashMap::new(),
        }
    }

    fn ensure_resources(&mut self, surface: &mut Surface) {
        if self.brush.is_none() {
            self.brush = surface.create_solid_brush().ok();
            surface.set_grayscale_text();
        }
    }

    fn paint(&mut self, surface: &mut Surface, payload: &RenderingPayload) {
        let (cell_width, cell_height) = cell_size(payload);
        let (columns, rows) = payload.settings.viewport_cell_count;
        let (offset_x, offset_y) = self.offset.get();
        let Some(brush) = self.brush.clone() else {
            return;
        };

        // 1. Backgrounds, one fill per run of cells that share a colour. A
        //    full-screen picture leaves every cell at the default colour, so
        //    this is one fill per row instead of one per cell.
        let mut brush_color = None;
        for row in 0..rows {
            let mut column = 0;
            while column < columns {
                let (background, _) = cell_colors(payload, column, row);
                let mut end = column + 1;
                while end < columns && cell_colors(payload, end, row).0 == background {
                    end += 1;
                }
                if brush_color != Some(background) {
                    surface.set_brush_color(&brush, color_from_argb(background));
                    brush_color = Some(background);
                }
                let (left, top, _, bottom) = cell_rect(column, row, cell_width, cell_height);
                let (_, _, right, _) = cell_rect(end - 1, row, cell_width, cell_height);
                surface.fill_rect(
                    &brush,
                    rect_f(left + offset_x, top + offset_y, right + offset_x, bottom + offset_y),
                );
                column = end;
            }
        }

        // 2. Images, between the backgrounds and the text.
        draw_images(
            surface,
            &mut self.images,
            payload,
            cell_width,
            cell_height,
            (offset_x, offset_y),
        );

        // 3. Text, one run per colour change so SGR colours stay on their cells,
        //    and one face per run so a fallback cell is drawn with the face that
        //    shaped it.
        let em_size = payload.settings.font.font_size;
        let baseline = baseline(payload, cell_height);
        for (row_index, row) in payload.rows.iter().enumerate() {
            let row_index = row_index as u16;
            let origin_y = row_index as f32 * cell_height as f32 + baseline as f32;
            for mapping in &row.mappings {
                let Some(face) = self.fonts.borrow().face(mapping.font) else {
                    continue;
                };
                let from = mapping.glyphs_from;
                let to = mapping.glyphs_to.min(row.glyph_indices.len());
                let mut start = from;
                while start < to {
                    let colour = cell_colors(payload, row.glyph_columns[start], row_index).1;
                    let mut end = start + 1;
                    while end < to && cell_colors(payload, row.glyph_columns[end], row_index).1 == colour {
                        end += 1;
                    }

                    let mut advances = Vec::with_capacity(end - start);
                    for index in start..end {
                        let column = row.glyph_columns[index];
                        let next = if index + 1 < end {
                            row.glyph_columns[index + 1]
                        } else {
                            column.saturating_add(1)
                        };
                        advances.push(f32::from(next.saturating_sub(column)) * cell_width as f32);
                    }

                    let origin = windows_numerics::Vector2 {
                        X: f32::from(row.glyph_columns[start]) * cell_width as f32 + offset_x as f32,
                        Y: origin_y + offset_y as f32,
                    };
                    surface.set_brush_color(&brush, color_from_argb(colour));
                    let _ = surface.draw_glyph_run(
                        &brush,
                        origin,
                        &face,
                        em_size,
                        &row.glyph_indices[start..end],
                        &advances,
                    );
                    start = end;
                }
            }
        }

        // 4. Grid lines, then the cursor over the text.
        for row_index in 0..payload.rows.len() as u16 {
            for rect in grid_line_rects(payload, row_index, cell_width, cell_height) {
                surface.set_brush_color(&brush, color_from_argb(rect.color));
                surface.fill_rect(
                    &brush,
                    rect_f(
                        rect.left + offset_x,
                        rect.top + offset_y,
                        rect.right + offset_x,
                        rect.bottom + offset_y,
                    ),
                );
            }
        }

        let (left, top, right, bottom) = payload.cursor_rect;
        if right > left && bottom > top {
            surface.set_brush_color(
                &brush,
                color_from_argb(argb_from_colorref(payload.settings.cursor.cursor_color)),
            );
            surface.fill_rect(
                &brush,
                rect_f(
                    left * cell_width as i32 + offset_x,
                    top * cell_height as i32 + offset_y,
                    right * cell_width as i32 + offset_x,
                    bottom * cell_height as i32 + offset_y,
                ),
            );
        }
    }
}

impl IBackend for GpuBackend {
    fn release_resources(&mut self) {
        self.brush = None;
        self.images.clear();
    }

    fn render(&mut self, payload: &mut RenderingPayload) {
        // The handle is cloned so the borrow of the cell does not borrow `self`,
        // which `paint` needs mutably.
        let surface = Rc::clone(&self.surface);
        let mut slot = surface.borrow_mut();
        let Some(surface) = slot.as_mut() else {
            return;
        };

        self.ensure_resources(surface);
        let composite = surface.is_composite();
        if !composite && surface.begin_frame(payload.settings.misc.background_color).is_err() {
            return;
        }
        self.paint(surface, payload);
        // EndDraw pairs with `begin_frame` whatever `paint` decided to draw.
        if !composite {
            let _ = surface.end_frame();
        }
    }

    fn requires_continuous_redraw(&mut self) -> bool {
        false
    }
}

fn cell_size(payload: &RenderingPayload) -> (u32, u32) {
    let (width, height) = payload.settings.font.cell_size;
    (
        if width == 0 {
            DEFAULT_CELL_WIDTH
        } else {
            u32::from(width)
        },
        if height == 0 {
            DEFAULT_CELL_HEIGHT
        } else {
            u32::from(height)
        },
    )
}

fn rect_f(left: i32, top: i32, right: i32, bottom: i32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: left as f32,
        top: top as f32,
        right: right as f32,
        bottom: bottom as f32,
    }
}

fn color_from_argb(argb: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((argb >> 16) & 0xFF) as f32 / 255.0,
        g: ((argb >> 8) & 0xFF) as f32 / 255.0,
        b: (argb & 0xFF) as f32 / 255.0,
        a: ((argb >> 24) & 0xFF) as f32 / 255.0,
    }
}

/// Draws the image rows, keeping one bitmap per revision between frames.
fn draw_images(
    surface: &mut Surface,
    images: &mut HashMap<u64, ID2D1Bitmap1>,
    payload: &RenderingPayload,
    cell_width: u32,
    cell_height: u32,
    offset: (i32, i32),
) {
    let mut used = Vec::new();
    for (row_index, row) in payload.rows.iter().enumerate() {
        let bitmap = &row.bitmap;
        if !bitmap.active || bitmap.target_width <= 0 {
            continue;
        }
        let (source_width, source_height) = bitmap.source_size;
        if source_width <= 0 || source_height <= 0 {
            continue;
        }
        let needed = (source_width as usize) * (source_height as usize);
        if bitmap.source.len() < needed {
            continue;
        }

        used.push(bitmap.revision);
        if let std::collections::hash_map::Entry::Vacant(entry) = images.entry(bitmap.revision) {
            let Ok(created) = surface.create_bitmap(
                source_width as u32,
                source_height as u32,
                &bitmap.source,
                D2D1_ALPHA_MODE_IGNORE,
            ) else {
                continue;
            };
            entry.insert(created);
        }
        let Some(created) = images.get(&bitmap.revision) else {
            continue;
        };

        let left = bitmap.target_offset.max(0) * cell_width as i32 + offset.0;
        let top = row_index as i32 * cell_height as i32 + offset.1;
        let right = left + bitmap.target_width * cell_width as i32;
        let bottom = top + cell_height as i32;
        let _ = surface.draw_bitmap(created, rect_f(left, top, right, bottom));
    }

    // An image that left the viewport gives its bitmap back. What remains was
    // drawn this frame, so the map is already bounded by the viewport's rows;
    // trimming it further would recreate the same bitmaps next frame.
    images.retain(|revision, _| used.contains(revision));
}
