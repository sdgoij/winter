package com.github.sdgoij.winter

import android.view.KeyEvent
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse

class AndroidKeyAdapterTest {
    @Test
    fun printableKeyReleasePreservesTheCharacterMapping() {
        val json = Json.parseToJsonElement(
            androidKeyEventJson(
                keyCode = KeyEvent.KEYCODE_A,
                action = KeyEvent.ACTION_UP,
                unicodeChar = 'a'.code,
                shift = false,
                ctrl = false,
                alt = false,
                command = false,
                repeatCount = 0,
            ),
        ) as JsonObject

        assertEquals("a", ((json["key"] as JsonObject)["Char"] as JsonPrimitive).content)
        assertEquals("false", (json["pressed"] as JsonPrimitive).content)
        assertEquals("a", (json["codepoint"] as JsonPrimitive).content)
    }

    @Test
    fun printableHardwareKeyUsesOnlyTheKeyEvent() {
        val json = Json.parseToJsonElement(
            androidKeyEventJson(
                keyCode = KeyEvent.KEYCODE_A,
                action = KeyEvent.ACTION_DOWN,
                unicodeChar = 'a'.code,
                shift = false,
                ctrl = false,
                alt = false,
                command = false,
                repeatCount = 0,
            ),
        ) as JsonObject
        val key = (json["key"] as JsonObject)["Char"] as JsonPrimitive
        val codepoint = json["codepoint"] as JsonPrimitive

        assertEquals("a", key.content)
        assertEquals("a", codepoint.content)
        assertFalse(json.containsKey("text"))
        assertEquals(0, (json["virtual_key"] as JsonPrimitive).content.toInt())
        assertEquals(0, (json["scan_code"] as JsonPrimitive).content.toInt())
    }

    @Test
    fun spaceKeyIncludesItsPrintableCodepoint() {
        val json = Json.parseToJsonElement(
            androidKeyEventJson(
                keyCode = KeyEvent.KEYCODE_SPACE,
                action = KeyEvent.ACTION_DOWN,
                unicodeChar = 0,
                shift = false,
                ctrl = false,
                alt = false,
                command = false,
                repeatCount = 0,
            ),
        ) as JsonObject

        assertEquals("Space", (json["key"] as JsonPrimitive).content)
        assertEquals(" ", (json["codepoint"] as JsonPrimitive).content)
    }
}
