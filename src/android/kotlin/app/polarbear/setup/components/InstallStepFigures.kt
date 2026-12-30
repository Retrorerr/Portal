package app.polarbear.setup.components

// Download › Unpack › Set up › Finish. Each step has a figure of what it does:
// an arrow into a tray, a box being opened, a gear, a desktop. The current one
// acts it out, and holds still while Portal waits or is paused.

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.setup.INSTALL_STEP_TITLES
import app.polarbear.setup.PortalPalette
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

private val BadgeSize = 38.dp
private const val FIGURE_PERIOD_MS = 2_400

/** Where a figure rests: whole, at the end of what it acts out. */
private const val FIGURE_REST = 0.7f

@Composable
internal fun InstallStepTrack(activeIndex: Int, failed: Boolean, moving: Boolean, palette: PortalPalette) {
    val cycle: State<Float> = if (moving) {
        rememberAmbientLoop(FIGURE_PERIOD_MS)
    } else {
        remember { mutableFloatStateOf(FIGURE_REST) }
    }
    val last = INSTALL_STEP_TITLES.lastIndex
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .semantics(mergeDescendants = true) {
                contentDescription = "Step ${minOf(activeIndex + 1, last + 1)} of ${last + 1}: ${INSTALL_STEP_TITLES[minOf(activeIndex, last)]}"
            },
    ) {
        INSTALL_STEP_TITLES.forEachIndexed { index, title ->
            val done = index < activeIndex
            val current = index == activeIndex
            val strength = animateFloatAsState(if (done || current) 1f else 0.5f, tween(420, easing = PortalEmphasized), label = "step strength")
            val filled = animateFloatAsState(if (done) 1f else 0f, tween(620, easing = PortalEmphasized), label = "step done")
            Column {
                Canvas(Modifier.size(BadgeSize)) {
                    val radius = size.minDimension / 2f
                    val f = filled.value
                    val ring = if (current) 0.55f else 0.14f
                    drawCircle(if (current) palette.accent.copy(alpha = 0.14f) else palette.textPrimary.copy(alpha = 0.05f), radius)
                    drawCircle(
                        (if (current) palette.accent else palette.textPrimary).copy(alpha = if (current && failed) 1f else ring),
                        radius - 0.75.dp.toPx(),
                        style = Stroke(1.5.dp.toPx()),
                    )
                    if (f > 0f) {
                        drawCircle(palette.accent, radius * (0.6f + 0.4f * f), alpha = f)
                        accentLight(Offset.Zero, size, CornerRadius(radius), f)
                    }
                    // Read here, in the draw phase: the figure never recomposes the track.
                    val t = if (current) cycle.value else FIGURE_REST
                    if (f < 1f) drawFigure(index, t, if (current) palette.accent else palette.textPrimary, (1f - f) * if (current) 1f else 0.55f)
                    if (f > 0f) drawTick(palette.buttonInterior, f)
                }
                Text(
                    text = title,
                    modifier = Modifier
                        .padding(top = 7.dp)
                        // Wider than its figure, it must not push the line beside it
                        // away. The ends line up with the progress bar below.
                        .layout { measurable, _ ->
                            val name = measurable.measure(Constraints())
                            val width = BadgeSize.roundToPx()
                            val room = width - name.width
                            layout(width, name.height) { name.place(if (index == 0) 0 else if (index == last) room else room / 2, 0) }
                        }
                        .graphicsLayer { alpha = strength.value },
                    fontSize = 12.sp,
                    lineHeight = 16.sp,
                    fontWeight = if (current) FontWeight.SemiBold else FontWeight.Medium,
                    color = palette.textPrimary,
                    maxLines = 1,
                )
            }
            if (index < last) {
                Canvas(Modifier.weight(1f).padding(horizontal = 8.dp).height(BadgeSize)) {
                    val y = size.height / 2f
                    val width = 2.dp.toPx()
                    drawLine(palette.textPrimary.copy(alpha = 0.1f), Offset(0f, y), Offset(size.width, y), width, StrokeCap.Round)
                    val f = filled.value
                    if (f > 0f) drawLine(palette.accent.copy(alpha = 0.7f), Offset(0f, y), Offset(size.width * f, y), width, StrokeCap.Round)
                }
            }
        }
    }
}

// Every figure is drawn on a grid of 24 by 24.

private const val LINE = 1.9f
private val FigureStroke = Stroke(LINE, cap = StrokeCap.Round, join = StrokeJoin.Round)

private val TrayPath = Path().apply { moveTo(4f, 14.5f); lineTo(4f, 20f); lineTo(20f, 20f); lineTo(20f, 14.5f) }
private val BoxPath = Path().apply { moveTo(5f, 11.5f); lineTo(5f, 20.5f); lineTo(19f, 20.5f); lineTo(19f, 11.5f) }
private val TickPath = Path().apply { moveTo(7.2f, 12.4f); lineTo(10.6f, 15.8f); lineTo(17f, 8.8f) }

/** Eight teeth around a wheel. */
private val GearPath = Path().apply {
    val teeth = 8
    val step = 2f * PI.toFloat() / teeth
    for (tooth in 0 until teeth) {
        val at = tooth * step
        fun corner(angle: Float, radius: Float) {
            val x = 12f + cos(at + angle * step) * radius
            val y = 12f + sin(at + angle * step) * radius
            if (tooth == 0 && angle == -0.27f) moveTo(x, y) else lineTo(x, y)
        }
        corner(-0.27f, 7.1f)
        corner(-0.17f, 9.9f)
        corner(0.17f, 9.9f)
        corner(0.27f, 7.1f)
    }
    close()
}

private inline fun DrawScope.onGrid(share: Float, crossinline draw: DrawScope.() -> Unit) {
    val unit = size.minDimension * share / 24f
    withTransform({
        translate(center.x - 12f * unit, center.y - 12f * unit)
        scale(unit, unit, Offset.Zero)
    }) { draw() }
}

private fun DrawScope.drawTick(ink: Color, alpha: Float) = onGrid(0.62f) {
    drawPath(TickPath, ink, alpha, Stroke(2.6f, cap = StrokeCap.Round, join = StrokeJoin.Round))
}

/** Step [index]'s figure at [t], 0 to 1, of what it acts out. */
private fun DrawScope.drawFigure(index: Int, t: Float, ink: Color, alpha: Float) = onGrid(0.6f) {
    fun eased(from: Float, to: Float) = PortalEmphasized.transform(((t - from) / (to - from)).coerceIn(0f, 1f))
    fun line(x: Float, y: Float, x2: Float, y2: Float, strength: Float = 1f) =
        drawLine(ink, Offset(x, y), Offset(x2, y2), LINE, StrokeCap.Round, alpha = alpha * strength)
    // What moves clears before it starts again.
    val staying = 1f - ((t - 0.88f) / 0.12f).coerceIn(0f, 1f)
    when (index) {
        // An arrow drops into a tray.
        0 -> {
            drawPath(TrayPath, ink, alpha, FigureStroke)
            val fall = eased(0f, 0.5f)
            val y = -7f * (1f - fall)
            val strength = fall * staying
            line(12f, 4f + y, 12f, 15f + y, strength)
            line(7.8f, 11f + y, 12f, 15f + y, strength)
            line(16.2f, 11f + y, 12f, 15f + y, strength)
        }
        // A box opens and gives up what is in it.
        1 -> {
            drawPath(BoxPath, ink, alpha, FigureStroke)
            val open = eased(0f, 0.3f) * (1f - eased(0.88f, 1f))
            val angle = PI.toFloat() * 0.72f * open
            val flap = 6.4f
            line(5f, 11.5f, 5f + cos(angle) * flap, 11.5f - sin(angle) * flap)
            line(19f, 11.5f, 19f - cos(angle) * flap, 11.5f - sin(angle) * flap)
            val rise = eased(0.2f, 0.62f)
            val y = 7f * (1f - rise)
            val strength = rise * staying
            line(12f, 15f + y, 12f, 5f + y, strength)
            line(8.8f, 8.2f + y, 12f, 5f + y, strength)
            line(15.2f, 8.2f + y, 12f, 5f + y, strength)
        }
        // A gear, which a tooth's turn brings back to where it was.
        2 -> rotate(45f * (t - FIGURE_REST), Offset(12f, 12f)) {
            drawPath(GearPath, ink, alpha, FigureStroke)
            drawCircle(ink, 3f, Offset(12f, 12f), alpha, FigureStroke)
        }
        // A desktop, with its first window opening.
        else -> {
            drawRoundRect(ink, Offset(2.5f, 3.5f), Size(19f, 13.5f), CornerRadius(2.2f), FigureStroke, alpha)
            line(12f, 17f, 12f, 20.5f)
            line(8f, 20.5f, 16f, 20.5f)
            val open = eased(0.05f, 0.5f)
            val width = 9f * open
            val height = 5.6f * open
            drawRoundRect(ink, Offset(12f - width / 2f, 10.2f - height / 2f), Size(width, height), CornerRadius(1.2f), alpha = alpha * open * staying)
        }
    }
}
