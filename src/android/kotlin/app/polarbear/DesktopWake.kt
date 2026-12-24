package app.polarbear

import android.content.Context
import android.os.PowerManager
import android.util.Log
import java.util.EnumSet

/**
 * Keeps the processor running with the screen off while a desktop has a reason
 * to go on. Otherwise Android suspends the whole device minutes after it is
 * locked, and downloads, builds and timers stand still until it wakes.
 */
internal object DesktopWake {
    private const val TAG = "DesktopWake"
    private const val PREFS = "portal_background"
    private const val PREF_WHILE_LOCKED = "work_while_locked"

    enum class Reason {
        /** The user's own setting. */
        Setting,

        /** A Linux app asked the system not to sleep. */
        LinuxApp,

        /** Music goes on in the background. */
        Media,
    }

    private val reasons = EnumSet.noneOf(Reason::class.java)
    private var running = false
    private var lock: PowerManager.WakeLock? = null

    fun whileLocked(context: Context): Boolean =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(PREF_WHILE_LOCKED, false)

    fun setWhileLocked(context: Context, on: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean(PREF_WHILE_LOCKED, on).apply()
        set(context, Reason.Setting, on)
    }

    @Synchronized
    fun set(context: Context, reason: Reason, on: Boolean) {
        if (if (on) reasons.add(reason) else reasons.remove(reason)) apply(context)
    }

    /** The session's foreground service started or stopped. Android ignores the lock without it. */
    @Synchronized
    fun sessionChanged(context: Context, active: Boolean) {
        running = active
        if (active && whileLocked(context)) reasons.add(Reason.Setting)
        apply(context)
    }

    private fun apply(context: Context) {
        val wanted = running && reasons.isNotEmpty()
        if (wanted == (lock != null)) return
        if (wanted) {
            val power = context.getSystemService(PowerManager::class.java) ?: return
            lock = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "Portal:desktop").apply {
                setReferenceCounted(false)
                acquire()
            }
        } else {
            lock?.release()
            lock = null
        }
        Log.i(TAG, "working with the screen off: $wanted $reasons")
    }
}
