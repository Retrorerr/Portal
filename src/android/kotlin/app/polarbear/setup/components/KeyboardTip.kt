package app.polarbear.setup.components

// While setup runs with no keyboard attached: where Portal's own is. A small
// tablet acts it out a few times (the tab, Keyboard, the keys coming up), then
// the tip folds away by itself.

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.util.lerp
import app.polarbear.SoftKeyboardBridge
import app.polarbear.setup.PortalPalette
import kotlinx.coroutines.delay
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/** Setup's own progress is read first. */
private const val TIP_DELAY_MS = 5_000L
private const val TIP_LOOP_MS = 5_200
private const val TIP_LOOPS = 4

/**
 * [working]: setup is under way. Shown once per setup, and not at all, or no
 * longer, with a keyboard attached. [preview] shows it regardless of one.
 */
@Composable
internal fun KeyboardTip(working: Boolean, preview: Boolean, palette: PortalPalette, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    var visible by remember { mutableStateOf(false) }
    var done by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(working) {
        if (done || !working) return@LaunchedEffect
        val attached = { !preview && SoftKeyboardBridge.hasPhysicalKeyboard(context) }
        delay(TIP_DELAY_MS)
        // A keyboard may be taken off while setup runs.
        while (attached()) delay(2_000)
        visible = true
        var left = TIP_LOOP_MS.toLong() * TIP_LOOPS
        while (left > 0 && !attached()) {
            delay(500)
            left -= 500
        }
        done = true
        visible = false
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
        val shape = RoundedCornerShape(18.dp)
        Row(
            modifier = Modifier
                .dissolveBlur(this)
                // Its gap belongs to it, so what is above does not move when it goes.
                .padding(top = 20.dp)
                .fillMaxWidth()
                .clip(shape)
                .background(palette.trackFill)
                .border(1.dp, palette.surfaceBorder, shape)
                .padding(14.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            KeyboardFigure(palette)
            Spacer(Modifier.width(16.dp))
            Column(Modifier.weight(1f)) {
                Text("Typing without a keyboard", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = palette.textPrimary)
                Spacer(Modifier.height(3.dp))
                Text(
                    "On the desktop, tap Portal’s tab at the edge of the screen, then Keyboard.",
                    fontSize = 12.sp,
                    lineHeight = 17.sp,
                    color = palette.textSecondary,
                )
                Spacer(Modifier.height(3.dp))
                Text(
                    "To have it open by itself, turn on “Use Portal keyboard” in Portal settings.",
                    fontSize = 12.sp,
                    lineHeight = 17.sp,
                    color = palette.textMuted,
                )
            }
        }
    }
}

/** How far [t] is from [from] to [to], eased. */
private fun part(t: Float, from: Float, to: Float) = PortalEmphasized.transform(((t - from) / (to - from)).coerceIn(0f, 1f))

@Composable
private fun KeyboardFigure(palette: PortalPalette) {
    val loop = rememberAmbientLoop(TIP_LOOP_MS)
    val screen = remember { Path() }
    Canvas(Modifier.size(124.dp, 84.dp)) {
        val t = loop.value
        // Everything returns to the bare desktop before the loop starts over.
        val leaving = part(t, 0.9f, 1f)
        val menu = part(t, 0.2f, 0.32f) * (1f - part(t, 0.48f, 0.58f))
        val keys = part(t, 0.5f, 0.66f) * (1f - leaving)
        val bezel = 1.6.dp.toPx()
        val corner = CornerRadius(9.dp.toPx())
        drawRoundRect(palette.textPrimary.copy(alpha = 0.05f), cornerRadius = corner)
        screen.reset()
        screen.addRoundRect(RoundRect(Rect(Offset.Zero, size), corner))
        clipPath(screen) {
            drawWindow(palette)
            drawKeys(palette, keys)
            drawTab(palette, menu)
            // The finger: on the tab, then on Keyboard.
            val tabAt = Offset(size.width - 5.dp.toPx(), size.height * TAB_AT)
            val keyAt = menuBubble(KEYBOARD_BUBBLE, 1f)
            val move = part(t, 0.32f, 0.42f)
            val shown = part(t, 0.04f, 0.12f) * (1f - part(t, 0.5f, 0.58f))
            val press = maxOf(bump(t, 0.17f), bump(t, 0.46f))
            val at = Offset(lerp(tabAt.x, keyAt.x, move), lerp(tabAt.y, keyAt.y, move) + 3.dp.toPx())
            drawCircle(palette.textPrimary.copy(alpha = 0.22f * shown), lerp(9.dp.toPx(), 6.5.dp.toPx(), press), at)
            drawCircle(palette.textPrimary.copy(alpha = 0.5f * shown), lerp(9.dp.toPx(), 6.5.dp.toPx(), press), at, style = Stroke(1.dp.toPx()))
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
    val left = 13.dp.toPx()
    val top = 11.dp.toPx()
    val window = Size(66.dp.toPx(), 44.dp.toPx())
    drawRoundRect(palette.textPrimary.copy(alpha = 0.09f), Offset(left, top), window, CornerRadius(4.dp.toPx()))
    val line = 2.4.dp.toPx()
    for (row in 0 until 3) {
        drawRoundRect(
            palette.textPrimary.copy(alpha = if (row == 0) 0.32f else 0.16f),
            Offset(left + 7.dp.toPx(), top + (8 + row * 8).dp.toPx()),
            Size((if (row == 1) 46 else 32).dp.toPx(), line),
            CornerRadius(line / 2f),
        )
    }
}

/** How far down the screen Portal's tab is. */
private const val TAB_AT = 0.4f
private const val BUBBLES = 5
/** Its place around the menu, clockwise from the top. */
private const val KEYBOARD_BUBBLE = 2

/** The centre of Portal's menu, [open] of the way out from the tab. */
private fun DrawScope.menuCentre(open: Float) =
    Offset(size.width - lerp(5.dp.toPx(), 31.dp.toPx(), open), size.height * TAB_AT)

private fun DrawScope.menuBubble(index: Int, open: Float): Offset {
    val angle = 2f * PI.toFloat() * index / BUBBLES - PI.toFloat() / 2f
    val reach = 19.dp.toPx() * open
    return menuCentre(open) + Offset(cos(angle) * reach, sin(angle) * reach)
}

/** Portal's tab at the edge; [open], its ring of bubbles, Keyboard among them. */
private fun DrawScope.drawTab(palette: PortalPalette, open: Float) {
    val line = Stroke(1.dp.toPx())
    if (open < 1f) {
        val tab = Size(7.dp.toPx(), 20.dp.toPx())
        val at = Offset(size.width - tab.width - 1.5.dp.toPx(), size.height * TAB_AT - tab.height / 2f)
        val radius = CornerRadius(tab.width / 2f)
        drawRoundRect(palette.surfaceTop, at, tab, radius, alpha = 1f - open)
        drawRoundRect(palette.textPrimary, at, tab, radius, style = line, alpha = 0.35f * (1f - open))
        val mark = Size(2.6.dp.toPx(), 9.dp.toPx())
        drawRoundRect(palette.accent, at + Offset((tab.width - mark.width) / 2f, (tab.height - mark.height) / 2f), mark, CornerRadius(mark.width / 2f), alpha = 1f - open)
    }
    if (open <= 0.01f) return
    val radius = 8.5.dp.toPx() * open
    drawCircle(palette.surfaceTop, radius * 0.6f, menuCentre(open), open)
    drawCircle(palette.textPrimary, radius * 0.6f, menuCentre(open), 0.3f * open, line)
    for (index in 0 until BUBBLES) {
        val at = menuBubble(index, open)
        val keyboard = index == KEYBOARD_BUBBLE
        drawCircle(palette.surfaceTop, radius, at, open)
        drawCircle(if (keyboard) palette.accent else palette.textPrimary, radius, at, (if (keyboard) 1f else 0.3f) * open, line)
        if (!keyboard) continue
        val icon = Size(9.5.dp.toPx() * open, 6.5.dp.toPx() * open)
        val corner = at - Offset(icon.width / 2f, icon.height / 2f)
        drawRoundRect(palette.accent, corner, icon, CornerRadius(1.4.dp.toPx()), alpha = open, style = line)
        drawLine(palette.accent, corner + Offset(icon.width * 0.3f, icon.height * 0.66f), corner + Offset(icon.width * 0.7f, icon.height * 0.66f), 1.dp.toPx(), alpha = open)
        for (key in 0 until 3) drawCircle(palette.accent, 0.6.dp.toPx(), corner + Offset(icon.width * (0.27f + 0.23f * key), icon.height * 0.36f), open)
    }
}

/** The Portal keyboard, risen by [up]. */
private fun DrawScope.drawKeys(palette: PortalPalette, up: Float) {
    if (up <= 0.001f) return
    val height = 34.dp.toPx()
    val top = size.height - height * up
    drawRect(palette.surfaceBottom, Offset(0f, top), Size(size.width, height))
    drawRect(palette.textPrimary.copy(alpha = 0.06f), Offset(0f, top), Size(size.width, height))
    val gap = 2.dp.toPx()
    val side = 6.dp.toPx()
    val rowHeight = (height - side - gap * 3f) / 3f
    for (row in 0 until 3) {
        val y = top + gap * 1.6f + row * (rowHeight + gap)
        if (row < 2) {
            val count = 10 - row
            val inset = side + row * 4.dp.toPx()
            val key = (size.width - inset * 2f - gap * (count - 1)) / count
            for (column in 0 until count) {
                drawRoundRect(palette.textPrimary.copy(alpha = 0.26f), Offset(inset + column * (key + gap), y), Size(key, rowHeight), CornerRadius(1.6.dp.toPx()))
            }
        } else {
            val space = size.width * 0.5f
            val rest = (size.width - side * 2f - space - gap * 2f) / 2f
            drawRoundRect(palette.textPrimary.copy(alpha = 0.26f), Offset(side, y), Size(rest, rowHeight), CornerRadius(1.6.dp.toPx()))
            drawRoundRect(palette.textPrimary.copy(alpha = 0.26f), Offset(side + rest + gap, y), Size(space, rowHeight), CornerRadius(1.6.dp.toPx()))
            drawRoundRect(palette.accent, Offset(side + rest + space + gap * 2f, y), Size(rest, rowHeight), CornerRadius(1.6.dp.toPx()))
        }
    }
}
