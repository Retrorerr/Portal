package app.polarbear

import android.app.ActivityManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log

/**
 * Android's battery for the Linux desktop. Each battery broadcast goes to
 * native code, which writes it into the guest for portal-upower
 * (src/core/battery.rs, assets/portal-upower.py).
 *
 * The battery current is not in the broadcast, which only comes when the
 * level, status, temperature or voltage changes, so the last broadcast is
 * re-published with a fresh current every [CURRENT_POLL_MS] while the screen
 * is on.
 */
internal object AndroidBattery {
    private const val TAG = "PortalBattery"
    private const val CURRENT_POLL_MS = 30_000L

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
        current: Int,
        average: Int,
        charge: Int,
        energy: Long,
        cycles: Int,
        health: Int,
        extras: String,
        system: String,
    )

    /** Marks the poll among the handler's messages. */
    private val POLL = Any()

    private var receiver: BroadcastReceiver? = null
    private var lastBroadcast: Intent? = null
    // Keep binder calls and guest file writes off the UI thread.
    val handler by lazy {
        Handler(HandlerThread("portal-battery").apply { start() }.looper)
    }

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
            override fun onReceive(context: Context, intent: Intent) = when (intent.action) {
                Intent.ACTION_SCREEN_ON -> poll(app)
                Intent.ACTION_SCREEN_OFF -> handler.removeCallbacksAndMessages(POLL)
                else -> publish(app, intent)
            }
        }
        try {
            // A protected system broadcast: no export flag is needed.
            val sticky = app.registerReceiver(
                battery, IntentFilter(Intent.ACTION_BATTERY_CHANGED), null, handler,
            )
            // Android delivers the sticky intent to the registered receiver.
            if (sticky == null) Log.d(TAG, "Waiting for the first battery broadcast")
            app.registerReceiver(
                battery,
                IntentFilter(Intent.ACTION_SCREEN_ON).apply { addAction(Intent.ACTION_SCREEN_OFF) },
                null,
                handler,
            )
            receiver = battery
        } catch (error: RuntimeException) {
            Log.w(TAG, "Battery broadcasts unavailable", error)
            return
        }
        handler.post { poll(app) }
    }

    /** Runs on [handler], as the receiver does. */
    private fun poll(context: Context) {
        handler.removeCallbacksAndMessages(POLL)
        lastBroadcast?.let { publish(context, it) }
        handler.postAtTime({ poll(context) }, POLL, SystemClock.uptimeMillis() + CURRENT_POLL_MS)
    }

    private fun BatteryManager?.property(id: Int): Int =
        runCatching { this?.getIntProperty(id) }.getOrNull() ?: Int.MIN_VALUE

    private var nextHeadroom = 0L
    private var headroom: Float? = null

    private fun systemReadings(context: Context) = buildString {
        val power = context.getSystemService(PowerManager::class.java)
        if (power != null) {
            appendLine("power_save=${if (power.isPowerSaveMode) 1 else 0}")
            appendLine("idle=${if (power.isDeviceIdleMode) 1 else 0}")
            appendLine("interactive=${if (power.isInteractive) 1 else 0}")
            if (Build.VERSION.SDK_INT >= 29) {
                runCatching { power.currentThermalStatus }.getOrNull()?.let { appendLine("thermal_status=$it") }
            }
            if (Build.VERSION.SDK_INT >= 30) {
                val now = SystemClock.elapsedRealtime()
                if (now >= nextHeadroom) {
                    nextHeadroom = now + 10_000L
                    headroom = runCatching { power.getThermalHeadroom(0) }.getOrNull()?.takeIf { it.isFinite() }
                }
                headroom?.let { appendLine("thermal_headroom=$it") }
            }
        }
        context.getSystemService(ActivityManager::class.java)?.let { activity ->
            val info = ActivityManager.MemoryInfo()
            if (runCatching { activity.getMemoryInfo(info) }.isSuccess) {
                appendLine("memory_total_bytes=${info.totalMem}")
                appendLine("memory_available_bytes=${info.availMem}")
                appendLine("low_memory_threshold_bytes=${info.threshold}")
                appendLine("low_memory=${if (info.lowMemory) 1 else 0}")
            }
        }
    }

    private fun publish(context: Context, intent: Intent) {
        lastBroadcast = intent
        val manager = context.getSystemService(Context.BATTERY_SERVICE) as? BatteryManager
        val plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0)
        val timeToFull = if (plugged != 0 && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            runCatching { manager?.computeChargeTimeRemaining() }.getOrNull() ?: -1L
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
                temperature = intent.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, Int.MIN_VALUE),
                voltage = intent.getIntExtra(BatteryManager.EXTRA_VOLTAGE, -1),
                technology = intent.getStringExtra(BatteryManager.EXTRA_TECHNOLOGY),
                timeToFullMs = timeToFull,
                current = manager.property(BatteryManager.BATTERY_PROPERTY_CURRENT_NOW),
                average = manager.property(BatteryManager.BATTERY_PROPERTY_CURRENT_AVERAGE),
                charge = manager.property(BatteryManager.BATTERY_PROPERTY_CHARGE_COUNTER),
                energy = runCatching {
                    manager?.getLongProperty(BatteryManager.BATTERY_PROPERTY_ENERGY_COUNTER)
                }.getOrNull() ?: Long.MIN_VALUE,
                cycles = intent.getIntExtra(BatteryManager.EXTRA_CYCLE_COUNT, -1),
                health = intent.getIntExtra(BatteryManager.EXTRA_HEALTH, BatteryManager.BATTERY_HEALTH_UNKNOWN),
                extras = buildString {
                    if (intent.hasExtra(BatteryManager.EXTRA_BATTERY_LOW)) {
                        val low = intent.getBooleanExtra(BatteryManager.EXTRA_BATTERY_LOW, false)
                        appendLine("low=${if (low) 1 else 0}")
                    }
                    // API 36 constant, also readable when compiling against SDK 35.
                    val capacity = intent.getIntExtra("android.os.extra.CAPACITY_LEVEL", -1)
                    if (capacity in 1..5) appendLine("capacity_level=$capacity")
                    val charging = intent.getIntExtra(BatteryManager.EXTRA_CHARGING_STATUS, -1)
                    if (charging >= 0) appendLine("charging_status=$charging")
                    appendLine("plugged_mask=$plugged")
                    manager.property(BatteryManager.BATTERY_PROPERTY_CAPACITY).takeIf { it in 0..100 }
                        ?.let { appendLine("capacity_percent=$it") }
                    manager.property(BatteryManager.BATTERY_PROPERTY_STATUS).takeIf { it in 1..5 }
                        ?.let { appendLine("status=$it") }
                },
                system = runCatching { systemReadings(context) }.getOrDefault(""),
            )
        } catch (_: UnsatisfiedLinkError) {
            // The native library is not loaded yet; the next broadcast retries.
        }
    }
}
