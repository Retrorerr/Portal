package app.polarbear.setup.components

// Portal-orange atmospheric border glow around primary action pills.
//
// Derived from PulsingBorderAgsl.kt in AndreFrelicot/paper-shaders-android,
// tag 0.0.3 (Apache License 2.0,
// https://github.com/AndreFrelicot/paper-shaders-android), specialized for
// Portal's monochrome orange halo:
//   - rendered into a quarter-resolution GraphicsLayer (16x fewer pixels for a
//     fully soft bloom),
//   - per-spot orbit phase, brightness mask and size are hoisted to CPU once
//     per frame instead of 16 texture fetches + trig loops per pixel,
//   - early-outs outside the halo and deep inside the opaque button interior,
//   - paced at ~30 FPS, paused when offscreen/backgrounded/zero-alpha or when
//     Android animator duration scale is 0.

import android.animation.ValueAnimator
import android.graphics.RuntimeShader
import android.os.Build
import android.util.Log
import androidx.compose.foundation.Canvas
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameMillis
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.ShaderBrush
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import kotlinx.coroutines.delay
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.sin

private const val TAG = "PortalAgslGlow"

private const val SPEED = 0.4f
private const val GLOW_SCALE = 0.5f
// Soft atmospheric glow drifts slowly; 30 Hz is visually identical to 120 Hz.
private const val GLOW_FRAME_MS = 32L
private const val FRAME_WRAP_MS = 3_600_000f

private val SPOT_COLOR_ALPHAS = floatArrayOf(1.0f, 0.7019608f, 0.4509804f, 0.2509804f)
private const val SPOT_COUNT = 16

// Precomputed deterministic seeds (matching 4 colors x 4 spots) in [0, 1).
private val SPOT_SEED_X = FloatArray(SPOT_COUNT) { idx ->
    val c = (idx / 4).toFloat()
    val s = (idx % 4).toFloat()
    val h = sin((s * 10f + 2f) * 12.9898f + (40f + c) * 78.233f) * 43758.5453f
    h - floor(h)
}
private val SPOT_SEED_DIR = FloatArray(SPOT_COUNT) { idx ->
    val c = (idx / 4).toFloat()
    val s = (idx % 4).toFloat()
    val h = sin((s * 10f + 2f) * 39.3468f + (40f + c) * 11.135f) * 43758.5453f
    if ((h - floor(h)) >= 0.5f) -1f else 1f
}
private val SPOT_SPEED = FloatArray(SPOT_COUNT) { idx ->
    val c = (idx / 4).toFloat()
    val s = (idx % 4).toFloat()
    0.1f + 0.15f * abs(sin(s * (2f + c)) * cos(s * (2f + 2.5f * c)))
}
private val SPOT_SIZE = FloatArray(SPOT_COUNT) { idx ->
    0.344f + 0.05f * SPOT_SEED_X[idx]
}

private fun fillSpotUniforms(timeSec: Float, out: FloatArray) {
    val t = 1.2f * (timeSec + 109f)
    for (idx in 0 until SPOT_COUNT) {
        val colorIdx = idx / 4
        val spotIdx = (idx % 4).toFloat()
        val colorIdxF = colorIdx.toFloat()
        val rawPhase = (SPOT_SPEED[idx] * t + SPOT_SEED_X[idx] * 3f) * SPOT_SEED_DIR[idx]
        val phase = rawPhase - floor(rawPhase)
        val wave = if (colorIdx % 2 == 0) {
            cos(t + spotIdx * (3f + 1.3f * colorIdxF))
        } else {
            sin(t + spotIdx * (5f - 1.5f * colorIdxF))
        }
        val mask = (0.5f + 0.5f * wave) * 1.5f
        val base = idx * 4
        out[base] = phase
        out[base + 1] = mask
        out[base + 2] = SPOT_SIZE[idx]
        out[base + 3] = SPOT_COLOR_ALPHAS[colorIdx]
    }
}

private const val PORTAL_GLOW_AGSL = """
const float TWO_PI = 6.28318530718;
const half3 PORTAL_RGB = half3(0.9411765, 0.4745098, 0.2862745);

uniform float2 u_resolution;
uniform float2 u_margins;
uniform float u_time;
uniform float4 u_spots[16];

// Four rotated, non-orthogonal analytic waves: C-infinity smooth everywhere,
// with zero grid axes, zero floor/fract discontinuities, and zero texture reads.
float organicCloud(float2 p, float t) {
    float w1 = sin(dot(p, float2(2.3, 1.7)) + t * 0.55);
    float w2 = sin(dot(p, float2(-1.9, 2.6)) - t * 0.48 + 1.3);
    float w3 = cos(dot(p, float2(3.1, -2.1)) + t * 0.62 - 0.7);
    float w4 = cos(dot(p, float2(-2.8, -1.5)) - t * 0.41 + 2.1);
    return 0.5 + 0.125 * (w1 + w2 + w3 + w4);
}

float roundedPill(float2 uv, float2 halfSize, float dist, float cornerDist, float thickness, float pixelStep) {
    float borderDist = abs(dist);
    float border = 1.0 - smoothstep(-thickness, thickness + pixelStep * 2.0, borderDist);
    float2 aUv = abs(uv);
    float cf = 1.0 - smoothstep(0.0, 1.0, length((aUv - halfSize) / max(thickness, 1e-4)));
    float cornerFade = smoothstep(0.0, max(thickness, pixelStep), cornerDist) * cf;
    return border + cornerFade;
}

half4 main(float2 fragCoord) {
    float2 res = max(u_resolution, float2(1.0));
    float2 norm = fragCoord / res;
    float edgeDist = min(min(norm.x, 1.0 - norm.x), min(norm.y, 1.0 - norm.y));
    float edgeFade = smoothstep(0.0, 0.14, edgeDist);
    if (edgeFade <= 0.001) {
        return half4(0.0);
    }

    float ratio = res.x / res.y;
    float2 uv = norm - 0.5;
    uv.y = -uv.y;

    float sx = max(ratio, 1.0);
    float sy = min(ratio, 1.0);
    float2 borderUV = float2(uv.x * sx, uv.y / sy);
    float2 halfSize = float2(0.5 * sx, 0.5 / sy);

    float thickness = 0.05 * min(halfSize.x, halfSize.y);
    halfSize.x *= max(1.0 - 2.0 * u_margins.x, 0.05);
    halfSize.y *= max(1.0 - 2.0 * u_margins.y, 0.05);

    float radius = min(halfSize.x, halfSize.y);
    float2 d = abs(borderUV) - halfSize + radius;
    float outsideDist = length(max(d, 0.0001)) - radius;
    float insideDist = min(max(d.x, d.y), 0.0001);
    float cornerDist = abs(min(max(d.x, d.y) - 0.45 * radius, 0.0));
    float dist = outsideDist + insideDist;

    float pixelStep = 1.0 / min(res.x, res.y);
    float border = roundedPill(borderUV, halfSize, dist, cornerDist, 3.0 * thickness, pixelStep);
    border = border * border;

    float t = 1.2 * (u_time + 109.0);
    float2 smokeUV = borderUV * 0.72;
    float c1 = organicCloud(smokeUV * 1.15, t);
    float c2 = organicCloud(smokeUV * 1.55 + float2(1.7, -1.1), -t * 0.85);
    float smoke = clamp(c1 * 1.35 - c2 * 0.65, 0.0, 1.0);
    float smokeThickness = min(0.4, max(thickness + 0.2, 0.1));
    smoke *= roundedPill(borderUV, halfSize, dist, cornerDist, smokeThickness, pixelStep);
    smoke = 1.45 * smoke * smoke;
    border = clamp(border + clamp(smoke, 0.0, 1.0), 0.0, 1.0) * edgeFade;

    if (border <= 0.002) {
        return half4(0.0);
    }

    float angle = atan(borderUV.y, borderUV.x) * (1.0 / TWO_PI);
    float blendAlpha = 0.0;
    float addAlpha = 0.0;

    for (int i = 0; i < 16; i++) {
        float4 sp = u_spots[i];
        float atg = fract(angle + sp.x);
        float sector = smoothstep(0.5 - sp.z, 0.5, atg) * (1.0 - smoothstep(0.5, 0.5 + sp.z, atg));
        sector = clamp(sector * sp.y * border, 0.0, 1.0);
        float srcA = sp.w * sector;
        blendAlpha += (1.0 - blendAlpha) * srcA;
        addAlpha += srcA;
    }

    float rawAlpha = mix(blendAlpha, addAlpha, 0.8);
    float outAlpha = clamp(rawAlpha, 0.0, 1.0);
    // Subtle triangular dither from high-frequency interleaved gradient noise (no sin overflow).
    float ign = fract(52.9829189 * fract(dot(fragCoord, float2(0.06711056, 0.00583715))));
    half dither = half(0.00390625 * (ign - 0.5));
    half3 rgb = clamp(PORTAL_RGB * half(rawAlpha) + dither * half(outAlpha), half3(0.0), half3(outAlpha));
    return half4(rgb, half(outAlpha));
}
"""

/**
 * Atmospheric Portal-orange glow around the Begin Install silhouette.
 * Emits nothing on API < 33 (the static BlurMaskFilter bloom underneath
 * remains) and disables itself silently if the shader fails to compile.
 */
@Composable
fun PortalAgslGlow(
    modifier: Modifier,
    buttonWidth: Dp,
    buttonHeight: Dp,
    margin: Dp,
    glowAlpha: Float,
) {
    PortalAgslGlow(
        modifier = modifier,
        buttonWidth = buttonWidth,
        buttonHeight = buttonHeight,
        margin = margin,
        glowAlpha = { glowAlpha },
    )
}

@Composable
fun PortalAgslGlow(
    modifier: Modifier,
    buttonWidth: Dp,
    buttonHeight: Dp,
    margin: Dp,
    glowAlpha: () -> Float,
) {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        return
    }
    val density = LocalDensity.current
    val resumed by rememberIsResumed()
    val alphaProvider by rememberUpdatedState(glowAlpha)
    val shader = remember {
        runCatching { RuntimeShader(PORTAL_GLOW_AGSL) }
            .onFailure { Log.e(TAG, "Portal glow shader failed to compile", it) }
            .getOrNull()
    } ?: return
    val brush = remember(shader) { ShaderBrush(shader) }
    val spotBuffer = remember { FloatArray(SPOT_COUNT * 4) }
    val layer = rememberGraphicsLayer()

    val marginFrac = remember(density, buttonWidth, buttonHeight, margin) {
        val canvasWPx = with(density) { (buttonWidth + margin * 2).toPx() }
        val canvasHPx = with(density) { (buttonHeight + margin * 2).toPx() }
        val marginPx = with(density) { margin.toPx() }
        val mx = if (canvasWPx > 1f) (marginPx / canvasWPx).coerceIn(0f, 0.45f) else 0.15f
        val my = if (canvasHPx > 1f) (marginPx / canvasHPx).coerceIn(0f, 0.45f) else 0.15f
        Offset(mx, my)
    }

    var frameMs by remember { mutableFloatStateOf(0f) }
    LaunchedEffect(shader, resumed) {
        if (!resumed || !ValueAnimator.areAnimatorsEnabled()) return@LaunchedEffect
        var last = withFrameMillis { it }
        while (true) {
            delay(GLOW_FRAME_MS)
            val now = withFrameMillis { it }
            if (alphaProvider() > 0.001f) {
                val delta = (now - last).coerceIn(0L, 100L)
                frameMs = (frameMs + delta * SPEED) % FRAME_WRAP_MS
            }
            last = now
        }
    }

    // Isolated graphicsLayer so glow ticks never re-rasterize sibling BlurMaskFilter blooms.
    Canvas(modifier = modifier.graphicsLayer()) {
        val currentAlpha = alphaProvider().coerceIn(0f, 1f)
        if (currentAlpha <= 0.001f || size.width < 2f || size.height < 2f) return@Canvas
        val smallW = ceil(size.width * GLOW_SCALE).toInt().coerceAtLeast(2)
        val smallH = ceil(size.height * GLOW_SCALE).toInt().coerceAtLeast(2)
        val timeSec = frameMs * 0.001f
        fillSpotUniforms(timeSec, spotBuffer)
        runCatching {
            shader.setFloatUniform("u_resolution", smallW.toFloat(), smallH.toFloat())
            shader.setFloatUniform("u_margins", marginFrac.x, marginFrac.y)
            shader.setFloatUniform("u_time", timeSec)
            shader.setFloatUniform("u_spots", spotBuffer)
            layer.alpha = currentAlpha
            layer.record(size = IntSize(smallW, smallH)) {
                drawRect(brush = brush)
            }
            scale(size.width / smallW, size.height / smallH, Offset.Zero) {
                drawLayer(layer)
            }
        }.onFailure {
            Log.e(TAG, "Portal glow draw failed", it)
        }
    }
}
