package winter.mobile

import com.github.sdgoij.winter.Cell
import com.github.sdgoij.winter.CellMetrics
import com.github.sdgoij.winter.GridDimensions
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class TouchInputAdapterTest {
    private val cell = CellMetrics(width = 10f, height = 20f)
    private val grid = GridDimensions(columns = 2, rows = 2)
    private val backend = FakeBackend()
    private val adapter = TouchInputAdapter(handle = 42L, cell = cell, grid = grid, backend = backend)

    @Test
    fun pressUsesHostSelectionWhenTheProgramDoesNotTakeMouse() {
        backend.mouseTaken = false

        val result = adapter.press(x = 5f, y = 5f)

        assertEquals(1, result)
        assertEquals(Cell(column = 0, row = 0), backend.lastPress)
        assertEquals(MouseEventKind.Press(MouseButton.Left), backend.lastMouse?.kind)
        assertEquals(true, backend.lastMouse?.buttons?.left)
    }

    @Test
    fun dragUsesHostSelectionWhenTheProgramDoesNotTakeMouse() {
        backend.mouseTaken = false

        val result = adapter.drag(x = 15f, y = 25f)

        assertEquals(0, result)
        assertEquals(Cell(column = 1, row = 1), backend.lastDrag)
        assertEquals(MouseEventKind.Move, backend.lastMouse?.kind)
    }

    @Test
    fun outsideDragScrollsWhenTheProgramDoesNotTakeWheel() {
        backend.mouseTaken = false

        val result = adapter.drag(x = 0f, y = -1f)

        assertEquals(0, result)
        assertEquals(-1, backend.lastOutside)
        assertNull(backend.lastMouse)
    }

    @Test
    fun outsideDragStillScrollsWhenProgramTracksMouse() {
        backend.mouseTaken = true

        val result = adapter.drag(x = 0f, y = -1f)

        assertEquals(0, result)
        assertEquals(-1, backend.lastOutside)
        assertNull(backend.lastMouse)
    }

    @Test
    fun releaseTracksMouseWithoutStartingHostSelection() {
        backend.mouseTaken = true

        val result = adapter.release(x = 15f, y = 25f)

        assertEquals(0, result)
        assertEquals(MouseEventKind.Release(MouseButton.Left), backend.lastMouse?.kind)
        assertEquals(false, backend.lastMouse?.buttons?.left)
        assertNull(backend.lastPress)
        assertNull(backend.lastDrag)
    }

    @Test
    fun mouseDtoUsesTheRustVariantShapes() {
        val event = MouseEvent(
            position = Cell(column = 3, row = 1),
            kind = MouseEventKind.Wheel(WheelAxis.Vertical),
            buttons = MouseButtons(left = true),
            modifiers = Modifiers(shift = true),
            delta = 120,
        )

        val json = Json.parseToJsonElement(event.toJson()) as JsonObject
        val kind = json["kind"] as JsonObject
        val wheel = kind["Wheel"] as JsonPrimitive
        val position = json["position"] as JsonObject
        val buttons = json["buttons"] as JsonObject
        val modifiers = json["modifiers"] as JsonObject

        assertEquals("Vertical", wheel.content)
        assertEquals("3", (position["column"] as JsonPrimitive).content)
        assertEquals("1", (position["row"] as JsonPrimitive).content)
        assertEquals("true", (buttons["left"] as JsonPrimitive).content)
        assertEquals("true", (modifiers["shift"] as JsonPrimitive).content)
        assertEquals("120", (json["delta"] as JsonPrimitive).content)
    }

    @Test
    fun dragScrollDtoPreservesScrollAndMaximum() {
        assertEquals(
            ScrollState(scroll = 2, max = 5),
            parseScrollState("""{"scroll":2,"max":5}"""),
        )
    }

    private class FakeBackend : TouchTerminalBackend {
        var mouseTaken = false
        var lastMouse: MouseEvent? = null
        var lastPress: Cell? = null
        var lastDrag: Cell? = null
        var lastOutside: Int? = null

        override fun press(handle: Long, cell: Cell): Int {
            lastPress = cell
            return 1
        }

        override fun drag(handle: Long, cell: Cell): Int {
            lastDrag = cell
            return 0
        }

        override fun dragScroll(handle: Long, outside: Int): String? {
            lastOutside = outside
            return """{"scroll":1,"max":4}"""
        }

        override fun mouse(handle: Long, event: MouseEvent): Boolean {
            lastMouse = event
            return mouseTaken
        }
    }
}
