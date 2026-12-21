package app.polarbear.setup.components

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import app.polarbear.setup.InterfaceSize
import app.polarbear.setup.PortalPalette

private val PreviewShape = RoundedCornerShape(14.dp)
private const val PREVIEW_ASPECT = 1272f / 900f

@Composable
internal fun DebianPreview(
    dark: Boolean,
    interfaceSize: InterfaceSize,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
) {
    val theme = if (dark) "dark" else "light"
    DesktopScreenshot(
        interfaceSize.debianPreviewId(dark),
        "Debian 13 with KDE Plasma, $theme, ${interfaceSize.name} size",
        palette,
        modifier,
    )
}

/** One capture in the preview, fading in over those beneath it. */
private class ShotLayer(val id: String, val image: ImageBitmap, settled: Boolean) {
    val alpha = Animatable(if (settled) 1f else 0f)
}

/**
 * The picker, the appearance controls and the expanded view all use the same
 * offline Pad captures. A new capture fades in over the last one, which stays
 * solid beneath it so the card never shows through between the two.
 */
@Composable
internal fun DesktopScreenshot(
    id: String,
    title: String,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
) {
    val assets = LocalContext.current.assets
    val layers = remember {
        mutableStateListOf<ShotLayer>().apply {
            DesktopScreenshots.cached(id)?.let { add(ShotLayer(id, it, settled = true)) }
        }
    }
    LaunchedEffect(id, assets) {
        if (layers.lastOrNull()?.id == id) return@LaunchedEffect
        val image = DesktopScreenshots.load(assets, id)
        if (image == null) layers.clear() else layers.add(ShotLayer(id, image, settled = false))
    }
    val current = layers.lastOrNull()?.takeIf { it.id == id }
    var expanded by rememberSaveable(id) { mutableStateOf(false) }
    Box(
        // As wide as there is room for, or narrower where height is short. Not
        // fillMaxWidth: that holds the width, so a short card's picture ran
        // out over the button beneath it.
        modifier.aspectRatio(PREVIEW_ASPECT)
            .clip(PreviewShape)
            .background(palette.surfaceBorder)
            .border(1.dp, palette.surfaceBorder, PreviewShape)
            .clickable(enabled = current != null, role = Role.Button, onClickLabel = "Enlarge preview") {
                expanded = true
            },
    ) {
        layers.forEach { layer ->
            key(layer) {
                LaunchedEffect(layer) {
                    layer.alpha.animateTo(1f, tween(220))
                    val covered = layers.indexOf(layer)
                    if (covered > 0) layers.removeRange(0, covered)
                }
                Image(
                    layer.image,
                    if (layer === current) "Screenshot of $title" else null,
                    Modifier.matchParentSize().graphicsLayer { alpha = layer.alpha.value },
                )
            }
        }
        // Stays put while one capture gives way to the next.
        if (layers.isNotEmpty()) {
            Canvas(
                Modifier.align(Alignment.BottomEnd).padding(8.dp)
                    .background(Color.Black.copy(alpha = 0.62f), RoundedCornerShape(50))
                    .padding(8.dp).size(12.dp),
            ) {
                val line = 1.5.dp.toPx()
                val extent = size.width * 0.36f
                for (x in listOf(0f, size.width)) {
                    for (y in listOf(0f, size.height)) {
                        val corner = Offset(x, y)
                        drawLine(Color.White, corner, Offset(if (x == 0f) extent else x - extent, y), line, StrokeCap.Round)
                        drawLine(Color.White, corner, Offset(x, if (y == 0f) extent else y - extent), line, StrokeCap.Round)
                    }
                }
            }
        }
    }
    if (expanded && current != null) {
        Dialog(
            onDismissRequest = { expanded = false },
            properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
        ) {
            Box(
                Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.93f))
                    .clickable(role = Role.Button, onClickLabel = "Close preview") { expanded = false }
                    .windowInsetsPadding(WindowInsets.safeDrawing),
            ) {
                Image(current.image, "Screenshot of $title", Modifier.fillMaxSize())
                PortalIcon(
                    PortalGlyph.Close, Color.White,
                    Modifier.align(Alignment.TopEnd).padding(12.dp)
                        .background(Color.Black.copy(alpha = 0.72f), RoundedCornerShape(50))
                        .padding(12.dp),
                    size = 24.dp,
                )
            }
        }
    }
}
