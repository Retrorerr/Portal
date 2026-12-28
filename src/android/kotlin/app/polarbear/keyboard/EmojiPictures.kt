package app.polarbear.keyboard

import android.graphics.Bitmap
import android.graphics.Canvas
import android.util.LruCache
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import java.util.concurrent.ConcurrentHashMap
import kotlin.math.ceil

/**
 * Emoji painted before they come into sight. Android's drawing thread takes about 2 ms for each
 * emoji it has not drawn yet: a new row of them made a scroll miss two frames.
 */
internal class EmojiPictures {
    private val paint = CellPaints().medium
    @Volatile private var size = 0f
    @Volatile private var ink = 0
    private var scratch: Bitmap? = null
    private val near = LruCache<String, Bitmap>(NEAR)
    /** What the panel opens with. */
    private val first = ConcurrentHashMap<String, Bitmap>()
    /** Goes up when there are more; to be read by a drawing that misses one. */
    var made by mutableIntStateOf(0); private set

    fun fit(size: Float, ink: Int) {
        if (size == this.size && ink == this.ink) return
        synchronized(this) {
            this.size = size; this.ink = ink
            paint.textSize = size; paint.color = ink
            scratch = null
            near.evictAll(); first.clear()
        }
    }

    operator fun get(text: String): Bitmap? = first[text] ?: near[text]

    /** For a drawing: one that is not there yet draws it again once it is. */
    fun orLater(text: String): Bitmap? = this[text] ?: run { made; this[text] }

    /** Not on the main thread. */
    @Synchronized
    fun make(texts: List<String>, keep: Boolean = false) {
        var some = false
        for (text in texts) {
            if (this[text] != null) continue
            val picture = paint(text) ?: continue
            if (keep) first[text] = picture else near.put(text, picture)
            some = true
        }
        if (some) made++
    }

    private fun paint(text: String): Bitmap? {
        val metrics = paint.fontMetrics
        val width = ceil(paint.measureText(text)).toInt()
        val height = ceil(metrics.descent - metrics.ascent).toInt()
        if (width <= 0 || height <= 0) return null
        val sheet = scratch?.takeIf { it.width == width && it.height == height }?.apply { eraseColor(0) }
            ?: Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).also { scratch = it }
        Canvas(sheet).drawText(text, width / 2f, -metrics.ascent, paint)
        // In graphics memory at once, so that drawing it has nothing left to copy.
        return sheet.copy(Bitmap.Config.HARDWARE, false) ?: sheet.also { scratch = null }
    }

    /** The keyboard is gone. */
    fun rest() = near.evictAll()

    private companion object {
        /** Some 15 MB on a phone, until the keyboard goes. */
        const val NEAR = 400
    }
}
