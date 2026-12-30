package app.polarbear.setup.components

// The optional-app list of the setup Apps stage: category headings and a row
// per app with a checkbox. The heading and the size format are shared with
// the Apps card on the veil.

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathMeasure
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.setup.EssentialApp
import app.polarbear.setup.PortalColors
import app.polarbear.setup.PortalPalette

/** Small-caps group heading inside an app list. */
@Composable
internal fun CategoryLabel(label: String, palette: PortalPalette, modifier: Modifier = Modifier) {
    Text(
        text = label.uppercase(),
        modifier = modifier.padding(start = 14.dp, top = 10.dp, bottom = 2.dp),
        color = palette.textSecondary.copy(alpha = 0.75f),
        fontSize = 10.sp,
        fontWeight = FontWeight.SemiBold,
        letterSpacing = 1.2.sp,
        maxLines = 1,
    )
}

/** One optional app: icon, name, what it is and its size, and a checkbox. */
@Composable
internal fun AppSelectionRow(
    app: EssentialApp,
    icon: ImageBitmap?,
    checked: Boolean,
    onToggle: () -> Unit,
    palette: PortalPalette,
    enabled: Boolean,
    modifier: Modifier = Modifier,
) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val pressScale = animateFloatAsState(if (enabled && pressed) 0.985f else 1f, tween(110), label = "app row press")
    val fill = animateColorAsState(
        when {
            checked -> palette.accent.copy(alpha = if (palette.isDark) 0.11f else 0.09f)
            enabled && pressed -> palette.pressedFill
            else -> palette.accent.copy(alpha = 0f)
        },
        tween(200),
        label = "selected row",
    )
    val rowShape = remember { RoundedCornerShape(18.dp) }
    Row(
        modifier
            .fillMaxWidth()
            .graphicsLayer {
                if (!app.available) alpha = 0.55f
                val s = pressScale.value
                scaleX = s
                scaleY = s
            }
            .clip(rowShape)
            .drawBehind { drawRect(fill.value) }
            .toggleable(
                value = checked,
                enabled = enabled,
                interactionSource = tap,
                indication = null,
                role = Role.Checkbox,
                onValueChange = { onToggle() },
            )
            .semantics {
                stateDescription = when {
                    !app.available -> app.unavailableReason ?: "Unavailable"
                    checked -> "Selected"
                    else -> "Not selected"
                }
            }
            .padding(start = 12.dp, end = 12.dp, top = 8.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(30.dp), contentAlignment = Alignment.Center) {
            if (icon != null) {
                Image(
                    bitmap = icon,
                    contentDescription = null,
                    contentScale = ContentScale.Fit,
                    modifier = Modifier.size(30.dp),
                )
            }
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(
                app.name,
                color = palette.textPrimary,
                fontSize = 14.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                app.unavailableReason ?: "${app.blurb} · ${formatInstalledSize(app.installedMb)}",
                color = palette.textSecondary,
                fontSize = 11.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Spacer(Modifier.width(8.dp))
        SelectionCheck(checked, palette, enterMillis = 360, exitMillis = 200)
    }
}

/** The app and file pickers share the same check geometry, with different timings. */
@Composable
internal fun SelectionCheck(checked: Boolean, palette: PortalPalette, enterMillis: Int, exitMillis: Int) {
    val check = animateFloatAsState(
        if (checked) 1f else 0f,
        if (checked) tween(enterMillis, easing = PortalEmphasized) else tween(exitMillis, easing = PortalEmphasizedAccelerate),
        label = "check",
    )
    Spacer(Modifier.size(20.dp).drawWithCache {
        val corner = CornerRadius(6.dp.toPx())
        val outline = Stroke(1.dp.toPx())
        val ink = Stroke(2.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round)
        val path = Path().apply {
            moveTo(size.width * 0.25f, size.height * 0.52f)
            lineTo(size.width * 0.44f, size.height * 0.70f)
            lineTo(size.width * 0.76f, size.height * 0.31f)
        }
        val measure = PathMeasure().apply { setPath(path, false) }
        val drawn = Path()
        onDrawBehind {
            val c = check.value
            drawRoundRect(palette.textSecondary.copy(alpha = 0.45f), cornerRadius = corner, style = outline)
            val boxFill = (c * 1.8f).coerceIn(0f, 1f)
            if (boxFill > 0.001f) drawRoundRect(palette.accent, cornerRadius = corner, alpha = boxFill)
            accentLight(Offset.Zero, size, corner, boxFill)
            val tick = ((c - 0.2f) / 0.8f).coerceIn(0f, 1f)
            if (tick > 0f) {
                drawn.rewind()
                measure.getSegment(0f, measure.length * tick, drawn, true)
                drawPath(drawn, PortalColors.Charcoal, style = ink)
            }
        }
    })
}

internal fun formatInstalledSize(mb: Int): String =
    if (mb >= 1000) "%.1f\u00a0GB".format(mb / 1000f) else "$mb\u00a0MB"
