package com.github.sdgoij.winter

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

class MainActivityTest {
    @Test
    fun missingProgramReturnsErrorWithoutRequest() {
        val validation = validateTerminalIntent(null, 80, 24)

        assertNull(validation.request)
        assertEquals("Missing terminal program intent extra.", validation.errorMessage)
    }

    @Test
    fun blankProgramReturnsErrorWithoutRequest() {
        val validation = validateTerminalIntent("   ", 80, 24)

        assertNull(validation.request)
        assertEquals("Missing terminal program intent extra.", validation.errorMessage)
    }

    @Test
    fun invalidGridReturnsErrorWithoutRequest() {
        val invalidColumns = validateTerminalIntent("host-program", 0, 24)
        val invalidRows = validateTerminalIntent("host-program", 80, -1)

        assertNull(invalidColumns.request)
        assertNull(invalidRows.request)
        assertEquals(
            "Missing or invalid terminal grid dimensions intent extras.",
            invalidColumns.errorMessage,
        )
        assertEquals(
            "Missing or invalid terminal grid dimensions intent extras.",
            invalidRows.errorMessage,
        )
    }

    @Test
    fun validIntentPreservesHostProgramAndGrid() {
        val validation = validateTerminalIntent("host-program", 80, 24)

        assertEquals(TerminalSessionRequest("host-program", 80, 24), validation.request)
        assertNull(validation.errorMessage)
    }

    @Test
    fun onlyMappedKeysAreTerminalKeys() {
        // Android KEYCODE_BACK, KEYCODE_SPACE, and KEYCODE_A respectively.
        assertFalse(isTerminalKey(keyCode = 4, unicodeChar = 0))
        assertFalse(isTerminalKey(keyCode = 4, unicodeChar = 8))
        assertTrue(isTerminalKey(keyCode = 62, unicodeChar = 0))
        assertTrue(isTerminalKey(keyCode = 29, unicodeChar = 'a'.code))
    }
}
