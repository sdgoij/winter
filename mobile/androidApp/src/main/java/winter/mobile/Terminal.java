package winter.mobile;

import android.view.KeyEvent;
import com.github.sdgoij.winter.AndroidKeyAdapterKt;

public final class Terminal {
    private Terminal() {
    }

    public static int dispatchKey(long handle, KeyEvent event) {
        return key(handle, AndroidKeyAdapterKt.androidKeyEventJson(event));
    }

    public static native int key(long handle, String event);
}
