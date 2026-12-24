package app.polarbear.setup

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.ComposeOverlay
import app.polarbear.DesktopSleep
import app.polarbear.setup.components.InstallProgressTrack
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch

/** How much of what the user is back for is in memory again, as it happens. */
@Composable
internal fun WakeProgress(visible: Boolean, palette: PortalPalette) {
    AnimatedVisibility(
        visible = visible,
        enter = EnterTransition.None,
        exit = fadeOut(tween(220)) + shrinkVertically(tween(420, easing = FastOutSlowInEasing), shrinkTowards = Alignment.Top),
    ) {
        val times = DesktopSleep.returns.intValue
        var progress by remember(times) { mutableStateOf(DesktopSleep.progress()) }
        val filled = remember(times) { Animatable(0f) }
        LaunchedEffect(times) {
            launch {
                snapshotFlow { progress?.fraction ?: 1f }.collect { target ->
                    launch { filled.animateTo(target, spring(Spring.DampingRatioNoBouncy, Spring.StiffnessMedium)) }
                }
            }
            while (progress != null) {
                withFrameNanos { }
                progress = DesktopSleep.progress()
            }
            // The bar arrives, and there is a desktop to lift the veil from.
            snapshotFlow { filled.value > 0.995f && ComposeOverlay.isDesktopReady }.first { it }
            DesktopSleep.awake()
        }
        Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Spacer(Modifier.height(20.dp))
            InstallProgressTrack(filled.asState(), palette, moving = true, modifier = Modifier.width(220.dp))
            Text(
                text = gigabytes(remember(times) { progress?.wanted ?: 0 }) { filled.value },
                modifier = Modifier.padding(top = 10.dp),
                fontSize = 12.sp,
                fontWeight = FontWeight.Medium,
                color = palette.textMuted,
                style = TextStyle(fontFeatureSettings = "tnum"),
            )
        }
    }
}

@Composable
private fun gigabytes(wanted: Int, filled: () -> Float): String {
    fun one(megabytes: Float) = "%.1f".format(megabytes / 1024f)
    return "${one(wanted * filled())} of ${one(wanted.toFloat())} GB back in memory"
}
