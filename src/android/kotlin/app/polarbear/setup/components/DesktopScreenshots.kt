package app.polarbear.setup.components

import android.content.res.AssetManager
import android.graphics.BitmapFactory
import android.util.Log
import android.util.LruCache
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/**
 * Decoded desktop captures, shared by every preview. A stage or tab builds its
 * preview again each time it enters; one found here is drawn from its first
 * frame instead of appearing once a new decode ends.
 */
internal object DesktopScreenshots {
    /** About 4.5 MB each, so only while a [KeepDesktopScreenshots] is on screen. */
    private const val MAX_KEPT = 8
    private val images = LruCache<String, ImageBitmap>(MAX_KEPT)
    private val decoding = Mutex()

    // Main thread only.
    private var keepers = 0

    fun cached(id: String): ImageBitmap? = images.get(id)

    suspend fun load(assets: AssetManager, id: String): ImageBitmap? = cached(id) ?: decoding.withLock {
        cached(id) ?: withContext(Dispatchers.IO) { decode(assets, id) }
            ?.also { if (keepers > 0) images.put(id, it) }
    }

    private fun decode(assets: AssetManager, id: String): ImageBitmap? {
        val path = "shell-showcase/$id.webp"
        return try {
            assets.open(path).use { stream ->
                BitmapFactory.decodeStream(stream)?.let {
                    // Upload ahead of first draw, not during an animation frame.
                    it.prepareToDraw()
                    it.asImageBitmap()
                }
            }
        } catch (e: IOException) {
            Log.w("PortalPreview", "Could not read $path", e)
            null
        }
    }

    fun keep() {
        keepers++
    }

    fun release() {
        if (--keepers == 0) images.evictAll()
    }
}

/** Keep captures decoded while the caller is on screen, starting with [ids]. */
@Composable
internal fun KeepDesktopScreenshots(ids: List<String>) {
    val assets = LocalContext.current.assets
    DisposableEffect(Unit) {
        DesktopScreenshots.keep()
        onDispose { DesktopScreenshots.release() }
    }
    LaunchedEffect(ids, assets) { ids.forEach { DesktopScreenshots.load(assets, it) } }
}
