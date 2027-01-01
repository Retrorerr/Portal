package app.polarbear.setup.components

// While setup runs with no keyboard attached: where Portal's own is. A small
// tablet acts it out once (the pill, Keyboard, the keys coming up), then folds
// away by itself.

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.util.lerp
import app.polarbear.SoftKeyboardBridge
import app.polarbear.setup.PortalPalette
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/** Setup's own progress is read first. */
private const val TIP_DELAY_MS = 5_000L
private const val TIP_MS = 5_000

/**
 * [working]: setup is under way. Played once per setup, and not at all, or no
 * longer, with a keyboard attached. [preview] shows it regardless of one.
 */
@Composable
internal fun KeyboardTip(working: Boolean, preview: Boolean, palette: PortalPalette, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    var visible by remember { mutableStateOf(false) }
    var done by rememberSaveable { mutableStateOf(false) }
    val played = remember { Animatable(0f) }
    LaunchedEffect(working) {
        if (done || !working) return@LaunchedEffect
        val attached = { !preview && SoftKeyboardBridge.hasPhysicalKeyboard(context) }
        delay(TIP_DELAY_MS)
        // A keyboard may be taken off while setup runs.
        while (attached()) delay(2_000)
        done = true
        visible = true
        try {
            val play = launch { played.animateTo(1f, tween(TIP_MS, delayMillis = 500, easing = LinearEasing)) }
            while (play.isActive && !attached()) delay(200)
            play.cancel()
        } finally {
            visible = false
        }
    }
    AnimatedVisibility(
        visible = visible && working,
        modifier = modifier,
        enter = expandVertically(tween(620, easing = PortalEmphasized)) +
            fadeIn(tween(460, delayMillis = 200, easing = PortalEmphasizedDecelerate)),
        exit = shrinkVertically(tween(560, delayMillis = 60, easing = PortalEmphasized)) +
            fadeOut(tween(240, easing = PortalEmphasizedAccelerate)),
        label = "keyboard tip",
    ) {
        Box(
            // Its gap belongs to it, so what is above does not move when it goes.
            Modifier.dissolveBlur(this).padding(top = 20.dp).fillMaxWidth(),
            contentAlignment = Alignment.Center,
        ) { KeyboardFigure(palette) { played.value } }
    }
}

/** How far [t] is from [from] to [to], eased. */
private fun part(t: Float, from: Float, to: Float) = PortalEmphasized.transform(((t - from) / (to - from)).coerceIn(0f, 1f))

@Composable
private fun KeyboardFigure(palette: PortalPalette, played: () -> Float) {
    val screen = remember { Path() }
    Canvas(
        Modifier.size(186.dp, 124.dp).semantics {
            contentDescription = "To type without a keyboard, tap Portal’s pill at the edge of the desktop, then Keyboard."
        },
    ) {
        val t = played()
        val menu = part(t, 0.17f, 0.31f) * (1f - part(t, 0.55f, 0.67f))
        val keys = part(t, 0.57f, 0.74f)
        val bezel = 1.6.dp.toPx()
        val corner = CornerRadius(12.dp.toPx())
        drawRoundRect(palette.textPrimary.copy(alpha = 0.07f), cornerRadius = corner)
        screen.reset()
        screen.addRoundRect(RoundRect(Rect(Offset.Zero, size), corner))
        clipPath(screen) {
            drawWindow(palette)
            drawKeys(palette, keys)
            drawPill(palette, menu, 1f - keys)
            // The finger: on the pill, then on Keyboard.
            val pillAt = Offset(size.width - 26f * real, size.height * PILL_AT)
            val keyAt = menuBubble(KEYBOARD_BUBBLE, 1f)
            val move = part(t, 0.33f, 0.47f)
            val shown = part(t, 0.02f, 0.1f) * (1f - part(t, 0.56f, 0.64f))
            val press = maxOf(bump(t, 0.15f), bump(t, 0.53f))
            val at = Offset(lerp(pillAt.x, keyAt.x, move), lerp(pillAt.y, keyAt.y, move) + 3.dp.toPx())
            val radius = lerp(9.dp.toPx(), 6.5.dp.toPx(), press)
            drawCircle(palette.textPrimary.copy(alpha = 0.22f * shown), radius, at)
            drawCircle(palette.textPrimary.copy(alpha = 0.5f * shown), radius, at, style = Stroke(1.dp.toPx()))
        }
        drawRoundRect(
            palette.textPrimary.copy(alpha = 0.4f),
            Offset(bezel / 2f, bezel / 2f),
            Size(size.width - bezel, size.height - bezel),
            CornerRadius(corner.x - bezel / 2f),
            style = Stroke(bezel),
        )
    }
}

/** 0 to 1 and back around [at]: a press. */
private fun bump(t: Float, at: Float) = (1f - kotlin.math.abs(t - at) / 0.035f).coerceIn(0f, 1f)

/** An app on the desktop, with a line of text to type into. */
private fun DrawScope.drawWindow(palette: PortalPalette) {
    val left = 16.dp.toPx()
    val top = 14.dp.toPx()
    val window = Size(92.dp.toPx(), 52.dp.toPx())
    drawRoundRect(palette.textPrimary.copy(alpha = 0.09f), Offset(left, top), window, CornerRadius(5.dp.toPx()))
    val line = 2.6.dp.toPx()
    for (row in 0 until 3) {
        drawRoundRect(
            palette.textPrimary.copy(alpha = if (row == 0) 0.32f else 0.16f),
            Offset(left + 10.dp.toPx(), top + (11 + row * 10).dp.toPx()),
            Size((if (row == 1) 66 else 46).dp.toPx(), line),
            CornerRadius(line / 2f),
        )
    }
}

/** One dp of the real pill and its menu, as drawn here. Their sizes are UtilityRoundtable's. */
private val DrawScope.real get() = 0.34.dp.toPx()
/** How far down the screen the pill is. */
private const val PILL_AT = 0.56f
private val Bubbles = listOf(PortalGlyph.Report, PortalGlyph.Veil, PortalGlyph.Keyboard, PortalGlyph.Options, PortalGlyph.Settings)
/** Its place around the menu, clockwise from the top. */
private const val KEYBOARD_BUBBLE = 2

/** The centre of Portal's menu, [open] of the way out from the pill. */
private fun DrawScope.menuCentre(open: Float) =
    Offset(size.width - lerp(20f, 168f, open) * real, lerp(size.height * PILL_AT, size.height * 0.53f, open))

private fun DrawScope.menuBubble(index: Int, open: Float): Offset {
    val angle = 2f * PI.toFloat() * index / Bubbles.size - PI.toFloat() / 2f
    val reach = 120f * real * open
    return menuCentre(open) + Offset(cos(angle) * reach, sin(angle) * reach)
}

/** Portal's pill at the edge; [open], its close button and the ring of bubbles. */
private fun DrawScope.drawPill(palette: PortalPalette, open: Float, alpha: Float) {
    if (alpha <= 0.01f) return
    fun surface(at: Offset, width: Float, height: Float, alpha: Float) {
        val corner = at - Offset(width / 2f, height / 2f)
        val extent = Size(width, height)
        val radius = CornerRadius(height / 2f)
        drawRoundRect(palette.background, corner, extent, radius, alpha = 0.96f * alpha)
        drawRoundRect(
            Brush.verticalGradient(listOf(palette.surfaceTop, palette.surfaceBottom), corner.y, corner.y + height),
            corner, extent, radius, alpha = alpha,
        )
        drawRoundRect(palette.textPrimary, corner, extent, radius, alpha = 0.16f * alpha, style = Stroke(0.8.dp.toPx()))
    }
    fun glyph(glyph: PortalGlyph, at: Offset, side: Float, alpha: Float) =
        drawPortalGlyph(glyph, palette.textPrimary.copy(alpha = alpha), at - Offset(side / 2f, side / 2f), side)
    if (open > 0.01f) {
        Bubbles.forEachIndexed { index, icon ->
            val at = menuBubble(index, open)
            val scale = 0.35f + 0.65f * open
            surface(at, 88f * real * scale, 88f * real * scale, open * alpha)
            glyph(icon, at, 32f * real * scale, open * alpha)
        }
    }
    val at = menuCentre(open)
    surface(at, lerp(72f, 64f, open) * real, lerp(48f, 64f, open) * real, alpha)
    // At the edge the symbol sits in the part of the pill that shows.
    glyph(PortalGlyph.Veil, at - Offset(8f * real, 0f), 26f * real, (1f - open * 2f).coerceAtLeast(0f) * alpha)
    glyph(PortalGlyph.Close, at, 26f * real, (open * 2f - 1f).coerceAtLeast(0f) * alpha)
}

/** The Portal keyboard, risen by [up]. */
private fun DrawScope.drawKeys(palette: PortalPalette, up: Float) {
    if (up <= 0.001f) return
    val height = 50.dp.toPx()
    val top = size.height - height * up
    drawRect(palette.surfaceBottom, Offset(0f, top), Size(size.width, height))
    drawRect(palette.textPrimary.copy(alpha = 0.06f), Offset(0f, top), Size(size.width, height))
    val gap = 2.5.dp.toPx()
    val side = 8.dp.toPx()
    val rowHeight = (height - side - gap * 3f) / 3f
    for (row in 0 until 3) {
        val y = top + gap * 1.6f + row * (rowHeight + gap)
        if (row < 2) {
            val count = 10 - row
            val inset = side + row * 4.dp.toPx()
            val key = (size.width - inset * 2f - gap * (count - 1)) / count
            for (column in 0 until count) {
                drawRoundRect(palette.textPrimary.copy(alpha = 0.26f), Offset(inset + column * (key + gap), y), Size(key, rowHeight), CornerRadius(2.dp.toPx()))
            }
        } else {
            val space = size.width * 0.5f
            val rest = (size.width - side * 2f - space - gap * 2f) / 2f
            drawRoundRect(palette.textPrimary.copy(alpha = 0.26f), Offset(side, y), Size(rest, rowHeight), CornerRadius(2.dp.toPx()))
            drawRoundRect(palette.textPrimary.copy(alpha = 0.26f), Offset(side + rest + gap, y), Size(space, rowHeight), CornerRadius(2.dp.toPx()))
            drawRoundRect(palette.accentFill, Offset(side + rest + space + gap * 2f, y), Size(rest, rowHeight), CornerRadius(2.dp.toPx()))
        }
    }
}
