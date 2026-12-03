//! `Row` — a row of terminal buffer cells.
//!
//! Ported from `ROW` in the Windows Terminal C++ buffer module.
//! A row is a fixed-width array of `OutputCell` with methods for writing,
//! reading, and manipulating cell data.

use crate::TextAttribute;
use crate::image_slice::ImageSlice;
use crate::output_cell::OutputCell;
use types::LineRendition;

/// A row of terminal cells with width and modification tracking.
///
/// Ported from `ROW` in the Windows Terminal C++ buffer module.
/// Stores a fixed number of OutputCells, each representing a character position
/// in the terminal display.
#[derive(Debug, Clone)]
pub struct Row {
    /// The cells in this row.
    cells: Vec<OutputCell>,
    /// The width of this row (number of columns).
    width: i32,
    /// Track if this row contains any non-space text.
    contains_text: bool,
    /// Track if the row was wrapped (last character caused a line wrap).
    wrap: bool,
    /// Whether the last column is padding a wide glyph could not fill.
    ///
    /// Ported from `ROW::_doubleBytePadded`. Reflow breaks before a wide glyph
    /// that would be split and pads the row with a blank, so the blank must not
    /// be read back as content when the line is joined and rewrapped again.
    double_byte_padded: bool,
    /// Number of display columns occupied by the last character (for wrapping).
    trailing_width: u8,
    /// Data used for scrollback scrollbar position.
    scrollbar_data: ScrollbarData,
    /// The line rendition (single/double width, double-height half).
    line_rendition: LineRendition,
    /// The image band covering this row, if any (ADR 005).
    image: Option<ImageSlice>,
}

/// Data for scrollbar positioning within a row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScrollbarData {
    /// The starting column of the scrollbar representation.
    pub start: i32,
    /// The ending column of the scrollbar representation.
    pub end: i32,
}

impl ScrollbarData {
    /// Creates new scrollbar data.
    pub const fn new(start: i32, end: i32) -> Self {
        Self { start, end }
    }
}

// TODO: Implement CharToColumnMapper (cell_width module)
// This maps character offsets to display column positions.

impl Row {
    /// Creates a new row with the given width, filled with empty cells.
    pub fn new(width: i32) -> Self {
        let cells = vec![OutputCell::new(); width as usize];
        Self {
            cells,
            width,
            contains_text: false,
            wrap: false,
            double_byte_padded: false,
            trailing_width: 0,
            scrollbar_data: ScrollbarData::default(),
            line_rendition: LineRendition::SingleWidth,
            image: None,
        }
    }

    /// Builds a `width`-wide row from cell data, padding with empty cells.
    ///
    /// Reflow has already sliced a logical line into row-sized pieces, so this
    /// avoids `write_cell`'s per-cell `contains_text` scan on the hot path.
    pub fn from_cells(width: i32, cells: Vec<OutputCell>, wrap: bool) -> Self {
        let mut row_cells = vec![OutputCell::new(); width.max(0) as usize];
        let count = cells.len().min(row_cells.len());
        row_cells[..count].clone_from_slice(&cells[..count]);
        let contains_text = row_cells.iter().any(|cell| !cell.is_whitespace());

        Self {
            cells: row_cells,
            width,
            contains_text,
            wrap,
            double_byte_padded: false,
            trailing_width: 0,
            scrollbar_data: ScrollbarData::default(),
            line_rendition: LineRendition::SingleWidth,
            image: None,
        }
    }

    /// Returns the image band covering this row, if any.
    pub const fn image_slice(&self) -> Option<&ImageSlice> {
        self.image.as_ref()
    }

    /// Returns the image band mutably, if any.
    pub fn image_slice_mut(&mut self) -> Option<&mut ImageSlice> {
        self.image.as_mut()
    }

    /// Replaces the row's image band; `None` clears it.
    pub fn set_image_slice(&mut self, image: Option<ImageSlice>) {
        self.image = image;
    }

    /// Copies the whole band from `source`, as `ImageSlice::CopyRow` does.
    pub fn copy_image_from(&mut self, source: &Row) {
        match (&mut self.image, &source.image) {
            (Some(destination), Some(source)) => destination.copy_from(source),
            (destination, source) => *destination = source.clone(),
        }
    }

    /// Erases the pixels under `column_begin..column_end` and drops the band
    /// once it is empty.
    pub fn erase_image_cells(&mut self, column_begin: i32, column_end: i32) {
        if let Some(image) = &mut self.image
            && image.erase_cells(column_begin, column_end)
        {
            self.image = None;
        }
    }

    /// Ported from `ImageSlice::CopyCells`: copies the pixels for a column range
    /// from `source`, erasing the range first, and drops an empty result.
    pub fn copy_image_cells_from(&mut self, source: &Row, source_column: i32, dest_begin: i32, dest_end: i32) {
        self.copy_image_cells_from_slice(source.image.as_ref(), source_column, dest_begin, dest_end);
    }

    /// The same copy, for callers holding a band rather than a whole row
    /// (DECCRA snapshots the source before writing).
    pub fn copy_image_cells_from_slice(
        &mut self,
        source_image: Option<&ImageSlice>,
        source_column: i32,
        dest_begin: i32,
        dest_end: i32,
    ) {
        self.erase_image_cells(dest_begin, dest_end);
        let Some(source_image) = source_image else {
            return;
        };

        let length = dest_end - dest_begin;
        let used_begin = source_column.max(source_image.column_begin());
        let used_end = (source_column + length).min(source_image.column_end());
        if used_begin >= used_end {
            return;
        }

        let image = self
            .image
            .get_or_insert_with(|| ImageSlice::new(source_image.cell_size()));
        let offset = dest_begin - source_column;
        if image.copy_cells_from(source_image, used_begin, used_begin + offset, used_end + offset) {
            self.image = None;
        }
    }

    /// Returns the width of this row (number of columns).
    pub const fn width(&self) -> i32 {
        self.width
    }

    /// Returns the number of cells in this row.
    pub fn cell_count(&self) -> usize {
        self.cells.len()
    }

    /// Returns the cell at the given column.
    ///
    /// # Panics
    /// Panics if `column` is out of bounds.
    pub fn get_cell(&self, column: i32) -> &OutputCell {
        let idx = self.validate_column(column);
        &self.cells[idx]
    }

    /// Returns a mutable reference to the cell at the given column.
    ///
    /// # Panics
    /// Panics if `column` is out of bounds.
    pub fn get_cell_mut(&mut self, column: i32) -> &mut OutputCell {
        let idx = self.validate_column(column);
        &mut self.cells[idx]
    }

    /// Returns the character data at the given column.
    pub fn get_chars_at(&self, column: i32) -> &str {
        self.get_cell(column).chars()
    }

    /// Writes a cell to a specific column, shifting existing content if needed.
    pub fn write_cell(&mut self, column: i32, cell: OutputCell) {
        let idx = self.validate_column(column);
        self.cells[idx] = cell;
        self.erase_image_cells(column, column + 1);
        self.update_contains_text();
    }

    /// Writes a cell without touching the image band or the `contains_text`
    /// flag.
    ///
    /// Horizontal scrolling moves text only; upstream's `ScrollRectHorizontally`
    /// leaves image content where it is. The flag is deliberately left alone:
    /// every caller writes a whole run, and rescanning the row for each cell
    /// made a full-screen erase quadratic. A bulk caller calls
    /// [`Row::update_contains_text`] once when its run is done.
    pub(crate) fn write_cell_raw(&mut self, column: i32, cell: OutputCell) {
        let idx = self.validate_column(column);
        self.cells[idx] = cell;
    }

    /// Writes one printed cell without rescanning the row for the flag.
    ///
    /// The print loop writes a whole run one character at a time; a full-row
    /// scan per character made text output quadratic. A non-space cell makes
    /// the row non-empty immediately. A space only needs the scan when the row
    /// already reports text, because that space may have overwritten the last
    /// non-space cell.
    pub fn write_printed_cell(&mut self, column: i32, cell: OutputCell, insert: bool, has_text: bool) {
        if insert {
            self.write_cells_insert(column, std::slice::from_ref(&cell));
            if has_text {
                self.contains_text = true;
            } else if self.contains_text {
                self.update_contains_text();
            }
            return;
        }

        let idx = self.validate_column(column);
        // Overwriting a blank cell with a space cannot change the flag, which
        // is the common case while a screen fills up. Only a space over text
        // may have removed the row's last non-space cell.
        let might_clear = !has_text && self.contains_text && !self.cells[idx].is_whitespace();
        self.cells[idx] = cell;
        self.erase_image_cells(column, column + 1);
        if has_text {
            self.contains_text = true;
        } else if might_clear {
            self.update_contains_text();
        }
    }

    /// Fills `start_column..=end_column` with `cell` in one slice write.
    ///
    /// A blank screen is a full-row fill per row; cloning the cell through
    /// [`Row::write_cell_raw`] for every column made an erase quadratic.
    pub(crate) fn fill_range(&mut self, start_column: i32, end_column: i32, cell: &OutputCell) {
        if end_column < start_column {
            return;
        }
        let start = self.validate_column(start_column);
        let end = end_column.min(self.width - 1) as usize;
        if end < start {
            return;
        }
        self.cells[start..=end].fill(*cell);
        self.erase_image_cells(start_column, end as i32 + 1);
        if start == 0 && end == self.cells.len() - 1 {
            self.contains_text = !cell.is_whitespace();
        } else {
            self.update_contains_text();
        }
    }

    /// Writes cells starting at the given column.
    ///
    /// If the write extends beyond the row width, excess characters are
    /// shifted to earlier columns (for insert mode) or truncated (for replace mode).
    pub fn write_cells(&mut self, start_column: i32, cells: &[OutputCell], insert_mode: bool) {
        if cells.is_empty() {
            return;
        }

        if insert_mode {
            self.write_cells_insert(start_column, cells);
        } else {
            self.write_cells_replace(start_column, cells);
        }

        self.update_contains_text();
    }

    /// Writes a single character at the given column.
    pub fn write_char(&mut self, column: i32, c: char, insert_mode: bool) {
        let cell = OutputCell::from_char(c);
        if insert_mode {
            self.write_char_insert(column, cell);
        } else {
            let idx = self.validate_column(column);
            self.cells[idx] = cell;
            self.erase_image_cells(column, column + 1);
            self.update_contains_text();
        }
    }

    /// Copies text from another row starting at the given source and destination columns.
    pub fn copy_text_from(&mut self, dest_col: i32, source: &Row, src_col: i32, count: i32) {
        let count = count.max(0) as usize;
        let dest_end = (dest_col + count as i32).min(self.width);
        let _src_end = (src_col + count as i32).min(source.width);
        let actual_count = (dest_end - dest_col) as usize;

        for i in 0..actual_count {
            let src_cell = source.get_cell(src_col + i as i32);
            self.write_cell_raw(dest_col + i as i32, *src_cell);
        }

        self.update_contains_text();
    }

    /// Copies the entire content from another row.
    ///
    /// Ported from `ROW::CopyFrom`: the wrap flag and line rendition travel
    /// with the cells, because a row that is scrolled into another slot must
    /// keep what it says about which line it belongs to. Reflow joins rows by
    /// the wrap flag, so a stale one fuses lines that were never wrapped.
    /// The image band is not copied; a caller that moves a row calls
    /// [`Row::copy_image_from`] too.
    pub fn copy_from(&mut self, source: &Row) {
        let count = source.cells.len().min(self.cells.len());
        self.cells[..count].clone_from_slice(&source.cells[..count]);
        self.wrap = source.wrap;
        self.double_byte_padded = source.double_byte_padded;
        self.trailing_width = source.trailing_width;
        self.scrollbar_data = source.scrollbar_data;
        self.line_rendition = source.line_rendition;
        // The flag describes the cells, so a copy of every cell carries it.
        // Rows of different widths leave cells untouched, and need the scan.
        if count == self.cells.len() && count == source.cells.len() {
            self.contains_text = source.contains_text;
        } else {
            self.update_contains_text();
        }
    }

    /// Clears a cell at the given column, filling it with empty cells.
    pub fn clear_cell(&mut self, column: i32) {
        let idx = self.validate_column(column);
        self.cells[idx] = OutputCell::new();
        self.erase_image_cells(column, column + 1);
        self.update_contains_text();
    }

    /// Blanks every cell and resets the line metadata.
    ///
    /// A ring rotation moves the row that left the screen into a spare slot;
    /// clearing it there keeps the ring's spare slots blank, so a diagnostic
    /// read of the whole ring never finds a row that has left the screen.
    pub(crate) fn blank(&mut self) {
        let blank = OutputCell::from_char(' ');
        for cell in &mut self.cells {
            cell.clone_from(&blank);
        }
        self.reset_scroll_metadata();
    }

    /// Resets the line metadata after a scroll blanked the row's cells.
    ///
    /// A ring rotation makes the revealed row the one that used to be at the
    /// far margin, so its wrap flag, rendition and image band belong to the
    /// row that left, not to the blank line that arrived.
    pub(crate) fn reset_scroll_metadata(&mut self) {
        self.contains_text = false;
        self.wrap = false;
        self.double_byte_padded = false;
        self.trailing_width = 0;
        self.scrollbar_data = ScrollbarData::default();
        self.line_rendition = LineRendition::SingleWidth;
        self.image = None;
    }

    /// Clears cells in a range.
    pub fn clear_range(&mut self, start_col: i32, end_col: i32) {
        let start = self.validate_column(start_col);
        let end_col = end_col.min(self.width);
        let end = self.validate_column(end_col);
        for i in start..end {
            self.cells[i] = OutputCell::new();
        }
        self.erase_image_cells(start_col, end_col);
        self.update_contains_text();
    }

    /// Sets the attribute of all cells from the given column to the end of the row.
    pub fn set_attr_to_end(&mut self, start_column: i32, attr: TextAttribute) {
        let start = self.validate_column(start_column);
        for cell in &mut self.cells[start..] {
            cell.set_attributes(attr);
        }
    }

    /// Replaces characters starting at the given column.
    ///
    /// Each glyph advances by its cell width, and a glyph that does not fit in
    /// the remaining columns is left unwritten.
    pub fn replace_characters(&mut self, start_column: i32, replacement: &str) {
        let start = self.validate_column(start_column);
        let end = (self.width.max(0) as usize).min(self.cells.len());
        let mut column = start;
        for c in replacement.chars() {
            // A combining mark has no width of its own; without grapheme
            // clustering it occupies one cell, as it does on the print path.
            let width = usize::from(codepoint_width(c as u32)).max(1);
            if column + width > end {
                break;
            }
            self.cells[column] = OutputCell::from_char(c);
            column += width;
        }
        self.erase_image_cells(start_column, column as i32);
        self.update_contains_text();
    }

    /// Replaces text with the given text, padding with spaces if needed.
    pub fn replace_text(&mut self, start_column: i32, replacement: &str, pad_with_spaces: bool) {
        self.replace_characters(start_column, replacement);
        if pad_with_spaces {
            let start_col = start_column;
            let replacement_width = replacement
                .chars()
                .map(|c| i32::from(codepoint_width(c as u32)).max(1))
                .sum::<i32>()
                .min(self.width - start_col);
            let remaining = self.width - start_col - replacement_width;
            for i in 0..remaining {
                self.clear_cell(start_col + replacement_width + i);
            }
        }
        self.update_contains_text();
    }

    /// Gets the text content of this row as a string.
    pub fn get_text(&self) -> String {
        let mut result = String::new();
        for cell in &self.cells {
            result.push_str(cell.chars());
        }
        result
    }

    /// Gets the attribute at a specific column.
    pub fn get_attr_by_column(&self, column: i32) -> TextAttribute {
        *self.get_cell(column).get_attributes()
    }

    /// Sets the wrap flag for this row.
    pub fn set_wrap(&mut self, wrapped: bool) {
        self.wrap = wrapped;
    }

    /// Returns whether this row was wrapped (last character caused a line wrap).
    pub const fn is_wrap(&self) -> bool {
        self.wrap
    }

    /// Sets the trailing width (for wrapping calculations).
    pub fn set_trailing_width(&mut self, width: u8) {
        self.trailing_width = width;
    }

    /// Returns the trailing width.
    pub const fn get_trailing_width(&self) -> u8 {
        self.trailing_width
    }

    /// Returns whether the row contains any non-space text.
    pub const fn contains_text(&self) -> bool {
        self.contains_text
    }

    /// Returns the scrollbar data.
    pub const fn get_scrollbar_data(&self) -> ScrollbarData {
        self.scrollbar_data
    }

    /// Sets the scrollbar data.
    pub fn set_scrollbar_data(&mut self, data: ScrollbarData) {
        self.scrollbar_data = data;
    }

    /// Returns whether this row carries a non-single-width rendition.
    pub const fn has_line_rendition(&self) -> bool {
        !matches!(self.line_rendition, LineRendition::SingleWidth)
    }

    /// Returns this row's line rendition.
    pub const fn line_rendition(&self) -> LineRendition {
        self.line_rendition
    }

    /// Sets this row's line rendition.
    pub fn set_line_rendition(&mut self, rendition: LineRendition) {
        self.line_rendition = rendition;
    }

    /// Gets the column index of the first non-space character from the left.
    pub fn measure_left(&self) -> i32 {
        for (i, cell) in self.cells.iter().enumerate() {
            if !cell.is_whitespace() {
                return i as i32;
            }
        }
        0
    }

    /// Returns whether the last column is padding rather than content.
    ///
    /// Ported from `ROW::IsDoubleBytePadded`: a wrapped row whose last column
    /// holds the blank that kept a wide glyph from being split. Reflow skips
    /// that column when it joins the line again.
    pub const fn is_double_byte_padded(&self) -> bool {
        self.double_byte_padded
    }

    /// Marks the last column as padding rather than content.
    pub fn set_double_byte_padded(&mut self, padded: bool) {
        self.double_byte_padded = padded;
    }

    /// Gets the column one past the row's readable content.
    ///
    /// Ported from `ROW::MeasureRight`: a wrapped row is read to its full width
    /// and an explicit line ends after its last non-space column. A wrapped row
    /// whose last column pads a wide glyph is read one column short, because the
    /// user did not write that blank.
    pub fn measure_right(&self) -> i32 {
        if self.wrap {
            self.width - i32::from(self.double_byte_padded)
        } else {
            self.get_last_non_space_column()
        }
    }

    /// Gets the column one past the last non-space character.
    ///
    /// Ported from `ROW::GetLastNonSpaceColumn`: the result is a column
    /// measurement, so a wide glyph contributes both of its columns, and an
    /// all-space row reports 0. A wide glyph in the last column still reports
    /// the row's width, not one past it.
    pub fn get_last_non_space_column(&self) -> i32 {
        for (index, cell) in self.cells.iter().enumerate().rev() {
            if !cell.is_whitespace() {
                return (index as i32 + i32::from(cell.column_width().max(1))).min(self.width);
            }
        }
        0
    }

    /// Returns how many columns of this row hold content.
    ///
    /// Ported from `ROW::GetReadableColumnCount`. The double-byte padding
    /// upstream subtracts never occurs here, because the adapter wraps a wide
    /// glyph that would not fit instead of padding it.
    pub fn get_readable_column_count(&self) -> i32 {
        self.width
    }

    /// Returns whether the cell at `column` is the trailing half of a wide
    /// character.
    pub fn is_trailing_half(&self, column: i32) -> bool {
        column > 0 && self.get_cell(column - 1).is_wide_lead()
    }

    /// Returns the starting column of the glyph at `column`.
    ///
    /// Ported from `ROW::AdjustToGlyphStart`: a column that falls on the
    /// trailing half of a wide glyph moves back to its lead.
    pub fn adjust_to_glyph_start(&self, column: i32) -> i32 {
        let mut column = column.clamp(0, self.width - 1);
        while column > 0 && self.is_trailing_half(column) {
            column -= 1;
        }
        column
    }

    /// Returns the exclusive column after the glyph at `column`.
    ///
    /// Ported from `ROW::AdjustToGlyphEnd`.
    pub fn adjust_to_glyph_end(&self, column: i32) -> i32 {
        let mut column = column.clamp(0, self.width);
        while column < self.width && self.is_trailing_half(column) {
            column += 1;
        }
        column
    }

    /// Returns the text of the columns `begin..end`.
    ///
    /// Ported from `ROW::GetText(begin, end)`. A blank cell reads as a space,
    /// which is what upstream stores there, while the trailing half of a wide
    /// character contributes nothing of its own.
    pub fn get_text_range(&self, begin: i32, end: i32) -> String {
        let readable = self.get_readable_column_count();
        let begin = begin.clamp(0, readable);
        let end = end.clamp(begin, readable);

        let mut text = String::new();
        for column in begin..end {
            if self.is_trailing_half(column) {
                continue;
            }

            let cell = self.get_cell(column);
            if cell.is_empty() {
                text.push(' ');
            } else {
                text.push_str(cell.chars());
            }
        }
        text
    }

    /// Returns runs of equal attributes across the columns `begin..end`.
    ///
    /// Upstream reads these from `RowAttributes`; this row stores an
    /// attribute per cell, so they are grouped here. A wide glyph's trailing
    /// half shares its lead's attribute, so a glyph never splits a run.
    pub fn attribute_runs(&self, begin: i32, end: i32) -> Vec<(TextAttribute, i32)> {
        let begin = begin.clamp(0, self.width);
        let end = end.clamp(begin, self.width);
        let mut runs: Vec<(TextAttribute, i32)> = Vec::new();

        for column in begin..end {
            let lead = self.adjust_to_glyph_start(column);
            let attribute = *self.get_cell(lead).get_attributes();

            match runs.last_mut() {
                Some((last, length)) if *last == attribute => *length += 1,
                _ => runs.push((attribute, 1)),
            }
        }

        runs
    }

    /// Returns whether the row is entirely whitespace.
    pub fn is_all_spaces(&self) -> bool {
        self.cells.iter().all(|c| c.is_whitespace())
    }

    /// Forces the last character to wrap (sets wrap flag and trailing width).
    pub fn force_wrap(&mut self, trailing_width: u8) {
        self.set_wrap(true);
        self.set_trailing_width(trailing_width);
    }

    /// Checks if a double-byte character needs padding at a given column.
    pub fn needs_double_byte_padding(&self, column: i32) -> bool {
        if column >= self.width {
            return false;
        }
        if column < 0 {
            return false;
        }
        let idx = self.validate_column(column);
        if self.cells[idx].is_wide_lead() && idx + 1 < self.cells.len() {
            // Wide character at edge might need padding
            return idx + 1 == self.width as usize;
        }
        false
    }

    fn validate_column(&self, column: i32) -> usize {
        if column < 0 || column >= self.width {
            panic!("Column {} out of bounds for row of width {}", column, self.width);
        }
        column as usize
    }

    /// Recomputes the row's `contains_text` flag from its cells.
    ///
    /// Callers that write through [`Row::write_cell_raw`] must call this once
    /// after their run; the per-cell writers call it themselves.
    pub(crate) fn update_contains_text(&mut self) {
        self.contains_text = self.cells.iter().any(|c| !c.is_whitespace());
    }

    // ─── Internal methods ─────────────────────────────────────────────

    fn write_cells_replace(&mut self, start_column: i32, cells: &[OutputCell]) {
        let start = self.validate_column(start_column);
        let mut written = 0;
        for (i, cell) in cells.iter().enumerate() {
            let idx = start + i;
            if idx < self.cells.len() {
                self.cells[idx] = *cell;
                written += 1;
            } else {
                break;
            }
        }
        self.erase_image_cells(start_column, start_column + written);
    }

    fn write_cells_insert(&mut self, start_column: i32, cells: &[OutputCell]) {
        let start = self.validate_column(start_column);
        if let Some(image) = &mut self.image {
            image.shift_right_cells(start_column, cells.len() as i32);
        }
        self.shift_right(start, cells.len());
        for (offset, cell) in cells.iter().enumerate() {
            let idx = start + offset;
            if idx < self.cells.len() {
                self.cells[idx] = *cell;
            }
        }
        self.erase_image_cells(start_column, start_column + cells.len() as i32);
    }

    /// Moves `cells[start..]` right by `count`, dropping what falls off the end.
    ///
    /// Walking backwards means a cell is never read after being overwritten.
    fn shift_right(&mut self, start: usize, count: usize) {
        let width = self.cells.len();
        let Some(end) = width.checked_sub(count) else {
            return;
        };
        if start >= end {
            return;
        }
        for column in (start..end).rev() {
            self.cells[column + count] = self.cells[column];
        }
    }

    fn write_char_insert(&mut self, column: i32, cell: OutputCell) {
        let start = self.validate_column(column);
        if let Some(image) = &mut self.image {
            image.shift_right_cells(column, 1);
        }
        self.shift_right(start, 1);
        self.cells[start] = cell;
        self.erase_image_cells(column, column + 1);
    }
}

impl Default for Row {
    fn default() -> Self {
        Self::new(0)
    }
}

impl std::fmt::Display for Row {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.get_text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_shifts_the_tail_right_without_growing_the_row() {
        let mut row = Row::new(5);
        row.write_char(0, 'A', false);
        row.write_char(1, 'B', false);
        row.write_char(2, 'C', false);

        row.write_char(0, 'X', true);

        assert_eq!(row.get_chars_at(0), "X");
        assert_eq!(row.get_chars_at(1), "A");
        assert_eq!(row.get_chars_at(2), "B");
        assert_eq!(row.get_chars_at(3), "C");
        assert_eq!(row.cell_count(), 5);
    }

    #[test]
    fn insert_past_the_end_drops_the_overflow() {
        let mut row = Row::new(4);
        row.write_char(0, 'A', false);
        row.write_char(1, 'B', false);
        row.write_char(2, 'C', false);
        row.write_char(3, 'D', false);

        row.write_char(2, 'X', true);

        assert_eq!(row.get_chars_at(2), "X");
        assert_eq!(row.get_chars_at(3), "C");
        assert_eq!(row.cell_count(), 4);
    }

    #[test]
    fn test_row_creation() {
        let row = Row::new(80);
        assert_eq!(row.width(), 80);
        assert_eq!(row.cell_count(), 80);
        assert!(!row.contains_text());
        assert!(!row.is_wrap());
    }

    #[test]
    fn test_write_cell() {
        let mut row = Row::new(80);
        let cell = OutputCell::from_char('A');
        row.write_cell(0, cell);
        assert!(row.contains_text());
        assert_eq!(row.get_chars_at(0), "A");
    }

    #[test]
    fn test_write_cells_replace() {
        let mut row = Row::new(80);
        let cells = vec![OutputCell::from_char('H'), OutputCell::from_char('i')];
        row.write_cells(0, &cells, false);
        assert_eq!(row.get_chars_at(0), "H");
        assert_eq!(row.get_chars_at(1), "i");
    }

    #[test]
    fn test_copy_text_from() {
        let mut source = Row::new(80);
        source.write_char(0, 'H', false);
        source.write_char(1, 'i', false);

        let mut dest = Row::new(80);
        dest.copy_text_from(10, &source, 0, 2);
        assert_eq!(dest.get_chars_at(10), "H");
        assert_eq!(dest.get_chars_at(11), "i");
        assert!(dest.contains_text(), "the bulk copy refreshes the flag");
    }

    #[test]
    fn test_clear_cell() {
        let mut row = Row::new(80);
        row.write_char(0, 'A', false);
        row.clear_cell(0);
        assert!(!row.contains_text());
    }

    #[test]
    fn test_get_text() {
        let mut row = Row::new(80);
        for i in 0..5 {
            row.write_char(i, (b'a' + i as u8) as char, false);
        }
        assert_eq!(row.get_text(), "abcde");
    }

    #[test]
    fn test_wrapping() {
        let mut row = Row::new(80);
        row.force_wrap(1);
        assert!(row.is_wrap());
        assert_eq!(row.get_trailing_width(), 1);
    }

    #[test]
    fn copying_a_row_carries_its_wrap_and_rendition() {
        let mut source = Row::new(6);
        source.write_char(0, 'x', false);
        source.force_wrap(1);
        source.set_line_rendition(LineRendition::DoubleWidth);

        // The destination's own flags differ, so a copy that keeps them shows.
        let mut destination = Row::new(6);
        destination.set_wrap(false);
        destination.copy_from(&source);

        assert_eq!(destination.get_text().trim_end(), "x");
        assert!(destination.is_wrap());
        assert_eq!(destination.get_trailing_width(), 1);
        assert_eq!(destination.line_rendition(), LineRendition::DoubleWidth);
    }

    fn image_band(columns: i32) -> ImageSlice {
        let mut image = ImageSlice::new((1, 1));
        let pixels = image.mutable_pixels(0, columns);
        for (index, pixel) in pixels.iter_mut().enumerate() {
            *pixel = index as u32 + 1;
        }
        image
    }

    #[test]
    fn writing_a_cell_erases_the_image_under_it() {
        let mut row = Row::new(4);
        row.set_image_slice(Some(image_band(4)));

        row.write_char(1, 'x', false);

        assert_eq!(row.image_slice().unwrap().pixels(), &[1, 0, 3, 4]);
    }

    #[test]
    fn clearing_a_range_erases_its_image_pixels() {
        let mut row = Row::new(4);
        row.set_image_slice(Some(image_band(4)));

        row.clear_range(0, 3);

        assert_eq!(row.image_slice().unwrap().pixels(), &[0, 0, 0, 4]);
    }

    #[test]
    fn copying_a_row_copies_the_image_band() {
        let mut source = Row::new(4);
        source.set_image_slice(Some(image_band(4)));
        let mut destination = Row::new(4);

        destination.copy_image_from(&source);

        assert_eq!(destination.image_slice().unwrap().pixels(), &[1, 2, 3, 4]);
    }

    #[test]
    fn insert_mode_shifts_the_image_band() {
        let mut row = Row::new(4);
        row.set_image_slice(Some(image_band(4)));

        row.write_char(1, 'x', true);

        // The band grows by one column, and the pixels to the right move over.
        assert_eq!(row.image_slice().unwrap().pixels(), &[1, 0, 2, 3, 4]);
    }

    #[test]
    fn test_cjk_in_row() {
        let mut row = Row::new(80);
        row.write_char(0, '中', false);
        assert!(row.get_cell(0).is_wide_lead());
    }

    #[test]
    fn test_measure_left() {
        let mut row = Row::new(80);
        // Fill first 10 cells with spaces
        for i in 0..10 {
            row.write_char(i, ' ', false);
        }
        // Put a character at position 10
        row.write_char(10, 'A', false);
        assert_eq!(row.measure_left(), 10);
    }

    #[test]
    fn test_is_all_spaces() {
        let mut row = Row::new(80);
        assert!(row.is_all_spaces());

        row.write_char(0, 'A', false);
        assert!(!row.is_all_spaces());
    }

    #[test]
    fn test_replace_characters() {
        let mut row = Row::new(80);
        for i in 0..5 {
            row.write_char(i, 'x', false);
        }
        row.replace_characters(2, "AB");
        assert_eq!(row.get_chars_at(2), "A");
        assert_eq!(row.get_chars_at(3), "B");
    }

    #[test]
    fn replace_characters_advances_by_glyph_width() {
        // U+30CD is two columns wide, so the next character cannot land in its
        // second cell.
        let mut row = Row::new(6);
        row.replace_characters(0, "a\u{30cd}b");

        assert_eq!(row.get_chars_at(0), "a");
        assert_eq!(row.get_chars_at(1), "\u{30cd}");
        assert_eq!(row.get_chars_at(2), "");
        assert_eq!(row.get_chars_at(3), "b");
    }

    #[test]
    fn replace_characters_leaves_a_glyph_that_does_not_fit() {
        // A double-width glyph in the last column has nowhere to go; upstream
        // leaves the cell alone rather than splitting it.
        let mut row = Row::new(3);
        row.replace_characters(2, "\u{30cd}");

        assert_eq!(row.get_chars_at(2), "");
    }

    #[test]
    fn test_set_attr_to_end() {
        let mut row = Row::new(80);
        row.write_char(0, 'A', false);
        row.write_char(5, 'B', false);

        let attr = TextAttribute::new();
        row.set_attr_to_end(3, attr);

        // All cells from column 3 onward should have the same attributes
        for col in 3..80 {
            assert_eq!(row.get_attr_by_column(col), attr);
        }
    }

    #[test]
    #[should_panic(expected = "out of bounds")]
    fn test_out_of_bounds_column() {
        let row = Row::new(80);
        row.get_cell(80); // out of bounds
    }

    #[test]
    #[should_panic(expected = "out of bounds")]
    fn test_negative_column() {
        let row = Row::new(80);
        row.get_cell(-1); // negative
    }

    #[test]
    fn the_readable_end_is_one_past_the_last_non_space_cell() {
        let mut row = Row::new(10);
        for (column, character) in "abc".chars().enumerate() {
            row.write_char(column as i32, character, false);
        }
        assert_eq!(row.get_last_non_space_column(), 3);

        // A wide glyph contributes both of its columns.
        let mut wide = Row::new(10);
        wide.write_char(0, '中', false);
        assert_eq!(wide.get_last_non_space_column(), 2);

        assert_eq!(Row::new(10).get_last_non_space_column(), 0);
    }

    #[test]
    fn a_wrapped_row_reads_to_its_full_width() {
        let mut row = Row::new(10);
        row.write_char(0, 'a', false);
        row.write_char(1, 'b', false);
        assert_eq!(row.measure_right(), 2);

        row.set_wrap(true);
        assert_eq!(row.measure_right(), 10);
    }

    #[test]
    fn glyph_adjustment_moves_off_the_trailing_half() {
        let mut row = Row::new(10);
        row.write_char(0, '中', false);
        row.write_char(2, 'a', false);

        // Column 1 is the trailing half of the glyph at column 0.
        assert_eq!(row.adjust_to_glyph_start(1), 0);
        assert_eq!(row.adjust_to_glyph_start(2), 2);
        // An end that already sits on a leading column stays there; one inside
        // a glyph moves past it.
        assert_eq!(row.adjust_to_glyph_end(0), 0);
        assert_eq!(row.adjust_to_glyph_end(1), 2);
        assert_eq!(row.adjust_to_glyph_end(2), 2);
    }

    #[test]
    fn text_ranges_read_blanks_as_spaces_and_skip_trailers() {
        let mut row = Row::new(5);
        row.write_char(0, '中', false);
        row.write_char(2, 'a', false);

        assert_eq!(row.get_text_range(0, 5), "中a  ");
        // The range starting on the trailing half picks up only the glyph's
        // leading column's text, then the character after it.
        assert_eq!(row.get_text_range(1, 3), "a");
        assert_eq!(row.get_text_range(3, 3), "");
    }

    #[test]
    fn attribute_runs_group_equal_cells_and_cover_wide_glyphs() {
        let mut row = Row::new(6);
        let mut first = TextAttribute::new();
        first.set_intense(true);

        let mut cell = OutputCell::from_char('a');
        cell.set_attributes(first);
        row.write_cell(0, cell);
        row.write_char(1, 'b', false);
        row.write_char(2, 'c', false);
        row.write_char(3, '中', false);

        // The glyph at column 3 and its trailing half share the default
        // attribute, so cells 1 through 5 form one run.
        assert_eq!(row.attribute_runs(0, 6), vec![(first, 1), (TextAttribute::new(), 5)]);
    }
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;

    #[allow(dead_code)]
    fn any_row_strategy() -> impl Strategy<Value = Row> {
        (1i32..1000i32).prop_flat_map(|width| {
            proptest::collection::vec(32u8..127u8, 0..width as usize).prop_map(move |chars| {
                let mut row = Row::new(width);
                for (i, c) in chars.iter().enumerate() {
                    row.write_char(i as i32, *c as char, false);
                }
                row
            })
        })
    }

    proptest! {
        #[test]
        fn test_write_read_roundtrip(width in 1i32..100i32, col in 0i32..100i32) {
            let mut row = Row::new(width);
            let cell = OutputCell::from_char('X');
            let col = col.min(width - 1);
            row.write_cell(col, cell);
            prop_assert_eq!(row.get_cell(col), &cell);
        }

        #[test]
        fn test_clear_then_empty(width in 1i32..100i32) {
            let mut row = Row::new(width);
            row.write_char(0, 'A', false);
            row.clear_cell(0);
            prop_assert!(!row.contains_text());
        }

        #[test]
        fn test_copy_preserves_content(width in 2i32..100i32) {
            let mut source = Row::new(width);
            source.write_char(0, 'A', false);
            source.write_char(1, 'B', false);

            let mut dest = Row::new(width);
            dest.copy_text_from(0, &source, 0, 2);
            prop_assert_eq!(dest.get_chars_at(0), "A");
            prop_assert_eq!(dest.get_chars_at(1), "B");
        }

        #[test]
        fn test_replace_characters(width in 5i32..100i32) {
            let mut row = Row::new(width);
            let original = "Hello";
            for (i, c) in original.chars().enumerate() {
                row.write_char(i as i32, c, false);
            }
            row.replace_characters(0, "World");
            prop_assert_eq!(row.get_chars_at(0), "W");
            prop_assert_eq!(row.get_chars_at(4), "d");
        }
    }
}

// Re-export codepoint_width for use in row methods
use types::codepoint_width;
