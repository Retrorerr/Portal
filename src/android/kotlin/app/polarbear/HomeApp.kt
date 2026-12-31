package app.polarbear

import android.app.Activity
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
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import java.io.IOException

/**
 * Portal as Android's Home app. [HomeActivity] is only offered to Android while
 * this is on, so an update never makes Android ask which Home app to use.
 */
internal object HomeApp {
    private const val TAG = "HomeApp"
    const val REQUEST = 0x484f
    /** Android answers for the user, without a question, once they declined it twice. */
    private const val UNASKED_MS = 700L
    /** From the desktop leaving the front to the Home button's intent, at most. */
    private const val JUST_LEFT_MS = 1_500L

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

    /** Portal is in front again, maybe from Android's page for this. */
    fun refresh(context: Context) {
        if (choosing) {
            choosing = false
            return
        }
        val offered = offered(context)
        on = offered && chosen(context)
        if (offered && !on) stop(context)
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

    fun stop(context: Context) {
        offer(context, false)
        on = false
        frontFile(context).delete()
    }

    /** Android's page of Home apps. False if there is none. */
    fun choose(activity: Activity): Boolean = try {
        activity.startActivity(Intent(Settings.ACTION_HOME_SETTINGS))
        true
    } catch (error: ActivityNotFoundException) {
        Log.w(TAG, "Android has no page for the Home app", error)
        false
    }

    private fun frontFile(context: Context) = File(context.filesDir, "desktop-in-front")

    /**
     * The desktop came to the front or left it. [HomeActivity], in another
     * process, asks [desktopWasInFront]: a swipe sends the Home button's intent
     * while the desktop is still in front, and a button when it has just left.
     */
    fun desktopInFront(context: Context, front: Boolean) {
        if (!on) return
        try {
            frontFile(context).writeText(if (front) "front ${Process.myPid()}" else "left ${SystemClock.elapsedRealtime()}")
        } catch (error: IOException) {
            Log.w(TAG, "could not note where the desktop is", error)
        }
    }

    fun desktopWasInFront(context: Context): Boolean = try {
        val (state, value) = frontFile(context).readText().split(' ')
        // A desktop that crashed in front is not there any more.
        if (state == "front") File("/proc/$value").exists()
        else SystemClock.elapsedRealtime() - value.toLong() in 0..JUST_LEFT_MS
    } catch (_: IOException) {
        false
    } catch (_: RuntimeException) {
        false // half written
    }
}
