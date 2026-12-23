package winter.mobile

import android.view.KeyEvent
import com.github.sdgoij.winter.androidKeyEventJson
import kotlin.test.Test
import kotlin.test.assertTrue

class SoftInputMappingTest {
    @Test
    fun deletionUsesBackspaceKeyMapping() {
        val json = androidKeyEventJson(
            keyCode = KeyEvent.KEYCODE_DEL,
            action = KeyEvent.ACTION_DOWN,
            unicodeChar = 0,
            shift = false,
            ctrl = false,
            alt = false,
            command = false,
            repeatCount = 0,
        )

        assertTrue(json.contains("\"key\":\"Backspace\""))
        assertTrue(json.contains("\"pressed\":true"))
        assertTrue(json.contains("\"codepoint\":null"))
    }

    @Test
    fun enterUsesEnterKeyMapping() {
        val json = androidKeyEventJson(
            keyCode = KeyEvent.KEYCODE_ENTER,
            action = KeyEvent.ACTION_DOWN,
            unicodeChar = 0,
            shift = false,
            ctrl = false,
            alt = false,
            command = false,
            repeatCount = 0,
        )

        assertTrue(json.contains("\"key\":\"Enter\""))
        assertTrue(json.contains("\"pressed\":true"))
        assertTrue(json.contains("\"codepoint\":null"))
    }
}
