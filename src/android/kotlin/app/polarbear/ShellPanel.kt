package app.polarbear

import android.os.SystemClock
import android.view.MotionEvent
import android.view.View
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset

/**
 * Some shells draw their launcher and other panels on one surface over the whole screen. It does
 * not end above Portal's keyboard as windows do, so the keyboard goes where the panel is not:
 * away from the press that opened it.
 */
internal object ShellPanel {
    /** That press, as fractions of the screen, while such a surface is in front; else null. */
    var openedAt by mutableStateOf<Offset?>(null)
        private set
    private var touch = Offset.Zero
    private var touchedAt = 0L

    /** A finger or pen acting where it is: the desktop's pointer is somewhere else then. */
    fun touched(event: MotionEvent, view: View) {
        if (event.actionMasked != MotionEvent.ACTION_DOWN || view.width == 0 || view.height == 0) return
        touch = Offset(event.x / view.width, event.y / view.height)
        touchedAt = SystemClock.uptimeMillis()
    }

    fun inFront(pointer: Offset?) {
        openedAt = pointer?.let { if (SystemClock.uptimeMillis() - touchedAt < TOUCH_MS) touch else it }
    }

    private const val TOUCH_MS = 1500L
}
