package app.polarbear.setup.components

import android.graphics.BitmapFactory
import android.util.Log
import androidx.compose.animation.Crossfade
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
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import app.polarbear.setup.InterfaceSize
import app.polarbear.setup.PortalPalette
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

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

private data class Capture(val id: String, val title: String, val image: ImageBitmap)

/**
 * The picker, the appearance controls and the expanded view all use the same
 * offline Pad captures. Keep the last frame until the replacement decodes.
 */
@Composable
internal fun DesktopScreenshot(
    id: String,
    title: String,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
) {
    val assets = LocalContext.current.assets
    val capture by produceState<Capture?>(null, id, title, assets) {
        value = withContext(Dispatchers.IO) {
            val path = "shell-showcase/$id.webp"
            try {
                assets.open(path).use { stream ->
                    BitmapFactory.decodeStream(stream)?.let { Capture(id, title, it.asImageBitmap()) }
                }
            } catch (e: IOException) {
                Log.w("PortalPreview", "Could not read $path", e)
                null
            }
        }
    }
    val current = capture?.takeIf { it.id == id }
    var expanded by rememberSaveable(id) { mutableStateOf(false) }
    Box(
        modifier.fillMaxWidth().aspectRatio(PREVIEW_ASPECT)
            .clip(PreviewShape)
            .background(palette.surfaceBorder)
            .border(1.dp, palette.surfaceBorder, PreviewShape)
            .clickable(enabled = current != null, role = Role.Button, onClickLabel = "Enlarge preview") {
                expanded = true
            },
    ) {
        Crossfade(
            targetState = capture,
            modifier = Modifier.matchParentSize(),
            animationSpec = tween(180),
            label = "Desktop screenshot",
        ) { shot ->
            if (shot != null) Image(shot.image, "Screenshot of ${shot.title}", Modifier.fillMaxSize())
        }
        if (current != null) {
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
