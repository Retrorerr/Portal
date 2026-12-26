package app.polarbear.setup

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import app.polarbear.ComposeOverlay
import app.polarbear.DesktopSleep
import app.polarbear.setup.components.PlasmaFrostBackdrop
import app.polarbear.setup.components.PortalFrostStyle
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull

/** By then Android's opening animation, which blends its own picture of the desktop in, is over. */
private const val SETTLE_MS = 180
private const val DIM_MS = 220
private const val LIFT_MS = 280
/** Far longer than any desktop takes to wake. */
private const val WAKE_LIMIT_MS = 30_000L
/** A desktop that draws nothing by then is not what the veil waits for. */
private const val FIRST_FRAME_MS = 2_000L

/**
 * Portal's mark over the desktop as it was left, for the moment its apps take
 * to go on. Fades by itself, and takes the touches they could not answer.
 */
@Composable
internal fun WakingVeil(left: ImageBitmap?, onGone: () -> Unit) {
    val palette = LocalPortalPalette.current
    val shown = remember { Animatable(1f) }
    val dimmed = remember { Animatable(0f) }
    LaunchedEffect(Unit) { dimmed.animateTo(1f, tween(DIM_MS, delayMillis = SETTLE_MS)) }
    LaunchedEffect(Unit) {
        withTimeoutOrNull(WAKE_LIMIT_MS) { while (DesktopSleep.waking()) withFrameNanos { } }
        withTimeoutOrNull(FIRST_FRAME_MS) { snapshotFlow { ComposeOverlay.isDesktopReady }.first { it } }
        shown.animateTo(0f, tween(LIFT_MS))
        onGone()
    }
    val tint = PortalFrostStyle.tint(palette.isDark)
    Box(
        modifier = Modifier
            .fillMaxSize()
            .graphicsLayer { alpha = shown.value }
            .pointerInput(Unit) {
                awaitPointerEventScope {
                    while (true) awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        PlasmaFrostBackdrop(snapshot = { left }, opacity = { 1f })
        Box(
            Modifier.fillMaxSize().drawBehind {
                drawRect(palette.background, alpha = if (left != null) tint * dimmed.value else 1f)
            },
        )
        PortalMark(palette, PortalDimens.LogoSize, Modifier.graphicsLayer { alpha = dimmed.value })
    }
}
