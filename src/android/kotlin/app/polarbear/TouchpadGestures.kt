package app.polarbear

import kotlin.math.abs
import kotlin.math.hypot

/**
 * Touchpad gestures for contacts Android hands over raw (pointer capture
 * bypasses its own touchpad recognizer). Positions and travel are millimetres
 * and times milliseconds, so it behaves the same on every touchpad; how far
 * that takes the pointer or a page is in src/core/touchpad.rs. Free of
 * Android types so the host tests drive it directly.
 *
 * A gesture starts from where it passed its threshold, never with a jump over
 * the threshold's own distance.
 *
 * Taps follow libinput, the recognizer Plasma uses on Linux touchpads. A tap
 * presses the primary button and holds it for [TAP_GAP_MS]. A touch in that gap
 * that moves, or rests past [DRAG_HOLD_MS], drags with the same press; lifted
 * quickly it completes a double click. A tap is never a full click followed
 * by a fresh press, which Plasma would read as a double click.
 */
internal class TouchpadGestures(
    /** Finger travel that moves the pointer. */
    private val move: (Float, Float) -> Unit,
    private val button: (Int, Boolean) -> Unit,
    /** Finger travel that scrolls, or true once the scroll is over. */
    private val scroll: (Float, Float, Boolean) -> Unit,
    private val pinch: (PinchPhase, Float) -> Unit,
    /** The first finger touched the pad. */
    private val land: () -> Unit = {},
) {
    enum class PinchPhase { Begin, Update, End, Cancel }

    class Point(val x: Float, val y: Float) {
        operator fun plus(other: Point) = Point(x + other.x, y + other.y)
        operator fun minus(other: Point) = Point(x - other.x, y - other.y)
        fun midpoint(other: Point) = Point((x + other.x) / 2f, (y + other.y) / 2f)
        fun distance(other: Point = ORIGIN) = hypot(x - other.x, y - other.y)
    }

    private enum class Gesture {
        Idle, OneFinger, Move, TwoFingers, Scroll, Pinch,
        /** Two fingers, one of them resting or holding a button: the other points. */
        PointBeside,
        /** One finger is left of a scroll or pinch. */
        AfterTwo,
        WaitForLift,
    }

    /** The primary button a tap holds down. */
    private enum class Tap { None, Held, SecondTouch, Dragging }

    private var gesture = Gesture.Idle
    private var tap = Tap.None
    private var deadline = 0L
    private var tapButton: Int? = null
    private var startTime = 0L
    private var origin = ORIGIN
    private var previous = ORIGIN
    private var second = ORIGIN
    private var previousSecond = ORIGIN
    private var secondTime = 0L
    private var startSpan = 1f

    /** Where the finger last came to rest, and since when. */
    private var rest = ORIGIN
    private var restTime = 0L
    /** When it left there, while it is still close by; 0 otherwise. */
    private var leftRestTime = 0L
    /** The first finger had been resting when the second came: a thumb, most likely. */
    private var besideThumb = false
    private var pinchScale = 1f
    private var earliestTap = 0L
    private val physicalButtons = mutableSetOf<Int>()

    /** Uptime when [timeout] must run next, or 0. */
    val nextDeadline: Long get() = if (tap == Tap.Held || tap == Tap.SecondTouch) deadline else 0L

    fun startCapture(now: Long) {
        reset()
        // A click used to take control can leave its finger on the pad as
        // Android switches from processed to raw contacts.
        earliestTap = now + ACTIVATION_SETTLE_MS
    }

    fun reset() {
        cancel()
        physicalButtons.clear()
    }

    fun cancel() {
        endGesture(cancelled = true)
        releaseTap()
    }

    fun timeout(now: Long) {
        if (nextDeadline == 0L || now < deadline) return
        if (tap == Tap.Held) releaseTap() else tap = Tap.Dragging
        deadline = 0L
    }

    fun physicalButton(code: Int, pressed: Boolean) {
        if (gesture == Gesture.Move) {
            // Pressing and letting go shift the finger a little; that is not a drag.
            origin = previous
            gesture = Gesture.OneFinger
        }
        if (pressed) {
            // A physical click ends any tap; the click itself is reported by the caller.
            physicalButtons.add(code)
            releaseTap()
            if (gesture == Gesture.TwoFingers || gesture == Gesture.Scroll) {
                // One finger holds the button and the other drags.
                endGesture()
                gesture = Gesture.PointBeside
            }
            tapButton = null
        } else {
            physicalButtons.remove(code)
        }
    }

    fun down(time: Long, at: Point, buttonsDown: Boolean) {
        endGesture(cancelled = true)
        land()
        startTime = time
        startAt(time, at)
        gesture = Gesture.OneFinger
        val allowTap = time >= earliestTap && !buttonsDown && physicalButtons.isEmpty()
        tapButton = if (allowTap) PRIMARY else null
        if (tap == Tap.Held) {
            if (allowTap && time <= deadline) {
                tap = Tap.SecondTouch
                deadline = time + DRAG_HOLD_MS
            } else {
                releaseTap()
            }
        }
    }

    fun secondFinger(time: Long, first: Point, second: Point) {
        val wasTap = tapButton == PRIMARY
        val wasPointing = gesture == Gesture.OneFinger || gesture == Gesture.Move
        val rested = wasPointing && leftRestTime == 0L && time - restTime >= THUMB_REST_MS
        val canTrackTwo = wasPointing || gesture == Gesture.AfterTwo
        val dragging = physicalButtons.isNotEmpty()
        if (gesture == Gesture.AfterTwo) land()
        endGesture(cancelled = true)
        // A thumb rests below the finger that works beside it.
        val besideTap = rested && !dragging && first.y - second.y > THUMB_BELOW_MM
        if (besideTap && tap == Tap.Held && time <= deadline) {
            tap = Tap.SecondTouch
            deadline = time + DRAG_HOLD_MS
        } else if (!rested || tap == Tap.Held) {
            releaseTap()
        }
        if (canTrackTwo) {
            origin = first
            this.second = second
            previous = first
            previousSecond = second
            secondTime = time
            startSpan = first.distance(second).coerceAtLeast(1f)
            besideThumb = rested
            tapButton = when {
                dragging -> null
                besideTap -> PRIMARY
                wasTap && !rested -> SECONDARY
                else -> null
            }
            gesture = if (dragging) Gesture.PointBeside else Gesture.TwoFingers
        } else {
            gesture = Gesture.WaitForLift
        }
    }

    /** More than two fingers: none of the gestures above. */
    fun extraFinger() {
        endGesture(cancelled = true)
        releaseTap()
        gesture = Gesture.WaitForLift
    }

    fun moveOne(time: Long, at: Point) {
        when (gesture) {
            Gesture.OneFinger -> {
                val travel = at.distance(origin)
                if (travel > TAP_SLOP_MM) tapButton = null
                val slop = if (tap == Tap.SecondTouch) TAP_SLOP_MM else MOTION_SLOP_MM
                if (travel <= slop) return
                gesture = Gesture.Move
                if (tap == Tap.SecondTouch) {
                    tap = Tap.Dragging
                    deadline = 0L
                }
                previous = past(origin, at, slop)
                rest = previous
                restTime = time
                point(time, at)
            }
            Gesture.Move -> {
                if (at.distance(origin) > TAP_SLOP_MM) tapButton = null
                point(time, at)
            }
            Gesture.AfterTwo -> {
                // The fingers of a scroll rarely lift together. One that stays
                // stops the page and points again.
                if (time - secondTime < AFTER_TWO_MS) return
                land()
                startAt(time, at)
                gesture = Gesture.OneFinger
            }
            Gesture.WaitForLift -> if (at.distance(origin) > TAP_SLOP_MM) tapButton = null
            else -> Unit
        }
    }

    private fun startAt(time: Long, at: Point) {
        origin = at
        previous = at
        rest = at
        restTime = time
        leftRestTime = 0L
    }

    private fun point(time: Long, at: Point) {
        val delta = at - previous
        previous = at
        val away = at.distance(rest)
        if (away > LIFT_ROLL_MM || (leftRestTime != 0L && time - leftRestTime > LIFT_ROLL_MS)) {
            rest = at
            restTime = time
            leftRestTime = 0L
        } else if (away > REST_MM && leftRestTime == 0L) {
            if (time - restTime >= REST_MS) {
                leftRestTime = time
            } else {
                rest = at
                restTime = time
            }
        }
        if (delta.x != 0f || delta.y != 0f) move(delta.x, delta.y)
    }

    /**
     * A finger rolls a little as it lifts. When it had been resting and only
     * just began to move, the pointer goes back to where it rested, so a drop
     * or the next click lands there.
     */
    private fun undoLiftRoll(time: Long) {
        if (gesture != Gesture.Move || leftRestTime == 0L || time - leftRestTime > LIFT_ROLL_MS) return
        val back = rest - previous
        previous = rest
        leftRestTime = 0L
        if (back.x != 0f || back.y != 0f) move(back.x, back.y)
    }

    fun moveTwo(first: Point, second: Point) {
        if (gesture == Gesture.TwoFingers) startTwo(first, second)
        val delta = when (gesture) {
            Gesture.Scroll -> first.midpoint(second) - previous.midpoint(previousSecond)
            // Only one of them points; the other's own small movements don't count.
            Gesture.PointBeside -> maxOf(first - previous, second - previousSecond, compareBy { it.distance() })
            Gesture.Pinch -> {
                pinchScale = (first.distance(second) / startSpan).coerceIn(0.05f, 20f)
                pinch(PinchPhase.Update, pinchScale)
                return
            }
            else -> return
        }
        previous = first
        previousSecond = second
        if (delta.x == 0f && delta.y == 0f) return
        // Signed like Android's own two-finger scroll distance, which runs
        // against the fingers, so both ways in scroll alike.
        if (gesture == Gesture.Scroll) scroll(-delta.x, -delta.y, false) else move(delta.x, delta.y)
    }

    /** What two fingers are doing, once they have moved enough to tell. */
    private fun startTwo(first: Point, second: Point) {
        val center = first.midpoint(second)
        val start = origin.midpoint(this.second)
        val travel = center.distance(start)
        val spread = abs(first.distance(second) - startSpan)
        // More of a pinch than a scroll. A scroll whose fingers start one after
        // the other looks like this too, until the second one follows.
        val pinching = spread > travel * PINCH_SHARE
        val firstTravel = first.distance(origin)
        val secondTravel = second.distance(this.second)
        if (besideThumb && firstTravel < secondTravel * THUMB_SHARE) {
            if (secondTravel <= TAP_SLOP_MM) {
                previous = first
                previousSecond = second
                return
            }
            gesture = Gesture.PointBeside
            if (tap == Tap.SecondTouch) {
                tap = Tap.Dragging
                deadline = 0L
            } else releaseTap()
            previous = first
            previousSecond = past(this.second, second, TAP_SLOP_MM)
        } else if (pinching && spread > if (opposed(first, second)) PINCH_SLOP_MM else ONE_FINGER_PINCH_SLOP_MM) {
            gesture = Gesture.Pinch
            releaseTap()
            pinch(PinchPhase.Begin, 1f)
        } else if (!pinching && travel > SCROLL_SLOP_MM) {
            gesture = Gesture.Scroll
            releaseTap()
            // From where the fingers passed the threshold, as if it were not there.
            val skipped = past(start, center, SCROLL_SLOP_MM) - center
            previous = first + skipped
            previousSecond = second + skipped
        } else {
            previous = first
            previousSecond = second
            return
        }
        tapButton = null
    }

    /** Both fingers moved, against each other. */
    private fun opposed(first: Point, second: Point): Boolean {
        val one = first - origin
        val two = second - this.second
        return minOf(one.distance(), two.distance()) > MOTION_SLOP_MM && one.x * two.x + one.y * two.y < 0f
    }

    /** A finger lifted and [remaining] (one contact) stays down. */
    fun fingerLifted(time: Long, remaining: Point) {
        when (gesture) {
            Gesture.TwoFingers -> {
                // A tap beside a resting thumb clicks now; a two-finger tap
                // waits for the last finger.
                val rightClick = tapButton.takeIf { it == SECONDARY && time - startTime <= TAP_TIME_MS }
                if (besideThumb) {
                    if (remaining.distance(origin) > remaining.distance(second)) tapButton = null
                    finishTouch(time, secondTime)
                }
                endGesture()
                startAt(time, remaining)
                tapButton = rightClick
                gesture = if (rightClick != null) Gesture.WaitForLift else Gesture.OneFinger
            }
            Gesture.PointBeside -> {
                if (tap == Tap.Dragging) releaseTap()
                endGesture()
                startAt(time, remaining)
                gesture = Gesture.OneFinger
            }
            Gesture.Scroll, Gesture.Pinch -> {
                endGesture()
                origin = remaining
                secondTime = time
                gesture = Gesture.AfterTwo
            }
            else -> {
                endGesture()
                origin = remaining
                gesture = Gesture.WaitForLift
            }
        }
    }

    fun up(time: Long) {
        undoLiftRoll(time)
        finishTouch(time, startTime)
        endGesture()
    }

    /** The touch that began at [since] lifted: a click, the end of a drag, or neither. */
    private fun finishTouch(time: Long, since: Long) {
        // ACTION_UP can beat the timer even after the second touch became a drag.
        timeout(time)
        val click = tapButton.takeIf { time - since in 0..TAP_TIME_MS }
        when (tap) {
            Tap.SecondTouch -> {
                // Lifted without moving: the first tap's click ends and, when
                // this was a tap too, the second click begins.
                button(PRIMARY, false)
                tap = Tap.None
                if (click == PRIMARY) holdTap(time)
            }
            Tap.Dragging -> releaseTap()
            Tap.Held -> releaseTap()
            Tap.None -> when (click) {
                PRIMARY -> holdTap(time)
                SECONDARY -> {
                    button(SECONDARY, true)
                    button(SECONDARY, false)
                }
                else -> Unit
            }
        }
    }

    private fun holdTap(time: Long) {
        button(PRIMARY, true)
        tap = Tap.Held
        deadline = time + TAP_GAP_MS
    }

    private fun releaseTap() {
        if (tap != Tap.None) button(PRIMARY, false)
        tap = Tap.None
        deadline = 0L
    }

    private fun endGesture(cancelled: Boolean = false) {
        when (gesture) {
            Gesture.Scroll -> scroll(0f, 0f, true)
            Gesture.Pinch -> pinch(if (cancelled) PinchPhase.Cancel else PinchPhase.End, pinchScale)
            else -> Unit
        }
        gesture = Gesture.Idle
        tapButton = null
        pinchScale = 1f
    }

    internal companion object {
        val ORIGIN = Point(0f, 0f)
        const val PRIMARY = 0x110
        const val SECONDARY = 0x111
        /** Longest touch that still counts as a tap. */
        const val TAP_TIME_MS = 220L
        /** How long a tap's press waits for a second touch. */
        const val TAP_GAP_MS = 200L
        /** A second touch resting this long drags without moving. */
        const val DRAG_HOLD_MS = 200L
        const val ACTIVATION_SETTLE_MS = 110L
        /** Travel that ends a tap, or starts a drag after one. */
        const val TAP_SLOP_MM = 1.5f
        /** Travel that moves the pointer: more than the contact shifts as a finger settles. */
        const val MOTION_SLOP_MM = 0.3f
        const val SCROLL_SLOP_MM = 1f
        const val PINCH_SLOP_MM = 1.5f
        /** Change in the fingers' distance that zooms while only one of them moves. */
        const val ONE_FINGER_PINCH_SLOP_MM = 3f
        /** How much more the distance must change than the fingers travel together. */
        const val PINCH_SHARE = 1.6f
        /** A finger that stays within [REST_MM] for [REST_MS] is resting. */
        const val REST_MM = 0.15f
        const val REST_MS = 80L
        /** The most a resting finger rolls as it lifts, and how long that takes. */
        const val LIFT_ROLL_MM = 0.8f
        const val LIFT_ROLL_MS = 60L
        /** A finger resting this long before another comes may be a thumb... */
        const val THUMB_REST_MS = 300L
        /** ...and is one when it moves less than this share of the other's travel. */
        const val THUMB_SHARE = 0.25f
        const val THUMB_BELOW_MM = 15f
        /** The finger left from a scroll does nothing for this long. */
        const val AFTER_TWO_MS = 150L

        /** The point [slop] from [origin] towards [at]. */
        private fun past(origin: Point, at: Point, slop: Float): Point {
            val travel = at.distance(origin)
            if (travel <= slop) return at
            return Point(origin.x + (at.x - origin.x) * slop / travel, origin.y + (at.y - origin.y) * slop / travel)
        }
    }
}
