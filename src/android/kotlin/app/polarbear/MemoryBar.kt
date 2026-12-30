package app.polarbear

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Arrangement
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
import androidx.compose.runtime.State
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.components.accentLight
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filterNotNull
import kotlin.math.abs

private val Numbers = TextStyle(fontFeatureSettings = "tnum")

/** The device's memory: Portal's part, everything else and what is free. */
@Composable
internal fun MemoryBar(memory: DesktopMemory?, open: Boolean, palette: PortalPalette) = WithInfo(
    title = "Device memory",
    info = "Portal is your desktop and its Linux apps, with most of their graphics memory. Android can't tell Portal " +
        "about the rest, so that counts under Android and apps.\n\nAndroid compresses what idle apps hold, Linux and " +
        "Android ones alike, to about a third. The bar shows the smaller size.",
    palette = palette,
) { button ->
    val others = palette.textSecondary.copy(alpha = 0.38f)
    Column(Modifier.fillMaxWidth().padding(top = 12.dp, bottom = 12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                Text("Device memory", fontSize = 14.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
                button()
            }
            Text(
                memory?.let { (if (it.low) "Running low, " else "") + "${DesktopMemory.gigabytes(it.available)} free" }.orEmpty(),
                fontSize = 12.5.sp,
                fontWeight = FontWeight.Medium,
                color = if (memory?.low == true) palette.accentText else palette.textSecondary,
                style = Numbers,
            )
        }
        val portal = slide(memory, open) { it.used }
        val both = slide(memory, open) { it.used + it.others }
        Canvas(Modifier.padding(top = 10.dp).fillMaxWidth().height(14.dp).clip(RoundedCornerShape(50))) {
            val gap = 2.dp.toPx()
            fun part(color: Color, start: Float, end: Float) {
                if (end > start) drawRect(color, Offset(start, 0f), Size(end - start, size.height))
            }
            val first = portal.value * size.width
            val second = both.value * size.width
            part(palette.textPrimary.copy(alpha = 0.07f), 0f, size.width)
            part(others, first + gap, second)
            part(palette.accentFill, 0f, first)
            accentLight(Offset.Zero, Size(first, size.height), CornerRadius.Zero)
        }
        Row(Modifier.padding(top = 9.dp), horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            Part("Portal", memory?.used, palette.accentFill, palette)
            Part("Android and apps", memory?.others, others, palette)
        }
        val news = memory?.let {
            when {
                it.freed >= DesktopMemory.WORTH_TELLING ->
                    "Portal freed ${DesktopMemory.gigabytes(it.freed)} the last time you left"
                it.swapped >= DesktopMemory.WORTH_TELLING ->
                    "${DesktopMemory.gigabytes(it.swapped)} of idle apps compressed to about ${DesktopMemory.gigabytes(it.swapped / 3)}"
                else -> null
            }
        }
        // Until the first reading, the line keeps its place.
        if (memory == null || news != null) {
            Text(
                news.orEmpty(),
                Modifier.padding(top = 5.dp),
                fontSize = 12.sp,
                lineHeight = 16.sp,
                color = palette.textSecondary,
                style = Numbers,
            )
        }
    }
}

/** A part of all memory. It slides in when the page opens, and on to each new reading. */
@Composable
private fun slide(memory: DesktopMemory?, open: Boolean, amount: (DesktopMemory) -> Long): State<Float> {
    val part = remember { Animatable(0f) }
    val latest = rememberUpdatedState(
        memory?.let { (amount(it).toFloat() / it.total.coerceAtLeast(1)).coerceIn(0f, 1f) },
    )
    LaunchedEffect(open) {
        if (!open) return@LaunchedEffect
        part.snapTo(0f)
        // The page itself is still on its way.
        delay(280)
        snapshotFlow { latest.value }.filterNotNull().collectLatest {
            // Memory never stands still. Nobody sees less than this.
            if (abs(it - part.value) >= 0.004f) part.animateTo(it, tween(700, easing = FastOutSlowInEasing))
        }
    }
    return part.asState()
}

@Composable
private fun Part(name: String, bytes: Long?, color: Color, palette: PortalPalette) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Canvas(Modifier.size(8.dp)) { drawCircle(color) }
        Spacer(Modifier.width(6.dp))
        Text(
            if (bytes == null) name else "$name ${DesktopMemory.gigabytes(bytes)}",
            fontSize = 12.sp,
            color = palette.textSecondary,
            style = Numbers,
        )
    }
}
