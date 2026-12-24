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
import org.json.JSONArray
import org.json.JSONException

/**
 * Tells a desktop Android closed from one the user did. The process carries a
 * mark while a desktop runs in it, which Android keeps with its exit record.
 */
internal object SessionEnds {
    private const val TAG = "SessionEnds"
    private const val PREFS = "portal_background"
    private const val PREF_SEEN = "last_exit_seen"
    private const val PREF_OPEN_APPS = "open_apps"
    private const val RECORDS = 5
    private val RUNNING = byteArrayOf(1)

    /** Why the last desktop closed, until the user has read it. */
    var notice by mutableStateOf<SessionEnd?>(null)
        private set

    /** An app that had a window open. */
    data class OpenApp(val id: String, val name: String)

    /** What was open in the desktop [notice] is about. */
    var lost by mutableStateOf<List<OpenApp>>(emptyList())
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
            val prefs = app.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            val seen = prefs.getLong(PREF_SEEN, 0L)
            val ends = exits(app).filter { it.timestamp > seen }
            if (ends.isEmpty()) return@thread
            prefs.edit().putLong(PREF_SEEN, ends.first().timestamp).apply()
            Log.i(TAG, "since the last start:\n${ends.joinToString("\n", transform = ::line)}")
            // Android may have started and ended Portal again since, without a desktop.
            val last = ends.firstOrNull { it.processStateSummary?.isNotEmpty() == true } ?: return@thread
            val end = sessionEnd(last.reason, last.description) ?: return@thread
            lost = openApps(prefs.getString(PREF_OPEN_APPS, null))
            notice = end
        }
    }

    /** The desktop's answer to [DesktopBridge.left]. */
    fun appsOpen(context: Context, apps: JSONArray?) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString(PREF_OPEN_APPS, apps?.toString()).apply()
    }

    private fun openApps(saved: String?): List<OpenApp> = try {
        val apps = JSONArray(saved ?: "[]")
        List(apps.length()) { apps.getJSONObject(it) }.map { OpenApp(it.getString("id"), it.getString("name")) }
    } catch (error: JSONException) {
        Log.w(TAG, "unreadable list of open apps", error)
        emptyList()
    }

    fun reopen() {
        DesktopBridge.openApps(lost.map(OpenApp::id))
        dismiss()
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
