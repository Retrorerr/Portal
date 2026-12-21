package app.polarbear.setup.components

import android.graphics.RenderEffect
import android.graphics.RuntimeShader
import android.os.Build
import android.util.Log
import androidx.annotation.RequiresApi
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.asComposeRenderEffect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.offset

/**
 * A sideways scroller whose contents blur and fade away towards a side that
 * has more beyond it, instead of ending in a hard cut. A side with nothing
 * more stays sharp. Before Android 13 the sides only fade.
 *
 * The scroller runs [bleed] past its place on both sides, so that contents at
 * rest line up with what is around them and blur in the margin; and [swell]
 * past it above and below, for contents that grow. Neither takes up room.
 */
@Composable
internal fun Modifier.sideScroll(
    state: ScrollState,
    band: Dp,
    blur: Dp,
    bleed: Dp = 0.dp,
    swell: Dp = 0.dp,
): Modifier {
    val effect = remember {
        if (Build.VERSION.SDK_INT >= 33) SideBlur.create() else null
    }
    val edges = if (effect != null && Build.VERSION.SDK_INT >= 33) {
        Modifier.graphicsLayer {
            val bandPx = band.toPx().coerceAtMost(size.width * 0.3f)
            renderEffect = effect.at(size, bandPx, blur.toPx(), state.leftEdge(bandPx), state.rightEdge(bandPx))
        }
    } else {
        Modifier.sideFade(state, band)
    }
    return layout { measurable, limits ->
        val x = bleed.roundToPx()
        val y = swell.roundToPx()
        val placeable = measurable.measure(limits.offset(x * 2, y * 2))
        layout((placeable.width - x * 2).coerceAtLeast(0), (placeable.height - y * 2).coerceAtLeast(0)) {
            placeable.place(-x, -y)
        }
    }
        .quietSemanticsWhileScrolling(state)
        .then(edges)
        .horizontalScroll(state)
        .padding(horizontal = bleed, vertical = swell)
}

/** How far each side's effect is in, 0 to 1: it follows the first stretch of scrolling. */
private fun ScrollState.leftEdge(band: Float): Float =
    if (band <= 0f) 0f else (value / band).coerceIn(0f, 1f)

private fun ScrollState.rightEdge(band: Float): Float =
    if (band <= 0f || maxValue == Int.MAX_VALUE) 0f else ((maxValue - value) / band).coerceIn(0f, 1f)

private fun Modifier.sideFade(state: ScrollState, band: Dp): Modifier =
    graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
        .drawWithCache {
            val bandPx = band.toPx().coerceAtMost(size.width * 0.3f)
            onDrawWithContent {
                drawContent()
                val left = state.leftEdge(bandPx)
                val right = state.rightEdge(bandPx)
                if (bandPx < 1f || (left <= 0f && right <= 0f)) return@onDrawWithContent
                val stop = bandPx / size.width
                drawRect(
                    Brush.horizontalGradient(
                        0f to Color.Black.copy(alpha = 1f - left),
                        stop to Color.Black,
                        1f - stop to Color.Black,
                        1f to Color.Black.copy(alpha = 1f - right),
                    ),
                    blendMode = BlendMode.DstIn,
                )
            }
        }

/**
 * A blur whose radius grows from nothing at the band's inner end to its most
 * at the side. Two passes, one per direction; outside the bands each pixel is
 * read once. The effect is rebuilt only while a side comes in or goes, so
 * the rest of a scroll reuses it.
 */
@RequiresApi(33)
private class SideBlur(private val across: RuntimeShader, private val down: RuntimeShader) {
    private var key: List<Float>? = null
    private var made: androidx.compose.ui.graphics.RenderEffect? = null

    fun at(size: Size, band: Float, radius: Float, left: Float, right: Float): androidx.compose.ui.graphics.RenderEffect? {
        if (size.width < 2f || size.height < 2f || band < 1f || (left <= 0f && right <= 0f)) return null
        val wanted = listOf(size.width, size.height, band, radius, left, right)
        if (wanted == key) return made
        for (shader in arrayOf(across, down)) {
            shader.setFloatUniform("width", size.width)
            shader.setFloatUniform("band", band)
            shader.setFloatUniform("radius", radius)
            shader.setFloatUniform("sides", left, right)
        }
        across.setFloatUniform("direction", 1f, 0f)
        across.setFloatUniform("fades", 0f)
        down.setFloatUniform("direction", 0f, 1f)
        down.setFloatUniform("fades", 1f)
        key = wanted
        made = RenderEffect.createChainEffect(
            RenderEffect.createRuntimeShaderEffect(down, "content"),
            RenderEffect.createRuntimeShaderEffect(across, "content"),
        ).asComposeRenderEffect()
        return made
    }

    companion object {
        fun create(): SideBlur? =
            runCatching { SideBlur(RuntimeShader(SIDE_BLUR), RuntimeShader(SIDE_BLUR)) }
                .onFailure { Log.w("PortalSideScroll", "side blur unavailable", it) }
                .getOrNull()
    }
}

private const val SIDE_BLUR = """
uniform shader content;
uniform float width;
uniform float band;
uniform float radius;
uniform float2 sides;
uniform float2 direction;
uniform float fades;
half4 main(float2 p) {
    float2 near = 1.0 - clamp(float2(p.x, width - p.x) / band, 0.0, 1.0);
    float amount = max(near.x * sides.x, near.y * sides.y);
    if (amount <= 0.0) return content.eval(p);
    float reach = radius * amount;
    half4 sum = content.eval(p);
    float total = 1.0;
    if (reach > 0.5) {
        for (int i = 1; i <= 8; i++) {
            float t = float(i) / 8.0;
            float weight = exp(-3.0 * t * t);
            float2 off = direction * (t * reach);
            float2 a = p + off;
            float2 b = p - off;
            a.x = min(a.x, width - 0.5);
            b.x = max(b.x, 0.5);
            sum += (content.eval(a) + content.eval(b)) * half(weight);
            total += 2.0 * weight;
        }
        sum /= half(total);
    }
    // Gone at the side itself, whole again well inside the band.
    float shown = 1.0 - fades * smoothstep(0.25, 1.0, amount);
    return sum * half(shown);
}
"""
