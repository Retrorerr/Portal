package app.polarbear

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.os.Build
import android.util.Log

/**
 * Android's battery for the Linux desktop. Each battery broadcast goes to
 * native code, which writes it into the guest for portal-upower
 * (src/core/battery.rs, assets/portal-upower.py).
 */
internal object AndroidBattery {
    private const val TAG = "PortalBattery"

    data class Reading(val percent: Int, val plugged: Boolean)

    @JvmStatic private external fun nativeBatteryChanged(
        present: Boolean,
        level: Int,
        scale: Int,
        status: Int,
        plugged: Int,
        temperature: Int,
        voltage: Int,
        technology: String?,
        timeToFullMs: Long,
    )

    private var receiver: BroadcastReceiver? = null

    fun read(context: Context): Reading? {
        val battery = try {
            context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        } catch (_: RuntimeException) {
            null
        } ?: return null
        if (!battery.getBooleanExtra(BatteryManager.EXTRA_PRESENT, true)) return null
        val level = battery.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
        val scale = battery.getIntExtra(BatteryManager.EXTRA_SCALE, -1)
        if (scale <= 0 || level !in 0..scale) return null
        return Reading(
            percent = (100L * level / scale).toInt(),
            plugged = battery.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0,
        )
    }

    /** Follow battery broadcasts for the life of the app process. */
    fun start(context: Context) {
        if (receiver != null) return
        val app = context.applicationContext
        val battery = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) = publish(app, intent)
        }
        try {
            // A protected system broadcast: no export flag is needed.
            app.registerReceiver(battery, IntentFilter(Intent.ACTION_BATTERY_CHANGED))?.let { publish(app, it) }
            receiver = battery
        } catch (error: RuntimeException) {
            Log.w(TAG, "Battery broadcasts unavailable", error)
        }
    }

    private fun publish(context: Context, intent: Intent) {
        val plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0)
        val timeToFull = if (plugged != 0 && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            runCatching {
                (context.getSystemService(Context.BATTERY_SERVICE) as? BatteryManager)
                    ?.computeChargeTimeRemaining()
            }.getOrNull() ?: -1L
        } else {
            -1L
        }
        try {
            nativeBatteryChanged(
                present = intent.getBooleanExtra(BatteryManager.EXTRA_PRESENT, true),
                level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1),
                scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, -1),
                status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, BatteryManager.BATTERY_STATUS_UNKNOWN),
                plugged = plugged,
                temperature = intent.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, -1),
                voltage = intent.getIntExtra(BatteryManager.EXTRA_VOLTAGE, -1),
                technology = intent.getStringExtra(BatteryManager.EXTRA_TECHNOLOGY),
                timeToFullMs = timeToFull,
            )
        } catch (_: UnsatisfiedLinkError) {
            // The native library is not loaded yet; the next broadcast retries.
        }
    }
}
