package app.polarbear

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Build
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.concurrent.thread

/**
 * Tells a desktop Android closed from one the user did. The process carries a
 * mark while a desktop runs in it, which Android keeps with its exit record.
 */
internal object SessionEnds {
    private const val TAG = "SessionEnds"
    private const val PREFS = "portal_background"
    private const val PREF_SEEN = "last_exit_seen"
    private const val RECORDS = 5
    private val RUNNING = byteArrayOf(1)

    /** Why the last desktop closed, until the user has read it. */
    var notice by mutableStateOf<SessionEnd?>(null)
        private set

    private var marked = false

    /** The desktop started or is ending on purpose. */
    @Synchronized
    fun mark(context: Context, running: Boolean) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R || marked == running) return
        marked = running
        runCatching {
            context.getSystemService(ActivityManager::class.java)?.setProcessStateSummary(if (running) RUNNING else null)
        }.onFailure { Log.w(TAG, "could not mark the session", it) }
    }

    fun read(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        val app = context.applicationContext
        thread(name = "session-ends", isDaemon = true) {
            val last = exits(app).firstOrNull() ?: return@thread
            val prefs = app.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            if (last.timestamp <= prefs.getLong(PREF_SEEN, 0L)) return@thread
            prefs.edit().putLong(PREF_SEEN, last.timestamp).apply()
            Log.i(TAG, "previous process: ${line(last)}")
            if (last.processStateSummary?.isNotEmpty() == true) notice = sessionEnd(last.reason, last.description)
        }
    }

    fun dismiss() {
        notice = null
    }

    /** The last few ends, for a report. */
    fun records(context: Context): String {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return "exits=unknown (before Android 11)"
        return exits(context).joinToString("\n", prefix = "exits:\n") { line(it) }
    }

    private fun exits(context: Context): List<ApplicationExitInfo> {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return emptyList()
        return try {
            context.getSystemService(ActivityManager::class.java)
                ?.getHistoricalProcessExitReasons(context.packageName, 0, RECORDS)
                ?.filter { it.processName == context.packageName }
                .orEmpty()
        } catch (error: RuntimeException) {
            Log.w(TAG, "exit records unavailable", error)
            emptyList()
        }
    }

    private fun line(exit: ApplicationExitInfo): String {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return ""
        val desktop = if (exit.processStateSummary?.isNotEmpty() == true) " desktop" else ""
        return "  ${java.util.Date(exit.timestamp)} reason=${exit.reason} importance=${exit.importance}" +
            " rss=${exit.rss / 1024}MB$desktop ${exit.description.orEmpty().take(80)}"
    }
}
