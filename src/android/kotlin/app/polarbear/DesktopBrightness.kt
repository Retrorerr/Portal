package app.polarbear

import android.app.Activity
import android.content.res.Resources
import android.database.ContentObserver
import android.os.Build
import android.os.FileObserver
import android.provider.Settings
import android.util.Log
import android.view.WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE
import java.io.File
import kotlin.math.exp
import kotlin.math.ln
import kotlin.math.roundToInt
import kotlin.math.sqrt

/**
 * A backlight for the Linux desktop, at /sys/class/backlight/portal.
 *
 * What the desktop writes there sets the brightness of Portal's own window,
 * which needs no permission and ends when another app comes to the front.
 * Android's brightness slider takes over again as soon as it moves.
 */
internal object DesktopBrightness {
    private const val TAG = "PortalBrightness"
    private const val MAXIMUM = 100

    private var backlight: FileObserver? = null
    private var setting: ContentObserver? = null
    /** What the files hold, so that Portal's own writes are not taken for the desktop's. */
    @Volatile private var level = -1

    fun start(activity: Activity) {
        stop(activity)
        val directory = File(activity.filesDir, "fake-sys/backlight/portal")
        val brightness = File(directory, "brightness")
        try {
            directory.mkdirs()
            File(directory, "type").writeText("firmware\n")
            File(directory, "max_brightness").writeText("$MAXIMUM\n")
            publish(directory, android(activity))
        } catch (error: java.io.IOException) {
            Log.w(TAG, "The desktop has no brightness control", error)
            return
        }
        @Suppress("DEPRECATION") // The File constructor needs API 29.
        backlight = object : FileObserver(brightness.path, CLOSE_WRITE) {
            override fun onEvent(event: Int, path: String?) {
                val wanted = runCatching { brightness.readText().trim().toInt() }.getOrNull()
                    ?.coerceIn(0, MAXIMUM) ?: return
                if (wanted == level) return
                level = wanted
                runCatching { File(directory, "actual_brightness").writeText("$wanted\n") }
                activity.runOnUiThread { apply(activity, toLinear(wanted / MAXIMUM.toFloat())) }
            }
        }.apply { startWatching() }
        val observer = object : ContentObserver(AndroidBattery.handler) {
            override fun onChange(selfChange: Boolean) {
                runCatching { publish(directory, android(activity)) }
                activity.runOnUiThread { apply(activity, BRIGHTNESS_OVERRIDE_NONE) }
            }
        }
        activity.contentResolver.registerContentObserver(
            Settings.System.getUriFor(Settings.System.SCREEN_BRIGHTNESS), false, observer,
        )
        setting = observer
    }

    fun stop(activity: Activity) {
        backlight?.stopWatching()
        backlight = null
        setting?.let(activity.contentResolver::unregisterContentObserver)
        setting = null
    }

    private fun apply(activity: Activity, brightness: Float) {
        val window = (activity as? PortalActivity)?.desktopWindow ?: activity.window
        val attributes = window.attributes
        if (attributes.screenBrightness == brightness) return
        window.attributes = attributes.apply { screenBrightness = brightness }
    }

    /** In place: desktops watch these files. */
    private fun publish(directory: File, value: Int) {
        if (value == level) return
        level = value
        for (name in arrayOf("brightness", "actual_brightness")) {
            File(directory, name).writeText("$value\n")
        }
    }

    /** Where Android's own slider is, as 0..[MAXIMUM]. */
    private fun android(activity: Activity): Int {
        val value = Settings.System.getInt(activity.contentResolver, Settings.System.SCREEN_BRIGHTNESS, 128)
        // Vendors use their own range, and not all of them declare it.
        var maximum = Resources.getSystem().run {
            val id = getIdentifier("config_screenBrightnessSettingMaximum", "integer", "android")
            if (id == 0) 255 else getInteger(id)
        }
        while (value > maximum) maximum = maximum * 2 + 1
        return (toSlider(value / maximum.toFloat()) * MAXIMUM).roundToInt().coerceIn(0, MAXIMUM)
    }

    // Android's slider follows the eye, not the light it sets (hybrid
    // log-gamma, from Android 9). Without this the desktop would show 17%
    // where Android shows half.
    private const val A = 0.17883277f
    private const val B = 0.28466892f
    private const val C = 0.55991073f

    private fun toSlider(linear: Float): Float {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) return linear
        val scaled = linear * 12
        return if (scaled <= 1) sqrt(scaled) / 2 else A * ln(scaled - B) + C
    }

    private fun toLinear(slider: Float): Float {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) return slider
        val scaled = if (slider <= 0.5f) 4 * slider * slider else exp((slider - C) / A) + B
        return (scaled / 12).coerceIn(0f, 1f)
    }
}
