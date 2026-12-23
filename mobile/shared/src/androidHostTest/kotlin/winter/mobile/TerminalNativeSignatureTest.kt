package winter.mobile

import kotlin.test.Test
import kotlin.test.assertEquals

class TerminalNativeSignatureTest {
    @Test
    fun nativeDeclarationsMatchRustJvmSignatures() {
        assertSignature(
            "create",
            listOf(java.lang.Integer.TYPE, java.lang.Integer.TYPE, java.lang.Long.TYPE),
            java.lang.Long.TYPE,
        )
        assertSignature(
            "input",
            listOf(java.lang.Long.TYPE, String::class.java),
            java.lang.Integer.TYPE,
        )
        assertSignature(
            "paste",
            listOf(java.lang.Long.TYPE, String::class.java),
            String::class.java,
        )
        assertSignature(
            "bytes",
            listOf(java.lang.Long.TYPE, ByteArray::class.java),
            java.lang.Integer.TYPE,
        )
        assertSignature(
            "key",
            listOf(java.lang.Long.TYPE, String::class.java),
            java.lang.Integer.TYPE,
        )
        assertSignature("selection", listOf(java.lang.Long.TYPE), String::class.java)
        assertSignature(
            "set_selection",
            listOf(java.lang.Long.TYPE, String::class.java),
            java.lang.Integer.TYPE,
        )
        assertSignature("clear_selection", listOf(java.lang.Long.TYPE), java.lang.Integer.TYPE)
        assertSignature("select_all", listOf(java.lang.Long.TYPE), java.lang.Integer.TYPE)
        assertSignature("selection_text", listOf(java.lang.Long.TYPE), String::class.java)
        assertSignature(
            "scroll",
            listOf(java.lang.Long.TYPE, String::class.java),
            String::class.java,
        )
        assertSignature("scroll_state", listOf(java.lang.Long.TYPE), String::class.java)
        assertSignature(
            "focus",
            listOf(java.lang.Long.TYPE, java.lang.Boolean.TYPE),
            String::class.java,
        )
        assertSignature(
            "press",
            listOf(java.lang.Long.TYPE, java.lang.Integer.TYPE, java.lang.Integer.TYPE),
            java.lang.Integer.TYPE,
        )
        assertSignature(
            "drag",
            listOf(java.lang.Long.TYPE, java.lang.Integer.TYPE, java.lang.Integer.TYPE),
            java.lang.Integer.TYPE,
        )
        assertSignature(
            "drag_scroll",
            listOf(java.lang.Long.TYPE, java.lang.Integer.TYPE),
            String::class.java,
        )
        assertSignature(
            "mouse",
            listOf(java.lang.Long.TYPE, String::class.java),
            java.lang.Boolean.TYPE,
        )
        assertSignature(
            "resize",
            listOf(java.lang.Long.TYPE, java.lang.Integer.TYPE, java.lang.Integer.TYPE),
            java.lang.Integer.TYPE,
        )
        assertSignature("snapshot", listOf(java.lang.Long.TYPE), String::class.java)
        assertSignature("color_table", listOf(java.lang.Long.TYPE), String::class.java)
        assertSignature("events", listOf(java.lang.Long.TYPE), String::class.java)
        assertSignature("close", listOf(java.lang.Long.TYPE), String::class.java)
    }

    @Test
    fun createPtyMatchesRustJvmSignature() {
        assertSignature(
            "create_pty",
            listOf(String::class.java, java.lang.Integer.TYPE, java.lang.Integer.TYPE),
            java.lang.Long.TYPE,
        )
    }

    private fun assertSignature(
        name: String,
        parameters: List<Class<*>>,
        returnType: Class<*>,
    ) {
        val method = Terminal::class.java.getMethod(name, *parameters.toTypedArray())
        assertEquals(returnType, method.returnType, name)
    }
}
