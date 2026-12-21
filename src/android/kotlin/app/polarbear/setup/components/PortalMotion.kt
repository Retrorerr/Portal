package app.polarbear.setup.components

// Shared Portal motion vocabulary: one easing family, one blur primitive and
// the veil's live motion state. Every blur is a GPU RenderEffect on API 31+
// and a silent no-op below it; nothing here allocates per frame.

import kotlinx.coroutines.delay
import androidx.compose.runtime.withFrameMillis
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.Easing
import android.animation.ValueAnimator
import androidx.compose.ui.unit.IntSize
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.animation.core.Spring
import android.os.Build
import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.EnterExitState
import androidx.compose.animation.ExperimentalAnimationApi
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.tween
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.GraphicsLayerScope
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import app.polarbear.setup.PortalColors

/** Material "emphasized" curves: a quick, confident start and a long, soft landing. */
val PortalEmphasized = CubicBezierEasing(0.2f, 0f, 0f, 1f)
val PortalEmphasizedDecelerate = CubicBezierEasing(0.05f, 0.7f, 0.1f, 1f)
val PortalEmphasizedAccelerate = CubicBezierEasing(0.3f, 0f, 0.8f, 0.15f)

/**
 * The Return screen's panels and cards resize on this one spring. Everything
 * else is centred from their summed size, so a second curve would make the logo
 * change direction halfway through a move.
 */
const val PortalPanelStiffness = 380f
val PortalPanelSizeSpring = spring(
    dampingRatio = Spring.DampingRatioNoBouncy,
    stiffness = PortalPanelStiffness,
    visibilityThreshold = IntSize.VisibilityThreshold,
)

/**
 * Where a spring over a 0..1 progress comes to rest. The default (0.01) ends
 * it by jumping the last 1% of the way, and across a move as long as the screen
 * that is a visible hitch into place on the final frame.
 */
const val PortalProgressRest = 0.0005f

/** Apply a Gaussian blur of [radiusPx] to this layer; clears the effect at ~0. */
fun GraphicsLayerScope.portalBlur(radiusPx: Float) {
    renderEffect = if (Build.VERSION.SDK_INT >= 31 && radiusPx > 0.4f) {
        BlurEffect(radiusPx, radiusPx, TileMode.Decal)
    } else {
        null
    }
}

/**
 * Blur-dissolve bound to an enter/exit transition: content condenses out of
 * a soft blur as it appears and melts back into one as it leaves. Pair it
 * with the usual fade so the two read as one gesture.
 */
@OptIn(ExperimentalAnimationApi::class)
@Composable
fun Modifier.dissolveBlur(
    scope: AnimatedVisibilityScope,
    radius: Dp = 10.dp,
    enterMillis: Int = 420,
    exitMillis: Int = 220,
): Modifier {
    val radiusPx = with(LocalDensity.current) { radius.toPx() }
    val amount = scope.transition.animateFloat(
        transitionSpec = {
            if (targetState == EnterExitState.Visible) {
                tween(enterMillis, easing = PortalEmphasizedDecelerate)
            } else {
                tween(exitMillis, easing = PortalEmphasizedAccelerate)
            }
        },
        label = "dissolve blur",
    ) { state -> if (state == EnterExitState.Visible) 0f else 1f }
    return this.graphicsLayer { portalBlur(amount.value * radiusPx) }
}

/** Tracks whether the host lifecycle is currently RESUMED so animations pause cleanly in the background. */
@Composable
internal fun rememberIsResumed(): State<Boolean> {
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val resumed = remember(lifecycle) {
        mutableStateOf(lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED))
    }
    DisposableEffect(lifecycle) {
        resumed.value = lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)
        val observer = LifecycleEventObserver { _, _ ->
            resumed.value = lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }
    return resumed
}

/**
 * Live state of the final reveal veil, shared with everything drawn inside
 * it. Values are snapshot state read only in draw/layout lambdas, so the
 * gesture never recomposes the screens beneath it.
 */
@Stable
class PortalVeilMotion {
    /** Finger-driven lift in px. */
    var gesture by mutableFloatStateOf(0f)

    /** Idle "breathing" lift in px that hints at the gesture. */
    var hint by mutableFloatStateOf(0f)

    /** Veil height in px (the viewport). */
    var height by mutableFloatStateOf(0f)

    /** True once the swipe may reveal the live desktop. */
    var eligible by mutableStateOf(false)

    /** Ink for the veil's own affordance, set by the screen beneath it. */
    var ink by mutableStateOf(PortalColors.Ivory)

    /** Root offset of the veil's input shell, so exclusions compare in root space. */
    var shellOrigin = Offset.Zero

    /**
     * Root-space regions that own their vertical drags, such as a scrolling
     * card. A swipe that starts inside one never lifts the veil.
     */
    val gestureExclusions = HashMap<Any, Rect>()

    /** Current expanded Apps/Files/Workspaces/Update card, in root coordinates. */
    var panelKey: String? = null; private set
    var panelBounds = Rect.Zero; private set
    /** True while an open panel is running a non-dismissible action (delete, restart). */
    var panelLocked: Boolean = false
    /** Custom outside-tap dismissal for non-activePanel cards (e.g. expanded Update details). */
    var onDismissOutside: (() -> Unit)? = null
    private var panelOwner: Any? = null

    fun placePanel(owner: Any, key: String, bounds: Rect, onDismiss: (() -> Unit)? = null) {
        panelOwner = owner
        panelKey = key
        panelBounds = bounds
        onDismissOutside = onDismiss
    }
    fun removePanel(owner: Any) {
        if (panelOwner === owner) {
            panelOwner = null
            panelKey = null
            panelBounds = Rect.Zero
            panelLocked = false
            onDismissOutside = null
        }
    }

    internal var recallFraction: () -> Float = { 0f }
    /** Includes recall travel so the glass stays aligned during descent too. */
    val backdropLift: Float get() = lift + height * recallFraction()

    fun excludes(local: Offset): Boolean {
        val point = local + shellOrigin
        return gestureExclusions.values.any { it.contains(point) }
    }

    /** Total visual lift in px. */
    val lift: Float get() = (gesture + hint).coerceAtLeast(0f)

    /** Lift as a fraction of the veil height. */
    val progress: Float get() = if (height > 0f) (lift / height).coerceIn(0f, 1f) else 0f

    /**
     * Height of the leading edge's progressive feather: zero at rest, so the
     * resting veil is untouched, growing with the lift to a quarter screen.
     */
    val featherBand: Float get() = minOf(lift * 0.9f, height * 0.22f)
}

val LocalPortalVeil = staticCompositionLocalOf { PortalVeilMotion() }

/** Slow drifts and breaths look the same at this rate as at 120 Hz. */
internal const val AMBIENT_LOOP_FPS = 30
/** For spinners and sweeps, whose steps would show at 30. */
internal const val SPINNER_LOOP_FPS = 60

/**
 * A 0..1 phase that repeats every [periodMs], for decoration that runs on its
 * own. An infinite transition redraws the whole window on every vsync, and
 * these loops play exactly while the desktop beneath is starting, installing
 * or copying: at 120 Hz one small glyph took a third of a core from it. This
 * one is paced to [fps], stops while Portal is not in front and, given
 * [cycles], comes to rest at 0. Read it only while drawing.
 */
@Composable
internal fun rememberAmbientLoop(
    periodMs: Int,
    easing: Easing = LinearEasing,
    reverse: Boolean = false,
    restMs: Int = 0,
    cycles: Int = Int.MAX_VALUE,
    fps: Int = AMBIENT_LOOP_FPS,
): State<Float> {
    val phase = remember { mutableFloatStateOf(0f) }
    val resumed by rememberIsResumed()
    LaunchedEffect(resumed, periodMs, reverse, restMs, cycles, fps) {
        if (!resumed || !ValueAnimator.areAnimatorsEnabled()) return@LaunchedEffect
        val leg = restMs + periodMs
        val cycle = if (reverse) leg * 2L else leg.toLong()
        // Wake shortly before the frame that is due, never a vsync after it.
        val pause = 1000L / fps - 6L
        val start = withFrameMillis { it }
        while (true) {
            delay(pause)
            val elapsed = withFrameMillis { it } - start
            if (elapsed / cycle >= cycles) break
            val into = elapsed % cycle
            val back = into >= leg
            val fraction = easing.transform(((into % leg - restMs).coerceAtLeast(0L)) / periodMs.toFloat())
            phase.floatValue = if (back) 1f - fraction else fraction
        }
        phase.floatValue = 0f
    }
    return phase
}
