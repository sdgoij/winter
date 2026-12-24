@file:Suppress("FunctionName")

package winter.mobile

import android.view.KeyEvent
import com.github.sdgoij.winter.androidKeyEventJson

class Terminal private constructor() {
    companion object {
        init {
            System.loadLibrary("winter_mobile")
        }

        @JvmStatic
        fun dispatchKey(handle: Long, event: KeyEvent): Int =
            key(handle, androidKeyEventJson(event))

        @JvmStatic
        external fun create(columns: Int, rows: Int, connection: Long): Long

        @JvmStatic
        external fun create_pty(program: String, columns: Int, rows: Int): Long

        @JvmStatic
        external fun input(handle: Long, text: String): Int

        @JvmStatic
        external fun paste(handle: Long, text: String): String?

        @JvmStatic
        external fun bytes(handle: Long, bytes: ByteArray): Int

        @JvmStatic
        external fun key(handle: Long, event: String): Int

        @JvmStatic
        external fun selection(handle: Long): String?

        @JvmStatic
        external fun set_selection(handle: Long, selection: String): Int

        @JvmStatic
        external fun clear_selection(handle: Long): Int

        @JvmStatic
        external fun select_all(handle: Long): Int

        @JvmStatic
        external fun selection_text(handle: Long): String?

        @JvmStatic
        external fun scroll(handle: Long, target: String): String?

        @JvmStatic
        external fun scroll_state(handle: Long): String?

        @JvmStatic
        external fun focus(handle: Long, focused: Boolean): String?

        @JvmStatic
        external fun press(handle: Long, column: Int, row: Int): Int

        @JvmStatic
        external fun drag(handle: Long, column: Int, row: Int): Int

        @JvmStatic
        external fun drag_scroll(handle: Long, outside: Int): String?

        @JvmStatic
        external fun mouse(handle: Long, event: String): Boolean

        @JvmStatic
        external fun resize(handle: Long, columns: Int, rows: Int): Int

        @JvmStatic
        external fun snapshot(handle: Long): String?

        @JvmStatic
        external fun color_table(handle: Long): String?

        @JvmStatic
        external fun events(handle: Long): String?

        @JvmStatic
        external fun close(handle: Long): String?
    }
}
