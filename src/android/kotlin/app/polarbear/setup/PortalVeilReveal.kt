package app.polarbear.setup

import android.animation.ValueAnimator
import android.graphics.RenderEffect
import android.graphics.RuntimeShader
import android.os.Build
import android.util.Log
import androidx.annotation.RequiresApi
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.asComposeRenderEffect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlin.math.abs
import android.os.SystemClock
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.layout.onSizeChanged
import app.polarbear.setup.components.LocalPortalVeil
import app.polarbear.setup.components.PortalEmphasizedDecelerate
import app.polarbear.setup.components.PortalVeilMotion
import app.polarbear.setup.components.rememberIsResumed
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive

private const val TAG = "PortalVeilReveal"
private const val COMMIT_TRAVEL_FRACTION = 0.28f
private const val COMMIT_VELOCITY_DP_PER_SECOND = 1_450f
private const val EFFECT_START_DP_PER_SECOND = 280f
private const val EFFECT_FULL_DP_PER_SECOND = 2_600f
private val MAX_SMEAR = 15.dp
// Pill-triggered veil descent and its smooth upward mirror (used at the end of
// a workspace switch). The upward glide uses a symmetric slow-in/slow-out curve
// over 820 ms so the logo and feathered edge glide smoothly over ~550 ms of
// visible travel, matching the unhurried pace of the 620 ms descent in reverse.
private const val VEIL_RECALL_MS = 620
private val VeilRecallEasing = androidx.compose.animation.core.CubicBezierEasing(0.32f, 0f, 0.18f, 1f)
private const val VEIL_GENTLE_LIFT_MS = 820
private val VeilGentleLiftEasing = androidx.compose.animation.core.CubicBezierEasing(0.62f, 0f, 0.38f, 1f)
// Idle hint: the veil breathes up a touch, as if lifted by a draught, so the
// progressive edge shows a sliver of the live desktop beneath.
private val HINT_LIFT = 14.dp
private const val HINT_FIRST_DELAY_MS = 1_800L
private const val HINT_PERIOD_MS = 5_600L
/** Then the veil rests: each hint redraws all of it, over a desktop that may be busy. */
private const val HINT_MOST = 4
private const val HINT_TOUCH_QUIET_MS = 3_500L

/**
 * Stationary input shell plus one translated Compose visual layer. Keeping the
 * gesture shell still avoids coordinate feedback while the entire visible
 * veil follows the finger. The Android sibling host becomes transparent at
 * the Ready prelude, so the exposed pixels are the live SurfaceView.
 */
@Composable
internal fun PortalRevealVeil(
    eligible: Boolean,
    modifier: Modifier = Modifier,
    onCommitted: () -> Unit,
    onFinished: () -> Unit,
    enterFromAbove: Boolean = false,
    hintPaused: Boolean = false,
    suppressAffordance: Boolean = false,
    dismissSignal: Int = 0,
    dismissGentle: Boolean = false,
    content: @Composable BoxScope.() -> Unit,
) {
    val density = LocalDensity.current
    val densityScale = density.density
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val resumed by rememberIsResumed()
    val motion = remember { PortalVeilMotion() }
    var displacement by motion::gesture
    var effectStrength by remember { mutableFloatStateOf(0f) }
    val animationScope = rememberCoroutineScope()
    val entrance = remember { Animatable(if (enterFromAbove) 1f else 0f) }
    LaunchedEffect(Unit) {
        if (enterFromAbove && ValueAnimator.areAnimatorsEnabled()) {
            entrance.animateTo(0f, tween(VEIL_RECALL_MS, easing = VeilRecallEasing))
        } else {
            entrance.snapTo(0f)
        }
    }
    val settleJob = remember { arrayOfNulls<Job>(1) }
    val commitInFlight = remember { booleanArrayOf(false) }
    var revealCommitting by remember { androidx.compose.runtime.mutableStateOf(false) }
    val currentCommitted by rememberUpdatedState(onCommitted)
    val currentFinished by rememberUpdatedState(onFinished)
    val currentSuppressAffordance by rememberUpdatedState(suppressAffordance)
    val currentDismissGentle by rememberUpdatedState(dismissGentle)
    val hintJob = remember { arrayOfNulls<Job>(1) }
    val lastTouchMs = remember { longArrayOf(0L) }
    var sweepKey by remember { mutableIntStateOf(0) }
    SideEffect {
        motion.eligible = eligible
        motion.recallFraction = { entrance.value }
    }

    LaunchedEffect(eligible) {
        if (eligible) {
            Log.i(TAG, "final swipe affordance enabled; fullscreen acquisition active")
        } else {
            settleJob[0]?.cancel()
            settleJob[0] = null
            commitInFlight[0] = false
            revealCommitting = false
            effectStrength = 0f
            displacement = 0f
            motion.hint = 0f
        }
    }

    LaunchedEffect(eligible, hintPaused, resumed) {
        if (!eligible || !resumed) return@LaunchedEffect
        if (hintPaused) {
            hintJob[0]?.cancel()
            hintJob[0] = null
            if (ValueAnimator.areAnimatorsEnabled()) {
                Animatable(motion.hint).animateTo(0f, tween(280, easing = PortalEmphasizedDecelerate)) { motion.hint = value }
            } else motion.hint = 0f
            return@LaunchedEffect
        }
        if (!ValueAnimator.areAnimatorsEnabled()) return@LaunchedEffect
        val hintPx = with(density) { HINT_LIFT.toPx() }
        delay(HINT_FIRST_DELAY_MS)
        var shown = 0
        while (isActive && shown < HINT_MOST) {
            val quiet = SystemClock.uptimeMillis() - lastTouchMs[0] > HINT_TOUCH_QUIET_MS
            if (quiet && displacement == 0f && !commitInFlight[0]) {
                sweepKey++
                shown++
                val job = launch {
                    val lift = Animatable(motion.hint)
                    lift.animateTo(hintPx, tween(620, easing = PortalEmphasizedDecelerate)) {
                        motion.hint = value
                    }
                    lift.animateTo(
                        0f,
                        spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = 90f),
                    ) { motion.hint = value }
                }
                hintJob[0] = job
                job.join()
            }
            delay(HINT_PERIOD_MS)
        }
    }

    DisposableEffect(lifecycle) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE || event == Lifecycle.Event.ON_STOP) {
                settleJob[0]?.cancel()
                settleJob[0] = null
                hintJob[0]?.cancel()
                motion.hint = 0f
                effectStrength = 0f
                if (commitInFlight[0]) {
                    // The app is no longer visible, so finish the already
                    // committed removal atomically instead of resuming on a
                    // partially displaced veil.
                    commitInFlight[0] = false
                    revealCommitting = false
                    currentFinished()
                } else {
                    displacement = 0f
                }
            }
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }

    val motionLayer = rememberPortalVeilMotionLayer(
        motion = motion,
        strength = { effectStrength },
    )
    // The one commit path, shared by the upward gesture, programmatic dismiss,
    // and accessibility services (TalkBack, Switch Access, Voice Access).
    // When [gentle] is true (workspace switch completion), the veil glides up
    // slowly and smoothly without motion smear, mirroring the pill-triggered
    // descent in reverse.
    fun commitReveal(fullHeight: Float, upwardVelocity: Float, gentle: Boolean = false) {
        if (!ValueAnimator.areAnimatorsEnabled() ||
            !lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)
        ) {
            effectStrength = 0f
            currentCommitted()
            displacement = fullHeight
            currentFinished()
            return
        }
        Log.i(
            TAG,
            "reveal committed travel=${displacement / fullHeight} velocityPx=$upwardVelocity gentle=$gentle",
        )
        commitInFlight[0] = true
        revealCommitting = true
        currentCommitted()
        if (gentle) {
            effectStrength = 0f
            settleJob[0] = animationScope.launch {
                Animatable(displacement).animateTo(
                    targetValue = fullHeight,
                    animationSpec = tween(VEIL_GENTLE_LIFT_MS, easing = VeilGentleLiftEasing),
                ) {
                    displacement = value.coerceIn(0f, fullHeight)
                }
                effectStrength = 0f
                displacement = fullHeight
                commitInFlight[0] = false
                revealCommitting = false
                currentFinished()
            }
            return
        }
        effectStrength = maxOf(
            effectStrength,
            effectStrengthFor(upwardVelocity, densityScale),
        )
        val peakEffectStrength = effectStrength
        val releaseDisplacement = displacement
        val remainingTravel = (fullHeight - releaseDisplacement).coerceAtLeast(1f)
        val launchVelocity = upwardVelocity.coerceAtMost(fullHeight * 4f)
        settleJob[0] = animationScope.launch {
            Animatable(displacement).animateTo(
                targetValue = fullHeight,
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = 420f,
                ),
                initialVelocity = launchVelocity,
            ) {
                displacement = value.coerceIn(0f, fullHeight)
                // Hold the release energy through most of the exit, then
                // collapse it over the final 22% of remaining travel.
                // This ties the last motion frame to veil geometry
                // instead of guessing at a fixed delay.
                val remainingFraction = (
                    (fullHeight - displacement) / remainingTravel
                ).coerceIn(0f, 1f)
                effectStrength = peakEffectStrength *
                    (remainingFraction / 0.22f).coerceIn(0f, 1f)
            }
            effectStrength = 0f
            displacement = fullHeight
            commitInFlight[0] = false
            revealCommitting = false
            currentFinished()
        }
    }

    val lastDismissHandled = remember { intArrayOf(dismissSignal) }
    LaunchedEffect(dismissSignal, eligible, motion.height) {
        if (dismissSignal != lastDismissHandled[0]) {
            val gentle = currentDismissGentle
            if (dismissSignal > 0 && eligible && !commitInFlight[0] && motion.height > 0f) {
                lastDismissHandled[0] = dismissSignal
                settleJob[0]?.cancel(); hintJob[0]?.cancel(); motion.hint = 0f
                commitReveal(motion.height, 0f, gentle = gentle)
            } else if (!gentle || dismissSignal == 0) {
                lastDismissHandled[0] = dismissSignal
            }
        }
    }

    fun settleBackToRest() {
        if (!ValueAnimator.areAnimatorsEnabled()) {
            effectStrength = 0f
            displacement = 0f
            return
        }
        settleJob[0] = animationScope.launch {
            coroutineScope {
                launch {
                    Animatable(effectStrength).animateTo(0f, tween(160)) {
                        effectStrength = value
                    }
                }
                Animatable(displacement).animateTo(
                    targetValue = 0f,
                    animationSpec = spring(
                        dampingRatio = Spring.DampingRatioNoBouncy,
                        stiffness = 420f,
                    ),
                ) {
                    displacement = value.coerceAtLeast(0f)
                }
            }
            displacement = 0f
            effectStrength = 0f
        }
    }

    val gesture = Modifier.pointerInput(eligible, densityScale) {
        if (!eligible) return@pointerInput
        val velocityThresholdPx = COMMIT_VELOCITY_DP_PER_SECOND * densityScale
        awaitEachGesture {
            val down = awaitFirstDown(
                requireUnconsumed = false,
                pass = PointerEventPass.Initial,
            )
            // Any touch on the veil (including scrolling cards) quiets the idle hint.
            lastTouchMs[0] = SystemClock.uptimeMillis()
            if (commitInFlight[0] || currentSuppressAffordance || motion.excludes(down.position)) {
                return@awaitEachGesture
            }
            // Read current viewport height per gesture so rotation never leaves stale travel bounds.
            val fullHeight = size.height.toFloat().coerceAtLeast(1f)

            val velocityTracker = VelocityTracker().apply {
                addPosition(down.uptimeMillis, down.position)
            }
            settleJob[0]?.cancel()
            settleJob[0] = null
            // Take over an idle hint mid-breath: fold its lift into the
            // gesture so the veil never jumps under the finger.
            hintJob[0]?.cancel()
            hintJob[0] = null
            if (motion.hint != 0f) {
                displacement = (displacement + motion.hint).coerceAtLeast(0f)
                motion.hint = 0f
            }
            val originDisplacement = displacement
            var total = Offset.Zero
            var dragging = false
            var cancelled = false

            while (true) {
                val event = awaitPointerEvent(PointerEventPass.Initial)
                if (event.changes.count { it.pressed } > 1) {
                    cancelled = true
                    event.changes.forEach { it.consume() }
                    break
                }
                val change = event.changes.firstOrNull { it.id == down.id }
                if (change == null) {
                    cancelled = true
                    break
                }
                velocityTracker.addPosition(change.uptimeMillis, change.position)
                val delta = change.positionChange()
                total += delta

                val upwardTravel = -total.y
                if (
                    !dragging &&
                    upwardTravel > viewConfiguration.touchSlop &&
                    upwardTravel > abs(total.x) * 1.15f
                ) {
                    dragging = true
                    Log.i(TAG, "fullscreen reveal gesture acquired")
                }
                if (dragging) {
                    change.consume()
                    if (change.pressed) {
                        displacement = (
                            originDisplacement - total.y - viewConfiguration.touchSlop
                        ).coerceIn(0f, fullHeight)
                        val upwardVelocity = (-velocityTracker.calculateVelocity().y).coerceAtLeast(0f)
                        effectStrength = effectStrengthFor(upwardVelocity, densityScale)
                    }
                }
                if (!change.pressed) break
            }

            if (!dragging) {
                // If a tap interrupted an idle hint breath, settle the folded displacement back to rest.
                if (displacement > 0f || effectStrength > 0f) settleBackToRest()
                return@awaitEachGesture
            }
            val upwardVelocity = if (cancelled) 0f else {
                (-velocityTracker.calculateVelocity().y).coerceAtLeast(0f)
            }
            val commit = !cancelled && shouldCommitReveal(
                displacement = displacement,
                viewportHeight = fullHeight,
                upwardVelocity = upwardVelocity,
                velocityThreshold = velocityThresholdPx,
            )

            if (commit) {
                commitReveal(fullHeight, upwardVelocity)
            } else {
                Log.i(TAG, "reveal cancelled; veil returning to rest")
                settleBackToRest()
            }
        }
    }

    // This outer shell remains stationary and input-owning. Only the inner
    // visual layer moves, so the same finger coordinates stay stable.
    val affordanceRisePx = with(density) { 10.dp.roundToPx() }
    val affordanceFadePx = with(density) { 72.dp.toPx() }
    CompositionLocalProvider(LocalPortalVeil provides motion) {
        Box(
            Modifier
                .fillMaxSize()
                .onSizeChanged { motion.height = it.height.toFloat() }
                .onGloballyPositioned { motion.shellOrigin = it.positionInRoot() }
                .semantics {
                    if (eligible && !suppressAffordance) {
                        onClick(label = "Enter Portal") {
                            if (commitInFlight[0] || motion.height <= 0f) return@onClick false
                            settleJob[0]?.cancel()
                            hintJob[0]?.cancel()
                            motion.hint = 0f
                            commitReveal(motion.height, 0f)
                            true
                        }
                    }
                }
                .then(gesture),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .graphicsLayer { translationY = -size.height * entrance.value }
                    .then(motionLayer)
                    .then(modifier),
            ) {
                content()
                AnimatedVisibility(
                    visible = eligible && !suppressAffordance && !revealCommitting,
                    enter = fadeIn(tween(520, delayMillis = 60, easing = PortalEmphasizedDecelerate)) +
                        slideInVertically(
                            animationSpec = tween(640, delayMillis = 20, easing = PortalEmphasizedDecelerate),
                            initialOffsetY = { affordanceRisePx * 2 },
                        ) + scaleIn(
                            animationSpec = tween(640, delayMillis = 20, easing = PortalEmphasizedDecelerate),
                            initialScale = 0.96f,
                        ),
                    exit = fadeOut(tween(140)) +
                        slideOutVertically(tween(160)) { affordanceRisePx / 2 } +
                        scaleOut(tween(160), targetScale = 0.985f),
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        // The instruction dissolves as the finger takes over.
                        .graphicsLayer {
                            val fade = (motion.gesture / affordanceFadePx).coerceIn(0f, 1f)
                            alpha = 1f - fade
                            translationY = -fade * affordanceRisePx
                        },
                ) {
                    PortalHomeGestureAffordance(ink = motion.ink, sweepKey = sweepKey) {
                        if (!commitInFlight[0] && motion.height > 0f) {
                            settleJob[0]?.cancel(); hintJob[0]?.cancel(); motion.hint = 0f
                            commitReveal(motion.height,0f)
                        }
                    }
                }
            }
        }
    }
}

internal fun shouldCommitReveal(
    displacement: Float,
    viewportHeight: Float,
    upwardVelocity: Float,
    velocityThreshold: Float,
): Boolean {
    if (viewportHeight <= 0f) return false
    return displacement.coerceAtLeast(0f) >= viewportHeight * COMMIT_TRAVEL_FRACTION ||
        upwardVelocity >= velocityThreshold
}

internal fun effectStrengthFor(upwardVelocityPx: Float, density: Float): Float {
    val velocityDp = upwardVelocityPx / density.coerceAtLeast(0.1f)
    return ((velocityDp - EFFECT_START_DP_PER_SECOND) /
        (EFFECT_FULL_DP_PER_SECOND - EFFECT_START_DP_PER_SECOND)).coerceIn(0f, 1f)
}

@Composable
private fun PortalHomeGestureAffordance(ink: Color, sweepKey: Int, onEnter: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale = animateFloatAsState(if (pressed) 0.96f else 1f, spring(dampingRatio = 0.86f, stiffness = 550f), label = "veil affordance press")
    val sweep = remember { Animatable(0f) }
    val sweepLayer = rememberPortalAffordanceSweepLayer { sweep.value }

    // Entrance, then one glint with every idle hint: light crosses the
    // instruction as the veil breathes.
    LaunchedEffect(sweepKey) {
        if (ValueAnimator.areAnimatorsEnabled()) {
            sweep.snapTo(0f)
            sweep.animateTo(1f, tween(if (sweepKey == 0) 560 else 900, easing = FastOutSlowInEasing))
        } else {
            sweep.snapTo(1f)
        }
        if (sweepKey == 0) Log.i(TAG, "final affordance entrance sweep settled; shader dormant")
    }

    Column(
        modifier = Modifier
            .windowInsetsPadding(WindowInsets.navigationBars.union(WindowInsets.displayCutout))
            .padding(bottom = 16.dp)
            .graphicsLayer { scaleX = scale.value; scaleY = scale.value }
            .clickable(
                interactionSource = interaction,
                indication = null,
                role = androidx.compose.ui.semantics.Role.Button,
                onClickLabel = "Enter Portal",
                onClick = onEnter,
            )
            .padding(horizontal = 16.dp, vertical = 8.dp)
            .then(sweepLayer),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(
            text = "Swipe up to enter Portal",
            color = ink.copy(alpha = 0.62f),
            fontSize = 11.sp,
            fontWeight = FontWeight.Medium,
        )
        Spacer(Modifier.height(8.dp))
        Box(
            Modifier
                .size(width = 104.dp, height = 5.dp)
                .background(
                    ink.copy(alpha = 0.72f),
                    RoundedCornerShape(50),
                ),
        )
    }
}

/**
 * Six-sample vertical smear adapted from the MIT MotionBlur.kt sampling idea
 * in mejdi14/Android-AGSL-Shader-Playground. Portal uses a bounded global
 * velocity scalar and a lower-edge falloff rather than a pointer-local field.
 * See third_party/android-agsl-shader-playground.
 */
private class FeatherBrushCache(
    var height: Float = -1f,
    var band: Float = -1f,
    var brush: Brush? = null,
)

@Composable
private fun rememberPortalVeilMotionLayer(
    motion: PortalVeilMotion,
    strength: () -> Float,
): Modifier {
    val density = LocalDensity.current
    val maxSmearPx = with(density) { MAX_SMEAR.toPx() }
    val shader = if (Build.VERSION.SDK_INT >= 33) {
        remember { VeilShader.create(VEIL_MOTION_SHADER) }
    } else null
    val featherCache = remember { FeatherBrushCache() }

    return Modifier
        .graphicsLayer {
            translationY = -motion.lift
            // Only allocate a fullscreen Offscreen FBO when actively lifted enough to feather.
            compositingStrategy = if (motion.featherBand > 1f) {
                CompositingStrategy.Offscreen
            } else {
                CompositingStrategy.Auto
            }
            val amount = strength().coerceIn(0f, 1f)
            if (Build.VERSION.SDK_INT >= 33 && shader != null && amount > 0.005f && size.width > 1f && size.height > 1f) {
                renderEffect = shader.effect(size, "strength", amount, "maxSmear", maxSmearPx)
            } else {
                renderEffect = null
            }
        }
        .drawWithContent {
            drawContent()
            val band = motion.featherBand
            if (band > 1f) {
                val brush = if (featherCache.brush != null && featherCache.height == size.height && featherCache.band == band) {
                    featherCache.brush!!
                } else {
                    Brush.verticalGradient(
                        0f to Color.Black,
                        0.35f to Color.Black.copy(alpha = 0.86f),
                        0.65f to Color.Black.copy(alpha = 0.5f),
                        0.85f to Color.Black.copy(alpha = 0.18f),
                        1f to Color.Transparent,
                        startY = size.height - band,
                        endY = size.height,
                    ).also {
                        featherCache.height = size.height
                        featherCache.band = band
                        featherCache.brush = it
                    }
                }
                val stripTop = (size.height - band).coerceAtLeast(0f)
                val stripHeight = (size.height - stripTop).coerceAtLeast(0f)
                if (stripHeight > 0f) {
                    drawRect(
                        brush = brush,
                        topLeft = Offset(0f, stripTop),
                        size = Size(size.width, stripHeight),
                        blendMode = BlendMode.DstIn,
                    )
                }
            }
        }
}

/**
 * Keeps RuntimeShader out of the layer lambdas, which also run before Android
 * 13. R8 merges lambdas and then casts what they captured before their first
 * line, ahead of any SDK_INT check, and a cast to a class the device lacks
 * throws NoClassDefFoundError even for null.
 */
@RequiresApi(33)
private class VeilShader(private val shader: RuntimeShader) {
    fun effect(
        size: Size,
        amountName: String,
        amount: Float,
        reachName: String,
        reach: Float,
    ): androidx.compose.ui.graphics.RenderEffect {
        shader.setFloatUniform("size", size.width, size.height)
        shader.setFloatUniform(amountName, amount)
        shader.setFloatUniform(reachName, reach)
        // Android 13+ snapshots RuntimeShader uniforms at RenderEffect creation time.
        return RenderEffect.createRuntimeShaderEffect(shader, "inputShader").asComposeRenderEffect()
    }

    companion object {
        fun create(source: String): VeilShader? =
            runCatching { VeilShader(RuntimeShader(source)) }.getOrNull()
    }
}

@Composable
private fun rememberPortalAffordanceSweepLayer(progress: () -> Float): Modifier {
    val density = LocalDensity.current
    val maxShiftPx = with(density) { 1.6.dp.toPx() }
    val shader = if (Build.VERSION.SDK_INT >= 33) {
        remember { VeilShader.create(AFFORDANCE_SWEEP_SHADER) }
    } else null

    return Modifier.graphicsLayer {
        val phase = progress().coerceIn(0f, 1f)
        if (Build.VERSION.SDK_INT >= 33 && shader != null && phase > 0.002f && phase < 0.998f && size.width > 1f && size.height > 1f) {
            renderEffect = shader.effect(size, "progress", phase, "maxShift", maxShiftPx)
        } else {
            renderEffect = null
        }
    }
}

private const val VEIL_MOTION_SHADER = """
uniform shader inputShader;
uniform float2 size;
uniform float strength;
uniform float maxSmear;

half4 main(float2 p) {
    half4 base = inputShader.eval(p);
    float trailing = mix(0.22, 1.0,
                         smoothstep(size.y * 0.08, size.y * 0.82, p.y));
    float amount = clamp(strength * trailing, 0.0, 1.0);
    if (amount <= 0.001) return base;

    float smear = maxSmear * amount;
    half4 s1 = inputShader.eval(p - float2(0.0, smear * 0.24));
    half4 s2 = inputShader.eval(p - float2(0.0, smear * 0.56));
    half4 s3 = inputShader.eval(p - float2(0.0, smear));
    half4 blurred = (base + s1 + s2 + s3) * 0.25;

    // Preserve the visible vertical smear while dropping the ineffective
    // chromatic-aberration samples.
    half3 treated = mix(blurred.rgb, base.rgb, half(0.66));
    return half4(mix(base.rgb, treated, half(amount * 0.86)),
                 max(base.a, blurred.a));
}
"""

private const val AFFORDANCE_SWEEP_SHADER = """
uniform shader inputShader;
uniform float2 size;
uniform float progress;
uniform float maxShift;

half4 main(float2 p) {
    half4 base = inputShader.eval(p);
    float centre = mix(-size.x * 0.20, size.x * 1.20, progress);
    float width = max(size.x * 0.18, 1.0);
    float normalized = abs(p.x - centre) / width;
    float band = 1.0 - smoothstep(0.12, 1.0, normalized);
    if (band <= 0.001) return base;

    half4 refracted = inputShader.eval(p + float2(maxShift * band, 0.0));
    half3 ivory = half3(0.945, 0.922, 0.867);
    half3 orange = half3(0.941, 0.475, 0.286);
    half3 lit = mix(base.rgb, refracted.rgb, half(band * 0.28));
    lit += ivory * half(band * 0.12) * base.a;
    lit += orange * half(band * 0.055) * base.a;
    return half4(lit, max(base.a, refracted.a));
}
"""
