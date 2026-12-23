package winter.mobile

import android.view.KeyEvent
import android.view.View
import com.github.sdgoij.winter.Cell
import com.github.sdgoij.winter.CellMetrics
import com.github.sdgoij.winter.GridDimensions
import com.github.sdgoij.winter.TerminalController
import com.github.sdgoij.winter.parseColorTable
import com.github.sdgoij.winter.parseSnapshot
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

sealed class TerminalEvent {
    object Bell : TerminalEvent()
    data class Notification(val title: String, val body: String) : TerminalEvent()
    data class TitleChanged(val title: String) : TerminalEvent()
    data class WorkingDirectoryChanged(val directory: String?) : TerminalEvent()
    data class CursorBlinkingChanged(val blinking: Boolean) : TerminalEvent()
    data class ClipboardStore(val text: String) : TerminalEvent()
    object SelectionsChanged : TerminalEvent()
    data class Exited(val code: Int?) : TerminalEvent()
}

interface TerminalSessionBackend :
    TerminalInputBackend,
    TouchTerminalBackend,
    TerminalLifecycleBackend {
    fun createPty(program: String, columns: Int, rows: Int): Long
    fun snapshot(handle: Long): String?
    fun colorTable(handle: Long): String?
    fun events(handle: Long): String?
    fun resize(handle: Long, columns: Int, rows: Int): Int
}

object TerminalNativeSessionBackend : TerminalSessionBackend {
    override fun createPty(program: String, columns: Int, rows: Int): Long =
        Terminal.create_pty(program, columns, rows)

    override fun snapshot(handle: Long): String? = Terminal.snapshot(handle)

    override fun colorTable(handle: Long): String? = Terminal.color_table(handle)

    override fun events(handle: Long): String? = Terminal.events(handle)

    override fun resize(handle: Long, columns: Int, rows: Int): Int =
        Terminal.resize(handle, columns, rows)

    override fun input(handle: Long, text: String): Int = Terminal.input(handle, text)

    override fun dispatchKey(handle: Long, event: KeyEvent): Int = Terminal.dispatchKey(handle, event)

    override fun press(handle: Long, cell: Cell): Int = Terminal.press(handle, cell.column, cell.row)

    override fun drag(handle: Long, cell: Cell): Int = Terminal.drag(handle, cell.column, cell.row)

    override fun dragScroll(handle: Long, outside: Int): String? =
        Terminal.drag_scroll(handle, outside)

    override fun mouse(handle: Long, event: MouseEvent): Boolean =
        Terminal.mouse(handle, event.toJson())

    override fun close(handle: Long): String? = Terminal.close(handle)
}

class TerminalSession(
    program: String,
    var grid: GridDimensions,
    private val backend: TerminalSessionBackend = TerminalNativeSessionBackend,
    private val onEvent: (TerminalEvent) -> Unit = {},
) {
    val handle: Long
    val controller: TerminalController
    val lifecycleHolder: TerminalLifecycleHolder

    init {
        require(grid.columns > 0 && grid.rows > 0)
        handle = backend.createPty(program, grid.columns, grid.rows)
        if (handle == 0L) error("Terminal PTY creation failed")

        val initialSnapshot = backend.snapshot(handle)?.let { parseSnapshot(it) }
        val initialColorTable = backend.colorTable(handle)?.let { parseColorTable(it) }
        controller = TerminalController(initialSnapshot, initialColorTable)
        controller.resize(grid.columns, grid.rows)
        controller.onResize = { columns, rows ->
            val result = backend.resize(handle, columns, rows)
            if (result != 0) error("Terminal resize failed with code $result")
            grid = GridDimensions(columns, rows)
            refresh()
        }
        lifecycleHolder = TerminalLifecycleHolder(handle, controller, backend)
        backend.events(handle)?.let { processEvents(it) }
    }

    constructor(
        program: String,
        columns: Int,
        rows: Int,
        backend: TerminalSessionBackend = TerminalNativeSessionBackend,
        onEvent: (TerminalEvent) -> Unit = {},
    ) : this(program, GridDimensions(columns, rows), backend, onEvent)

    fun resize(columns: Int, rows: Int) {
        controller.resize(columns, rows)
    }

    fun dispatchKey(event: KeyEvent): Boolean =
        backend.dispatchKey(handle, event) == 0

    fun refresh() {
        refreshState()
        backend.events(handle)?.let { processEvents(it) }
    }

    fun softInputConnection(targetView: View): SoftInputConnection =
        SoftInputConnection(handle, targetView, backend)

    fun touchInputAdapter(
        cell: CellMetrics,
        grid: GridDimensions = this.grid,
    ): TouchInputAdapter = TouchInputAdapter(handle, cell, grid, backend)

    fun dispose() {
        lifecycleHolder.dispose()
    }

    private fun processEvents(json: String) {
        parseTerminalEvents(json).forEach { event ->
            onEvent(event)
            if (event is TerminalEvent.SelectionsChanged) refreshState()
            if (event is TerminalEvent.Exited) dispose()
        }
    }

    private fun refreshState() {
        backend.snapshot(handle)?.let { controller.updateSnapshot(parseSnapshot(it)) }
        backend.colorTable(handle)?.let { controller.updateColorTable(parseColorTable(it)) }
    }
}

private fun parseTerminalEvents(json: String): List<TerminalEvent> {
    val events = Json.parseToJsonElement(json) as? JsonArray
        ?: error("Expected terminal events to be an array")
    return events.map { parseTerminalEvent(it) }
}

private fun parseTerminalEvent(element: JsonElement): TerminalEvent {
    when (element) {
        is JsonPrimitive -> {
            return when (element.content) {
                "Bell" -> TerminalEvent.Bell
                "SelectionsChanged" -> TerminalEvent.SelectionsChanged
                else -> error("Unknown terminal event '${element.content}'")
            }
        }

        is JsonObject -> {
            val entries = element.entries.toList()
            if (entries.size != 1) error("Expected one terminal event variant")
            val (variant, value) = entries.single()
            return when (variant) {
                "Notification" -> {
                    val notification = value.requireObject("Notification")
                    TerminalEvent.Notification(
                        title = notification.field("title").requiredString("title"),
                        body = notification.field("body").requiredString("body"),
                    )
                }

                "TitleChanged" -> TerminalEvent.TitleChanged(value.requiredString("TitleChanged"))
                "WorkingDirectoryChanged" -> TerminalEvent.WorkingDirectoryChanged(
                    if (value is JsonNull) null else value.requiredString("WorkingDirectoryChanged"),
                )

                "CursorBlinkingChanged" -> TerminalEvent.CursorBlinkingChanged(
                    value.requiredBoolean("CursorBlinkingChanged"),
                )

                "ClipboardStore" -> TerminalEvent.ClipboardStore(
                    value.requiredString("ClipboardStore"),
                )

                "Exited" -> {
                    val exited = value.requireObject("Exited")
                    val code = exited.field("code")
                    TerminalEvent.Exited(
                        if (code is JsonNull) null else code.requiredInt("code"),
                    )
                }

                else -> error("Unknown terminal event '$variant'")
            }
        }

        else -> error("Expected a terminal event")
    }
}

private fun JsonElement.requireObject(name: String): JsonObject =
    this as? JsonObject ?: error("Expected $name to be an object")

private fun JsonObject.field(name: String): JsonElement =
    get(name) ?: error("Missing JSON field '$name'")

private fun JsonElement.requiredString(name: String): String =
    (this as? JsonPrimitive)?.content ?: error("Expected '$name' to be a string")

private fun JsonElement.requiredBoolean(name: String): Boolean =
    when ((this as? JsonPrimitive)?.content) {
        "true" -> true
        "false" -> false
        else -> error("Expected '$name' to be a boolean")
    }

private fun JsonElement.requiredInt(name: String): Int =
    (this as? JsonPrimitive)?.content?.toIntOrNull() ?: error("Expected '$name' to be an integer")
