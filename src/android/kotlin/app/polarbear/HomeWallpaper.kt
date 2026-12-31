package app.polarbear

import android.Manifest
import android.app.WallpaperManager
import android.content.Context
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.graphics.Point
import android.graphics.Rect
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.util.Log
import android.view.Display
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.edit
import java.io.File
import java.io.IOException
import java.nio.ByteBuffer
import java.util.concurrent.Executors
import kotlin.math.roundToInt
import org.json.JSONObject

/**
 * Android's home wallpaper is the desktop's while Portal is the Home app, for
 * it shows behind an app that shrinks away. The desktop answers with its
 * picture when it differs: see assets/portal-wallpaper.py. The user turns this
 * on, as Android does not give every wallpaper back.
 */
internal object HomeWallpaper {
    private const val TAG = "HomeWallpaper"
    private const val PREFS = "home_wallpaper"
    private const val MATCH = "match"
    /** The desktop's picture that Android has, and Android's number for it. */
    private const val KEY = "key"
    private const val ID = "id"
    /** What was there before has been kept, or could not be. Outlives a process that ends midway. */
    private const val KEPT = "kept"
    /** Android showed no picture before: its default, or a live wallpaper it does not tell about. */
    private const val NO_PICTURE = "no_picture"

    var on by mutableStateOf(false)
        private set

    private val io = Executors.newSingleThreadExecutor { Thread(it, "home-wallpaper").apply { isDaemon = true } }
    private var context: Context? = null
    /** The user is choosing another Home app. */
    @Volatile private var leaving = false

    private fun prefs(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
    private fun kept(prefs: SharedPreferences) = prefs.getBoolean(KEPT, false) || prefs.contains(ID)
    private fun before(context: Context) = File(context.filesDir, "android-wallpaper")

    /** Portal started. */
    fun attach(context: Context) {
        if (this.context != null) return
        this.context = context.applicationContext
        on = prefs(context).getBoolean(MATCH, false)
    }

    fun set(context: Context, match: Boolean) {
        on = match
        prefs(context).edit { putBoolean(MATCH, match) }
        if (match) {
            // One the user chose in Android while this was off is what comes back next time.
            if (prefs(context).contains(ID) && !shown(context)) forget(context)
            ask()
        } else {
            putBack()
        }
    }

    /** Android still has the picture this gave it. */
    private fun shown(context: Context) = prefs(context).getInt(ID, 0) ==
        WallpaperManager.getInstance(context).getWallpaperId(WallpaperManager.FLAG_SYSTEM)

    /** Portal is in front, and the Home app or not. */
    fun refresh(home: Boolean) {
        leaving = false
        if (home) ask() else putBack()
    }

    fun leave() {
        leaving = true
        putBack()
    }

    /** Asks the desktop for its wallpaper, if Android has another. */
    fun ask() {
        val context = context ?: return
        if (!on || leaving || !DesktopBridge.connected) return
        io.execute {
            if (!HomeApp.isHome(context)) return@execute
            val screen = screen(context)
            DesktopBridge.send(
                JSONObject().put("type", "wallpaper").put("have", prefs(context).getString(KEY, ""))
                    .put("width", screen.x).put("height", screen.y),
            )
        }
    }

    fun received(message: JSONObject, picture: ByteArray) = io.execute {
        val context = context ?: return@execute
        if (!on || leaving || !HomeApp.isHome(context)) return@execute
        val manager = WallpaperManager.getInstance(context)
        val prefs = prefs(context)
        if (prefs.contains(ID) && !shown(context)) {
            Log.i(TAG, "the user chose another wallpaper in Android; leaving it")
            forget(context)
            prefs.edit { putBoolean(MATCH, false) }
            on = false
            return@execute
        }
        try {
            if (!manager.isWallpaperSupported || !manager.isSetWallpaperAllowed) return@execute
            val screen = screen(context)
            val bitmap = decode(picture, maxOf(screen.x, screen.y)) ?: return@execute
            if (!kept(prefs)) keep(context, manager)
            val id = manager.setBitmap(
                bitmap, middle(bitmap, screen.x, screen.y), true, WallpaperManager.FLAG_SYSTEM,
            )
            prefs.edit(commit = true) { putString(KEY, message.optString("key")).putInt(ID, id) }
            Log.i(TAG, "Android's home wallpaper is the desktop's")
        } catch (error: IOException) {
            Log.w(TAG, "wallpaper not set", error)
        } catch (error: OutOfMemoryError) {
            Log.w(TAG, "wallpaper too large", error)
        } catch (error: RuntimeException) {
            // Some makers' Android refuses this in ways of its own.
            Log.w(TAG, "wallpaper not set", error)
        }
    }

    /** Whether the wallpaper of before can come back, once this is off again. */
    fun canPutBack(context: Context): Boolean {
        val prefs = prefs(context)
        if (prefs.contains(ID) && shown(context)) return before(context).exists()
        return try {
            val manager = WallpaperManager.getInstance(context)
            manager.wallpaperInfo == null && readable(context) &&
                manager.getWallpaperFile(WallpaperManager.FLAG_SYSTEM)?.close() != null
        } catch (error: RuntimeException) {
            false
        }
    }

    /** Android 13 and later give the wallpaper only to an app with access to all files. */
    private fun readable(context: Context) =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) Environment.isExternalStorageManager()
        else context.checkSelfPermission(Manifest.permission.READ_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED

    private fun keep(context: Context, manager: WallpaperManager) {
        forget(context)
        keepPicture(context, manager)
        prefs(context).edit(commit = true) { putBoolean(KEPT, true) }
    }

    private fun keepPicture(context: Context, manager: WallpaperManager) {
        // A live one is not a picture, and only its own app can set it.
        if (manager.wallpaperInfo != null || !readable(context)) return
        try {
            val file = manager.getWallpaperFile(WallpaperManager.FLAG_SYSTEM)
            if (file == null) {
                prefs(context).edit { putBoolean(NO_PICTURE, true) }
                return
            }
            val part = File(context.filesDir, "android-wallpaper.part")
            ParcelFileDescriptor.AutoCloseInputStream(file).use { from -> part.outputStream().use(from::copyTo) }
            if (!part.renameTo(before(context))) part.delete()
        } catch (error: IOException) {
            Log.w(TAG, "Android's wallpaper not kept", error)
        } catch (error: RuntimeException) {
            Log.w(TAG, "Android's wallpaper not kept", error)
        }
    }

    private fun putBack() {
        val context = context ?: return
        io.execute {
            val prefs = prefs(context)
            if (!kept(prefs)) return@execute
            val manager = WallpaperManager.getInstance(context)
            try {
                // Not over one the user has chosen since. Without a number, the
                // process ended before Android gave one.
                if (!prefs.contains(ID) || shown(context)) {
                    val before = before(context)
                    if (before.exists()) {
                        before.inputStream().use { manager.setStream(it, null, true, WallpaperManager.FLAG_SYSTEM) }
                    } else if (prefs.getBoolean(NO_PICTURE, false)) {
                        manager.clear(WallpaperManager.FLAG_SYSTEM)
                    } else {
                        return@execute
                    }
                }
                forget(context)
            } catch (error: IOException) {
                Log.w(TAG, "Android's wallpaper not put back", error)
            } catch (error: RuntimeException) {
                Log.w(TAG, "Android's wallpaper not put back", error)
            }
        }
    }

    private fun forget(context: Context) {
        prefs(context).edit { remove(KEY).remove(ID).remove(KEPT).remove(NO_PICTURE) }
        before(context).delete()
    }

    /**
     * The whole screen, as Android's home screen usually stands on it: upright on
     * a phone, wide on anything larger. The same whichever way it is held now.
     */
    private fun screen(context: Context): Point {
        val size = Point()
        @Suppress("DEPRECATION")
        context.getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY).getRealSize(size)
        val short = minOf(size.x, size.y)
        val long = maxOf(size.x, size.y)
        return if (context.resources.configuration.smallestScreenWidthDp < 600) Point(short, long) else Point(long, short)
    }

    /** The part a desktop shows: the middle, as much as fits the screen's shape. */
    private fun middle(bitmap: Bitmap, width: Int, height: Int): Rect {
        val scale = minOf(bitmap.width.toFloat() / width, bitmap.height.toFloat() / height)
        val wide = (width * scale).roundToInt().coerceIn(1, bitmap.width)
        val high = (height * scale).roundToInt().coerceIn(1, bitmap.height)
        val left = (bitmap.width - wide) / 2
        val top = (bitmap.height - high) / 2
        return Rect(left, top, left + wide, top + high)
    }

    private fun decode(data: ByteArray, pixels: Int): Bitmap? {
        fun sample(width: Int, height: Int): Int {
            var sample = 1
            while (minOf(width, height) / (sample * 2) >= pixels) sample *= 2
            while (width.toLong() * height / (sample * sample) > MAX_PIXELS) sample *= 2
            return sample
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            // Unlike the older way, it turns a photo as its camera noted.
            return ImageDecoder.decodeBitmap(ImageDecoder.createSource(ByteBuffer.wrap(data))) { decoder, info, _ ->
                decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                decoder.setTargetSampleSize(sample(info.size.width, info.size.height))
            }
        }
        val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(data, 0, data.size, options)
        if (options.outWidth <= 0) return null
        val size = sample(options.outWidth, options.outHeight)
        return BitmapFactory.decodeByteArray(data, 0, data.size, BitmapFactory.Options().apply { inSampleSize = size })
    }

    private const val MAX_PIXELS = 24_000_000L
}
