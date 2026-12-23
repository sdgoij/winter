package winter.mobile

import androidx.lifecycle.ViewModelStore
import com.github.sdgoij.winter.TerminalController
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertSame
import kotlin.test.assertTrue

class TerminalLifecycleHolderTest {
    @Test
    fun viewModelStoreRetainsTheSameTerminalAndController() {
        val backend = FakeBackend()
        val controller = TerminalController()
        val holder = TerminalLifecycleHolder(handle = 42L, controller = controller, backend = backend)
        val store = ViewModelStore()

        store.put("terminal", holder)
        val retained = store.get("terminal")

        assertSame(holder, retained)
        assertSame(controller, holder.controller)
        assertEquals(42L, holder.handle)
        assertEquals(emptyList<Long>(), backend.closedHandles)
    }

    @Test
    fun clearedViewModelClosesTheTerminalOnce() {
        val backend = FakeBackend()
        val holder = TerminalLifecycleHolder(
            handle = 42L,
            controller = TerminalController(),
            backend = backend,
        )
        val store = ViewModelStore()
        store.put("terminal", holder)

        store.clear()
        holder.dispose()
        holder.dispose()

        assertTrue(holder.isDisposed)
        assertEquals(listOf(42L), backend.closedHandles)
    }

    @Test
    fun nativeBackendDeclaresTheRustCloseSignature() {
        val close = Terminal::class.java.getMethod("close", java.lang.Long.TYPE)
        val backendClose = TerminalNativeLifecycleBackend::class.java.getMethod("close", java.lang.Long.TYPE)

        assertEquals(String::class.java, close.returnType)
        assertEquals(String::class.java, backendClose.returnType)
    }

    private class FakeBackend : TerminalLifecycleBackend {
        val closedHandles = mutableListOf<Long>()

        override fun close(handle: Long): String? {
            closedHandles += handle
            return null
        }
    }
}
