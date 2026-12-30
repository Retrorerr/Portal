package app.polarbear.setup.components

// Orange stands slightly proud of the surface: lit from above, a touch darker
// at its foot, and on buttons a soft shadow under it. The segmented control's
// pill set the look, and every solid orange shape shares it.

import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.unit.dp
import app.polarbear.setup.PortalPalette

private val AccentLight = Brush.verticalGradient(
    0f to Color.White.copy(alpha = 0.24f),
    0.5f to Color.White.copy(alpha = 0.03f),
    1f to Color.Black.copy(alpha = 0.12f),
)

/** The light on an orange shape that fills this scope, whose clip rounds it. */
internal fun DrawScope.accentLight(amount: Float = 1f) {
    if (amount > 0.001f) drawRect(AccentLight, alpha = amount.coerceAtMost(1f))
}

/** The light on an orange shape drawn at [topLeft], over it. */
internal fun DrawScope.accentLight(topLeft: Offset, size: Size, radius: CornerRadius, amount: Float = 1f) {
    if (amount <= 0.001f || size.width <= 0f) return
    translate(topLeft.x, topLeft.y) {
        drawRoundRect(AccentLight, size = size, cornerRadius = radius, alpha = amount.coerceAtMost(1f))
    }
}

/** The shadow under an orange button, before its clip. */
internal fun Modifier.accentShadow(shape: Shape, palette: PortalPalette, lifted: Boolean = true): Modifier =
    if (!lifted) this else graphicsLayer {
        shadowElevation = 3.dp.toPx()
        this.shape = shape
        ambientShadowColor = palette.pillShadow
        spotShadowColor = palette.pillShadow
    }
