package winter.mobile

import android.view.KeyEvent
import com.github.sdgoij.winter.androidKeyEventJson

class Terminal private constructor() {
    companion object {
        @JvmStatic
        fun dispatchKey(handle: Long, event: KeyEvent): Int =
            key(handle, androidKeyEventJson(event))

        @JvmStatic
        external fun key(handle: Long, event: String): Int

        @JvmStatic
        external fun input(handle: Long, text: String): Int

        @JvmStatic
        external fun press(handle: Long, column: Int, row: Int): Int

        @JvmStatic
        external fun drag(handle: Long, column: Int, row: Int): Int

        @JvmStatic
        external fun drag_scroll(handle: Long, outside: Int): String?

        @JvmStatic
        external fun mouse(handle: Long, event: String): Boolean

        @JvmStatic
        external fun close(handle: Long): String?
    }
}
