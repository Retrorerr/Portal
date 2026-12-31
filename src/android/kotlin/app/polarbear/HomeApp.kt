package app.polarbear

import android.app.Activity
import android.app.role.RoleManager
import android.content.ActivityNotFoundException
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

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

    /** Portal is in front again, maybe from Android's page for this. */
    fun refresh(context: Context) {
        if (choosing) {
            choosing = false
            return
        }
        val offered = offered(context)
        val was = on
        on = isHome(context)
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
            if (role != null) activity.startActivityForResult(role, REQUEST) else choose(activity)
        } catch (error: ActivityNotFoundException) {
            Log.w(TAG, "Android has no question for the Home app", error)
            choose(activity)
        }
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

    /** The desktop is in [HomeActivity]'s task. Android ends all of that when the activity is taken from it. */
    private fun holdsDesktop() = PortalActivity.current?.isTaskRoot == false

    /** The user turned this off. With the desktop in the Home task, they choose what comes in its place. */
    fun leave(activity: Activity) {
        HomeWallpaper.leave()
        if (!holdsDesktop() || !choose(activity)) stop(activity)
    }

    private fun stop(context: Context) {
        offer(context, false)
        on = false
        AndroidApps.send()
    }

    /** Android's page of Home apps. False if there is none. */
    fun choose(activity: Activity): Boolean = try {
        activity.startActivity(Intent(Settings.ACTION_HOME_SETTINGS))
        true
    } catch (error: ActivityNotFoundException) {
        Log.w(TAG, "Android has no page for the Home app", error)
        false
    }
}
