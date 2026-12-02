//! The kitty graphics protocol over APC (`ESC _ G … ESC \`).
//!
//! Ported from <https://sw.kovidgoyal.net/kitty/graphics-protocol/>, as the
//! subset a full-screen program uses: RGBA or RGB pixels, optionally zlib
//! compressed, transmitted in chunks, displayed at a cell rectangle, deleted
//! by image id, and discovered with the support and feature queries (ADR 054,
//! ADR 095).
//!
//! Windows Terminal has no counterpart: it consumes APC strings. This module
//! only runs when ConPTY was created in passthrough mode, so the child's APC
//! reaches the parser at all.

use buffer::TextBuffer;

use crate::sixel_parser::{SIXEL_DEFAULT_CONFORMANCE, SixelParser};

/// The largest decoded image this module will hold, in pixels.
///
/// A 4096x4096 frame is the most a terminal-sized program can use; anything
/// beyond it is a malformed length, not an image.
const MAX_IMAGE_PIXELS: usize = 4096 * 4096;

/// One APC `G` string's control data.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Control {
    /// `a`: the action byte (`T`, `t`, `q`, `d`).
    action: Option<u8>,
    /// `f`: the pixel format (24 = RGB, 32 = RGBA).
    format: u32,
    /// `s`, `v`: the source image's size in pixels.
    source: (i32, i32),
    /// `c`, `r`: the display rectangle in cells.
    columns: Option<i32>,
    rows: Option<i32>,
    /// `o=z`: the payload is zlib compressed.
    compressed: bool,
    /// `S`: the PNG stream's length, required with `o=z` and `f=100`.
    size: Option<usize>,
    /// `m=1`: another chunk follows.
    more: bool,
    /// `i`: the image id.
    id: u32,
    /// `d`: the delete target.
    delete: Option<u8>,
    /// `q`: how much of a reply to suppress (0 normal, 1 no OK, 2 nothing).
    quiet: u8,
    /// `C`: the cursor movement policy a transmit-and-display query asks about.
    cursor_move: Option<u32>,
    /// `e`: the action a feature query asks about.
    extension: Option<u8>,
}

impl Control {
    fn parse(bytes: &[u8]) -> Self {
        let mut control = Self {
            action: None,
            format: 32,
            source: (0, 0),
            columns: None,
            rows: None,
            compressed: false,
            size: None,
            more: false,
            id: 0,
            delete: None,
            quiet: 0,
            cursor_move: None,
            extension: None,
        };

        for pair in bytes.split(|&byte| byte == b',') {
            let Some(equals) = pair.iter().position(|&byte| byte == b'=') else {
                continue;
            };
            let value = &pair[equals + 1..];
            let number = || {
                std::str::from_utf8(value)
                    .ok()
                    .and_then(|text| text.parse::<i64>().ok())
            };
            match &pair[..equals] {
                b"a" => control.action = value.first().copied(),
                b"f" => control.format = number().and_then(|n| u32::try_from(n).ok()).unwrap_or(32),
                b"s" => control.source.0 = clamp_i32(number().unwrap_or(0)),
                b"v" => control.source.1 = clamp_i32(number().unwrap_or(0)),
                b"c" => control.columns = number().map(clamp_i32),
                b"r" => control.rows = number().map(clamp_i32),
                b"o" => control.compressed = value == b"z",
                b"S" => control.size = number().and_then(|n| usize::try_from(n).ok()),
                b"m" => control.more = number() == Some(1),
                b"i" => control.id = number().and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
                b"d" => control.delete = value.first().copied(),
                b"q" => control.quiet = number().and_then(|n| u8::try_from(n).ok()).unwrap_or(0),
                b"C" => control.cursor_move = number().and_then(|n| u32::try_from(n).ok()),
                b"e" => control.extension = value.first().copied(),
                _ => {}
            }
        }

        control
    }
}

fn clamp_i32(value: i64) -> i32 {
    value.clamp(0, i64::from(i32::MAX)) as i32
}

/// A decoded image: `0xAARRGGBB`, zero meaning transparent.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Image {
    width: i32,
    height: i32,
    pixels: Vec<u32>,
}

/// A displayed image's cell rectangle, so a later delete can clear it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Placed {
    id: u32,
    column: i32,
    row: i32,
    columns: i32,
    rows: i32,
}

/// An image being assembled from one or more chunks.
struct Transmit {
    control: Control,
    payload: Vec<u8>,
}

/// An image that has finished arriving but has not been painted yet.
///
/// A program that redraws itself retransmits the same image every frame. The
/// last transmission in a batch is the only one that can be seen, so the rest
/// are dropped before they are decoded (ADR 057).
struct Deferred {
    control: Control,
    payload: Vec<u8>,
    cursor: (i32, i32),
}

/// The protocol's state: the chunk in flight, the images awaiting a paint and
/// the images on screen.
#[derive(Debug, Default)]
pub(crate) struct KittyGraphics {
    pending: Option<Transmit>,
    deferred: Vec<Deferred>,
    placed: Vec<Placed>,
}

impl std::fmt::Debug for Transmit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transmit")
            .field("control", &self.control)
            .field("bytes", &self.payload.len())
            .finish()
    }
}

impl std::fmt::Debug for Deferred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Deferred")
            .field("control", &self.control)
            .field("bytes", &self.payload.len())
            .finish()
    }
}

impl KittyGraphics {
    pub(crate) const fn new() -> Self {
        Self {
            pending: None,
            deferred: Vec::new(),
            placed: Vec::new(),
        }
    }

    /// Paints every image that finished arriving, newest per id only.
    pub(crate) fn flush(&mut self, buffer: &mut TextBuffer) {
        for deferred in std::mem::take(&mut self.deferred) {
            let Some(image) = decode(&deferred.control, &deferred.payload) else {
                continue;
            };
            self.place(&deferred.control, &image, deferred.cursor, buffer);
        }
    }

    /// Handles one APC string, whose first byte must be `G`.
    ///
    /// Returns the reply an `a=q` query owes the program, if any. The caller
    /// writes it back to the pty; the spec puts it before the device-attributes
    /// reply, which is what a capability probe keys on (ADR 095).
    pub(crate) fn apply(&mut self, apc: &[u8], buffer: &mut TextBuffer) -> Option<String> {
        let rest = apc.strip_prefix(b"G")?;
        let (control_bytes, payload) = match rest.iter().position(|&byte| byte == b';') {
            Some(index) => (&rest[..index], &rest[index + 1..]),
            None => (rest, &[][..]),
        };
        let control = Control::parse(control_bytes);

        // A query names an action in `a` and, for a feature query, the action
        // it asks about in `e`. It carries pixels only to prove the transport.
        if control.action == Some(b'q') {
            return query_reply(&control);
        }

        if control.action == Some(b'd') {
            // The images this batch already carries are visible before the
            // delete, so they are painted first.
            self.flush(buffer);
            self.delete(&control, buffer);
            return None;
        }

        match &mut self.pending {
            // A continuation: it repeats `m` and carries the next payload.
            Some(pending) if control.action.is_none() => {
                pending.control.more = control.more;
            }
            // A new image, or the previous chunked transmit was abandoned.
            _ => {
                control.action?;
                self.pending = Some(Transmit {
                    control: control.clone(),
                    payload: Vec::new(),
                });
            }
        }

        let pending = self.pending.as_mut()?;
        pending.payload.extend_from_slice(payload);
        if pending.control.more {
            return None;
        }

        let pending = self.pending.take()?;
        if pending.control.action == Some(b'T') {
            let cursor = buffer.cursor().position();
            // A retransmission of the same id replaces the one already waiting;
            // only the newest frame can ever be seen.
            self.deferred
                .retain(|deferred| deferred.control.id != pending.control.id);
            self.deferred.push(Deferred {
                control: pending.control,
                payload: pending.payload,
                cursor,
            });
        }
        None
    }

    /// Paints `image` at `start` and records the rectangle.
    fn place(&mut self, control: &Control, image: &Image, start: (i32, i32), buffer: &mut TextBuffer) {
        // A retransmit of the same id replaces the old placement.
        self.erase_id(control.id, buffer);

        let (cell_width, cell_height) = Self::cell_size();
        let page_width = buffer.screen_width();
        let page_height = buffer.screen_height();

        if start.1 >= page_width || start.0 >= page_height {
            return;
        }

        let columns = control
            .columns
            .unwrap_or_else(|| (image.width + cell_width - 1) / cell_width)
            .max(1);
        let rows = control.rows.unwrap_or_else(|| {
            // Height follows the source's aspect ratio at the chosen width.
            let width_px = i64::from(columns) * i64::from(cell_width);
            let height_px = width_px * i64::from(image.height) / i64::from(image.width.max(1));
            ((height_px + i64::from(cell_height) - 1) / i64::from(cell_height)) as i32
        });
        let columns = columns.min(page_width - start.1);
        let rows = rows.max(1).min(page_height - start.0);
        if columns <= 0 || rows <= 0 {
            return;
        }

        let band_width = columns * cell_width;
        let target_width = i64::from(band_width);
        let target_height = i64::from(rows) * i64::from(cell_height);
        if band_width <= 0 || target_height <= 0 {
            return;
        }
        let source_pixels = (image.width as usize).saturating_mul(image.height as usize);
        if image.pixels.len() < source_pixels {
            return;
        }

        // The source column of every output pixel is fixed for the whole
        // placement, but the old loop recomputed it for every output row.
        // One table turns millions of divisions per frame into a few thousand.
        // When the transmitted image already has the band's pixel width the map
        // is the identity and each output row is a straight copy; tmplay at a
        // fitted aspect ratio hits this even though its height is scaled.
        let x_identity = image.width == band_width;
        let column_map: Option<Vec<i32>> = if x_identity {
            None
        } else {
            Some(
                (0..band_width)
                    .map(|px| (i64::from(px) * i64::from(image.width) / target_width) as i32)
                    .collect(),
            )
        };

        for cell_row in 0..rows {
            let Some(row) = buffer.get_row_at_screen_line_mut(start.0 + cell_row) else {
                break;
            };
            if row.image_slice().is_none() {
                row.set_image_slice(Some(buffer::ImageSlice::new((cell_width, cell_height))));
            }
            let Some(slice) = row.image_slice_mut() else {
                break;
            };

            let begin = start.1;
            let end = start.1 + columns;
            // The first call sizes the band; the second borrows the pixels.
            slice.mutable_pixels(begin, end);
            let offset = (begin - slice.column_begin()) * cell_width;
            let pixel_width = slice.pixel_width();
            let pixels = slice.mutable_pixels(begin, end);

            let row_pixels = band_width as usize;
            for py in 0..cell_height {
                let dest_start = (py * pixel_width + offset) as usize;
                if dest_start + row_pixels > pixels.len() {
                    continue;
                }
                let dest = &mut pixels[dest_start..dest_start + row_pixels];
                let output_y = cell_row * cell_height + py;
                let source_y = (i64::from(output_y) * i64::from(image.height) / target_height) as usize;
                let base = source_y * image.width as usize;
                if let Some(column_map) = &column_map {
                    for (px, &source_x) in column_map.iter().enumerate() {
                        dest[px] = image.pixels[base + source_x as usize];
                    }
                } else {
                    dest.copy_from_slice(&image.pixels[base..base + row_pixels]);
                }
            }
        }

        self.placed.push(Placed {
            id: control.id,
            column: start.1,
            row: start.0,
            columns,
            rows,
        });
    }

    /// Clears the placements a delete names.
    fn delete(&mut self, control: &Control, buffer: &mut TextBuffer) {
        let by_id = control.delete.is_some_and(|target| matches!(target, b'i' | b'I'));
        let id = control.id;

        let (erased, kept) = std::mem::take(&mut self.placed)
            .into_iter()
            .partition::<Vec<_>, _>(|placed| !by_id || placed.id == id);

        for placed in erased {
            erase(buffer, &placed);
        }
        self.placed = kept;
    }

    fn erase_id(&mut self, id: u32, buffer: &mut TextBuffer) {
        let (erased, kept) = std::mem::take(&mut self.placed)
            .into_iter()
            .partition::<Vec<_>, _>(|placed| placed.id == id);

        for placed in erased {
            erase(buffer, &placed);
        }
        self.placed = kept;
    }

    /// The cell size the bands are built at.
    fn cell_size() -> (i32, i32) {
        SixelParser::cell_size_for_level(SIXEL_DEFAULT_CONFORMANCE)
    }
}

/// The APC body a query is answered with, or `None` when `q` suppresses it.
///
/// The support query (`a=q` without `e`) is the one that decides whether a
/// program may use the protocol at all; a feature query names its action in
/// `e` and the reply echoes the keys this port honours. Animation is the one
/// family it does not implement, so those queries report `ENOTSUP`.
fn query_reply(control: &Control) -> Option<String> {
    if control.quiet >= 2 {
        return None;
    }

    let mut reply = String::new();
    if control.id != 0 {
        reply.push_str(&format!("i={}", control.id));
    }

    let supported = match control.extension {
        // The support query asks whether the protocol exists, not about a
        // particular action.
        None => true,
        // Transmit-and-display is implemented. `C=1` is honoured by leaving
        // the cursor where it was; Unicode placeholders are not implemented.
        Some(b'T') => {
            push_control(&mut reply, "e", "T");
            // Report the pixel formats this port decodes. `f=32` is the
            // protocol default, so only the others are named (the reply omits
            // default values); a client asks with `f=100` to learn whether
            // PNG is understood.
            match control.format {
                24 | 100 => push_control(&mut reply, "f", &control.format.to_string()),
                _ => {}
            }
            if control.cursor_move == Some(1) {
                push_control(&mut reply, "C", "1");
            }
            true
        }
        Some(_) => false,
    };

    if !supported {
        return Some(format!("{reply};ENOTSUP:unsupported extension"));
    }

    if control.quiet == 1 {
        return None;
    }
    Some(format!("{reply};OK"))
}

/// Appends one `key=value` pair to a reply's control data.
fn push_control(reply: &mut String, key: &str, value: &str) {
    if !reply.is_empty() {
        reply.push(',');
    }
    reply.push_str(key);
    reply.push('=');
    reply.push_str(value);
}

/// Clears the pixels an image covered.
fn erase(buffer: &mut TextBuffer, placed: &Placed) {
    for row in placed.row..placed.row + placed.rows {
        if let Some(row) = buffer.get_row_at_screen_line_mut(row) {
            row.erase_image_cells(placed.column, placed.column + placed.columns);
        }
    }
}

/// Decodes a complete payload into an image.
fn decode(control: &Control, payload: &[u8]) -> Option<Image> {
    let text = std::str::from_utf8(payload).ok()?;
    let bytes = vt::decode(text).ok()?;
    let bytes = if control.compressed {
        miniz_oxide::inflate::decompress_to_vec_zlib(&bytes).ok()?
    } else {
        bytes
    };

    // PNG carries its own dimensions, so `s` and `v` are not required for
    // `f=100`. `S` is the PNG stream's length and is mandatory with `o=z`.
    if control.format == 100 {
        if let Some(size) = control.size
            && size != bytes.len()
        {
            return None;
        }
        return decode_png(&bytes);
    }

    let (width, height) = control.source;
    if width <= 0 || height <= 0 {
        return None;
    }
    let count = (width as usize).checked_mul(height as usize)?;
    if count > MAX_IMAGE_PIXELS {
        return None;
    }

    let pixels = match control.format {
        32 => {
            if bytes.len() < count * 4 {
                return None;
            }
            bytes[..count * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| argb(pixel[0], pixel[1], pixel[2], pixel[3]))
                .collect()
        }
        24 => {
            if bytes.len() < count * 3 {
                return None;
            }
            bytes[..count * 3]
                .as_chunks::<3>()
                .0
                .iter()
                .map(|pixel| argb(pixel[0], pixel[1], pixel[2], 255))
                .collect()
        }
        _ => return None,
    };

    Some(Image { width, height, pixels })
}

/// Packs one pixel into the module's `0xAARRGGBB`.
///
/// A fully transparent pixel is zero, which is how the buffer erases a cell.
fn argb(red: u8, green: u8, blue: u8, alpha: u8) -> u32 {
    if alpha == 0 {
        0
    } else {
        (u32::from(alpha) << 24) | (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue)
    }
}

/// Decodes a `f=100` payload: a PNG stream, already base64 and zlib decoded.
fn decode_png(bytes: &[u8]) -> Option<Image> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // Eight-bit output; palettes and `tRNS` become RGB or RGBA.
    decoder.set_transformations(png::Transformations::normalize_to_color8());

    // Check the header's dimensions before any pixel buffer is allocated.
    let (width, height) = {
        let info = decoder.read_header_info().ok()?;
        (info.width as usize, info.height as usize)
    };
    if width == 0 || height == 0 || width.checked_mul(height)? > MAX_IMAGE_PIXELS {
        return None;
    }

    let mut reader = decoder.read_info().ok()?;
    let mut data = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut data).ok()?;
    let width = info.width as usize;
    let height = info.height as usize;
    if width == 0 || height == 0 || width.checked_mul(height)? > MAX_IMAGE_PIXELS {
        return None;
    }
    let data = &data[..info.line_size.checked_mul(height)?];

    let pixels = match info.color_type {
        png::ColorType::Rgba => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| argb(pixel[0], pixel[1], pixel[2], pixel[3]))
            .collect(),
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|pixel| argb(pixel[0], pixel[1], pixel[2], 255))
            .collect(),
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pixel| argb(pixel[0], pixel[0], pixel[0], pixel[1]))
            .collect(),
        png::ColorType::Grayscale => data
            .as_chunks::<1>()
            .0
            .iter()
            .map(|pixel| argb(pixel[0], pixel[0], pixel[0], 255))
            .collect(),
        // `normalize_to_color8` expands an indexed image to RGB or RGBA.
        png::ColorType::Indexed => return None,
    };

    Some(Image {
        width: i32::try_from(width).ok()?,
        height: i32::try_from(height).ok()?,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(pixels: &[(u8, u8, u8, u8)]) -> Vec<u8> {
        let raw: Vec<u8> = pixels
            .iter()
            .flat_map(|&(red, green, blue, alpha)| [red, green, blue, alpha])
            .collect();
        vt::encode(&raw).into_bytes()
    }

    /// The bytes of an eight-bit PNG in `color`.
    fn png_bytes(width: u32, height: u32, color: png::ColorType, pixels: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, width, height);
            encoder.set_color(color);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("png header");
            writer.write_image_data(pixels).expect("png data");
        }
        bytes
    }

    /// The APC bodies one frame of the game sends: RGBA, zlib compressed,
    /// chunked at the protocol's payload size, with the control data on the
    /// first chunk and `m`/`q` on every continuation.
    fn game_frame(width: usize, height: usize, columns: i32, rows: i32) -> Vec<Vec<u8>> {
        let mut raw = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                raw.extend_from_slice(&[x as u8, y as u8, 0, 255]);
            }
        }
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
        let encoded = vt::encode(&compressed);

        let mut apcs = Vec::new();
        let mut chunks = encoded.as_bytes().chunks(4096).peekable();
        let mut first = true;
        while let Some(chunk) = chunks.next() {
            let more = u8::from(chunks.peek().is_some());
            let mut apc = if first {
                first = false;
                format!("Ga=T,f=32,s={width},v={height},c={columns},r={rows},i=1,p=1,o=z,C=1,z=-1,m={more},q=1;")
                    .into_bytes()
            } else {
                format!("Gm={more},q=1;").into_bytes()
            };
            apc.extend_from_slice(chunk);
            apcs.push(apc);
        }
        apcs
    }

    /// Decode, inflate and place a frame the size of a large window. The
    /// identity case sends an image already at the band's pixel size; the
    /// upscaled case exercises the column map.
    #[test]
    #[ignore = "a wall-clock benchmark; run with --ignored --nocapture"]
    fn place_a_large_frame() {
        for (label, width, height, columns, rows) in [
            ("identity", 2560usize, 1440usize, 256i32, 72i32),
            ("upscaled", 1280usize, 720usize, 256i32, 72i32),
        ] {
            let apcs = game_frame(width, height, columns, rows);
            let iterations = 20u32;
            let mut buffer = TextBuffer::with_dimensions(columns, rows, 0);
            let mut kitty = KittyGraphics::new();
            for apc in &apcs {
                kitty.apply(apc, &mut buffer);
            }
            kitty.flush(&mut buffer);

            let started = std::time::Instant::now();
            for _ in 0..iterations {
                for apc in &apcs {
                    kitty.apply(apc, &mut buffer);
                }
                kitty.flush(&mut buffer);
            }
            let per_frame = started.elapsed() / iterations;
            println!(
                "{label} {width}x{height} at {columns}x{rows}: {} us/frame",
                per_frame.as_micros()
            );
        }
    }

    /// Builds tmplay's exact frame shape: RGB24, zlib level 1, 4096-byte
    /// base64 chunks, one placement id and `q=2`.
    fn tmplay_frame(width: usize, height: usize, columns: i32, rows: i32) -> Vec<Vec<u8>> {
        let mut raw = Vec::with_capacity(width * height * 3);
        let mut state = 0x1234_5678u32;
        for _ in 0..width * height {
            // A cheap noise pattern, so the compressed size resembles video
            // rather than a flat gradient.
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            raw.extend_from_slice(&[(state >> 8) as u8, (state >> 16) as u8, (state >> 24) as u8]);
        }
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 1);
        let encoded = vt::encode(&compressed);

        let mut apcs = Vec::new();
        let mut chunks = encoded.as_bytes().chunks(4096).peekable();
        let mut first = true;
        while let Some(chunk) = chunks.next() {
            let more = u8::from(chunks.peek().is_some());
            let mut apc = if first {
                first = false;
                format!("Ga=T,f=24,s={width},v={height},o=z,i=1,p=1,c={columns},r={rows},C=1,N=1,q=2,m={more};")
                    .into_bytes()
            } else {
                format!("Gm={more},q=2;").into_bytes()
            };
            apc.extend_from_slice(chunk);
            apcs.push(apc);
        }
        apcs
    }

    /// Decode, inflate and place tmplay's frame shape, and report where the
    /// time goes. Unlike `place_a_large_frame` this is RGB24 at zlib level 1,
    /// chunked at 4096 bytes, and fitted to the cell grid the player probes.
    #[test]
    #[ignore = "a wall-clock benchmark; run with --ignored --nocapture"]
    fn place_a_tmplay_frame() {
        for (width, height, columns, rows) in [
            (800usize, 450usize, 80i32, 23i32),
            (1280, 720, 128, 36),
            (1920, 1080, 192, 54),
            (2560, 1440, 256, 72),
        ] {
            let apcs = tmplay_frame(width, height, columns, rows);
            let mut encoded = Vec::new();
            for apc in &apcs {
                let semicolon = apc.iter().position(|&byte| byte == b';').unwrap();
                encoded.extend_from_slice(&apc[semicolon + 1..]);
            }
            let control =
                Control::parse(format!("a=T,f=24,s={width},v={height},c={columns},r={rows},i=1,o=z").as_bytes());

            let iterations = 30u32;
            let mut buffer = TextBuffer::with_dimensions(columns, rows, 0);
            let mut kitty = KittyGraphics::new();
            for apc in &apcs {
                kitty.apply(apc, &mut buffer);
            }
            kitty.flush(&mut buffer);
            let image = decode(&control, &encoded).expect("a frame");

            let started = std::time::Instant::now();
            for _ in 0..iterations {
                for apc in &apcs {
                    kitty.apply(apc, &mut buffer);
                }
                kitty.flush(&mut buffer);
            }
            let full = started.elapsed() / iterations;

            let started = std::time::Instant::now();
            for _ in 0..iterations {
                let _ = std::hint::black_box(decode(&control, &encoded));
            }
            let decoded = started.elapsed() / iterations;

            let text = std::str::from_utf8(&encoded).unwrap();
            let started = std::time::Instant::now();
            for _ in 0..iterations {
                let _ = std::hint::black_box(vt::decode(text).unwrap());
            }
            let base64 = started.elapsed() / iterations;

            let bytes = vt::decode(text).unwrap();
            let started = std::time::Instant::now();
            for _ in 0..iterations {
                let _ = std::hint::black_box(miniz_oxide::inflate::decompress_to_vec_zlib(&bytes).unwrap());
            }
            let inflate = started.elapsed() / iterations;

            let started = std::time::Instant::now();
            for _ in 0..iterations {
                kitty.place(&control, &image, (0, 0), &mut buffer);
            }
            let placed = started.elapsed() / iterations;

            println!(
                "tmplay {width}x{height} at {columns}x{rows}: full {} us, decode {} us (base64 {} us, inflate {} us), place {} us",
                full.as_micros(),
                decoded.as_micros(),
                base64.as_micros(),
                inflate.as_micros(),
                placed.as_micros()
            );
        }
    }

    /// Builds a PNG (`f=100`) frame in tmplay's chunk shape: 4096-byte base64
    /// chunks, one placement id and `q=2`.
    fn png_frame(width: usize, height: usize, columns: i32, rows: i32) -> (Vec<Vec<u8>>, Vec<u8>, Control) {
        let mut state = 0x1234_5678u32;
        let mut raw = Vec::with_capacity(width * height * 3);
        for _ in 0..width * height {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            raw.extend_from_slice(&[(state >> 8) as u8, (state >> 16) as u8, (state >> 24) as u8]);
        }
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, width as u32, height as u32);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fastest);
            let mut writer = encoder.write_header().expect("png header");
            writer.write_image_data(&raw).expect("png data");
        }
        let encoded = vt::encode(&png_bytes);

        let mut apcs = Vec::new();
        let mut chunks = encoded.as_bytes().chunks(4096).peekable();
        let mut first = true;
        while let Some(chunk) = chunks.next() {
            let more = u8::from(chunks.peek().is_some());
            let mut apc = if first {
                first = false;
                format!("Ga=T,f=100,c={columns},r={rows},i=1,p=1,C=1,N=1,q=2,m={more};").into_bytes()
            } else {
                format!("Gm={more},q=2;").into_bytes()
            };
            apc.extend_from_slice(chunk);
            apcs.push(apc);
        }
        let control = Control::parse(format!("a=T,f=100,c={columns},r={rows},i=1").as_bytes());
        (apcs, encoded.into_bytes(), control)
    }

    /// Decode and place a full-screen PNG frame, and report where the time goes.
    #[test]
    #[ignore = "a wall-clock benchmark; run with --ignored --nocapture"]
    fn place_a_png_frame() {
        for (width, height, columns, rows) in [(960usize, 540usize, 120i32, 34i32), (1326, 746, 165, 46)] {
            let (apcs, encoded, control) = png_frame(width, height, columns, rows);
            let iterations = 20u32;
            let mut buffer = TextBuffer::with_dimensions(columns, rows, 0);
            let mut kitty = KittyGraphics::new();
            for apc in &apcs {
                kitty.apply(apc, &mut buffer);
            }
            kitty.flush(&mut buffer);
            let image = decode(&control, &encoded).expect("a frame");

            let started = std::time::Instant::now();
            for _ in 0..iterations {
                for apc in &apcs {
                    kitty.apply(apc, &mut buffer);
                }
                kitty.flush(&mut buffer);
            }
            let full = started.elapsed() / iterations;

            let started = std::time::Instant::now();
            for _ in 0..iterations {
                let _ = std::hint::black_box(decode(&control, &encoded));
            }
            let decoded = started.elapsed() / iterations;

            let started = std::time::Instant::now();
            for _ in 0..iterations {
                kitty.place(&control, &image, (0, 0), &mut buffer);
            }
            let placed = started.elapsed() / iterations;

            println!(
                "png {width}x{height} at {columns}x{rows}: {} bytes encoded, full {} us, decode {} us, place {} us",
                encoded.len(),
                full.as_micros(),
                decoded.as_micros(),
                placed.as_micros()
            );
        }
    }

    #[test]
    fn each_row_of_a_frame_is_its_own_bitmap() {
        // The painters keep one bitmap per revision, so rows that shared one
        // number would paint the first row's band on every row.
        let mut buffer = TextBuffer::with_dimensions(80, 30, 0);
        let mut kitty = KittyGraphics::new();
        for apc in game_frame(360, 270, 80, 30) {
            kitty.apply(&apc, &mut buffer);
        }
        kitty.flush(&mut buffer);

        let revision = |row: i32| {
            buffer
                .get_row_at_screen_line(row)
                .unwrap()
                .image_slice()
                .unwrap()
                .revision()
        };
        let first = revision(0);
        assert_ne!(first, 0, "a painted band is not the never-drawn sentinel");
        assert_ne!(first, revision(1));
        assert_ne!(first, revision(2));
    }

    #[test]
    fn the_games_first_and_continuation_chunks_parse() {
        let first = Control::parse(b"a=T,f=32,s=640,v=360,c=100,r=50,i=1,p=1,o=z,C=1,z=-1,m=1,q=1");
        assert_eq!(first.action, Some(b'T'));
        assert_eq!(first.format, 32);
        assert_eq!(first.source, (640, 360));
        assert_eq!(first.columns, Some(100));
        assert_eq!(first.rows, Some(50));
        assert_eq!(first.id, 1);
        assert!(first.compressed);
        assert!(first.more);

        let more = Control::parse(b"m=1,q=1");
        assert_eq!(more.action, None);
        assert!(more.more);

        let last = Control::parse(b"m=0,q=1");
        assert!(!last.more);
    }

    #[test]
    fn a_delete_names_its_target() {
        let delete = Control::parse(b"a=d,d=I,i=1,q=1");
        assert_eq!(delete.action, Some(b'd'));
        assert_eq!(delete.delete, Some(b'I'));
        assert_eq!(delete.id, 1);
    }

    #[test]
    fn rgba_decodes_to_argb_with_zero_for_transparency() {
        let image = decode(
            &Control::parse(b"s=2,v=1,f=32"),
            &encode(&[(255, 0, 0, 255), (0, 0, 0, 0)]),
        )
        .expect("an image");

        assert_eq!(image.width, 2);
        assert_eq!(image.pixels, vec![0xFFFF_0000, 0]);
    }

    #[test]
    fn rgb_decodes_as_opaque() {
        let raw = [255u8, 128, 0];
        let payload = vt::encode(&raw).into_bytes();
        let image = decode(&Control::parse(b"s=1,v=1,f=24"), &payload).expect("an image");

        assert_eq!(image.pixels, vec![0xFFFF_8000]);
    }

    #[test]
    fn a_zlib_payload_decodes() {
        let raw = [10u8, 20, 30, 255];
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
        let payload = vt::encode(&compressed).into_bytes();

        let image = decode(&Control::parse(b"s=1,v=1,f=32,o=z"), &payload).expect("an image");
        assert_eq!(image.pixels, vec![0xFF0A_141E]);
    }

    // `f=100` takes its dimensions from the PNG, so the control data needs no
    // `s`/`v` (kitty's graphics-protocol specification, "PNG data").
    #[test]
    fn a_png_payload_decodes() {
        let png = png_bytes(
            2,
            2,
            png::ColorType::Rgba,
            &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 0, 0, 0, 0, 255, 255],
        );
        let payload = vt::encode(&png).into_bytes();

        let image = decode(&Control::parse(b"a=T,f=100,i=1"), &payload).expect("an image");

        assert_eq!((image.width, image.height), (2, 2));
        assert_eq!(image.pixels, vec![0xFFFF_0000, 0xFF00_FF00, 0, 0xFF00_00FF]);
    }

    #[test]
    fn an_rgb_png_decodes_as_opaque() {
        let png = png_bytes(1, 1, png::ColorType::Rgb, &[10, 20, 30]);
        let payload = vt::encode(&png).into_bytes();

        let image = decode(&Control::parse(b"a=T,f=100,i=1"), &payload).expect("an image");
        assert_eq!(image.pixels, vec![0xFF0A_141E]);
    }

    #[test]
    fn a_grayscale_png_decodes_as_opaque() {
        let png = png_bytes(1, 1, png::ColorType::Grayscale, &[7]);
        let payload = vt::encode(&png).into_bytes();

        let image = decode(&Control::parse(b"a=T,f=100,i=1"), &payload).expect("an image");
        assert_eq!(image.pixels, vec![0xFF07_0707]);
    }

    #[test]
    fn a_zlib_png_payload_checks_its_size() {
        let png = png_bytes(1, 1, png::ColorType::Rgba, &[1, 2, 3, 255]);
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&png, 6);
        let payload = vt::encode(&compressed).into_bytes();

        let control = Control::parse(format!("a=T,f=100,o=z,S={}", png.len()).as_bytes());
        let image = decode(&control, &payload).expect("an image");
        assert_eq!(image.pixels, vec![0xFF01_0203]);

        // `S` is the PNG stream's length; a different one is malformed.
        let wrong = Control::parse(format!("a=T,f=100,o=z,S={}", png.len() + 1).as_bytes());
        assert!(decode(&wrong, &payload).is_none());
    }

    #[test]
    fn a_truncated_png_is_refused() {
        let payload = vt::encode(b"\x89PNG\r\n\x1a\n truncated").into_bytes();
        assert!(decode(&Control::parse(b"a=T,f=100"), &payload).is_none());
    }

    #[test]
    fn an_oversized_png_is_refused_before_it_allocates() {
        // Header only: the pixel data is never written or decoded.
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 5000, 5000);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let _writer = encoder.write_header().expect("png header");
        }
        let payload = vt::encode(&png).into_bytes();

        assert!(decode(&Control::parse(b"a=T,f=100"), &payload).is_none());
    }

    #[test]
    fn a_short_payload_is_refused() {
        assert!(decode(&Control::parse(b"s=4,v=4,f=32"), b"AAAA").is_none());
    }

    // tmplay's probe writes this exact support query and needs the answer
    // before the device-attributes reply (ADR 095).
    #[test]
    fn the_support_query_is_answered_with_its_id() {
        let mut buffer = TextBuffer::with_dimensions(80, 30, 0);
        let mut kitty = KittyGraphics::new();

        let reply = kitty.apply(b"Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA", &mut buffer);

        assert_eq!(reply.as_deref(), Some("i=31;OK"));
        assert!(buffer.get_row_at_screen_line(0).unwrap().image_slice().is_none());
    }

    #[test]
    fn a_feature_query_reports_the_keys_this_port_honours() {
        let mut buffer = TextBuffer::with_dimensions(80, 30, 0);
        let mut kitty = KittyGraphics::new();

        let reply = kitty.apply(b"Ga=q,i=32,e=T,U=1,C=1", &mut buffer);

        // Cursor anchoring is what `C=1` asks for; Unicode placeholders are
        // not implemented, so `U` is absent from the reply.
        assert_eq!(reply.as_deref(), Some("i=32,e=T,C=1;OK"));
    }

    // PNG (`f=100`) has no dedicated query, so a client asks about it in a
    // transmit-and-display feature query and looks for `f` in the reply.
    #[test]
    fn a_feature_query_reports_png_support() {
        let mut buffer = TextBuffer::with_dimensions(80, 30, 0);
        let mut kitty = KittyGraphics::new();

        let reply = kitty.apply(b"Ga=q,i=34,e=T,f=100", &mut buffer);

        assert_eq!(reply.as_deref(), Some("i=34,e=T,f=100;OK"));
    }

    #[test]
    fn a_feature_query_does_not_claim_an_unsupported_format() {
        let mut buffer = TextBuffer::with_dimensions(80, 30, 0);
        let mut kitty = KittyGraphics::new();

        // Indexed formats are not decoded; the action is supported, the
        // format is not, so `f` is omitted.
        let reply = kitty.apply(b"Ga=q,i=35,e=T,f=8", &mut buffer);

        assert_eq!(reply.as_deref(), Some("i=35,e=T;OK"));
    }

    #[test]
    fn an_unsupported_feature_query_reports_an_error() {
        let mut buffer = TextBuffer::with_dimensions(80, 30, 0);
        let mut kitty = KittyGraphics::new();

        let reply = kitty.apply(b"Ga=q,i=33,e=f", &mut buffer);

        assert_eq!(reply.as_deref(), Some("i=33;ENOTSUP:unsupported extension"));
    }

    #[test]
    fn quiet_suppresses_the_reply_it_names() {
        let mut buffer = TextBuffer::with_dimensions(80, 30, 0);
        let mut kitty = KittyGraphics::new();

        // `q=1` suppresses OK, `q=2` suppresses everything.
        assert_eq!(kitty.apply(b"Ga=q,i=31,q=1", &mut buffer), None);
        assert_eq!(kitty.apply(b"Ga=q,i=31,q=2", &mut buffer), None);
        assert_eq!(
            kitty.apply(b"Ga=q,i=33,e=f,q=1", &mut buffer).as_deref(),
            Some("i=33;ENOTSUP:unsupported extension"),
            "an error is still reported"
        );
        assert_eq!(kitty.apply(b"Ga=q,i=33,e=f,q=2", &mut buffer), None);
    }

    // tmplay fits a 16:9 source into 80x23 cells: the image is 800x450, so
    // its width matches the 800-pixel band while its height is scaled to 460.
    // The fast path must still map the height.
    #[test]
    fn a_band_width_the_image_already_has_still_scales_the_height() {
        let mut buffer = TextBuffer::with_dimensions(2, 1, 0);
        let mut raw = Vec::with_capacity(20 * 2 * 3);
        for _ in 0..20 {
            raw.extend_from_slice(&[255, 0, 0]);
        }
        for _ in 0..20 {
            raw.extend_from_slice(&[0, 0, 255]);
        }
        let payload = vt::encode(&raw);

        let mut apc = b"Ga=T,f=24,s=20,v=2,c=2,r=1,i=12;".to_vec();
        apc.extend_from_slice(payload.as_bytes());
        let mut kitty = KittyGraphics::new();
        kitty.apply(&apc, &mut buffer);
        kitty.flush(&mut buffer);

        let row = buffer.get_row_at_screen_line(0).unwrap();
        let pixels = row.image_slice().unwrap().pixels();
        // The band is 20x20; the two source rows each cover ten output rows.
        assert_eq!(pixels[0], 0xFFFF_0000, "the first band row is the red source row");
        assert_eq!(pixels[19], 0xFFFF_0000);
        assert_eq!(pixels[200], 0xFF00_00FF, "the scale changes source row at y=10");
        assert_eq!(pixels[399], 0xFF00_00FF);
    }

    #[test]
    fn a_query_does_not_swallow_the_next_transmit() {
        let mut buffer = TextBuffer::with_dimensions(80, 30, 0);
        let mut kitty = KittyGraphics::new();

        assert!(kitty.apply(b"Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA", &mut buffer).is_some());

        let payload = encode(&[(255, 0, 0, 255)]);
        let mut transmit = b"Ga=T,f=32,s=1,v=1,c=1,r=1,i=7;".to_vec();
        transmit.extend_from_slice(&payload);
        kitty.apply(&transmit, &mut buffer);
        kitty.flush(&mut buffer);

        let image = buffer.get_row_at_screen_line(0).unwrap().image_slice();
        assert!(image.is_some(), "the transmit after a query still paints");
    }
}
