package winter.mobile

import android.text.InputType
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.widget.TextView

interface TerminalInputBackend {
    fun input(handle: Long, text: String): Int
    fun dispatchKey(handle: Long, event: KeyEvent): Int
}

object TerminalNativeInputBackend : TerminalInputBackend {
    override fun input(handle: Long, text: String): Int = Terminal.input(handle, text)

    override fun dispatchKey(handle: Long, event: KeyEvent): Int = Terminal.dispatchKey(handle, event)
}

class SoftInputConnection(
    handle: Long,
    targetView: View,
    private val backend: TerminalInputBackend = TerminalNativeInputBackend,
) : BaseInputConnection(targetView, true) {
    private val handle = handle

    init {
        configureIme(targetView)
    }

    override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
        if (text == null) return false
        return backend.input(handle, text.toString()) == 0
    }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        if (afterLength > 0) return false
        for (i in 0 until beforeLength) {
            if (!sendKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_DEL))) return false
        }
        return true
    }

    override fun sendKeyEvent(event: KeyEvent?): Boolean {
        return event != null && backend.dispatchKey(handle, event) == 0
    }

    override fun performEditorAction(action: Int): Boolean {
        if (action == EditorInfo.IME_ACTION_NONE) return false
        return sendKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_ENTER))
    }

    private fun configureIme(targetView: View) {
        val textView = targetView as? TextView ?: return
        var inputType = textView.inputType
        inputType = inputType and InputType.TYPE_TEXT_FLAG_AUTO_CORRECT.inv()
        inputType = inputType and InputType.TYPE_TEXT_FLAG_AUTO_COMPLETE.inv()
        inputType = inputType or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        textView.inputType = inputType
    }
}
