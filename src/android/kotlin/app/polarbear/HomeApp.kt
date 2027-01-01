package app.polarbear

import android.app.Activity
import android.app.ActivityManager
import android.app.role.RoleManager
import android.content.ActivityNotFoundException
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Process
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.view.Display
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.IntentCompat

/**
 * Portal as Android's Home app. [HomeActivity] is only offered to Android while
 * this is on, so an update never makes Android ask which Home app to use.
 */
internal object HomeApp {
    private const val TAG = "HomeApp"
    const val REQUEST = 0x484f
    /** Android answers for the user, without a question, once they declined it twice. */
    private const val UNASKED_MS = 700L

    var on by mutableStateOf(false)
        private set

    /** [HomeActivity] started the desktop itself. */
    const val EXTRA_FROM_HOME = "app.polarbear.extra.FROM_HOME"
    private const val EXTRA_PASSED = "app.polarbear.extra.PASSED"

    private var askedAt = 0L

    /** Android's own page is about to open, so this return to Portal is not from it. */
    private var choosing = false

    private fun component(context: Context) = ComponentName(context, HomeActivity::class.java)

    private fun offered(context: Context) = context.packageManager.getComponentEnabledSetting(component(context)) ==
        PackageManager.COMPONENT_ENABLED_STATE_ENABLED

    private fun offer(context: Context, yes: Boolean) = context.packageManager.setComponentEnabledSetting(
        component(context),
        if (yes) PackageManager.COMPONENT_ENABLED_STATE_ENABLED else PackageManager.COMPONENT_ENABLED_STATE_DISABLED,
        PackageManager.DONT_KILL_APP,
    )

    private fun chosen(context: Context): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            return context.getSystemService(RoleManager::class.java)?.isRoleHeld(RoleManager.ROLE_HOME) == true
        }
        val home = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME)
        return context.packageManager.resolveActivity(home, PackageManager.MATCH_DEFAULT_ONLY)
            ?.activityInfo?.packageName == context.packageName
    }

    fun isHome(context: Context): Boolean = offered(context) && chosen(context)

    /**
     * Another app is the Home app. Not the same as Portal not being it: before
     * Android 10 it can open Portal once, and then answers with its own question.
     */
    fun replaced(context: Context): Boolean {
        if (!offered(context)) return true
        if (chosen(context)) return false
        val home = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME)
        val packages = context.packageManager
        val now = packages.resolveActivity(home, PackageManager.MATCH_DEFAULT_ONLY)?.activityInfo?.packageName
        return now != context.packageName &&
            packages.queryIntentActivities(home, 0).any { it.activityInfo.packageName == now }
    }

    /** Portal is in front again, maybe from Android's page for this. */
    fun refresh(context: Context) {
        if (choosing) {
            choosing = false
            return
        }
        val offered = offered(context)
        val was = on
        on = isHome(context)
        unlist(on)
        if (on && !was) AndroidApps.send()
        if (was && !on) AndroidApps.send()
        HomeWallpaper.refresh(on)
        if (offered && !on && !holdsDesktop()) stop(context)
    }

    fun ask(activity: Activity) {
        offer(activity, true)
        askedAt = SystemClock.elapsedRealtime()
        val role = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            activity.getSystemService(RoleManager::class.java)?.takeIf { it.isRoleAvailable(RoleManager.ROLE_HOME) }
                ?.createRequestRoleIntent(RoleManager.ROLE_HOME)
        } else null
        try {
            // Android ends its question at once unless it was asked for a result.
            @Suppress("DEPRECATION")
            if (role != null) return activity.startActivityForResult(role, REQUEST)
        } catch (error: ActivityNotFoundException) {
            Log.w(TAG, "Android has no question for the Home app", error)
        }
        if (!choose(activity)) stop(activity)
    }

    /** Android's question was answered. */
    fun answered(activity: Activity) {
        if (chosen(activity) || SystemClock.elapsedRealtime() - askedAt > UNASKED_MS) return
        choosing = choose(activity)
    }

    /** Has the Home screen open a new desktop in place of this one, or null when Portal is not the Home app. */
    fun restart(context: Context): Intent? {
        if (!isHome(context)) return null
        return Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME).setComponent(component(context)).addFlags(
            Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP,
        )
    }

    /**
     * A notification, a share or the app's icon can start the desktop in a task
     * of its own, which Android lists in Recents as any app's. Before anything
     * of it has started, [HomeActivity] opens it instead, in a new process: this
     * one can't go on without the activity. Returns when there is nothing to do.
     */
    fun takeIn(portal: Activity) {
        if (portal.intent.getBooleanExtra(EXTRA_FROM_HOME, false) || !portal.isTaskRoot) return
        @Suppress("DEPRECATION")
        val display = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) portal.display else portal.windowManager.defaultDisplay
        if (display?.displayId != Display.DEFAULT_DISPLAY) return
        val home = restart(portal) ?: return
        // Only Android can make a Home task. Without one, HomeActivity would
        // land in the very task that ends here; refresh() hides it instead.
        if (!homeRuns(portal)) return
        val passed = Intent(portal.intent)
        home.putExtra(EXTRA_PASSED, passed)
        // The right to read shared files goes along.
        home.clipData = passed.clipData
        home.addFlags(passed.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION)
        try {
            portal.startActivity(home)
        } catch (error: RuntimeException) {
            Log.w(TAG, "The Home screen could not open the desktop", error)
            return
        }
        Log.i(TAG, "the desktop opens in the Home screen's task")
        portal.finishAndRemoveTask()
        Process.killProcess(Process.myPid())
    }

    /** What [takeIn] was given. Other apps can send this too, so it only ever goes to Portal's own activity. */
    fun passedOn(intent: Intent): Intent? = try {
        IntentCompat.getParcelableExtra(intent, EXTRA_PASSED, Intent::class.java)?.let { passed ->
            passed.selector = null
            passed.setFlags(passed.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
    } catch (error: RuntimeException) {
        Log.w(TAG, "Unreadable launch", error)
        null
    }

    private fun tasks(context: Context) =
        context.getSystemService(ActivityManager::class.java)?.appTasks.orEmpty().mapNotNull { task ->
            runCatching { task to task.taskInfo }.getOrNull()
        }

    private fun homeRuns(context: Context) = tasks(context).any { (_, info) ->
        @Suppress("DEPRECATION")
        info.id != -1 && info.baseIntent.component?.className == HomeActivity::class.java.name
    }

    /**
     * A desktop that ran before Portal became the Home app, or that opened
     * without a Home task to go to, keeps its own until it restarts.
     */
    private fun unlist(yes: Boolean) {
        val portal = PortalActivity.current?.takeIf { it.isTaskRoot } ?: return
        @Suppress("DEPRECATION")
        runCatching {
            val (task, info) = tasks(portal).firstOrNull { (_, info) -> info.id == portal.taskId } ?: return
            // Android keeps this with the task, also past this process.
            val hidden = info.baseIntent.flags and Intent.FLAG_ACTIVITY_EXCLUDE_FROM_RECENTS != 0
            if (hidden != yes) task.setExcludeFromRecents(yes)
        }.onFailure { Log.w(TAG, "Recents could not be told about the desktop", it) }
    }

    /** Puts the Home task in front again, with the desktop as it is. */
    fun bringBack(context: Context) {
        try {
            context.startActivity(
                Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME).setComponent(component(context))
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            )
        } catch (error: RuntimeException) {
            Log.w(TAG, "The desktop could not be brought back", error)
        }
    }

    /** The desktop is in [HomeActivity]'s task. Android ends all of that when the activity is taken from it. */
    fun holdsDesktop() = PortalActivity.current?.isTaskRoot == false

    /** The user turned this off. With the desktop in the Home task, they choose what comes in its place. */
    fun leave(activity: Activity) {
        HomeWallpaper.leave()
        if (!holdsDesktop() || !choose(activity)) stop(activity)
    }

    private fun stop(context: Context) {
        offer(context, false)
        on = false
        unlist(false)
        AndroidApps.send()
    }

    /** Android's page of Home apps, or the closest there is to it. False if there is none. */
    fun choose(activity: Activity): Boolean {
        val pages = listOf(
            Settings.ACTION_HOME_SETTINGS, Settings.ACTION_MANAGE_DEFAULT_APPS_SETTINGS, Settings.ACTION_SETTINGS,
        )
        for (page in pages) {
            try {
                activity.startActivity(Intent(page))
                return true
            } catch (error: ActivityNotFoundException) {
                Log.w(TAG, "Android has no $page", error)
            } catch (error: SecurityException) {
                Log.w(TAG, "Android keeps $page to itself", error)
            }
        }
        Toast.makeText(activity, "Android's Home app settings could not be opened.", Toast.LENGTH_LONG).show()
        return false
    }
}
