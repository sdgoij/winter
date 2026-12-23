package winter.mobile

import android.content.Context
import android.graphics.Color
import android.text.InputType
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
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
    private var pendingPrintableText: String? = null

    init {
        configureIme(targetView)
    }

    override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
        if (text == null) return false
        val value = text.toString()
        val pending = pendingPrintableText
        pendingPrintableText = null
        if (pending != null && value == pending) return true
        return backend.input(handle, value) == 0
    }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        if (afterLength > 0) return false
        for (i in 0 until beforeLength) {
            if (!sendKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_DEL))) return false
        }
        return true
    }

    override fun sendKeyEvent(event: KeyEvent?): Boolean {
        if (event == null) return false
        val handled = backend.dispatchKey(handle, event) == 0
        if (handled && event.action == KeyEvent.ACTION_DOWN) {
            pendingPrintableText = printableText(event)
        } else if (handled && event.action != KeyEvent.ACTION_UP) {
            pendingPrintableText = null
        }
        return handled
    }

    private fun printableText(event: KeyEvent): String? {
        if (event.isCtrlPressed || event.isAltPressed || event.isMetaPressed) return null
        if (event.keyCode == KeyEvent.KEYCODE_SPACE) return " "
        if (event.unicodeChar > 0) return String(Character.toChars(event.unicodeChar))
        return null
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

class TerminalInputView(
    context: Context,
    session: TerminalSession,
) : TextView(context) {
    private val connection: SoftInputConnection

    init {
        inputType = InputType.TYPE_CLASS_TEXT
        isFocusable = true
        isFocusableInTouchMode = true
        isClickable = false
        setBackgroundColor(Color.TRANSPARENT)
        connection = session.softInputConnection(this)
    }

    override fun onCheckIsTextEditor(): Boolean = true

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        outAttrs.inputType = inputType
        outAttrs.imeOptions = EditorInfo.IME_ACTION_DONE
        outAttrs.initialSelStart = 0
        outAttrs.initialSelEnd = 0
        outAttrs.setInitialSurroundingText("")
        return connection
    }
}
