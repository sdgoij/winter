package winter.mobile

import android.view.KeyEvent
import com.github.sdgoij.winter.Cell
import com.github.sdgoij.winter.CellMetrics
import com.github.sdgoij.winter.GridDimensions
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertSame
import kotlin.test.assertTrue

class TerminalSessionTest {
    @Test
    fun initializesPtyControllerAndLifecycleWithTheSuppliedGrid() {
        val backend = FakeBackend()
        val session = TerminalSession(
            program = "sh",
            grid = GridDimensions(columns = 80, rows = 24),
            backend = backend,
        )

        assertEquals(42L, session.handle)
        assertEquals("sh", backend.program)
        assertEquals(80, backend.columns)
        assertEquals(24, backend.rows)
        assertEquals(80, session.controller.state.value.columns)
        assertEquals(24, session.controller.state.value.rows)
        assertEquals(8, session.controller.state.value.snapshot?.width)
        assertEquals(1, session.controller.state.value.colorTable?.entries?.size)
        assertSame(session.controller, session.lifecycleHolder.controller)
        assertEquals(42L, session.lifecycleHolder.handle)
        assertEquals(1, backend.eventCalls)
    }

    @Test
    fun terminalEventsAreDispatchedInTheNativeJsonShape() {
        val backend = FakeBackend()
        val events = mutableListOf<TerminalEvent>()
        backend.eventsJson = """
            [
              "Bell",
              {"Notification":{"title":"title","body":"body"}},
              {"TitleChanged":"winter"},
              {"WorkingDirectoryChanged":null},
              {"CursorBlinkingChanged":true},
              {"ClipboardStore":"clip"},
              "SelectionsChanged"
            ]
        """

        val session = TerminalSession(
            program = "sh",
            columns = 80,
            rows = 24,
            backend = backend,
            onEvent = { events += it },
        )

        assertEquals(
            listOf(
                TerminalEvent.Bell,
                TerminalEvent.Notification(title = "title", body = "body"),
                TerminalEvent.TitleChanged(title = "winter"),
                TerminalEvent.WorkingDirectoryChanged(directory = null),
                TerminalEvent.CursorBlinkingChanged(blinking = true),
                TerminalEvent.ClipboardStore(text = "clip"),
                TerminalEvent.SelectionsChanged,
            ),
            events,
        )
    }

    @Test
    fun exitEventClosesTheSession() {
        val backend = FakeBackend()
        backend.eventsJson = """[{"Exited":{"code":7}}]"""

        val session = TerminalSession("sh", 80, 24, backend)

        assertTrue(session.lifecycleHolder.isDisposed)
        assertEquals(listOf(42L), backend.closedHandles)
    }

    @Test
    fun resizeDelegatesToTheBackendAndRefreshesState() {
        val backend = FakeBackend()
        val session = TerminalSession("sh", GridDimensions(columns = 80, rows = 24), backend)

        session.resize(columns = 100, rows = 40)

        assertEquals(listOf(Triple(42L, 100, 40)), backend.resizes)
        assertEquals(100, session.controller.state.value.columns)
        assertEquals(40, session.controller.state.value.rows)
        assertEquals(GridDimensions(columns = 100, rows = 40), session.grid)
        assertEquals(2, backend.eventCalls)
    }

    @Test
    fun resizeFailureIsReportedWithoutRefreshingEvents() {
        val backend = FakeBackend()
        backend.resizeResult = -1
        val session = TerminalSession("sh", 80, 24, backend)

        assertFailsWith<IllegalStateException> {
            session.resize(columns = 100, rows = 40)
        }
        assertEquals(1, backend.eventCalls)
    }

    @Test
    fun ptyCreationFailureIsReported() {
        val backend = FakeBackend()
        backend.createResult = 0L

        assertFailsWith<IllegalStateException> {
            TerminalSession("sh", 80, 24, backend)
        }
    }

    @Test
    fun touchAndLifecycleComponentsShareTheSessionHandle() {
        val backend = FakeBackend()
        val session = TerminalSession("sh", 80, 24, backend)
        val adapter = session.touchInputAdapter(CellMetrics(width = 10f, height = 20f))

        adapter.press(x = 5f, y = 5f)
        session.dispose()
        session.dispose()

        assertEquals(42L, backend.touchHandle)
        assertEquals(listOf(42L), backend.closedHandles)
    }

    private fun snapshotJson(width: Int): String =
        """
        {
          "width": $width,
          "height": 1,
          "top": 0,
          "document_height": 1,
          "rows": [],
          "marks": [],
          "cursor": {
            "column": 0,
            "row": 0,
            "visible": false,
            "shape": "Legacy",
            "shape_explicit": false,
            "blinking": false
          },
          "focused": false,
          "selection": null,
          "selected_text": null
        }
        """

    private fun colorTableJson(): String =
        """
        {
          "entries": [null],
          "aliases": {
            "default_foreground": 0,
            "default_background": 0,
            "frame_foreground": 0,
            "frame_background": 0
          }
        }
        """

    private inner class FakeBackend : TerminalSessionBackend {
        var program: String? = null
        var createResult: Long = 42L
        var columns: Int? = null
        var rows: Int? = null
        var snapshotJson: String? = snapshotJson(width = 8)
        var colorTableJson: String? = colorTableJson()
        var eventsJson: String? = null
        var eventCalls = 0
        var resizeResult = 0
        var touchHandle: Long? = null
        val resizes = mutableListOf<Triple<Long, Int, Int>>()
        val closedHandles = mutableListOf<Long>()

        override fun createPty(program: String, columns: Int, rows: Int): Long {
            this.program = program
            this.columns = columns
            this.rows = rows
            return createResult
        }

        override fun snapshot(handle: Long): String? = snapshotJson

        override fun colorTable(handle: Long): String? = colorTableJson

        override fun events(handle: Long): String? {
            eventCalls += 1
            return eventsJson
        }

        override fun resize(handle: Long, columns: Int, rows: Int): Int {
            resizes += Triple(handle, columns, rows)
            return resizeResult
        }

        override fun input(handle: Long, text: String): Int = 0

        override fun dispatchKey(handle: Long, event: KeyEvent): Int = 0

        override fun press(handle: Long, cell: Cell): Int {
            touchHandle = handle
            return 0
        }

        override fun drag(handle: Long, cell: Cell): Int = 0

        override fun dragScroll(handle: Long, outside: Int): String? = null

        override fun mouse(handle: Long, event: MouseEvent): Boolean = false

        override fun close(handle: Long): String? {
            closedHandles += handle
            return null
        }
    }
}
