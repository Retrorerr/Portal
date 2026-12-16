package app.polarbear

import android.content.Context
import android.graphics.PixelFormat
import android.graphics.Rect
import android.os.Build
import android.os.SystemClock
import android.util.Log
import android.view.InputDevice
import android.view.MotionEvent
import android.view.PointerIcon
import android.view.View
import android.view.WindowInsets
import android.view.WindowManager
import android.view.WindowManager.LayoutParams
import android.widget.FrameLayout
import androidx.annotation.RequiresApi
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

/**
 * Hides Android's own arrow on the tablet while a desktop on another display
 * holds the mouse and touchpad through Portal's accessibility service.
 *
 * Android moves its arrow before the service takes the events, and only the
 * window under the arrow may change its icon. So on the first plain motion of
 * a grab the service lets the mouse through for a moment, onto this invisible
 * window over the whole tablet: its empty icon hides the arrow, and what it
 * receives meanwhile goes to the desktop as the service's events do. Then the
 * service takes the mouse again and the window lets touch through. With no
 * mouse events reaching any window, Android keeps the empty icon until the
 * grab ends and this window goes; the next window the arrow enters sets its
 * own icon again.
 *
 * Android may keep its arrow on a monitor rather than the tablet (OxygenOS
 * puts it on the first external display, which mirrors the tablet until an
 * app shows something there). Over a mirror this window still gets the
 * event, but over the desktop's own window (its Presentation, or Portal moved
 * there) that window is the one under the arrow: it hands its events here
 * through [offer] while arming and shows the empty icon for the rest of the
 * grab ([hidesArrow], [ArrowHidingFrame]). Portal's activity on the tablet
 * does the same when the first motion reaches it before this window is
 * touchable. Where no Portal window is under the arrow, tries soon
 * stop: each hands the mouse to Android for a moment, which would make the
 * desktop cursor stutter. A press that starts while arming ends on the window
 * that got it, so the service takes the mouse back once the buttons are up.
 */
@RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
internal class AndroidCursorShield(context: Context, private val forward: (MotionEvent) -> Unit) {
    private val manager = context.getSystemService(WindowManager::class.java)
    private val empty = PointerIcon.getSystemIcon(context, PointerIcon.TYPE_NULL)
    private val view = object : View(context) {
        override fun onResolvePointerIcon(event: MotionEvent, pointerIndex: Int): PointerIcon {
            if (arming) Log.i(TAG, "Empty icon requested")
            return empty
        }

        override fun dispatchTouchEvent(event: MotionEvent): Boolean = take(event)

        override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean = take(event)
    }
    private val layout = LayoutParams(
        LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT, LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
        LayoutParams.FLAG_NOT_FOCUSABLE or LayoutParams.FLAG_NOT_TOUCHABLE or
            LayoutParams.FLAG_LAYOUT_IN_SCREEN or LayoutParams.FLAG_LAYOUT_NO_LIMITS,
        PixelFormat.TRANSPARENT,
    ).apply {
        layoutInDisplayCutoutMode = LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
        fitInsetsTypes = 0
        title = "Portal cursor shield"
    }
    private val giveUp = Runnable {
        if (arming && !hidden) {
            // Either the mouse stopped, or no Portal window is under the arrow;
            // the next routed motion tells which ([routed]).
            missedAt = SystemClock.uptimeMillis()
            Log.i(TAG, "No mouse event reached the shield")
        } else if (arming) {
            Log.i(TAG, "A button stayed down over the shield; taking the mouse back anyway")
        }
        takeBack()
    }

    /** A press that came in meanwhile keeps the mouse with its window until it ends. */
    private val takeBackWhenUp = Runnable { if (buttons == 0) takeBack() }

    /** Tries this grab that found no Portal window under the arrow. */
    private var failures = 0
    private var failedAt = 0L

    /** When the last try ended with nothing reaching a Portal window, until the next routed motion. */
    private var missedAt = 0L

    /** Buttons held in the last mouse event a Portal window took while arming. */
    private var buttons = 0
    private var added = false
    private var arming = false

    /** Android's arrow is hidden. */
    var hidden = false
        private set

    fun show(): Boolean {
        try {
            manager.addView(view, layout)
            added = true
            active = this
        } catch (error: RuntimeException) {
            Log.w(TAG, "Could not add the cursor shield", error)
        }
        return added
    }

    /** A routed event: the first plain motion while the arrow shows lets the mouse through onto this window. */
    fun routed(event: MotionEvent) {
        if (!added || hidden || arming) return
        if (missedAt > 0L) {
            // Motion right after the hand-back kept going through it, to no
            // Portal window: every such try makes the desktop cursor stall
            // for a moment, so they are spaced out and soon stop. After a
            // pause, the mouse had only stopped; that try costs nothing.
            if (event.eventTime - missedAt < CONTINUED_MS) {
                failures++
                failedAt = missedAt
                Log.i(TAG, "No Portal window under the arrow (try $failures of $MAX_TRIES)")
            }
            missedAt = 0L
        }
        if (event.actionMasked != MotionEvent.ACTION_HOVER_MOVE || event.buttonState != 0) return
        if (failures >= MAX_TRIES || failures > 0 && SystemClock.uptimeMillis() - failedAt < RETRY_DELAY_MS) return
        arming = true
        buttons = 0
        setTouchable(true)
        KeyboardAccessibilityService.routeMotion(false)
        view.postDelayed(giveUp, ARMING_TIMEOUT_MS)
        Log.i(TAG, "Letting the mouse through")
    }

    /**
     * The window under Android's arrow when it isn't this one, such as the
     * desktop's Presentation on the monitor the arrow is on: while arming, its
     * events are this window's. True when the event was taken.
     */
    fun offer(event: MotionEvent, from: String): Boolean = arming && take(event, from)

    private fun take(event: MotionEvent, from: String = "the shield"): Boolean {
        if (!arming) return false
        if (event.isFromSource(InputDevice.SOURCE_MOUSE)) {
            forward(event)
            val wasHeld = buttons != 0
            buttons = if (event.actionMasked == MotionEvent.ACTION_UP || event.actionMasked == MotionEvent.ACTION_CANCEL) 0
            else event.buttonState
            if (!hidden) {
                hidden = true
                Log.i(TAG, "Mouse reached $from (action ${event.actionMasked}, source 0x${Integer.toHexString(event.source)})")
            }
            if (buttons == 0) {
                // After this event, so Android applies the empty icon first.
                // A press that started on a window ends there: the service
                // takes the mouse back once the buttons are up.
                view.post(takeBackWhenUp)
            } else if (!wasHeld) {
                view.removeCallbacks(giveUp)
                view.postDelayed(giveUp, HELD_TIMEOUT_MS)
            }
        } else if (event.actionMasked == MotionEvent.ACTION_DOWN) {
            // A finger in the meantime: Android gets the touchscreen back at
            // once, and the next plain motion tries again.
            Log.i(TAG, "Touch reached the shield")
            takeBack()
            return false
        }
        return true
    }

    private fun takeBack() {
        if (!arming) return
        arming = false
        view.removeCallbacks(giveUp)
        view.removeCallbacks(takeBackWhenUp)
        setTouchable(false)
        KeyboardAccessibilityService.routeMotion(true)
        Log.i(TAG, if (hidden) "Arrow hidden, mouse taken again" else "Mouse taken again, arrow still shown")
    }

    private fun setTouchable(touchable: Boolean) {
        val flags = if (touchable) layout.flags and LayoutParams.FLAG_NOT_TOUCHABLE.inv()
        else layout.flags or LayoutParams.FLAG_NOT_TOUCHABLE
        if (flags == layout.flags || !added) return
        layout.flags = flags
        try {
            manager.updateViewLayout(view, layout)
        } catch (error: RuntimeException) {
            Log.w(TAG, "Cursor shield was removed", error)
            added = false
        }
    }

    /** The grab ended: the window goes, and the arrow's next window shows it again. */
    fun close() {
        arming = false
        view.removeCallbacks(giveUp)
        view.removeCallbacks(takeBackWhenUp)
        if (active === this) active = null
        if (!added) return
        added = false
        try {
            manager.removeView(view)
        } catch (error: IllegalArgumentException) {
            Log.d(TAG, "Cursor shield was already removed", error)
        }
        Log.i(TAG, "Closed")
    }

    companion object {
        private const val TAG = "PortalCursorShield"
        private const val ARMING_TIMEOUT_MS = 250L
        private const val MAX_TRIES = 3
        private const val RETRY_DELAY_MS = 2000L
        /** Routed motion this soon after a missed try means the mouse never stopped. */
        private const val CONTINUED_MS = 100L
        /** Longest a press that began on a window keeps the mouse off the service. */
        private const val HELD_TIMEOUT_MS = 2000L

        /** The shield of the routed grab on now, UI thread only. */
        private var active: AndroidCursorShield? = null

        /** Windows Android's arrow may rest on show the empty icon while a routed grab holds the mouse. */
        fun hidesArrow(): Boolean = active != null

        /** True only during the brief handoff while the shield is arming. */
        fun isArming(): Boolean = active?.arming == true

        /** See [offer]; false without a routed grab. */
        fun offerToActive(event: MotionEvent, from: String): Boolean = active?.offer(event, from) ?: false
    }
}

/**
 * Root of a Portal window Android's arrow may rest on: Portal's activity, or
 * the desktop's Presentation on a monitor. While a routed grab holds the mouse
 * it shows the empty icon whatever view lies under the arrow.
 *
 * Android takes its icon from the window the mouse event reached. A window
 * that hands an event to [AndroidCursorShield.offer] while the shield arms
 * stands in for the shield, so its icon must be the shield's: otherwise a
 * view that asks for the arrow (the phone's touchpad page does) keeps
 * Android's arrow beside KWin's cursor for the rest of the grab. That happens
 * whenever the first motion lands before Android has made the shield
 * touchable.
 */
internal open class ArrowHidingFrame(context: Context) : FrameLayout(context) {
    private val empty = PointerIcon.getSystemIcon(context, PointerIcon.TYPE_NULL)
    private var leftEdge = 0
    private var rightEdge = 0
    private var pointerArea: Rect? = null
    private val clearExclusion = Runnable {
        if (pointerArea != null) {
            pointerArea = null
            ViewCompat.setSystemGestureExclusionRects(this, emptyList())
        }
    }

    override fun onApplyWindowInsets(insets: WindowInsets): WindowInsets {
        val gestures = WindowInsetsCompat.toWindowInsetsCompat(insets, this)
            .getInsets(WindowInsetsCompat.Type.systemGestures())
        leftEdge = gestures.left
        rightEdge = gestures.right
        return super.onApplyWindowInsets(insets)
    }

    // Some Android builds intercept a mouse press in the Back strip before
    // dispatching it to the window. Reserve just the hovered area ahead of
    // the press. A hover exit can precede a click, so let it expire on idle.
    private fun trackEdgePointer(event: MotionEvent) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q || event.pointerCount != 1) return
        if (!event.isFromSource(InputDevice.SOURCE_MOUSE) && !event.isFromSource(InputDevice.SOURCE_TOUCHPAD)) {
            if (event.actionMasked == MotionEvent.ACTION_DOWN) clearExclusion.run()
            return
        }
        when (event.actionMasked) {
            MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE,
            MotionEvent.ACTION_MOVE, MotionEvent.ACTION_UP -> Unit
            else -> return
        }
        val x = event.x.toInt()
        val y = event.y.toInt()
        val left = x < leftEdge
        if ((!left && x < width - rightEdge) || SessionControls.blocksDesktopInput()) {
            clearExclusion.run()
            return
        }
        val radius = (24 * resources.displayMetrics.density).toInt()
        val current = pointerArea
        if (current == null || !current.contains(x, y) || kotlin.math.abs(y - current.centerY()) > radius / 2) {
            val rect = Rect(
                if (left) 0 else width - rightEdge, (y - radius).coerceAtLeast(0),
                if (left) leftEdge else width, (y + radius).coerceAtMost(height),
            )
            pointerArea = rect
            ViewCompat.setSystemGestureExclusionRects(this, listOf(rect))
        }
        removeCallbacks(clearExclusion)
        postDelayed(clearExclusion, 5000)
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean {
        trackEdgePointer(event)
        return super.dispatchGenericMotionEvent(event)
    }

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        trackEdgePointer(event)
        return super.dispatchTouchEvent(event)
    }

    override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
        super.onWindowFocusChanged(hasWindowFocus)
        if (!hasWindowFocus) clearExclusion.run()
    }

    override fun onResolvePointerIcon(event: MotionEvent, pointerIndex: Int): PointerIcon? {
        if (!hidesArrow()) return super.onResolvePointerIcon(event, pointerIndex)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE && AndroidCursorShield.isArming()) {
            Log.i(TAG, "Empty icon requested on display ${display?.displayId}")
        }
        return empty
    }

    companion object {
        private const val TAG = "PortalCursorShield"

        fun hidesArrow(): Boolean = Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
            AndroidCursorShield.hidesArrow()
    }
}
