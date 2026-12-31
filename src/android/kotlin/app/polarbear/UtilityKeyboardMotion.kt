package app.polarbear

import android.os.SystemClock
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.spring
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntSize
import kotlinx.coroutines.*

/** Space kept between the keyboard and the screen's edges, in dp. */
internal const val KeyboardMargin = 4f
private const val ChipMargin = 12f

/** Free floating, bounded movement; separate from the pill's edge docking. */
@Stable
internal class UtilityKeyboardMotion(private val scope: CoroutineScope) {
    private val position = Animatable(Offset.Zero, Offset.VectorConverter)
    private var initialized = false
    private var settling: Job? = null
    private var dragPosition by mutableStateOf(Offset.Zero)
    var dragging by mutableStateOf(false); private set
    val isMoving get() = dragging || position.isRunning
    private var size = IntSize.Zero
    private var area = UtilityMenuGeometry.Area(0f,0f,0f,0f)
    private var density = 1f
    private var compact = false
    /** The height the keyboard takes from the bottom edge where it stays; 0 once it was dragged away from there. */
    var docked by mutableFloatStateOf(0f); private set
    private val lowest get() = area.bottom - size.height / 2f - KeyboardMargin * density
    private fun rest(target: Offset) {
        docked = if (compact || target.y < lowest - density) 0f else size.height + KeyboardMargin * density
    }
    /** Let go close to the bottom, it goes all the way. */
    private fun drawn(target: Offset) = if (!compact && target.y > lowest - 24 * density) bound(Offset(target.x, lowest)) else target
    /** A downward flick of the full keyboard's grip; null while there is nothing to minimise. */
    var onFlickDown: (() -> Unit)? = null
    private fun bound(value: Offset): Offset {
        val halfW = (area.width / 2f).coerceAtLeast(0f)
        val halfH = (area.height / 2f).coerceAtLeast(0f)
        val margin = (if (compact) ChipMargin else KeyboardMargin) * density
        val x = minOf(size.width / 2f + margin, halfW)
        val y = minOf(size.height / 2f + margin, halfH)
        val minX = minOf(area.left + x, area.right - x)
        val maxX = maxOf(area.left + x, area.right - x)
        val minY = minOf(area.top + y, area.bottom - y)
        val maxY = maxOf(area.top + y, area.bottom - y)
        return Offset(value.x.coerceIn(minX, maxX), value.y.coerceIn(minY, maxY))
    }
    /** Where it rests until it is dragged: the bottom, in the middle or towards one hand. */
    private fun initialCenter() = bound(Offset(
        when { side < 0 -> area.left; side > 0 -> area.right; else -> (area.left + area.right) / 2 },
        lowest,
    ))
    /** A press on a shell's panel, as fractions of the area, which the keyboard must not hide. */
    private var panel: Offset? = null
    /** Where the keyboard goes back to once the panel closes; null while it did not have to move. */
    private var home: Offset? = null
    /** The keyboard's place beside the panel opened by [panel]; null if the one it has is fine. */
    private fun beside(): Offset? {
        val at = panel ?: return null
        val x = area.left + at.x * area.width
        val y = area.top + at.y * area.height
        if (y < lowest - size.height / 2f) return null
        val middle = (area.left + area.right) / 2
        // A panel grows from the press towards the middle of the screen, about half of it wide.
        val room = size.width < area.width * 0.6f && kotlin.math.abs(x - middle) > area.width * 0.2f
        return bound(if (room) Offset(if (x < middle) area.right else area.left, lowest) else Offset(middle, area.top))
    }
    fun keepClearOf(press: Offset?) {
        panel = press
        if (!initialized || compact || dragging) return
        val clear = beside()
        if (clear != null) {
            if (home == null) home = center()
            relocate(center(), clear)
        } else home?.let { home = null; relocate(center(), bound(it)) }
    }
    private var side = 0
    /** -1 for the left hand, 1 for the right, 0 for both. */
    fun leanTo(next: Int) {
        if (side == next) return
        side = next
        home = null
        if (initialized) relocate(center(), initialCenter())
    }
    fun center(): Offset = if (dragging) dragPosition else if (initialized) position.value else initialCenter()
    fun updateArea(next: UtilityMenuGeometry.Area, scale: Float) {
        if (area == next && density == scale) return
        val current = center()
        val atBottom = docked > 0f
        area = next; density = scale
        // A turned screen keeps the keyboard at its bottom.
        if (initialized) relocate(current, if ((atBottom || home != null) && !compact) initialCenter() else bound(current))
        home = null
    }
    fun resize(next: IntSize, compactNow: Boolean = false) {
        if (size == next && compact == compactNow) return
        val current = center()
        val atBottom = docked > 0f && !compact && !compactNow
        // Minimising and restoring keep the bottom edge in place: the chip lands where the
        // grip was, and the keyboard grows back up from it.
        val shift = if (initialized && compact != compactNow) (size.height-next.height)/2f else 0f
        size = next; compact = compactNow
        // The small button goes back to where the keyboard was before a panel moved it, also
        // when the keyboard is still on its way there.
        val from = home ?: if (position.isRunning && !dragging) position.targetValue else current
        val usual = when {
            !initialized -> initialCenter()
            // A new row or shape grows from the bottom edge.
            atBottom && home == null -> Offset(bound(from).x, initialCenter().y)
            else -> drawn(bound(from + Offset(0f, shift)))
        }
        val clear = if (compactNow) null else beside()
        home = if (clear == null) null else home ?: usual
        val target = clear ?: usual
        // As fast as the surface itself grows, or its bottom edge would dip and come back.
        relocate(if (initialized) current else target, target, SurfaceStiffness)
    }
    private fun relocate(current: Offset, target: Offset, stiffness: Float = 230f) {
        rest(target)
        settling?.cancel()
        settling = scope.launch(start = CoroutineStart.UNDISPATCHED) {
            position.snapTo(current); initialized = true; dragging = false
            position.animateTo(target, spring(dampingRatio = 1f, stiffness = stiffness))
        }
    }
    fun stop() {
        val current = center()
        settling?.cancel()
        if (dragging) settling = scope.launch(start = CoroutineStart.UNDISPATCHED) {
            position.snapTo(current); initialized = true; dragging = false
        }
    }
    /** [enabled] is asked for when it matters, so the modifier can stay the same one. */
    fun grip(chip: Boolean = false, enabled: () -> Boolean): Modifier = Modifier.onGloballyPositioned {
        if (chip) chipCoordinates = it else coordinates = it
    }.semantics {
        if (enabled()) customActions = listOf(
            "Move left" to Offset(-64f,0f), "Move right" to Offset(64f,0f),
            "Move up" to Offset(0f,-64f), "Move down" to Offset(0f,64f),
        ).map { (label,delta) -> CustomAccessibilityAction(label) { moveBy(delta*density); true } }
    }.pointerInput(this) {
        var live = false
        val velocity = VelocityTracker()
        var origin = Offset.Zero
        var finger = Offset.Zero
        fun root(local: Offset) = (if (chip) chipCoordinates else coordinates)?.takeIf { it.isAttached }?.localToRoot(local) ?: local
        detectDragGestures(
            onDragStart = start@{ local ->
                live = enabled()
                if (!live) return@start
                val current = center()
                settling?.cancel()
                home = null
                origin = current; finger = root(local)
                dragPosition = current; dragging = true
                // Only add timestamps from PointerInputChange.uptimeMillis in onDrag
                // so kernel event clocks never invert against SystemClock.uptimeMillis().
                velocity.resetTracking()
            },
            onDrag = drag@{ change, _ ->
                if (!live) return@drag
                val current = root(change.position)
                velocity.addPosition(change.uptimeMillis, current)
                dragPosition = bound(origin + current-finger)
                change.consume()
            },
            onDragCancel = { if (live) settle(Offset.Zero) },
            onDragEnd = end@{
                if (!live) return@end
                val v = velocity.calculateVelocity()
                val flick = onFlickDown?.takeIf { v.y > 1000*density && v.y > 2*kotlin.math.abs(v.x) }
                if (flick != null) { settle(Offset.Zero); flick() } else settle(Offset(v.x,v.y))
            },
        )
    }
    private var coordinates: LayoutCoordinates? = null
    private var chipCoordinates: LayoutCoordinates? = null
    private fun moveBy(delta: Offset) {
        val target = bound(center() + delta)
        rest(target)
        settling?.cancel()
        settling = scope.launch(start = CoroutineStart.UNDISPATCHED) {
            position.snapTo(center()); initialized = true; dragging = false
            position.animateTo(target, spring(dampingRatio = 1f, stiffness = 160f))
        }
    }
    private fun settle(velocity: Offset) {
        val current = center()
        val v = Offset(velocity.x.coerceIn(-2200 * density, 2200 * density), velocity.y.coerceIn(-1800 * density, 1800 * density))
        val target = drawn(bound(current + v * 0.16f))
        rest(target)
        // Near an edge, projected momentum must not throw the surface past
        // its bounds. A critically damped spring can absorb this much speed.
        fun arrivalSpeed(speed: Float, distance: Float) = if (speed * distance <= 0f) 0f
            else speed.coerceIn(-kotlin.math.abs(distance) * 12f, kotlin.math.abs(distance) * 12f)
        val arrival = Offset(arrivalSpeed(v.x, target.x - current.x), arrivalSpeed(v.y, target.y - current.y))
        settling?.cancel()
        settling = scope.launch(start = CoroutineStart.UNDISPATCHED) {
            position.snapTo(current)
            initialized = true; dragging = false
            position.animateTo(target, spring(dampingRatio = 1f, stiffness = 160f), initialVelocity = arrival)
        }
    }
}
