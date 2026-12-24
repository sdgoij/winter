package winter.mobile

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class TerminalComposingInputTest {
    private class Recorder {
        val text = mutableListOf<String>()
        val backspaces = mutableListOf<Int>()
        val input = TerminalComposingInput(
            sendText = { value ->
                text += value
                true
            },
            sendBackspaces = { count ->
                backspaces += count
                true
            },
        )
    }

    @Test
    fun composingUpdatesSendOnlyTheChangedSuffix() {
        val recorder = Recorder()
        val input = recorder.input

        assertTrue(input.setComposingText("h"))
        assertTrue(input.setComposingText("hi"))

        assertEquals(listOf("h", "i"), recorder.text)
        assertTrue(recorder.backspaces.isEmpty())
        assertEquals("hi", input.composingText)
    }

    @Test
    fun autocorrectRetractsThenSendsTheReplacement() {
        val recorder = Recorder()
        val input = recorder.input

        assertTrue(input.setComposingText("teh"))
        assertTrue(input.setComposingText("the"))

        assertEquals(listOf("teh", "he"), recorder.text)
        assertEquals(listOf(2), recorder.backspaces)
        assertEquals("the", input.composingText)
    }

    @Test
    fun commitDoesNotRepeatAlreadySentComposingText() {
        val recorder = Recorder()
        val input = recorder.input

        assertTrue(input.setComposingText("hi"))
        assertTrue(input.commitText("hi "))

        assertEquals(listOf("hi", " "), recorder.text)
        assertTrue(recorder.backspaces.isEmpty())
        assertEquals("", input.composingText)
    }

    @Test
    fun commitAfterFinishSendsOnlyTheCommittedText() {
        val recorder = Recorder()
        val input = recorder.input

        assertTrue(input.setComposingText("hi"))
        input.finishComposingText()
        assertTrue(input.commitText(" "))

        assertEquals(listOf("hi", " "), recorder.text)
        assertTrue(recorder.backspaces.isEmpty())
    }

    @Test
    fun backspaceDuringComposingRetractsOneCodePoint() {
        val recorder = Recorder()
        val input = recorder.input

        assertTrue(input.setComposingText("hi"))
        assertTrue(input.setComposingText("h"))

        assertEquals(listOf("hi"), recorder.text)
        assertEquals(listOf(1), recorder.backspaces)
        assertEquals("h", input.composingText)
    }

    @Test
    fun deleteSurroundingTextKeepsComposingInSync() {
        val recorder = Recorder()
        val input = recorder.input

        assertTrue(input.setComposingText("hi"))
        assertTrue(input.deleteBeforeChars(1))
        assertTrue(input.setComposingText("h"))

        assertEquals(listOf("hi"), recorder.text)
        assertEquals(listOf(1), recorder.backspaces)
        assertEquals("h", input.composingText)
    }

    @Test
    fun deleteBeforeCodePointsCountsSurrogatePairsOnce() {
        val recorder = Recorder()
        val input = recorder.input

        assertTrue(input.setComposingText("🙂"))
        assertTrue(input.deleteBeforeCodePoints(1))

        assertEquals(listOf("🙂"), recorder.text)
        assertEquals(listOf(1), recorder.backspaces)
        assertEquals("", input.composingText)
    }

    @Test
    fun seededPrefixIsNotSentTwice() {
        val recorder = Recorder()
        val input = recorder.input

        input.seedSentPrefix("a")
        assertTrue(input.setComposingText("ab"))
        assertTrue(input.commitText("ab"))

        assertEquals(listOf("b"), recorder.text)
        assertTrue(recorder.backspaces.isEmpty())
    }
}
