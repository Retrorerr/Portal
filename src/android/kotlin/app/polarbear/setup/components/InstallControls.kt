package app.polarbear.setup.components

// Pause and Cancel under a running install. Cancel erases what was
// downloaded, so its button opens into the question first and closes back
// into itself; setup keeps going until the answer.

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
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
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.util.lerp
import app.polarbear.setup.PanelButton
import app.polarbear.setup.PortalColors
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.SetupBackHandler

private val ControlHeight = 42.dp
private val ControlGap = 10.dp
private val QuestionMaxWidth = 440.dp
private val QuestionCorner = 20.dp

/** Where the Cancel button and its question are, for drawing the surface between the two. */
private class MorphBounds {
    var pill by mutableStateOf(Rect.Zero)
    var card by mutableStateOf(Rect.Zero)

    fun at(t: Float) = Rect(
        lerp(pill.left, card.left, t),
        lerp(pill.top, card.top, t),
        lerp(pill.right, card.right, t),
        lerp(pill.bottom, card.bottom, t),
    )
}

/**
 * [pausable] is off for a setup that stopped by itself, which can only be
 * cancelled. [asking] shows the question, [cancelling] what follows its yes.
 * [refusal]: why the last cancel did not work.
 */
@Composable
internal fun InstallControls(
    paused: Boolean,
    pausable: Boolean,
    asking: Boolean,
    cancelling: Boolean,
    refusal: String?,
    /** The workspace Portal goes back to, for a new one's setup. */
    backName: String?,
    palette: PortalPalette,
    onPause: () -> Unit,
    onResume: () -> Unit,
    onAsk: (Boolean) -> Unit,
    onConfirm: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val open = animateFloatAsState(
        targetValue = if (asking) 1f else 0f,
        animationSpec = spring(Spring.DampingRatioNoBouncy, PortalPanelStiffness * 0.8f, PortalProgressRest),
        label = "cancel question",
    )
    val room = animateFloatAsState(
        targetValue = if (pausable) 1f else 0f,
        animationSpec = spring(Spring.DampingRatioNoBouncy, PortalPanelStiffness, PortalProgressRest),
        label = "room for pause",
    )
    val bounds = remember { MorphBounds() }
    val cancelTap = remember { MutableInteractionSource() }
    val cancelPressed by cancelTap.collectIsPressedAsState()
    val press = animateFloatAsState(if (cancelPressed && !asking) 1f else 0f, tween(110), label = "cancel press")
    SetupBackHandler(asking && !cancelling) { onAsk(false) }

    Layout(
        content = {
            PauseButton(
                paused = paused,
                enabled = pausable && !asking,
                palette = palette,
                onClick = if (paused) onResume else onPause,
                modifier = Modifier
                    .graphicsLayer { alpha = (1f - open.value * 2.6f).coerceIn(0f, 1f) * room.value }
                    .then(if (pausable && !asking) Modifier else Modifier.clearAndSetSemantics {}),
            )
            Box(
                Modifier
                    .height(ControlHeight)
                    .graphicsLayer { alpha = (1f - open.value * 3f).coerceIn(0f, 1f) }
                    .clip(RoundedCornerShape(50))
                    .clickable(cancelTap, indication = null, enabled = !asking, role = Role.Button) { onAsk(true) }
                    .then(if (asking) Modifier.clearAndSetSemantics {} else Modifier)
                    .padding(horizontal = 20.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text("Cancel", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = palette.textSecondary, maxLines = 1)
            }
            CancelQuestion(
                active = asking,
                cancelling = cancelling,
                refusal = refusal,
                backName = backName,
                palette = palette,
                onKeep = {
                    onAsk(false)
                    if (paused) onResume()
                },
                onConfirm = onConfirm,
                modifier = Modifier
                    .graphicsLayer { alpha = ((open.value - 0.45f) / 0.5f).coerceIn(0f, 1f) }
                    // Uncovered by the surface as it grows, never ahead of it.
                    .drawWithContent {
                        val t = open.value
                        val now = bounds.at(t)
                        clipRect(
                            now.left - bounds.card.left,
                            0f,
                            now.right - bounds.card.left,
                            now.height,
                        ) { this@drawWithContent.drawContent() }
                    }
                    .then(if (asking) Modifier else Modifier.clearAndSetSemantics {}),
            )
        },
        modifier = modifier
            .fillMaxWidth()
            .drawBehind {
                val t = open.value
                val now = bounds.at(t)
                val radius = CornerRadius(lerp(ControlHeight.toPx() / 2f, QuestionCorner.toPx(), t))
                drawRoundRect(palette.trackFill, now.topLeft, now.size, radius)
                if (press.value > 0f) drawRoundRect(palette.pressedFill, now.topLeft, now.size, radius, alpha = press.value)
                val line = 1.dp.toPx()
                drawRoundRect(
                    palette.surfaceBorder,
                    now.topLeft + Offset(line / 2f, line / 2f),
                    Size(now.width - line, now.height - line),
                    CornerRadius(radius.x - line / 2f),
                    style = Stroke(line),
                )
            },
    ) { measurables, constraints ->
        val loose = Constraints(maxWidth = constraints.maxWidth)
        val pause = measurables[0].measure(loose)
        val cancel = measurables[1].measure(loose)
        val cardWidth = minOf(constraints.maxWidth, QuestionMaxWidth.roundToPx())
        val question = measurables[2].measure(Constraints.fixedWidth(cardWidth))
        val t = open.value
        val beside = (pause.width + ControlGap.roundToPx()) * room.value
        val start = (constraints.maxWidth - beside - cancel.width) / 2f
        val height = lerp(cancel.height.toFloat(), question.height.toFloat(), t)
        bounds.pill = Rect(Offset(start + beside, 0f), Size(cancel.width.toFloat(), cancel.height.toFloat()))
        bounds.card = Rect(
            Offset((constraints.maxWidth - cardWidth) / 2f, 0f),
            Size(cardWidth.toFloat(), question.height.toFloat()),
        )
        layout(constraints.maxWidth, height.toInt()) {
            val now = bounds.at(t)
            if (t < 1f && room.value > 0f) pause.place(start.toInt(), 0)
            if (t > 0f) question.place(bounds.card.left.toInt(), 0)
            if (t < 1f) cancel.place((now.center.x - cancel.width / 2f).toInt(), (now.center.y - cancel.height / 2f).toInt())
        }
    }
}

@Composable
private fun CancelQuestion(
    active: Boolean,
    cancelling: Boolean,
    refusal: String?,
    backName: String?,
    palette: PortalPalette,
    onKeep: () -> Unit,
    onConfirm: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier.padding(horizontal = 18.dp, vertical = 16.dp)) {
        AnimatedContent(cancelling, transitionSpec = { swap() }, label = "cancel title") { going ->
            Text(
                text = if (going) "Cancelling setup…" else "Cancel setup?",
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
                color = palette.textPrimary,
            )
        }
        Spacer(Modifier.height(4.dp))
        Text(
            text = refusal ?: ("Everything downloaded so far will be erased" + if (backName != null) ", and Portal goes back to $backName." else "."),
            fontSize = 13.sp,
            lineHeight = 18.sp,
            color = if (refusal != null) palette.accentText else palette.textMuted,
        )
        Spacer(Modifier.height(14.dp))
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
        ) {
            val enabled = active && !cancelling
            PanelButton("Confirm", primary = false, palette = palette, enabled = enabled || !active, onClick = { if (enabled) onConfirm() })
            PanelButton("Proceed with setup", primary = true, palette = palette, enabled = enabled || !active, onClick = { if (enabled) onKeep() })
        }
    }
}

/** Pause, which turns into an orange Resume; its bars fold into the triangle. */
@Composable
private fun PauseButton(paused: Boolean, enabled: Boolean, palette: PortalPalette, onClick: () -> Unit, modifier: Modifier) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val scale = animateFloatAsState(if (pressed && enabled) 0.96f else 1f, tween(110), label = "pause press")
    val play = animateFloatAsState(if (paused) 1f else 0f, tween(340, easing = PortalEmphasized), label = "pause to play")
    val ink = animateColorAsState(if (paused) PortalColors.Charcoal else palette.textPrimary, tween(260), label = "pause ink")
    val shape = remember { RoundedCornerShape(50) }
    Row(
        modifier = modifier
            .graphicsLayer {
                scaleX = scale.value
                scaleY = scale.value
            }
            .accentShadow(shape, palette, lifted = paused)
            .height(ControlHeight)
            .clip(shape)
            .drawBehind {
                val orange = play.value
                drawRect(palette.trackFill, alpha = 1f - orange)
                drawRect(palette.accent, alpha = orange)
                accentLight(orange)
                val line = 1.dp.toPx()
                drawRoundRect(
                    palette.surfaceBorder,
                    Offset(line / 2f, line / 2f),
                    Size(size.width - line, size.height - line),
                    CornerRadius((size.height - line) / 2f),
                    style = Stroke(line),
                    alpha = 1f - orange,
                )
            }
            .clickable(tap, indication = null, enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(start = 15.dp, end = 20.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        PausePlayGlyph(play, ink)
        Spacer(Modifier.width(8.dp))
        AnimatedContent(if (paused) "Resume" else "Pause", transitionSpec = { swap() }, label = "pause label") { label ->
            Text(label, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = ink.value, maxLines = 1, softWrap = false)
        }
    }
}

private fun androidx.compose.animation.AnimatedContentTransitionScope<*>.swap() = fadeIn(tween(220, delayMillis = 70, easing = PortalEmphasizedDecelerate))
    .togetherWith(fadeOut(tween(120, easing = PortalEmphasizedAccelerate)))
    .using(SizeTransform(clip = false) { _, _ -> PortalPanelSizeSpring })

/** The corners of each half, paused bar to half a triangle, in a unit square. */
private val PauseHalves = arrayOf(
    floatArrayOf(0.18f, 0.12f, 0.42f, 0.12f, 0.42f, 0.88f, 0.18f, 0.88f),
    floatArrayOf(0.58f, 0.12f, 0.82f, 0.12f, 0.82f, 0.88f, 0.58f, 0.88f),
)
private val PlayHalves = arrayOf(
    floatArrayOf(0.2f, 0.08f, 0.561f, 0.294f, 0.561f, 0.706f, 0.2f, 0.92f),
    floatArrayOf(0.56f, 0.294f, 0.9f, 0.5f, 0.9f, 0.5f, 0.56f, 0.706f),
)

@Composable
private fun PausePlayGlyph(play: State<Float>, ink: State<Color>) {
    val path = remember { Path() }
    Canvas(Modifier.size(15.dp)) {
        val t = play.value
        path.reset()
        for (half in PauseHalves.indices) {
            val from = PauseHalves[half]
            val to = PlayHalves[half]
            for (corner in 0 until 4) {
                val x = lerp(from[corner * 2], to[corner * 2], t) * size.width
                val y = lerp(from[corner * 2 + 1], to[corner * 2 + 1], t) * size.height
                if (corner == 0) path.moveTo(x, y) else path.lineTo(x, y)
            }
            path.close()
        }
        drawPath(path, ink.value)
    }
}
