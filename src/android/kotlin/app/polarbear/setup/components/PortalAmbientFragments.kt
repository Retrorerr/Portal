package app.polarbear.setup.components

import android.animation.ValueAnimator
import android.graphics.RenderEffect
import android.graphics.RuntimeShader
import android.graphics.Shader
import android.os.Build
import android.util.Log
import androidx.annotation.RequiresApi
import androidx.compose.animation.core.*
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathMeasure
import androidx.compose.ui.graphics.asComposeRenderEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import app.polarbear.setup.APERTURE_PATH
import app.polarbear.setup.THRESHOLD_PATH
import app.polarbear.setup.PortalColors
import app.polarbear.setup.PortalDimens
import kotlinx.coroutines.delay
import kotlin.math.PI
import kotlin.math.ceil
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.sin

private const val SCENE_SCALE = 0.25f
private const val STRONG_SCALE = 0.25f
private const val TAU = (PI * 2).toFloat()
private const val SCATTER_DURATION_MS = 720
// Drift clock step: shapes move <0.5 quarter-res px per 32ms under heavy blur.
private const val AMBIENT_FRAME_MS = 32L
private const val TAG = "PortalAmbient"

private class FrostMaskCache(
    var bounds: Rect = Rect.Zero,
    var unit: Float = 0f,
    var cornerPx: Float = 0f,
)

private data class Drift(
    val start: Float, val end: Float, val orange: Boolean,
    val extent: Float, val opacity: Float, val angle: Float,
    val seed: Float, val paceSec: Int,
)

private data class ScatterOrigin(
    val x: Float,
    val y: Float,
    val phase: Float,
    val travelX: Float,
    val travelY: Float,
)

private val SCATTER_ANGLE_OFFSETS = floatArrayOf(-13f, 10f, -18f, 16f, -8f, 20f, -15f)
private val SCATTER_DISTANCE_FACTORS = floatArrayOf(2.10f, 2.34f, 2.22f, 2.46f, 2.18f, 2.52f, 2.38f)
private val SCATTER_EASING = CubicBezierEasing(0.55f, 0f, 0.90f, 0.38f)

// Five ivory aperture sections and two orange thresholds. Fragment shapes,
// opacities and base orientations are unchanged; only how they travel.
// Each piece traverses its own deterministic closed wandering loop (see
// LoopPath): 8 broadly spread waypoints, no card-centred anchors, so
// crossings behind the installer happen naturally. paceSec preserves the
// previous relative speed ratios exactly (faster pieces stay faster by the
// same factor); the global mean is calibrated ~15% below the previous drift.
private val DRIFTS = listOf(
    Drift(0.00f, 0.46f, false, 1.32f, 0.042f, -28f, 0.7f, 23),
    Drift(0.49f, 0.96f, false, 1.18f, 0.032f,  38f, 2.3f, 19),
    Drift(0.12f, 0.58f, false, 0.93f, 0.054f, -64f, 4.1f, 29),
    Drift(0.43f, 0.83f, false, 0.78f, 0.064f,  74f, 1.9f, 25),
    Drift(0.68f, 1.00f, false, 1.04f, 0.037f, 148f, 3.3f, 31),
    Drift(0.00f, 1.00f, true,  1.75f, 0.055f, -42f, 5.6f, 21),
    Drift(0.00f, 0.76f, true,  1.40f, 0.037f, 112f, 0.3f, 27),
)

// Mean translation speed in min-dimension fractions per second.
private const val BASE_SPEED = 0.041f
private const val REF_PACE_SEC = 25f
private const val WAYPOINTS = 8
private const val SAMPLES_PER_SEGMENT = 20

// Deterministic closed wandering loop: a uniform Catmull-Rom spline through
// seeded, broadly spread waypoints (golden-angle steps, so no clustering),
// traversed at uniform arc-length speed. Closed C1 tangents mean direction
// only ever changes through smooth curvature: the piece always drifts
// forward at constant speed — never braking to zero, never reversing back
// down its path, no ping-pong, no heading jumps, no orbit or figure-eight.
// Monotonic progress also means a path is never retraced backwards, and the
// long irregular loops (roughly a minute or more each, all different) do
// not perceptibly repeat during ordinary setup use. Bounded sums of curve
// samples only — no random walk, no accumulated state.
private class LoopPath private constructor(
    val xs: FloatArray,
    val ys: FloatArray,
    val cum: FloatArray,
    val total: Float,
) {
    val count: Int get() = xs.size

    companion object {
        fun forSeed(seed: Float, widthPx: Float, heightPx: Float): LoopPath {
            val wx = FloatArray(WAYPOINTS) { j -> 0.5f + 0.40f * sin(seed + j * 2.3999632f) }
            val wy = FloatArray(WAYPOINTS) { j ->
                0.5f + 0.38f * sin(seed * 1.31f + 1.0f + j * 1.4451326f)
            }
            val n = WAYPOINTS * SAMPLES_PER_SEGMENT
            val xs = FloatArray(n + 1)
            val ys = FloatArray(n + 1)
            val cum = FloatArray(n + 1)
            var k = 0
            for (i in 0 until WAYPOINTS) {
                val p0x = wx[(i + WAYPOINTS - 1) % WAYPOINTS] * widthPx
                val p1x = wx[i] * widthPx
                val p2x = wx[(i + 1) % WAYPOINTS] * widthPx
                val p3x = wx[(i + 2) % WAYPOINTS] * widthPx
                val p0y = wy[(i + WAYPOINTS - 1) % WAYPOINTS] * heightPx
                val p1y = wy[i] * heightPx
                val p2y = wy[(i + 1) % WAYPOINTS] * heightPx
                val p3y = wy[(i + 2) % WAYPOINTS] * heightPx
                for (s in 0 until SAMPLES_PER_SEGMENT) {
                    val t = s.toFloat() / SAMPLES_PER_SEGMENT
                    val t2 = t * t
                    val t3 = t2 * t
                    val x = 0.5f * ((2f * p1x) + (-p0x + p2x) * t +
                        (2f * p0x - 5f * p1x + 4f * p2x - p3x) * t2 +
                        (-p0x + 3f * p1x - 3f * p2x + p3x) * t3)
                    val y = 0.5f * ((2f * p1y) + (-p0y + p2y) * t +
                        (2f * p0y - 5f * p1y + 4f * p2y - p3y) * t2 +
                        (-p0y + 3f * p1y - 3f * p2y + p3y) * t3)
                    xs[k] = x
                    ys[k] = y
                    if (k > 0) cum[k] = cum[k - 1] + hypot(x - xs[k - 1], y - ys[k - 1])
                    k++
                }
            }
            xs[n] = xs[0]
            ys[n] = ys[0]
            cum[n] = cum[n - 1] + hypot(xs[0] - xs[n - 1], ys[0] - ys[n - 1])
            return LoopPath(xs, ys, cum, cum[n])
        }
    }

    /** Position at arc distance s (px, wraps). Dense samples make the linear blend invisible. */
    fun position(s: Float): Offset {
        if (total <= 0f || count < 2) return Offset.Zero
        var dist = s % total
        if (dist < 0f) dist += total
        var lo = 0
        var hi = count - 2
        while (lo < hi) {
            val mid = (lo + hi) ushr 1
            if (cum[mid + 1] < dist) lo = mid + 1 else hi = mid
        }
        val j = lo
        val span = cum[j + 1] - cum[j]
        val f = if (span > 0f) ((dist - cum[j]) / span).coerceIn(0f, 1f) else 0f
        return Offset(xs[j] + (xs[j + 1] - xs[j]) * f, ys[j] + (ys[j + 1] - ys[j]) * f)
    }
}

/** Two GPU blur passes over one opaque full scene, crossfaded by the
 * measured card's spatial field. The source holds the exact background
 * colour plus the seven fragments, so uniform charcoal stays exactly
 * charcoal under any influence. All motion state is read in draw;
 * CONFIGURE does not recompose with the clock.
 */
@Composable
fun PortalAmbientFragments(
    background: () -> Color,
    ink: () -> Color,
    gains: () -> Offset,
    cardBounds: () -> Rect,
    scenePx: IntSize,
    scatter: Boolean,
    cardCorner: Dp = PortalDimens.SurfaceCorner,
) {
    // Modern Pad path. Older devices keep the ordinary backdrop/light without
    // trying to instantiate RuntimeShader (no new dependency or CPU blur fallback).
    if (Build.VERSION.SDK_INT >= 33) {
        AmbientScene(background, ink, gains, cardBounds, scenePx, scatter, cardCorner)
    } else {
        Canvas(Modifier.fillMaxSize()) { drawRect(background()) }
    }
}

@RequiresApi(33)
@Composable
private fun AmbientScene(
    background: () -> Color,
    ink: () -> Color,
    gains: () -> Offset,
    cardBounds: () -> Rect,
    scenePx: IntSize,
    scatter: Boolean,
    cardCorner: Dp,
) {
    val resumed by rememberIsResumed()
    val paths = remember {
        val aperture = PathParser().parsePathString(APERTURE_PATH).toPath()
        val threshold = PathParser().parsePathString(THRESHOLD_PATH).toPath()
        val measure = PathMeasure()
        DRIFTS.map { drift ->
            measure.setPath(if (drift.orange) threshold else aperture, false)
            Path().also { measure.getSegment(measure.length * drift.start, measure.length * drift.end, it) }
        }
    }
    val centers = remember(paths) { paths.map { it.getBounds().center } }
    val stroke = remember { Stroke(54f) }
    // Drift clock paced at ~30 FPS and paused while backgrounded or scattered.
    var clockMs by remember { mutableLongStateOf(0L) }
    LaunchedEffect(scatter, resumed) {
        if (scatter || !resumed || !ValueAnimator.areAnimatorsEnabled()) return@LaunchedEffect
        var last = withFrameMillis { it }
        while (true) {
            delay(AMBIENT_FRAME_MS)
            val now = withFrameMillis { it }
            val delta = (now - last).coerceIn(0L, 120L)
            clockMs += delta
            last = now
        }
    }
    // Loops are built in real scene pixels (keyed on size, so rotation
    // rebuilds them) for exact arc-length uniformity. One clock per fragment;
    // the loop duration sets its mean speed, preserving the previous
    // relative ratios through paceSec.
    val sceneW = (scenePx.width * SCENE_SCALE).coerceAtLeast(1f)
    val sceneH = (scenePx.height * SCENE_SCALE).coerceAtLeast(1f)
    val minDim = minOf(sceneW, sceneH).coerceAtLeast(1f)
    val loops = remember(scenePx) {
        DRIFTS.map { LoopPath.forSeed(it.seed, sceneW, sceneH) }
    }
    val loopMs = remember(loops) {
        loops.mapIndexed { index, loop ->
            val meanSpeedPx = BASE_SPEED * REF_PACE_SEC / DRIFTS[index].paceSec * minDim
            ((loop.total / meanSpeedPx) * 1000f).toLong().coerceAtLeast(1000L)
        }
    }
    // Linear loop phase in [0, TAU); read in draw so only the Canvas redraws.
    fun driftPhase(index: Int): Float = (clockMs % loopMs[index]).toFloat() / loopMs[index] * TAU
    val scatterProgress = remember { Animatable(0f) }
    var scatterOrigins by remember(scenePx) { mutableStateOf<List<ScatterOrigin>?>(null) }
    LaunchedEffect(scatter) {
        if (!scatter) {
            scatterProgress.stop()
            scatterProgress.snapTo(0f)
            scatterOrigins = null
            return@LaunchedEffect
        }
        if (scatterProgress.value >= 1f) return@LaunchedEffect

        scatterProgress.stop()
        scatterProgress.snapTo(0f)
        val centreX = sceneW * 0.5f
        val centreY = sceneH * 0.5f
        val diagonal = hypot(sceneW, sceneH).coerceAtLeast(1f)
        scatterOrigins = loops.mapIndexed { index, loop ->
            val phase = driftPhase(index)
            val at = loop.position(phase / TAU * loop.total)
            var directionX = at.x - centreX
            var directionY = at.y - centreY
            var length = hypot(directionX, directionY)
            if (length < diagonal * 0.08f) {
                val fallbackAngle = DRIFTS[index].seed * 1.91f
                directionX = cos(fallbackAngle)
                directionY = sin(fallbackAngle)
                length = 1f
            }
            directionX /= length
            directionY /= length
            val offsetRadians = SCATTER_ANGLE_OFFSETS[index] * (PI.toFloat() / 180f)
            val rotatedX = directionX * cos(offsetRadians) - directionY * sin(offsetRadians)
            val rotatedY = directionX * sin(offsetRadians) + directionY * cos(offsetRadians)
            val distance = diagonal * SCATTER_DISTANCE_FACTORS[index]
            ScatterOrigin(
                x = at.x,
                y = at.y,
                phase = phase,
                travelX = rotatedX * distance,
                travelY = rotatedY * distance,
            )
        }
        Log.i(TAG, "setup READY; scattering seven ambient fragments over ${SCATTER_DURATION_MS}ms")
        if (ValueAnimator.areAnimatorsEnabled()) {
            scatterProgress.animateTo(
                targetValue = 1f,
                animationSpec = tween(SCATTER_DURATION_MS, easing = SCATTER_EASING),
            )
        } else {
            scatterProgress.snapTo(1f)
        }
        Log.i(TAG, "ambient fragment scatter complete")
    }
    val source = rememberGraphicsLayer()
    val surrounding = rememberGraphicsLayer()
    val frosted = rememberGraphicsLayer()
    val density = LocalDensity.current
    val unit = density.density * SCENE_SCALE
    val strongUnit = density.density * STRONG_SCALE
    val radiusStrong = with(density) { cardCorner.toPx() } * STRONG_SCALE
    // One AGSL crossfade mask shared by the frosted pass. It carries no
    // colour of its own: it only outputs the strong scene scaled by the
    // rounded-card influence, leaving the soft scene underneath to show
    // through everywhere else.
    val shader = remember {
        runCatching { RuntimeShader(FROST_FIELD) }
            .onFailure { Log.e(TAG, "Frost field shader failed to compile", it) }
            .getOrNull()
    }
    val softBlur = remember(unit) {
        RenderEffect.createBlurEffect(16f * unit, 16f * unit, Shader.TileMode.CLAMP).asComposeRenderEffect()
    }
    val strongBlur = remember(strongUnit) {
        RenderEffect.createBlurEffect(100f * strongUnit, 100f * strongUnit, Shader.TileMode.CLAMP)
    }
    // Mutable holder survives recomposition so only layout changes rebuild the mask effect.
    val maskCache = remember { FrostMaskCache() }
    Canvas(Modifier.fillMaxSize()) {
        if (size.width < 2f || size.height < 2f) {
            drawRect(background())
            return@Canvas
        }
        val scatterAmount = scatterProgress.value.coerceIn(0f, 1f)
        if (scatter && scatterAmount >= 1f) {
            // Once all fragments have scattered away, skip both blur passes completely.
            drawRect(background())
            return@Canvas
        }
        val sceneWidth = size.width * SCENE_SCALE
        val sceneHeight = size.height * SCENE_SCALE
        val sourceSize = IntSize(ceil(sceneWidth).toInt().coerceAtLeast(2), ceil(sceneHeight).toInt().coerceAtLeast(2))
        source.record(size = sourceSize) {
            // Complete opaque source scene: exact background colour first,
            // then the seven fragments. Both blur passes operate on this
            // same full scene, so a fragment-free region is identical
            // charcoal no matter which pass dominates it.
            drawRect(background())
            // Aperture pieces take the palette's ink; gains (x: aperture,
            // y: threshold) keep them perceptible on a bright ground.
            val apertureInk = ink()
            val gain = gains()
            val base = minOf(sceneWidth, sceneHeight)
            val capturedScatter = scatterOrigins
            DRIFTS.forEachIndexed { index, drift ->
                // Uniform forward glide along the loop: constant speed, so
                // the piece can neither stop nor reverse — heading only ever
                // changes through the spline's own smooth curvature.
                val captured = capturedScatter?.get(index)
                val phase = captured?.phase ?: driftPhase(index)
                val at = if (captured == null) {
                    loops[index].position(phase / TAU * loops[index].total)
                } else {
                    Offset(
                        captured.x + captured.travelX * scatterAmount,
                        captured.y + captured.travelY * scatterAmount,
                    )
                }
                val x = at.x
                val y = at.y
                // Extremely subtle breathing, kept from the previous tuning:
                // one slow sway per loop or slower, far too small to read as
                // translational reversal.
                val magnification = base * drift.extent / 514f * (1f + .010f * sin(2f * phase + drift.seed * 2.71828f))
                val exitAlpha = if (captured == null) 1f else {
                    (1f - ((scatterAmount - 0.80f) / 0.20f).coerceIn(0f, 1f))
                }
                translate(x, y) {
                    rotate(
                        drift.angle +
                            1.5f * sin(phase + drift.seed * 1.41421f) +
                            SCATTER_ANGLE_OFFSETS[index] * 0.55f * scatterAmount,
                        Offset.Zero,
                    ) {
                        scale(magnification, magnification, Offset.Zero) {
                            translate(-centers[index].x, -centers[index].y) {
                                drawPath(
                                    paths[index],
                                    if (drift.orange) PortalColors.Orange else apertureInk,
                                    alpha = (drift.opacity * (if (drift.orange) gain.y else gain.x) * exitAlpha)
                                        .coerceIn(0f, 1f),
                                    style = stroke,
                                )
                            }
                        }
                    }
                }
            }
        }
        // Until the card is measured there is no field to mask with: plain
        // soft surroundings. Once measured, the masked chain below replaces
        // this (and is only rebuilt when the field itself changes).
        surrounding.renderEffect = softBlur
        surrounding.record(size = sourceSize) { drawLayer(source) }
        scale(size.width / sourceSize.width, size.height / sourceSize.height, Offset.Zero) { drawLayer(surrounding) }

        val bounds = cardBounds()
        if (!bounds.isEmpty && shader != null) {
            val strongW = ceil(size.width * STRONG_SCALE).toInt().coerceAtLeast(2)
            val strongH = ceil(size.height * STRONG_SCALE).toInt().coerceAtLeast(2)
            if (bounds != maskCache.bounds || strongUnit != maskCache.unit || radiusStrong != maskCache.cornerPx) {
                shader.setFloatUniform(
                    "card",
                    bounds.left * STRONG_SCALE,
                    bounds.top * STRONG_SCALE,
                    bounds.right * STRONG_SCALE,
                    bounds.bottom * STRONG_SCALE,
                )
                shader.setFloatUniform("corner", radiusStrong)
                shader.setFloatUniform("feather", 190f * strongUnit)
                frosted.renderEffect = RenderEffect.createChainEffect(
                    RenderEffect.createRuntimeShaderEffect(shader, "scene"),
                    strongBlur,
                ).asComposeRenderEffect()
                maskCache.bounds = bounds
                maskCache.unit = strongUnit
                maskCache.cornerPx = radiusStrong
            }
            val downScale = STRONG_SCALE / SCENE_SCALE
            frosted.record(size = IntSize(strongW, strongH)) {
                scale(downScale, downScale, Offset.Zero) { drawLayer(source) }
            }
            scale(size.width / strongW, size.height / strongH, Offset.Zero) { drawLayer(frosted) }
        }
    }
}

// Frost crossfade mask over the strong-blurred full scene. The blurred
// scene is sampled BEFORE masking, so no rectangular clipping seam can
// reveal the two passes. This shader carries no colour of its own: it
// outputs the strong scene premultiplied by the rounded-card influence, so
// compositing over the opaque soft scene yields exactly
// soft * (1 - influence) + strong * influence. Both layers contain the same
// opaque base colour, so uniform charcoal stays exactly charcoal regardless
// of influence — the field cannot tint, darken, brighten, desaturate, or
// otherwise modify the scene. Premultiplied alpha is preserved.
private const val FROST_FIELD = """
uniform shader scene;
uniform float4 card;
uniform float corner;
uniform float feather;
half4 main(float2 p) {
    float2 halfSize = (card.zw - card.xy) * 0.5;
    float r = min(corner, min(halfSize.x, halfSize.y));
    float2 q = abs(p - (card.xy + card.zw) * 0.5) - halfSize + r;
    float distance = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
    float influence = 1.0 - smoothstep(0.0, feather, distance);
    // Premultiplied scale: exact for the opaque scene and still exact when
    // the ready veil tints its base translucent over the desktop frost.
    return scene.eval(p) * half(influence);
}
"""
