package app.polarbear.setup.components

// Portal's slider: the setup's progress bar with an ivory drop on its end. The drop is pulled, not
// moved: its front keeps up with the finger and its back follows, so it stretches with speed and
// gathers itself when it stops. It thickens under the finger, ticks as the value changes, gives a
// little past the ends, and settles on the value it was let go nearest to. Only drawing follows it.

import android.view.HapticFeedbackConstants
import android.view.View
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitHorizontalTouchSlopOrCancellation
import androidx.compose.foundation.gestures.horizontalDrag
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.LocalUtilityContentActiveState
import app.polarbear.setup.PortalColors
import app.polarbear.setup.PortalPalette
import kotlin.math.abs
import kotlin.math.exp
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch

/** Room at both ends for the drop, and for how far it gives past them. */
private val SliderInset = 13.dp
private const val SliderRest = 0.0005f

@Stable
private class SliderMotion(start: Float) {
    /** Where the finger wants it, past the ends too, while it is held. */
    var finger by mutableFloatStateOf(start)
    var dragging by mutableStateOf(false)
    var touched by mutableStateOf(false)
    /** Where it goes by itself. */
    val settle = Animatable(start)
    /** Taken hold of beside the drop, it catches up instead of jumping. */
    val lag = Animatable(0f)
    val back = Animatable(start)
    val front get() = if (dragging) finger + lag.value else settle.value
}

/** A titled slider with its value, for a page of settings. */
@Composable
internal fun SliderRow(
    title: String,
    value: Float,
    range: ClosedFloatingPointRange<Float>,
    valueText: String,
    palette: PortalPalette,
    onChange: (Float) -> Unit,
    onFinished: () -> Unit,
) {
    var held by remember { mutableStateOf(false) }
    val ink = animateColorAsState(if (held) palette.accentText else palette.textMuted, tween(180), label = "slider value")
    Column(Modifier.fillMaxWidth().padding(top = 10.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(title, modifier = Modifier.weight(1f), fontSize = 14.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
            Text(valueText, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, color = ink.value)
        }
        PortalSlider(title, valueText, value, range, palette, onChange, onFinished) { held = it }
    }
}

/** Drag or tap anywhere along it. */
@Composable
internal fun PortalSlider(
    title: String,
    valueText: String,
    value: Float,
    range: ClosedFloatingPointRange<Float>,
    palette: PortalPalette,
    onChange: (Float) -> Unit,
    onFinished: () -> Unit,
    onHeld: (Boolean) -> Unit = {},
) {
    val change by rememberUpdatedState(onChange)
    val finished by rememberUpdatedState(onFinished)
    val heldChanged by rememberUpdatedState(onHeld)
    val active = LocalUtilityContentActiveState.current
    val view = LocalView.current
    val span = (range.endInclusive - range.start).coerceAtLeast(1e-6f)
    val fraction = ((value - range.start) / span).coerceIn(0f, 1f)
    val target by rememberUpdatedState(fraction)
    val motion = remember { SliderMotion(fraction) }
    val held = animateFloatAsState(
        if (motion.dragging) 1f else if (motion.touched) 0.4f else 0f, spring(dampingRatio = 0.7f, stiffness = 520f), label = "slider held",
    )
    LaunchedEffect(motion) {
        launch {
            snapshotFlow { target to motion.dragging }.collectLatest { (goal, dragging) ->
                if (!dragging) motion.settle.animateTo(goal, spring(dampingRatio = 0.72f, stiffness = 420f, visibilityThreshold = SliderRest))
            }
        }
        launch {
            snapshotFlow { motion.front }.collectLatest { motion.back.animateTo(it, spring(dampingRatio = 1f, stiffness = 900f, visibilityThreshold = SliderRest)) }
        }
        val ticks = SliderTicks(view)
        snapshotFlow { target to motion.dragging }.collect { (at, dragging) -> ticks.at(at, dragging) }
    }
    val glow = with(LocalDensity.current) { 84.dp.toPx() }
    val sheen = remember(glow) { Brush.horizontalGradient(listOf(Color.Transparent, PortalColors.Ivory.copy(alpha = 0.42f)), startX = -glow, endX = 0f) }
    val drop = if (palette.isDark) PortalColors.Ivory else Color.White

    Canvas(
        Modifier
            .fillMaxWidth()
            .height(48.dp)
            // Its end is near the edge of a phone, where a drag would be Android's Back.
            .systemGestureExclusion()
            .semantics {
                contentDescription = title
                stateDescription = valueText
                progressBarRangeInfo = ProgressBarRangeInfo(value.coerceIn(range), range)
                if (!active.value) disabled()
                setProgress { next ->
                    if (active.value) { change(next.coerceIn(range)); finished() }
                    active.value
                }
            }
            .pointerInput(range) {
                val inset = SliderInset.toPx()
                val give = 7.dp.toPx()
                fun usable() = (size.width - inset * 2f).coerceAtLeast(1f)
                fun at(x: Float): Float = ((x - inset) / usable()).coerceIn(0f, 1f)
                // Past an end it follows less and less.
                fun pulled(x: Float): Float {
                    val over = if (x < inset) x - inset else (x - inset - usable()).coerceAtLeast(0f)
                    val bend = give * (1f - exp(-abs(over) / (give * 6f)))
                    return at(x) + (if (over < 0f) -bend else bend) / usable()
                }
                kotlinx.coroutines.coroutineScope {
                    awaitEachGesture {
                        val down = awaitFirstDown()
                        if (!active.value) return@awaitEachGesture
                        // A vertical gesture belongs to the settings list. Only
                        // claim the slider once the finger deliberately moves sideways.
                        var started = false
                        motion.touched = true
                        fun move(x: Float) { motion.finger = pulled(x); change(range.start + at(x) * span) }
                        try {
                            val drag = awaitHorizontalTouchSlopOrCancellation(down.id) { pointer, _ ->
                                pointer.consume()
                                started = true
                                val from = motion.front
                                launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) {
                                    motion.lag.snapTo(from - pulled(pointer.position.x))
                                    motion.lag.animateTo(0f, spring(dampingRatio = 1f, stiffness = 700f, visibilityThreshold = SliderRest))
                                }
                                move(pointer.position.x)
                                motion.dragging = true
                                heldChanged(true)
                            }
                            if (drag != null) horizontalDrag(drag.id) { pointer ->
                                pointer.consume(); move(pointer.position.x)
                            } else {
                                val up = currentEvent.changes.firstOrNull { it.id == down.id }
                                if (up != null && !up.pressed && !up.isConsumed) {
                                    up.consume(); started = true
                                    view.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                                    change(range.start + at(up.position.x) * span)
                                }
                            }
                        } finally {
                            if (motion.dragging) {
                                val from = motion.front
                                launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) { motion.settle.snapTo(from) }
                                motion.dragging = false
                                heldChanged(false)
                            }
                            motion.touched = false
                            if (started) finished()
                        }
                    }
                }
            },
    ) {
        val grip = held.value
        val inset = SliderInset.toPx()
        val length = size.width - inset * 2f
        val cy = size.height / 2f
        val front = inset + length * motion.front
        // The back trails by a part of the way, and never far.
        val most = 16.dp.toPx()
        val back = front + ((inset + length * motion.back.value) - front).coerceIn(-most, most)
        val left = minOf(front, back)
        val right = maxOf(front, back)
        val stretch = (right - left) / most

        // The progress bar, thicker under a finger.
        val thickness = (10.dp + 4.dp * grip).toPx()
        val top = cy - thickness / 2f
        val radius = CornerRadius(thickness / 2f)
        val start = minOf(inset - 5.dp.toPx(), left - 5.dp.toPx())
        val end = maxOf(size.width - inset + 5.dp.toPx(), right + 5.dp.toPx())
        drawRoundRect(palette.textPrimary.copy(alpha = 0.075f), Offset(start, top), Size(end - start, thickness), radius)
        val middle = (left + right) / 2f
        val fill = Size((middle - start).coerceAtLeast(0f), thickness)
        drawRoundRect(palette.accentFill, Offset(start, top), fill, radius)
        accentLight(Offset(start, top), fill, radius)
        // Light gathers behind the drop while it is held.
        if (grip > 0.01f) translate(left = middle) {
            drawRoundRect(sheen, Offset(start - middle, top), fill, radius, alpha = grip.coerceIn(0f, 1f))
        }

        val height = (22.dp + 4.dp * grip - 5.dp * stretch).toPx()
        val width = (14.dp + 4.dp * grip).toPx() + (right - left)
        val corner = CornerRadius(minOf(width, height) / 2f)
        val place = Offset(middle - width / 2f, cy - height / 2f)
        val line = 1.dp.toPx()
        drawRoundRect(palette.pillShadow, place + Offset(-line, line * 0.5f), Size(width + line * 2f, height + line * 1.5f), CornerRadius(corner.x + line))
        drawRoundRect(drop, place, Size(width, height), corner)
        if (!palette.isDark) drawRoundRect(palette.surfaceBorder, place, Size(width, height), corner, style = Stroke(line * 0.5f))
        // A seam to hold it by.
        val seam = Size(2.5.dp.toPx(), (8.dp + 3.dp * grip - 3.dp * stretch).toPx())
        drawRoundRect(palette.accent.copy(alpha = 0.55f + 0.45f * grip.coerceIn(0f, 1f)), Offset(middle - seam.width / 2f, cy - seam.height / 2f), seam, CornerRadius(seam.width / 2f))
    }
}

/** A tick for every step the value takes, no closer than fingers tell apart, and a firmer one at the ends. */
private class SliderTicks(private val view: View) {
    private var last = Float.NaN
    private var time = 0L

    fun at(fraction: Float, dragging: Boolean) {
        if (!dragging || last.isNaN()) { last = fraction; return }
        if (fraction == last) return
        val now = android.os.SystemClock.uptimeMillis()
        val end = fraction == 0f || fraction == 1f
        if (!end && (abs(fraction - last) < 0.02f || now - time < 28)) return
        last = fraction; time = now
        view.performHapticFeedback(if (end) HapticFeedbackConstants.VIRTUAL_KEY else HapticFeedbackConstants.CLOCK_TICK)
    }
}
