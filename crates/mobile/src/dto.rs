use unicode_segmentation::UnicodeSegmentation;
use winter::grid::{MarkTick, RowSnapshot, RunSnapshot, Screen};
use winter::term_events::TerminalEvent;
use winter::view::Selection as WinterSelection;
use winter::{
    ColorAlias, ColorTable, ColorType, CursorType, TextAttribute, TextColor, UnderlineStyle as WinterUnderlineStyle,
};

/// A colour without Winter's packed representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Color {
    Default,
    Index16(u8),
    Index256(u8),
    Rgb { red: u8, green: u8, blue: u8 },
}

/// The table slots for the host's colour aliases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ColorAliases {
    pub default_foreground: usize,
    pub default_background: usize,
    pub frame_foreground: usize,
    pub frame_background: usize,
}

/// A copied colour table, including unset slots and alias targets.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ColorTableDto {
    pub entries: Vec<Option<Color>>,
    pub aliases: ColorAliases,
}

/// An underline style without Winter's bit representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum UnderlineStyle {
    NoUnderline,
    SinglyUnderlined,
    DoublyUnderlined,
    CurlyUnderlined,
    DottedUnderlined,
    DashedUnderlined,
}

/// The visual attributes shared by every cell in a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Attribute {
    pub foreground: Color,
    pub background: Color,
    pub underline_color: Color,
    pub underline_style: UnderlineStyle,
    pub intense: bool,
    pub faint: bool,
    pub italic: bool,
    pub blinking: bool,
    pub invisible: bool,
    pub crossed_out: bool,
    pub reverse_video: bool,
    pub protected: bool,
    pub top_gridline: bool,
    pub bottom_gridline: bool,
    pub left_gridline: bool,
    pub right_gridline: bool,
}

/// A cell in document coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Cell {
    pub column: i32,
    pub row: i32,
}

/// A copied image band in a visible row.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ImageBand {
    pub cell_size: (i32, i32),
    pub column_begin: i32,
    pub column_end: i32,
    pub pixel_width: i32,
    pub pixels: Vec<u32>,
    pub revision: u64,
}

/// A grapheme cluster and the screen cells its codepoints occupy.
///
/// `column` and `cells` use the run's screen coordinates. Winter's print path
/// advances zero-width codepoints by one cell, so summing those widths keeps
/// the spans aligned with the existing run instead of re-shaping its cells.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct GraphemeSpan {
    pub text: String,
    pub column: i32,
    pub cells: i32,
}

/// A text run and its explicit hyperlink.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Run {
    pub column: i32,
    pub cells: i32,
    pub text: String,
    pub graphemes: Vec<GraphemeSpan>,
    pub hyperlink: Option<String>,
    pub attribute: Attribute,
}

/// One visible row, with its document row for selection projection.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Row {
    pub document_row: i32,
    pub runs: Vec<Run>,
    pub wrapped: bool,
    pub image: Option<ImageBand>,
}

/// A prompt mark used by the host's scrollbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Mark {
    pub row: i32,
    pub error: bool,
}

/// The cursor shape without Winter's raw representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum CursorShape {
    Legacy,
    VerticalBar,
    Underscore,
    EmptyBox,
    FullBox,
    DoubleUnderscore,
}

/// Cursor state at the snapshot's scroll position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Cursor {
    pub column: i32,
    pub row: i32,
    pub visible: bool,
    pub shape: CursorShape,
    pub shape_explicit: bool,
    pub blinking: bool,
}

/// A selection in document cells, separate from the visible rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Selection {
    pub anchor: Cell,
    pub end: Cell,
    pub block: bool,
}

/// A copied frame for a host painter.
///
/// `top` and every row's `document_row` are document coordinates. A selection
/// uses the same coordinates; subtract `top` to project it onto screen rows.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Snapshot {
    pub width: i32,
    pub height: i32,
    pub top: i32,
    pub document_height: i32,
    pub rows: Vec<Row>,
    pub marks: Vec<Mark>,
    pub cursor: Cursor,
    /// The last focus value requested by the host.
    pub focused: bool,
    pub selection: Option<Selection>,
    pub selected_text: Option<String>,
}

/// A terminal event without Winter's event type.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum Event {
    Bell,
    Notification { title: String, body: String },
    TitleChanged(String),
    WorkingDirectoryChanged(Option<String>),
    CursorBlinkingChanged(bool),
    ClipboardStore(String),
    SelectionsChanged,
    Exited { code: Option<i32> },
}

/// A scroll destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Scroll {
    To(i32),
    Top,
    Bottom,
}

/// The current scroll position and available history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScrollState {
    pub scroll: i32,
    pub max: i32,
}

pub(crate) fn color_from_winter(color: TextColor) -> Color {
    match color.get_type() {
        ColorType::Default => Color::Default,
        ColorType::Index16(index) => Color::Index16(index),
        ColorType::Index256(index) => Color::Index256(index),
        ColorType::Rgb { r, g, b } => Color::Rgb {
            red: r,
            green: g,
            blue: b,
        },
    }
}

fn underline_style_from_winter(style: WinterUnderlineStyle) -> UnderlineStyle {
    match style {
        WinterUnderlineStyle::NoUnderline => UnderlineStyle::NoUnderline,
        WinterUnderlineStyle::SinglyUnderlined => UnderlineStyle::SinglyUnderlined,
        WinterUnderlineStyle::DoublyUnderlined => UnderlineStyle::DoublyUnderlined,
        WinterUnderlineStyle::CurlyUnderlined => UnderlineStyle::CurlyUnderlined,
        WinterUnderlineStyle::DottedUnderlined => UnderlineStyle::DottedUnderlined,
        WinterUnderlineStyle::DashedUnderlined => UnderlineStyle::DashedUnderlined,
    }
}

fn cursor_shape_from_winter(shape: CursorType) -> CursorShape {
    match shape {
        CursorType::Legacy => CursorShape::Legacy,
        CursorType::VerticalBar => CursorShape::VerticalBar,
        CursorType::Underscore => CursorShape::Underscore,
        CursorType::EmptyBox => CursorShape::EmptyBox,
        CursorType::FullBox => CursorShape::FullBox,
        CursorType::DoubleUnderscore => CursorShape::DoubleUnderscore,
    }
}

fn attribute_from_winter(attribute: TextAttribute) -> Attribute {
    Attribute {
        foreground: color_from_winter(attribute.get_foreground()),
        background: color_from_winter(attribute.get_background()),
        underline_color: color_from_winter(attribute.get_underline_color()),
        underline_style: underline_style_from_winter(attribute.get_underline_style()),
        intense: attribute.is_intense(),
        faint: attribute.is_faint(),
        italic: attribute.is_italic(),
        blinking: attribute.is_blinking(),
        invisible: attribute.is_invisible(),
        crossed_out: attribute.is_crossed_out(),
        reverse_video: attribute.is_reverse_video(),
        protected: attribute.is_protected(),
        top_gridline: attribute.is_top_horizontal_displayed(),
        bottom_gridline: attribute.is_bottom_horizontal_displayed(),
        left_gridline: attribute.is_left_vertical_displayed(),
        right_gridline: attribute.is_right_vertical_displayed(),
    }
}

fn run_from_winter(run: RunSnapshot) -> Run {
    let mut column = run.column;
    let graphemes = UnicodeSegmentation::graphemes(run.text.as_str(), true)
        .map(|text| {
            let cells = text
                .chars()
                .map(|ch| i32::from(types::codepoint_width(ch as u32)).max(1))
                .sum();
            let span = GraphemeSpan {
                text: text.to_owned(),
                column,
                cells,
            };
            column += cells;
            span
        })
        .collect();

    Run {
        column: run.column,
        cells: run.cells,
        text: run.text,
        graphemes,
        hyperlink: run.hyperlink,
        attribute: attribute_from_winter(run.attribute),
    }
}

fn row_from_winter(row: RowSnapshot, document_row: i32) -> Row {
    Row {
        document_row,
        runs: row.runs.into_iter().map(run_from_winter).collect(),
        wrapped: row.wrapped,
        image: row.image.map(|image| ImageBand {
            cell_size: image.cell_size,
            column_begin: image.column_begin,
            column_end: image.column_end,
            pixel_width: image.pixel_width,
            pixels: image.pixels,
            revision: image.revision,
        }),
    }
}

fn mark_from_winter(mark: MarkTick) -> Mark {
    Mark {
        row: mark.row,
        error: mark.error,
    }
}

pub(crate) fn selection_from_winter(selection: WinterSelection) -> Selection {
    Selection {
        anchor: Cell {
            column: selection.anchor.0,
            row: selection.anchor.1,
        },
        end: Cell {
            column: selection.end.0,
            row: selection.end.1,
        },
        block: selection.block,
    }
}

pub(crate) fn selection_to_winter(selection: Selection) -> WinterSelection {
    WinterSelection {
        anchor: (selection.anchor.column, selection.anchor.row),
        end: (selection.end.column, selection.end.row),
        block: selection.block,
    }
}

pub(crate) fn snapshot_from_winter(
    screen: Screen,
    selection: Option<Selection>,
    selected_text: Option<String>,
    focused: bool,
) -> Snapshot {
    let Screen {
        width,
        height,
        top,
        document_height,
        rows,
        marks,
        cursor,
        cursor_visible,
        cursor_shape,
        cursor_shape_explicit,
        cursor_blinking,
    } = screen;

    Snapshot {
        width,
        height,
        top,
        document_height,
        rows: rows
            .into_iter()
            .enumerate()
            .map(|(index, row)| row_from_winter(row, top + index as i32))
            .collect(),
        marks: marks.into_iter().map(mark_from_winter).collect(),
        cursor: Cursor {
            column: cursor.0,
            row: cursor.1,
            visible: cursor_visible,
            shape: cursor_shape_from_winter(cursor_shape),
            shape_explicit: cursor_shape_explicit,
            blinking: cursor_blinking,
        },
        focused,
        selection,
        selected_text,
    }
}

pub(crate) fn event_from_winter(event: TerminalEvent) -> Event {
    match event {
        TerminalEvent::Bell => Event::Bell,
        TerminalEvent::Notification { title, body } => Event::Notification { title, body },
        TerminalEvent::TitleChanged(title) => Event::TitleChanged(title),
        TerminalEvent::WorkingDirectoryChanged(directory) => Event::WorkingDirectoryChanged(directory),
        TerminalEvent::CursorBlinkingChanged(blinking) => Event::CursorBlinkingChanged(blinking),
        TerminalEvent::ClipboardStore(text) => Event::ClipboardStore(text),
        TerminalEvent::SelectionsChanged => Event::SelectionsChanged,
        TerminalEvent::Exited { code } => Event::Exited { code },
    }
}

pub(crate) fn color_table_from_winter(table: &ColorTable) -> ColorTableDto {
    ColorTableDto {
        entries: (0..TextColor::TABLE_SIZE)
            .map(|index| table.get(index).map(color_from_winter))
            .collect(),
        aliases: ColorAliases {
            default_foreground: table.alias_index(ColorAlias::DefaultForeground),
            default_background: table.alias_index(ColorAlias::DefaultBackground),
            frame_foreground: table.alias_index(ColorAlias::FrameForeground),
            frame_background: table.alias_index(ColorAlias::FrameBackground),
        },
    }
}
