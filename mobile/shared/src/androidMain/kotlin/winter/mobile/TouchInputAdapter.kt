package winter.mobile

import com.github.sdgoij.winter.Cell
import com.github.sdgoij.winter.CellMetrics
import com.github.sdgoij.winter.GridDimensions
import com.github.sdgoij.winter.TerminalTouchInput
import com.github.sdgoij.winter.mapTouchToCell
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

enum class MouseButton {
    Left,
    Middle,
    Right,
}

enum class WheelAxis {
    Vertical,
    Horizontal,
}

sealed class MouseEventKind {
    object Move : MouseEventKind()
    data class Press(val button: MouseButton) : MouseEventKind()
    data class Release(val button: MouseButton) : MouseEventKind()
    data class DoubleClick(val button: MouseButton) : MouseEventKind()
    data class Wheel(val axis: WheelAxis) : MouseEventKind()
}

data class MouseButtons(
    val left: Boolean = false,
    val middle: Boolean = false,
    val right: Boolean = false,
)

data class Modifiers(
    val shift: Boolean = false,
    val ctrl: Boolean = false,
    val alt: Boolean = false,
    val command: Boolean = false,
)

data class MouseEvent(
    val position: Cell,
    val kind: MouseEventKind,
    val buttons: MouseButtons = MouseButtons(),
    val modifiers: Modifiers = Modifiers(),
    val delta: Int = 0,
)

data class ScrollState(
    val scroll: Int,
    val max: Int,
)

fun MouseEvent.toJson(): String {
    val kindJson = when (kind) {
        MouseEventKind.Move -> JsonPrimitive("Move")
        is MouseEventKind.Press -> JsonObject(mapOf("Press" to JsonPrimitive(kind.button.name)))
        is MouseEventKind.Release -> JsonObject(mapOf("Release" to JsonPrimitive(kind.button.name)))
        is MouseEventKind.DoubleClick -> JsonObject(mapOf("DoubleClick" to JsonPrimitive(kind.button.name)))
        is MouseEventKind.Wheel -> JsonObject(mapOf("Wheel" to JsonPrimitive(kind.axis.name)))
    }
    return JsonObject(
        mapOf(
            "position" to JsonObject(
                mapOf(
                    "column" to JsonPrimitive(position.column),
                    "row" to JsonPrimitive(position.row),
                ),
            ),
            "kind" to kindJson,
            "buttons" to JsonObject(
                mapOf(
                    "left" to JsonPrimitive(buttons.left),
                    "middle" to JsonPrimitive(buttons.middle),
                    "right" to JsonPrimitive(buttons.right),
                ),
            ),
            "modifiers" to JsonObject(
                mapOf(
                    "shift" to JsonPrimitive(modifiers.shift),
                    "ctrl" to JsonPrimitive(modifiers.ctrl),
                    "alt" to JsonPrimitive(modifiers.alt),
                    "command" to JsonPrimitive(modifiers.command),
                ),
            ),
            "delta" to JsonPrimitive(delta),
        ),
    ).toString()
}

fun parseScrollState(json: String): ScrollState {
    val jsonObject = Json.parseToJsonElement(json) as? JsonObject ?: error("Expected scroll state to be an object")
    return ScrollState(
        scroll = jsonInt(jsonObject, "scroll"),
        max = jsonInt(jsonObject, "max"),
    )
}

private fun jsonInt(jsonObject: JsonObject, field: String): Int {
    return (jsonObject[field] as? JsonPrimitive)?.content?.toIntOrNull()
        ?: error("Expected '$field' to be an integer")
}

interface TouchTerminalBackend {
    fun press(handle: Long, cell: Cell): Int
    fun drag(handle: Long, cell: Cell): Int
    fun dragScroll(handle: Long, outside: Int): String?
    fun mouse(handle: Long, event: MouseEvent): Boolean
}

object TerminalTouchBackend : TouchTerminalBackend {
    override fun press(handle: Long, cell: Cell): Int = Terminal.press(handle, cell.column, cell.row)

    override fun drag(handle: Long, cell: Cell): Int = Terminal.drag(handle, cell.column, cell.row)

    override fun dragScroll(handle: Long, outside: Int): String? = Terminal.drag_scroll(handle, outside)

    override fun mouse(handle: Long, event: MouseEvent): Boolean = Terminal.mouse(handle, event.toJson())
}

class TouchInputAdapter(
    private val handle: Long,
    private val cell: CellMetrics,
    private val grid: GridDimensions,
    private val backend: TouchTerminalBackend = TerminalTouchBackend,
) : TerminalTouchInput {
    override fun press(x: Float, y: Float): Int {
        val mapping = mapTouchToCell(x, y, cell, grid)
        val target = mapping.cell ?: return -1
        val event = MouseEvent(
            position = target,
            kind = MouseEventKind.Press(MouseButton.Left),
            buttons = MouseButtons(left = true),
        )
        if (backend.mouse(handle, event)) return 0
        return backend.press(handle, target)
    }

    override fun drag(x: Float, y: Float): Int {
        val mapping = mapTouchToCell(x, y, cell, grid)
        if (mapping.verticalDragSign != 0) {
            backend.dragScroll(handle, mapping.verticalDragSign)
            return 0
        }

        val target = mapping.cell ?: return -1
        val event = MouseEvent(
            position = target,
            kind = MouseEventKind.Move,
            buttons = MouseButtons(left = true),
        )
        if (backend.mouse(handle, event)) return 0
        return backend.drag(handle, target)
    }

    override fun release(x: Float, y: Float): Int {
        val mapping = mapTouchToCell(x, y, cell, grid)
        val target = mapping.cell ?: return -1
        val event = MouseEvent(
            position = target,
            kind = MouseEventKind.Release(MouseButton.Left),
        )
        backend.mouse(handle, event)
        return 0
    }
}
