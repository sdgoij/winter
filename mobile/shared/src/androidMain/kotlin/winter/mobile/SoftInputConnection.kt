package winter.mobile

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Color
import android.os.Build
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

/**
 * Mirrors the IME's composing region against the terminal, sending only the
 * changed suffix. The terminal has no editable buffer for the IME to edit, so
 * composing updates are forwarded as text and retractions as backspaces.
 */
internal class TerminalComposingInput(
    private val sendText: (String) -> Boolean,
    private val sendBackspaces: (Int) -> Boolean,
) {
    var composingText: String = ""
        private set

    fun seedSentPrefix(prefix: String) {
        if (composingText.isEmpty() && prefix.isNotEmpty()) composingText = prefix
    }

    fun setComposingText(text: String): Boolean = replaceComposing(text)

    fun commitText(text: String): Boolean {
        val ok = replaceComposing(text)
        composingText = ""
        return ok
    }

    fun finishComposingText() {
        composingText = ""
    }

    fun deleteBeforeChars(count: Int): Boolean {
        if (count <= 0) return true
        val backspaces = trimComposingSuffixChars(count)
        return backspaces == 0 || sendBackspaces(backspaces)
    }

    fun deleteBeforeCodePoints(count: Int): Boolean {
        if (count <= 0) return true
        val backspaces = trimComposingSuffixCodePoints(count)
        return backspaces == 0 || sendBackspaces(backspaces)
    }

    fun reset() {
        composingText = ""
    }

    private fun replaceComposing(text: String): Boolean {
        val old = composingText
        val common = commonCodePointPrefix(old, text)
        val removed = old.codePointCount(common, old.length)
        val added = text.substring(common)
        if (removed > 0 && !sendBackspaces(removed)) return false
        if (added.isNotEmpty() && !sendText(added)) return false
        composingText = text
        return true
    }

    private fun trimComposingSuffixChars(count: Int): Int {
        if (composingText.isEmpty()) return count
        val taken = count.coerceAtMost(composingText.length)
        val start = composingText.length - taken
        val codePoints = composingText.codePointCount(start, composingText.length)
        composingText = composingText.substring(0, start)
        return codePoints + (count - taken)
    }

    private fun trimComposingSuffixCodePoints(count: Int): Int {
        if (composingText.isEmpty()) return count
        val total = composingText.codePointCount(0, composingText.length)
        val taken = count.coerceAtMost(total)
        val start = composingText.offsetByCodePoints(composingText.length, -taken)
        composingText = composingText.substring(0, start)
        return taken + (count - total).coerceAtLeast(0)
    }
}

private fun commonCodePointPrefix(left: String, right: String): Int {
    var index = 0
    while (index < left.length && index < right.length) {
        val leftCodePoint = left.codePointAt(index)
        val rightCodePoint = right.codePointAt(index)
        if (leftCodePoint != rightCodePoint) break
        index += Character.charCount(leftCodePoint)
    }
    return index
}

class SoftInputConnection(
    handle: Long,
    targetView: View,
    private val backend: TerminalInputBackend = TerminalNativeInputBackend,
) : BaseInputConnection(targetView, true) {
    private val handle = handle
    private var pendingPrintableText: String? = null
    private val composing = TerminalComposingInput(
        sendText = { text -> backend.input(handle, text) == 0 },
        sendBackspaces = { count -> sendBackspace(count) },
    )

    override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
        if (text == null) return false
        val value = text.toString()
        val pending = pendingPrintableText
        pendingPrintableText = null
        if (pending != null) {
            if (value == pending) {
                composing.reset()
                return true
            }
            if (value.startsWith(pending)) composing.seedSentPrefix(pending)
        }
        return composing.commitText(value)
    }

    override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean {
        val value = text?.toString() ?: ""
        val pending = pendingPrintableText
        pendingPrintableText = null
        if (pending != null && value.startsWith(pending)) composing.seedSentPrefix(pending)
        return composing.setComposingText(value)
    }

    override fun finishComposingText(): Boolean {
        composing.finishComposingText()
        return true
    }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        if (afterLength > 0) return false
        pendingPrintableText = null
        return composing.deleteBeforeChars(beforeLength)
    }

    override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean {
        if (afterLength > 0) return false
        pendingPrintableText = null
        return composing.deleteBeforeCodePoints(beforeLength)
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

    override fun closeConnection() {
        composing.reset()
        pendingPrintableText = null
        super.closeConnection()
    }

    private fun sendBackspace(count: Int): Boolean {
        repeat(count) {
            if (backend.dispatchKey(handle, KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_DEL)) != 0) {
                return false
            }
        }
        return true
    }
}

private fun configureIme(targetView: View) {
    val textView = targetView as? TextView ?: return
    var inputType = textView.inputType
    inputType = inputType and InputType.TYPE_TEXT_FLAG_AUTO_CORRECT.inv()
    inputType = inputType and InputType.TYPE_TEXT_FLAG_AUTO_COMPLETE.inv()
    inputType = inputType or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
    textView.inputType = inputType
}

@SuppressLint("ViewConstructor")
class TerminalInputView(
    context: Context,
    private val session: TerminalSession,
) : TextView(context) {
    init {
        inputType = InputType.TYPE_CLASS_TEXT
        isFocusable = true
        isFocusableInTouchMode = true
        isClickable = false
        setBackgroundColor(Color.TRANSPARENT)
        configureIme(this)
    }

    override fun onCheckIsTextEditor(): Boolean = true

    override fun performClick(): Boolean {
        super.performClick()
        requestFocus()
        return true
    }

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        outAttrs.inputType = inputType
        outAttrs.imeOptions = EditorInfo.IME_ACTION_DONE
        outAttrs.initialSelStart = 0
        outAttrs.initialSelEnd = 0
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            outAttrs.setInitialSurroundingText("")
        }
        return session.softInputConnection(this)
    }
}
