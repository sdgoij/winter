package winter.mobile

import androidx.lifecycle.ViewModel
import com.github.sdgoij.winter.TerminalController

interface TerminalLifecycleBackend {
    fun close(handle: Long): String?
}

object TerminalNativeLifecycleBackend : TerminalLifecycleBackend {
    override fun close(handle: Long): String? = Terminal.close(handle)
}

class TerminalLifecycleHolder(
    val handle: Long,
    val controller: TerminalController,
    private val backend: TerminalLifecycleBackend = TerminalNativeLifecycleBackend,
) : ViewModel() {
    private var disposed = false

    val isDisposed: Boolean
        get() = disposed

    fun dispose() {
        if (disposed) return
        disposed = true
        backend.close(handle)
    }

    override fun onCleared() {
        dispose()
        super.onCleared()
    }
}
