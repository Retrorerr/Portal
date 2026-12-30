package app.polarbear.setup.components

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import app.polarbear.setup.PortalColors
import app.polarbear.setup.PortalPalette

/** Shared setup and install track. The caller owns progress and its easing. */
@Composable
internal fun InstallProgressTrack(
    progressState: State<Float>,
    palette: PortalPalette,
    moving: Boolean,
    modifier: Modifier = Modifier,
    failed: Boolean = false,
) {
    val glint = if (moving) {
        rememberAmbientLoop(1_700, easing = PortalEmphasized, restMs = 900, fps = SPINNER_LOOP_FPS)
    } else null
    val band = with(LocalDensity.current) { 120.dp.toPx() }
    val sheen = remember(band) {
        Brush.horizontalGradient(
            0f to Color.Transparent,
            0.5f to PortalColors.Ivory.copy(alpha = 0.34f),
            1f to Color.Transparent,
            startX = -band / 2f,
            endX = band / 2f,
        )
    }
    val strength = animateFloatAsState(if (failed) 0.45f else 1f, tween(420), label = "progress fill strength")
    Canvas(modifier.fillMaxWidth().height(10.dp)) {
        val progress = progressState.value.coerceIn(0f, 1f)
        drawRoundRect(palette.textPrimary.copy(alpha = 0.075f), cornerRadius = CornerRadius(size.height / 2f))
        val width = size.width * progress
        if (width <= 0f) return@Canvas
        val fill = Size(width, size.height)
        val radius = CornerRadius(minOf(size.height, width) / 2f)
        drawRoundRect(palette.accent.copy(alpha = strength.value), size = fill, cornerRadius = radius)
        accentLight(Offset.Zero, fill, radius, strength.value)
        if (glint != null && progress < 1f) {
            val centre = -band + (size.width + band * 2f) * glint.value
            if (centre + band / 2f <= 0f || centre - band / 2f >= width) return@Canvas
            // Move the cached gradient while keeping the rounded fill fixed.
            translate(left = centre) {
                drawRoundRect(sheen, topLeft = Offset(-centre, 0f), size = fill, cornerRadius = radius)
            }
        }
    }
}
