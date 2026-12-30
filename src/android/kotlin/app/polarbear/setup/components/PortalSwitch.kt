package app.polarbear.setup.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import app.polarbear.setup.PortalColors
import app.polarbear.setup.PortalPalette
import kotlin.math.roundToInt

private val SwitchTrackShape = RoundedCornerShape(50)

/** Compact switch for a parent that handles taps and accessibility. */
@Composable
internal fun PortalSwitch(checked: Boolean, palette: PortalPalette) {
    val travel = animateDpAsState(if (checked) 18.dp else 0.dp, spring(dampingRatio = 0.8f, stiffness = 700f), label = "switch thumb")
    val track = animateColorAsState(
        if (checked) palette.accentFill else palette.textMuted.copy(alpha = if (palette.isDark) 0.28f else 0.34f),
        tween(160),
        label = "switch track",
    )
    val thumbColor = if (palette.isDark) PortalColors.Ivory else Color.White
    Box(
        Modifier
            .size(width = 42.dp, height = 24.dp)
            .clip(SwitchTrackShape)
            .drawBehind {
                drawRect(track.value)
                accentLight(travel.value / 18.dp)
            }
            .padding(3.dp),
    ) {
        Box(
            Modifier
                .offset { IntOffset(travel.value.toPx().roundToInt(), 0) }
                .size(18.dp)
                .shadow(2.dp, CircleShape, ambientColor = palette.pillShadow, spotColor = palette.pillShadow)
                .clip(CircleShape)
                .background(thumbColor)
                .then(
                    if (palette.isDark) Modifier
                    else Modifier.border(0.5.dp, palette.surfaceBorder, CircleShape)
                ),
        )
    }
}
