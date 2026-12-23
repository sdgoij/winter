package winter.mobile

import android.view.KeyEvent
import androidx.lifecycle.ViewModelStore
import com.github.sdgoij.winter.Cell
import com.github.sdgoij.winter.TerminalSessionViewModel
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertSame
import kotlin.test.assertTrue

class TerminalSessionViewModelTest {
    @Test
    fun viewModelStoreRetainsTheSameSessionAndController() {
        val backend = FakeBackend()
        val viewModel = TerminalSessionViewModel(backend)
        val store = ViewModelStore()
        store.put("terminal", viewModel)

        val session = viewModel.getOrCreateSession("host-program", 80, 24)
        val retained = store.get("terminal") as TerminalSessionViewModel
        val retainedSession = retained.getOrCreateSession("other-program", 40, 12)

        assertSame(viewModel, retained)
        assertSame(session, retainedSession)
        assertSame(session.controller, retainedSession.controller)
        assertEquals("host-program", backend.program)
        assertEquals(80, backend.columns)
        assertEquals(24, backend.rows)
        assertEquals(emptyList<Long>(), backend.closedHandles)
    }

    @Test
    fun clearedViewModelDisposesTheSessionOnce() {
        val backend = FakeBackend()
        val viewModel = TerminalSessionViewModel(backend)
        val store = ViewModelStore()
        store.put("terminal", viewModel)
        val session = viewModel.getOrCreateSession("host-program", 80, 24)

        store.clear()
        session.dispose()
        session.dispose()

        assertTrue(session.lifecycleHolder.isDisposed)
        assertEquals(listOf(42L), backend.closedHandles)
    }

    @Test
    fun explicitDisposeClosesTheSessionOnce() {
        val backend = FakeBackend()
        val viewModel = TerminalSessionViewModel(backend)
        val session = viewModel.getOrCreateSession("host-program", 80, 24)

        viewModel.dispose()
        viewModel.dispose()

        assertTrue(session.lifecycleHolder.isDisposed)
        assertEquals(listOf(42L), backend.closedHandles)
    }

    private class FakeBackend : TerminalSessionBackend {
        var program: String? = null
        var columns: Int? = null
        var rows: Int? = null
        val closedHandles = mutableListOf<Long>()

        override fun createPty(program: String, columns: Int, rows: Int): Long {
            this.program = program
            this.columns = columns
            this.rows = rows
            return 42L
        }

        override fun snapshot(handle: Long): String? = null

        override fun colorTable(handle: Long): String? = null

        override fun events(handle: Long): String? = null

        override fun resize(handle: Long, columns: Int, rows: Int): Int = 0

        override fun input(handle: Long, text: String): Int = 0

        override fun dispatchKey(handle: Long, event: KeyEvent): Int = 0

        override fun press(handle: Long, cell: Cell): Int = 0

        override fun drag(handle: Long, cell: Cell): Int = 0

        override fun dragScroll(handle: Long, outside: Int): String? = null

        override fun mouse(handle: Long, event: MouseEvent): Boolean = false

        override fun close(handle: Long): String? {
            closedHandles += handle
            return null
        }
    }
}
