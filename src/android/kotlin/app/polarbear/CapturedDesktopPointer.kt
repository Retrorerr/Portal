package app.polarbear

import android.view.InputDevice
import android.view.MotionEvent

/** Decodes Android's two pointer-capture sources for the desktop and control windows. */
internal class CapturedDesktopPointer(
    private val motion: (Float, Float) -> Unit,
    private val button: (Int, Boolean) -> Unit,
    private val wheel: (Float, Float) -> Unit,
    private val touchpad: CapturedTouchpadGestures? = null,
) {
    private var padX = Float.NaN
    private var padY = Float.NaN
    // The guest sees one pointer even when several devices hold the same button.
    private val heldButtons = mutableMapOf<Int, MutableSet<Int>>()

    fun reset() {
        // The control window releases its own combined set when a grab ends.
        heldButtons.clear()
        resetMotion()
    }

    private fun resetMotion() {
        padX = Float.NaN
        padY = Float.NaN
        touchpad?.reset()
    }

    private fun releaseButton(code: Int, deviceId: Int?) {
        val owners = heldButtons[code] ?: return
        if (deviceId != null && (!owners.remove(deviceId) || owners.isNotEmpty())) return
        heldButtons.remove(code)
        touchpad?.physicalButton(code, false)
        button(code, false)
    }

    fun releaseHeldButtons(deviceId: Int? = null) {
        for (code in heldButtons.keys.toList()) releaseButton(code, deviceId)
    }

    fun dispatch(event: MotionEvent): Boolean {
        val mouse = event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE)
        if (!mouse && !event.isFromSource(InputDevice.SOURCE_TOUCHPAD)) return false
        when (event.actionMasked) {
            MotionEvent.ACTION_BUTTON_PRESS, MotionEvent.ACTION_BUTTON_RELEASE -> {
                val code = desktopButton(event.actionButton) ?: return true
                if (event.actionMasked == MotionEvent.ACTION_BUTTON_PRESS) {
                    val owners = heldButtons.getOrPut(code) { mutableSetOf() }
                    if (owners.add(event.deviceId) && owners.size == 1) {
                        touchpad?.physicalButton(code, true)
                        button(code, true)
                    }
                } else releaseButton(code, event.deviceId)
            }
            MotionEvent.ACTION_CANCEL -> {
                // A stream can end without BUTTON_RELEASE while capture stays active.
                releaseHeldButtons(event.deviceId)
                if (!mouse) {
                    if (touchpad != null) touchpad.dispatch(event) else resetMotion()
                }
            }
            MotionEvent.ACTION_SCROLL -> wheel(
                event.getAxisValue(MotionEvent.AXIS_HSCROLL),
                event.getAxisValue(MotionEvent.AXIS_VSCROLL),
            )
            else -> if (!mouse && touchpad != null) {
                touchpad.dispatch(event)
            } else dispatchMotion(event, mouse)
        }
        return true
    }

    private fun dispatchMotion(event: MotionEvent, mouse: Boolean) {
        when (event.actionMasked) {
            MotionEvent.ACTION_MOVE, MotionEvent.ACTION_HOVER_MOVE -> when {
                mouse -> {
                    var dx = event.x
                    var dy = event.y
                    for (i in 0 until event.historySize) {
                        dx += event.getHistoricalX(i)
                        dy += event.getHistoricalY(i)
                    }
                    if (dx != 0f || dy != 0f) motion(dx, dy)
                }
                event.pointerCount == 1 -> {
                    if (!padX.isNaN()) motion(event.x - padX, event.y - padY)
                    padX = event.x
                    padY = event.y
                }
                else -> resetMotion()
            }
            MotionEvent.ACTION_DOWN -> {
                padX = event.x
                padY = event.y
            }
            MotionEvent.ACTION_UP -> resetMotion()
        }
    }
}

/** The Linux button code for an Android mouse button. */
internal fun desktopButton(androidButton: Int): Int? = when (androidButton) {
    MotionEvent.BUTTON_PRIMARY -> 0x110
    MotionEvent.BUTTON_SECONDARY -> 0x111
    MotionEvent.BUTTON_TERTIARY -> 0x112
    MotionEvent.BUTTON_BACK -> 0x113
    MotionEvent.BUTTON_FORWARD -> 0x114
    else -> null
}
