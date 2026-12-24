package app.polarbear.setup.components

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.polarbear.setup.PortalColors

internal enum class PortalGlyph {
    Veil, Report, Files, Apps, Keyboard, Controller, Options, Settings, Close, Import, Export, Parent, Home,
    Monitor, Phone, Tablet, Return, Mouse, Portal, Accessibility, Layers, Touchpad, Minimize, Info,
}

private val IconStroke = Stroke(1.5f, cap = StrokeCap.Round)
private val MarkStroke = Stroke(1.8f, cap = StrokeCap.Round)

private val FilesPath = Path().apply {
    moveTo(2f, 6f); lineTo(9f, 6f); lineTo(11f, 8f); lineTo(22f, 8f)
    lineTo(22f, 20f); lineTo(2f, 20f); close()
}

private val SettingsGearPath = Path().apply {
    moveTo(10f, 2f)
    lineTo(14f, 2f); lineTo(14.7f, 5f); lineTo(16.5f, 6f)
    lineTo(19.5f, 5.2f); lineTo(21.5f, 8.8f); lineTo(19.3f, 11f)
    lineTo(19.3f, 13f); lineTo(21.5f, 15.2f); lineTo(19.5f, 18.8f)
    lineTo(16.5f, 18f); lineTo(14.7f, 19f); lineTo(14f, 22f)
    lineTo(10f, 22f); lineTo(9.3f, 19f); lineTo(7.5f, 18f)
    lineTo(4.5f, 18.8f); lineTo(2.5f, 15.2f); lineTo(4.7f, 13f)
    lineTo(4.7f, 11f); lineTo(2.5f, 8.8f); lineTo(4.5f, 5.2f)
    lineTo(7.5f, 6f); lineTo(9.3f, 5f)
    close()
}

private val PortalAperturePath = Path().apply {
    moveTo(12.53f, 20.71f); cubicTo(10.94f, 21.28f, 9.42f, 20.71f, 8.32f, 19.28f)
    cubicTo(5.95f, 16.25f, 6.40f, 10.40f, 8.40f, 6.52f)
    cubicTo(9.91f, 3.57f, 12.45f, 2.47f, 14.49f, 3.70f)
    cubicTo(17.19f, 5.33f, 17.85f, 9.87f, 16.58f, 13.96f)
}

private val PortalThresholdPath = Path().apply {
    moveTo(16.34f, 15.80f); cubicTo(15.76f, 17.32f, 15.03f, 18.50f, 14.05f, 19.28f)
}

/** The same small stroke, corner and proportions across Portal's utility actions. */
@Composable
internal fun PortalIcon(glyph: PortalGlyph, color: Color, modifier: Modifier = Modifier, size: Dp = 20.dp) {
    Canvas(modifier.size(size)) {
        scale(this.size.width / 24f, this.size.height / 24f, pivot = Offset.Zero) {
            fun line(x: Float, y: Float, x2: Float, y2: Float) = drawLine(color, Offset(x, y), Offset(x2, y2), 1.5f, StrokeCap.Round)
            fun box(x: Float, y: Float, w: Float, h: Float, r: Float = 2f) = drawRoundRect(
                color, Offset(x, y), Size(w, h), CornerRadius(r), style = IconStroke,
            )
            when (glyph) {
                PortalGlyph.Files -> drawPath(FilesPath, color, style = IconStroke)
                PortalGlyph.Apps -> {
                    box(3f, 3f, 7f, 7f); box(14f, 3f, 7f, 7f)
                    box(3f, 14f, 7f, 7f); box(14f, 14f, 7f, 7f)
                }
                PortalGlyph.Keyboard -> {
                    box(2f, 5f, 20f, 14f)
                    line(6f, 9f, 7f, 9f); line(10f, 9f, 11f, 9f); line(14f, 9f, 15f, 9f); line(18f, 9f, 19f, 9f)
                    line(6f, 12f, 7f, 12f); line(10f, 12f, 11f, 12f); line(14f, 12f, 15f, 12f); line(18f, 12f, 19f, 12f)
                    line(7f, 16f, 17f, 16f)
                }
                PortalGlyph.Veil -> { box(4f, 2f, 16f, 20f, 3f); line(8f, 7f, 12f, 11f); line(12f, 11f, 16f, 7f); line(8f, 16f, 16f, 16f) }
                PortalGlyph.Report -> {
                    line(6f, 3f, 6f, 21f); line(6f, 4f, 18f, 4f); line(18f, 4f, 15f, 8.5f)
                    line(15f, 8.5f, 18f, 13f); line(18f, 13f, 6f, 13f)
                }
                PortalGlyph.Controller -> {
                    box(2f, 6f, 20f, 12f, 5f); line(6f, 12f, 10f, 12f); line(8f, 10f, 8f, 14f)
                    line(15f, 10f, 17f, 10f); line(17f, 14f, 19f, 14f)
                }
                PortalGlyph.Options -> {
                    line(3f, 5f, 6f, 5f); line(10f, 5f, 21f, 5f); box(6f, 3f, 4f, 4f, 1f)
                    line(3f, 12f, 14f, 12f); line(18f, 12f, 21f, 12f); box(14f, 10f, 4f, 4f, 1f)
                    line(3f, 19f, 8f, 19f); line(12f, 19f, 21f, 19f); box(8f, 17f, 4f, 4f, 1f)
                }
                PortalGlyph.Settings -> {
                    drawPath(SettingsGearPath, color, style = IconStroke)
                    drawCircle(color, radius = 3f, center = Offset(12f, 12f), style = IconStroke)
                }
                PortalGlyph.Close -> { line(6f, 6f, 18f, 18f); line(6f, 18f, 18f, 6f) }
                PortalGlyph.Import, PortalGlyph.Export -> {
                    line(3f, 16f, 3f, 21f); line(3f, 21f, 21f, 21f); line(21f, 21f, 21f, 16f)
                    line(12f, 3f, 12f, 15f)
                    val y = if (glyph == PortalGlyph.Import) 15f else 3f
                    val tail = if (glyph == PortalGlyph.Import) 10f else 8f
                    line(7f, tail, 12f, y); line(12f, y, 17f, tail)
                }
                PortalGlyph.Parent -> { line(5f, 13f, 12f, 6f); line(12f, 6f, 19f, 13f); line(12f, 6f, 12f, 21f) }
                PortalGlyph.Home -> {
                    line(2f, 11f, 12f, 3f); line(12f, 3f, 22f, 11f); line(5f, 9f, 5f, 21f)
                    line(5f, 21f, 19f, 21f); line(19f, 21f, 19f, 9f); line(10f, 21f, 10f, 15f)
                    line(10f, 15f, 14f, 15f); line(14f, 15f, 14f, 21f)
                }
                PortalGlyph.Monitor -> { box(2f, 3.5f, 20f, 13.5f); line(12f, 17f, 12f, 20.5f); line(8f, 20.5f, 16f, 20.5f) }
                PortalGlyph.Phone -> { box(6.5f, 2f, 11f, 20f, 2.5f); line(10.5f, 18.5f, 13.5f, 18.5f) }
                PortalGlyph.Tablet -> { box(2.5f, 4f, 19f, 16f, 2.5f); line(10.5f, 17f, 13.5f, 17f) }
                // The desktop coming down into this device.
                PortalGlyph.Return -> {
                    box(6.5f, 2f, 11f, 20f, 2.5f)
                    line(12f, 6.5f, 12f, 14.5f); line(9.25f, 11.75f, 12f, 14.5f); line(12f, 14.5f, 14.75f, 11.75f)
                }
                PortalGlyph.Mouse -> { box(6.5f, 2.5f, 11f, 19f, 5.5f); line(12f, 3f, 12f, 8.5f) }
                // The Portal mark: its loop in the glyph colour, the threshold in orange.
                PortalGlyph.Portal -> {
                    drawPath(PortalAperturePath, color, style = MarkStroke)
                    drawPath(PortalThresholdPath, PortalColors.Orange, style = MarkStroke)
                }
                PortalGlyph.Accessibility -> {
                    drawCircle(color, radius = 10f, center = Offset(12f, 12f), style = IconStroke)
                    drawCircle(color, radius = 1.4f, center = Offset(12f, 6.6f))
                    line(7f, 9.6f, 17f, 9.6f); line(12f, 9.6f, 12f, 14f); line(12f, 14f, 9.2f, 18.2f); line(12f, 14f, 14.8f, 18.2f)
                }
                PortalGlyph.Info -> {
                    drawCircle(color, radius = 9.5f, center = Offset(12f, 12f), style = MarkStroke)
                    drawCircle(color, radius = 1.4f, center = Offset(12f, 7.8f))
                    drawLine(color, Offset(12f, 11.6f), Offset(12f, 16.4f), 2f, StrokeCap.Round)
                }
                // A laptop's touchpad: the pad and its two buttons.
                PortalGlyph.Touchpad -> { box(3f, 4f, 18f, 16f, 3f); line(3.75f, 15f, 20.25f, 15f); line(12f, 15f, 12f, 19.25f) }
                // A window floating over another: controls kept above other apps.
                PortalGlyph.Layers -> {
                    box(2.5f, 7.5f, 14f, 13.5f)
                    drawRoundRect(color, Offset(9f, 3f), Size(12.5f, 10f), CornerRadius(2f))
                }
                PortalGlyph.Minimize -> {
                    line(6f, 9f, 12f, 15f); line(12f, 15f, 18f, 9f)
                }
            }
        }
    }
}
