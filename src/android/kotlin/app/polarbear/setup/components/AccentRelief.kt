package app.polarbear.setup.components

// Every solid orange shape looks like the segmented control's pill: the same
// softened orange (PortalPalette.accentFill), a faint light on its upper half
// and, on buttons, the same soft shadow around it.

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

private val AccentLight = Brush.verticalGradient(listOf(Color.White.copy(alpha = 0.08f), Color.Transparent))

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
        shadowElevation = 6.dp.toPx()
        this.shape = shape
        ambientShadowColor = palette.pillShadow
        spotShadowColor = palette.pillShadow
    }
