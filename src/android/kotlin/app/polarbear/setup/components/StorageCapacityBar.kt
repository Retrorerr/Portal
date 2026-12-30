package app.polarbear.setup.components

import android.os.StatFs
import android.util.Log
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import app.polarbear.setup.*
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.util.Locale

/** Shown until the next reading, so a screen that opens again has its bar at once. */
@Volatile private var lastCapacity: StorageCapacity? = null

/** One snapshot of the actual private app/data volume; refresh on resume, not per frame. */
@Composable
fun rememberStorageCapacity(): StorageCapacity? {
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var refresh by remember { mutableIntStateOf(0) }
    DisposableEffect(lifecycle) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) refresh++
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }
    return produceState(lastCapacity, context, refresh) {
        value = withContext(Dispatchers.IO) {
            runCatching {
                val fs = StatFs(context.filesDir.absolutePath)
                StorageCapacity(fs.totalBytes, fs.availableBytes).also {
                    Log.i("PortalSetupStorage", "app-data total=${it.totalBytes} available=${it.availableBytes}")
                }
            }.getOrElse {
                Log.w("PortalSetupStorage", "Capacity unavailable", it)
                null
            }.also { lastCapacity = it }
        }
    }.value
}

@Composable
internal fun StorageCapacityBar(
    capacity: StorageCapacity?,
    selectedIds: Set<String>,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
    installBytes: Long? = null,
) {
    if (capacity == null) {
        Text("Storage capacity unavailable", modifier = modifier, color = palette.textSecondary, fontSize = 13.sp)
        return
    }

    val projected = capacity.projection(installBytes ?: projectedInstallBytes(selectedIds))
    val animatedPortalGb = animateFloatAsState(
        projected.portalBytes / 1_000_000_000f,
        tween(420),
        label = "installedFootprint",
    )
    val usedGb = projected.usedBytes / 1_000_000_000.0
    val totalGb = capacity.totalBytes / 1_000_000_000.0
    val portalGb = remember(animatedPortalGb, capacity) {
        derivedStateOf { animatedPortalGb.value.coerceIn(0f, capacity.availableBytes / 1_000_000_000f) }
    }
    // Draw every frame, but only recompose when the displayed tenths change.
    val locale = Locale.getDefault()
    val shortfall = projected.shortfallBytes
    val needed = (projected.portalBytes + shortfall) / 1_000_000_000.0
    val line by remember(portalGb, locale, shortfall, needed) {
        fun format(value: Double) = String.format(locale, "%.1f", value)
        derivedStateOf {
            val portal = portalGb.value.toDouble()
            val free = (totalGb - usedGb - portal).coerceAtLeast(0.0)
            if (shortfall > 0) {
                "Not enough space: this needs about ${format(needed)}\u00a0GB and ${format(totalGb - usedGb)}\u00a0GB is free"
            } else {
                "${format(portal)}\u00a0GB for Portal · ${format(free)}\u00a0GB\u00a0left"
            }
        }
    }

    Box(
        modifier = modifier
            .fillMaxWidth()
            .semantics(mergeDescendants = true) {
                contentDescription = "$line. Portal footprint is estimated."
            },
    ) {
        Column(Modifier.fillMaxWidth().padding(top = 12.dp)) {
            Canvas(
                Modifier
                    .fillMaxWidth()
                    .height(12.dp),
            ) {
                val gap = 2.dp.toPx()
                val drawableWidth = (size.width - gap * 2f).coerceAtLeast(0f)
                val usedWidth = drawableWidth * (usedGb / totalGb).toFloat()
                val portalWidth = drawableWidth * (portalGb.value / totalGb).toFloat()
                val freeWidth = (drawableWidth - usedWidth - portalWidth).coerceAtLeast(0f)
                val radius = CornerRadius(size.height / 2f)
                if (usedWidth > 0f) {
                    drawRoundRect(
                        palette.textSecondary.copy(alpha = 0.28f),
                        size = Size(usedWidth, size.height),
                        cornerRadius = radius,
                    )
                }
                if (portalWidth > 0f) {
                    drawRoundRect(
                        palette.accentFill,
                        topLeft = Offset(usedWidth + gap, 0f),
                        size = Size(portalWidth, size.height),
                        cornerRadius = radius,
                    )
                    accentLight(Offset(usedWidth + gap, 0f), Size(portalWidth, size.height), radius)
                }
                if (freeWidth > 0f) {
                    drawRoundRect(
                        palette.textPrimary.copy(alpha = 0.055f),
                        topLeft = Offset(usedWidth + portalWidth + gap * 2f, 0f),
                        size = Size(freeWidth, size.height),
                        cornerRadius = radius,
                    )
                }
            }
            Spacer(Modifier.height(8.dp))
            Text(
                line,
                color = if (projected.shortfallBytes > 0) palette.accentText else palette.textMuted,
                fontSize = 11.5.sp,
                lineHeight = 16.sp,
            )
        }
    }
}
