package app.polarbear

import android.os.Build
import android.os.SystemClock
import android.view.MotionEvent
import android.view.SurfaceView
import android.view.View
import app.polarbear.gaming.Gamepad

/**
 * Fingers on this device's own screen as a touchpad for the desktop's cursor:
 * the whole phone while the desktop is on a monitor ([PresentedDesktopPad]),
 * or the desktop itself in touch pointer mode. [view] takes the touches.
 */
internal class DesktopTouchpad(
    private val host: PortalActivity,
    private val view: View,
    /** Pointer speed on a desktop this size, times the touchpad's own. */
    private val speed: (SurfaceView) -> Float = { 1f },
    /** A tap has just pressed the primary button. */
    private val onTap: () -> Unit = {},
) {
    private var timeNs = 0L
    private val heldButtons = mutableSetOf<Int>()
    private val gestures = CapturedTouchpadGestures(
        move = ::move,
        button = ::button,
        scroll = { h, v, finished -> DesktopControlActivity.nativeControlFingerScroll(h, v, finished, timeNs) },
        pinch = { phase, scale -> DesktopControlActivity.nativeControlPinch(phase.ordinal, scale, timeNs) },
        screenUnitsPerMm = Gamepad.mmOf(view.resources.displayMetrics),
    )

    // A tap holds its press briefly, waiting for a drag or double click.
    private val timer = Runnable {
        val now = SystemClock.uptimeMillis()
        timeNs = now * 1_000_000L
        gestures.timeout(now)
        schedule()
    }

    fun dispatch(event: MotionEvent) {
        timeNs = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) event.eventTimeNanos
        else event.eventTime * 1_000_000L
        if (event.actionMasked == MotionEvent.ACTION_DOWN) view.requestUnbufferedDispatch(event)
        gestures.dispatch(event)
        schedule()
    }

    /** Ends every gesture and lets go of its buttons; fingers still down do nothing until they lift. */
    fun reset() {
        view.removeCallbacks(timer)
        gestures.reset()
        for (code in heldButtons) DesktopControlActivity.nativeControlButton(code, false, 0L)
        heldButtons.clear()
    }

    private fun schedule() {
        view.removeCallbacks(timer)
        val deadline = gestures.nextDeadline
        if (deadline > 0L) view.postDelayed(timer, (deadline - SystemClock.uptimeMillis()).coerceAtLeast(0L))
    }

    private fun move(dx: Float, dy: Float) {
        val surface = host.desktopSurface()?.takeIf {
            ComposeOverlay.desktopIsReady() && it.width > 1 && it.height > 1
        } ?: return
        val speed = speed(surface)
        DesktopCursor.move(host, surface, dx * speed, dy * speed, timeNs)
    }

    private fun button(code: Int, pressed: Boolean) {
        if (if (pressed) heldButtons.add(code) else heldButtons.remove(code)) {
            DesktopControlActivity.nativeControlButton(code, pressed, timeNs)
            if (pressed && code == TouchpadGestures.PRIMARY) onTap()
        }
    }
}
