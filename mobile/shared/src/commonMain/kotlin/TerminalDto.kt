package com.github.sdgoij.winter

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

sealed class Color {
    object Default : Color()
    data class Index16(val index: Int) : Color()
    data class Index256(val index: Int) : Color()
    data class Rgb(val red: Int, val green: Int, val blue: Int) : Color()
}

data class ColorAliases(
    val default_foreground: Int = 0,
    val default_background: Int = 0,
    val frame_foreground: Int = 0,
    val frame_background: Int = 0,
)

data class ColorTableDto(
    val entries: List<Color?> = emptyList(),
    val aliases: ColorAliases = ColorAliases(),
)

enum class UnderlineStyle {
    NoUnderline,
    SinglyUnderlined,
    DoublyUnderlined,
    CurlyUnderlined,
    DottedUnderlined,
    DashedUnderlined,
}

data class Attribute(
    val foreground: Color = Color.Default,
    val background: Color = Color.Default,
    val underline_color: Color = Color.Default,
    val underline_style: UnderlineStyle = UnderlineStyle.NoUnderline,
    val intense: Boolean = false,
    val faint: Boolean = false,
    val italic: Boolean = false,
    val blinking: Boolean = false,
    val invisible: Boolean = false,
    val crossed_out: Boolean = false,
    val reverse_video: Boolean = false,
    val protected: Boolean = false,
    val top_gridline: Boolean = false,
    val bottom_gridline: Boolean = false,
    val left_gridline: Boolean = false,
    val right_gridline: Boolean = false,
)

data class Cell(
    val column: Int = 0,
    val row: Int = 0,
)

data class ImageBand(
    val cell_size: Pair<Int, Int>,
    val column_begin: Int,
    val column_end: Int,
    val pixel_width: Int,
    val pixels: List<Int>,
    val revision: Long,
)

data class GraphemeSpan(
    val text: String,
    val column: Int,
    val cells: Int,
)

data class Run(
    val column: Int,
    val cells: Int,
    val text: String,
    val graphemes: List<GraphemeSpan> = emptyList(),
    val hyperlink: String? = null,
    val attribute: Attribute = Attribute(),
)

data class Row(
    val document_row: Int,
    val runs: List<Run> = emptyList(),
    val wrapped: Boolean = false,
    val image: ImageBand? = null,
)

data class Mark(
    val row: Int,
    val error: Boolean,
)

enum class CursorShape {
    Legacy,
    VerticalBar,
    Underscore,
    EmptyBox,
    FullBox,
    DoubleUnderscore,
}

data class Cursor(
    val column: Int = 0,
    val row: Int = 0,
    val visible: Boolean = false,
    val shape: CursorShape = CursorShape.Legacy,
    val shape_explicit: Boolean = false,
    val blinking: Boolean = false,
)

data class Selection(
    val anchor: Cell,
    val end: Cell,
    val block: Boolean,
)

data class Snapshot(
    val width: Int,
    val height: Int,
    val top: Int,
    val document_height: Int,
    val rows: List<Row> = emptyList(),
    val marks: List<Mark> = emptyList(),
    val cursor: Cursor = Cursor(),
    val focused: Boolean = false,
    val selection: Selection? = null,
    val selected_text: String? = null,
)

fun parseSnapshot(json: String): Snapshot {
    val jsonObject = Json.parseToJsonElement(json).requireObject("snapshot")
    val selection = jsonObject.field("selection")
    val selectedText = jsonObject.field("selected_text")

    return Snapshot(
        width = jsonObject.int("width"),
        height = jsonObject.int("height"),
        top = jsonObject.int("top"),
        document_height = jsonObject.int("document_height"),
        rows = jsonObject.array("rows").map { parseRow(it) },
        marks = jsonObject.array("marks").map { parseMark(it) },
        cursor = parseCursor(jsonObject.field("cursor")),
        focused = jsonObject.boolean("focused"),
        selection = if (selection is JsonNull) null else parseSelection(selection),
        selected_text = if (selectedText is JsonNull) null else selectedText.requireString("selected_text"),
    )
}

fun parseColorTable(json: String): ColorTableDto {
    val jsonObject = Json.parseToJsonElement(json).requireObject("color_table")

    return ColorTableDto(
        entries = jsonObject.array("entries").map { entry ->
            if (entry is JsonNull) null else parseColor(entry)
        },
        aliases = parseColorAliases(jsonObject.field("aliases")),
    )
}

private fun parseColorAliases(element: JsonElement): ColorAliases {
    val jsonObject = element.requireObject("aliases")
    return ColorAliases(
        default_foreground = jsonObject.int("default_foreground"),
        default_background = jsonObject.int("default_background"),
        frame_foreground = jsonObject.int("frame_foreground"),
        frame_background = jsonObject.int("frame_background"),
    )
}

private fun parseRow(element: JsonElement): Row {
    val jsonObject = element.requireObject("row")
    val image = jsonObject["image"]
    return Row(
        document_row = jsonObject.int("document_row"),
        runs = jsonObject.array("runs").map { parseRun(it) },
        wrapped = jsonObject.boolean("wrapped"),
        image = if (image == null || image is JsonNull) null else parseImageBand(image),
    )
}

private fun parseImageBand(element: JsonElement): ImageBand {
    val jsonObject = element.requireObject("image")
    val cellSize = jsonObject.array("cell_size").map { it.requireInt("cell_size") }
    if (cellSize.size != 2) error("Expected cell_size to contain two integers")
    return ImageBand(
        cell_size = cellSize[0] to cellSize[1],
        column_begin = jsonObject.int("column_begin"),
        column_end = jsonObject.int("column_end"),
        pixel_width = jsonObject.int("pixel_width"),
        pixels = jsonObject.array("pixels").map { it.requirePackedInt("pixels") },
        revision = jsonObject.field("revision").requireLong("revision"),
    )
}

private fun parseRun(element: JsonElement): Run {
    val jsonObject = element.requireObject("run")
    return Run(
        column = jsonObject.int("column"),
        cells = jsonObject.int("cells"),
        text = jsonObject.string("text"),
        graphemes = jsonObject.array("graphemes").map { parseGraphemeSpan(it) },
        hyperlink = jsonObject.optionalString("hyperlink"),
        attribute = parseAttribute(jsonObject.field("attribute")),
    )
}

private fun parseGraphemeSpan(element: JsonElement): GraphemeSpan {
    val jsonObject = element.requireObject("grapheme_span")
    return GraphemeSpan(
        text = jsonObject.string("text"),
        column = jsonObject.int("column"),
        cells = jsonObject.int("cells"),
    )
}

private fun parseAttribute(element: JsonElement): Attribute {
    val jsonObject = element.requireObject("attribute")
    return Attribute(
        foreground = parseColor(jsonObject.field("foreground")),
        background = parseColor(jsonObject.field("background")),
        underline_color = parseColor(jsonObject.field("underline_color")),
        underline_style = parseUnderlineStyle(jsonObject.field("underline_style")),
        intense = jsonObject.boolean("intense"),
        faint = jsonObject.boolean("faint"),
        italic = jsonObject.boolean("italic"),
        blinking = jsonObject.boolean("blinking"),
        invisible = jsonObject.boolean("invisible"),
        crossed_out = jsonObject.boolean("crossed_out"),
        reverse_video = jsonObject.boolean("reverse_video"),
        protected = jsonObject.boolean("protected"),
        top_gridline = jsonObject.boolean("top_gridline"),
        bottom_gridline = jsonObject.boolean("bottom_gridline"),
        left_gridline = jsonObject.boolean("left_gridline"),
        right_gridline = jsonObject.boolean("right_gridline"),
    )
}

private fun parseMark(element: JsonElement): Mark {
    val jsonObject = element.requireObject("mark")
    return Mark(row = jsonObject.int("row"), error = jsonObject.boolean("error"))
}

private fun parseCursor(element: JsonElement): Cursor {
    val jsonObject = element.requireObject("cursor")
    return Cursor(
        column = jsonObject.int("column"),
        row = jsonObject.int("row"),
        visible = jsonObject.boolean("visible"),
        shape = parseCursorShape(jsonObject.field("shape")),
        shape_explicit = jsonObject.boolean("shape_explicit"),
        blinking = jsonObject.boolean("blinking"),
    )
}

private fun parseSelection(element: JsonElement): Selection {
    val jsonObject = element.requireObject("selection")
    return Selection(
        anchor = parseCell(jsonObject.field("anchor")),
        end = parseCell(jsonObject.field("end")),
        block = jsonObject.boolean("block"),
    )
}

private fun parseCell(element: JsonElement): Cell {
    val jsonObject = element.requireObject("cell")
    return Cell(column = jsonObject.int("column"), row = jsonObject.int("row"))
}

private fun parseColor(element: JsonElement): Color {
    when (element) {
        is JsonPrimitive -> {
            return when (element.content) {
                "Default" -> Color.Default
                else -> error("Unknown color variant '${element.content}'")
            }
        }
        is JsonObject -> {
            val entries = element.entries.toList()
            if (entries.size != 1) error("Expected one color variant")
            val (variant, value) = entries.single()
            return when (variant) {
                "Default" -> Color.Default
                "Index16" -> Color.Index16(value.requireInt(variant))
                "Index256" -> Color.Index256(value.requireInt(variant))
                "Rgb" -> {
                    val rgb = value.requireObject(variant)
                    Color.Rgb(
                        red = rgb.int("red"),
                        green = rgb.int("green"),
                        blue = rgb.int("blue"),
                    )
                }

                else -> error("Unknown color variant '$variant'")
            }
        }
        else -> error("Expected a color value")
    }
}

private fun parseUnderlineStyle(element: JsonElement): UnderlineStyle {
    return when ((element as? JsonPrimitive)?.content) {
        "NoUnderline" -> UnderlineStyle.NoUnderline
        "SinglyUnderlined" -> UnderlineStyle.SinglyUnderlined
        "DoublyUnderlined" -> UnderlineStyle.DoublyUnderlined
        "CurlyUnderlined" -> UnderlineStyle.CurlyUnderlined
        "DottedUnderlined" -> UnderlineStyle.DottedUnderlined
        "DashedUnderlined" -> UnderlineStyle.DashedUnderlined
        else -> error("Unknown underline style")
    }
}

private fun parseCursorShape(element: JsonElement): CursorShape {
    return when ((element as? JsonPrimitive)?.content) {
        "Legacy" -> CursorShape.Legacy
        "VerticalBar" -> CursorShape.VerticalBar
        "Underscore" -> CursorShape.Underscore
        "EmptyBox" -> CursorShape.EmptyBox
        "FullBox" -> CursorShape.FullBox
        "DoubleUnderscore" -> CursorShape.DoubleUnderscore
        else -> error("Unknown cursor shape")
    }
}

private fun JsonElement.requireObject(name: String): JsonObject {
    return this as? JsonObject ?: error("Expected $name to be an object")
}

private fun JsonObject.field(name: String): JsonElement {
    return get(name) ?: error("Missing JSON field '$name'")
}

private fun JsonObject.int(name: String): Int {
    return field(name).requireInt(name)
}

private fun JsonObject.string(name: String): String {
    return field(name).requireString(name)
}

private fun JsonObject.boolean(name: String): Boolean {
    return field(name).requireBoolean(name)
}

private fun JsonObject.optionalString(name: String): String? {
    val value = field(name)
    return if (value is JsonNull) null else value.requireString(name)
}

private fun JsonObject.array(name: String): List<JsonElement> {
    return (field(name) as? JsonArray)?.toList() ?: error("Expected $name to be an array")
}

private fun JsonElement.requireInt(name: String): Int {
    val content = (this as? JsonPrimitive)?.content
    return content?.toIntOrNull() ?: error("Expected $name to be an integer")
}

private fun JsonElement.requireLong(name: String): Long {
    val content = (this as? JsonPrimitive)?.content
    return content?.toLongOrNull() ?: error("Expected $name to be an integer")
}

private fun JsonElement.requirePackedInt(name: String): Int {
    val content = (this as? JsonPrimitive)?.content
    val value = content?.toLongOrNull() ?: error("Expected $name to be an unsigned 32-bit integer")
    if (value !in 0..4294967295L) error("Expected $name to be an unsigned 32-bit integer")
    return value.toInt()
}

private fun JsonElement.requireString(name: String): String {
    val content = (this as? JsonPrimitive)?.content
    return content ?: error("Expected $name to be a string")
}

private fun JsonElement.requireBoolean(name: String): Boolean {
    val content = (this as? JsonPrimitive)?.content
    return when (content) {
        "true" -> true
        "false" -> false
        else -> error("Expected $name to be a boolean")
    }
}
