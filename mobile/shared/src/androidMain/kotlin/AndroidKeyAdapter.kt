package com.github.sdgoij.winter

import android.view.KeyEvent
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

fun androidKeyEventJson(event: KeyEvent): String = androidKeyEventJson(
    keyCode = event.keyCode,
    action = event.action,
    unicodeChar = event.unicodeChar,
    shift = event.isShiftPressed,
    ctrl = event.isCtrlPressed,
    alt = event.isAltPressed,
    command = event.isMetaPressed,
    repeatCount = event.repeatCount,
)

fun androidKeyEventJson(
    keyCode: Int,
    action: Int,
    unicodeChar: Int,
    shift: Boolean,
    ctrl: Boolean,
    alt: Boolean,
    command: Boolean,
    repeatCount: Int,
): String {
    val isSpace = keyCode == KeyEvent.KEYCODE_SPACE
    val codepoint = if (isSpace) ' '.code else unicodeChar
    val key = specialKeyJson(keyCode) ?: if (codepoint > 0) {
        JsonObject(mapOf("Char" to JsonPrimitive(unicodeString(codepoint))))
    } else {
        JsonPrimitive("Unidentified")
    }
    val pressed = action == KeyEvent.ACTION_DOWN
    val modifiers = JsonObject(
        mapOf(
            "shift" to JsonPrimitive(shift),
            "ctrl" to JsonPrimitive(ctrl),
            "alt" to JsonPrimitive(alt),
            "command" to JsonPrimitive(command),
        ),
    )
    val codepointJson = if (codepoint > 0 && (key is JsonObject || isSpace)) {
        JsonPrimitive(unicodeString(codepoint))
    } else {
        JsonNull
    }

    return JsonObject(
        mapOf(
            "key" to key,
            "pressed" to JsonPrimitive(pressed),
            "repeat" to JsonPrimitive(pressed && repeatCount > 1),
            "modifiers" to modifiers,
            "virtual_key" to JsonPrimitive(0),
            "scan_code" to JsonPrimitive(0),
            "repeat_count" to JsonPrimitive(maxOf(repeatCount, 1)),
            "codepoint" to codepointJson,
        ),
    ).toString()
}

internal fun isTerminalKey(keyCode: Int, unicodeChar: Int): Boolean =
    keyCode != KeyEvent.KEYCODE_BACK &&
        (specialKeyJson(keyCode) != null || unicodeChar > 0)

private fun specialKeyJson(keyCode: Int): JsonElement? {
    val name = when (keyCode) {
        KeyEvent.KEYCODE_ESCAPE -> "Escape"
        KeyEvent.KEYCODE_DEL -> "Backspace"
        KeyEvent.KEYCODE_TAB -> "Tab"
        KeyEvent.KEYCODE_ENTER -> "Enter"
        KeyEvent.KEYCODE_SPACE -> "Space"
        KeyEvent.KEYCODE_DPAD_LEFT -> "Left"
        KeyEvent.KEYCODE_DPAD_RIGHT -> "Right"
        KeyEvent.KEYCODE_DPAD_UP -> "Up"
        KeyEvent.KEYCODE_DPAD_DOWN -> "Down"
        KeyEvent.KEYCODE_MOVE_HOME -> "Home"
        KeyEvent.KEYCODE_MOVE_END -> "End"
        KeyEvent.KEYCODE_INSERT -> "Insert"
        KeyEvent.KEYCODE_SHIFT_LEFT -> "LeftShift"
        KeyEvent.KEYCODE_SHIFT_RIGHT -> "RightShift"
        KeyEvent.KEYCODE_CTRL_LEFT -> "LeftControl"
        KeyEvent.KEYCODE_CTRL_RIGHT -> "RightControl"
        KeyEvent.KEYCODE_ALT_LEFT -> "LeftAlt"
        KeyEvent.KEYCODE_ALT_RIGHT -> "RightAlt"
        KeyEvent.KEYCODE_META_LEFT -> "LeftSuper"
        KeyEvent.KEYCODE_META_RIGHT -> "RightSuper"
        KeyEvent.KEYCODE_CAPS_LOCK -> "CapsLock"
        KeyEvent.KEYCODE_NUM_LOCK -> "NumLock"
        KeyEvent.KEYCODE_SCROLL_LOCK -> "ScrollLock"
        KeyEvent.KEYCODE_NUMPAD_ENTER -> "NumpadEnter"
        KeyEvent.KEYCODE_NUMPAD_ADD -> "NumpadAdd"
        KeyEvent.KEYCODE_NUMPAD_SUBTRACT -> "NumpadSubtract"
        KeyEvent.KEYCODE_NUMPAD_MULTIPLY -> "NumpadMultiply"
        KeyEvent.KEYCODE_NUMPAD_DIVIDE -> "NumpadDivide"
        KeyEvent.KEYCODE_VOLUME_UP -> "VolumeUp"
        KeyEvent.KEYCODE_VOLUME_DOWN -> "VolumeDown"
        else -> null
    }
    return name?.let { JsonPrimitive(it) }
}

private fun unicodeString(codepoint: Int): String = String(Character.toChars(codepoint))
