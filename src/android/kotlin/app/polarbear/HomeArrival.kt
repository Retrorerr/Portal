package app.polarbear

import android.app.Activity
import android.app.KeyguardManager
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log

/**
 * Swiping home, the device's own launcher still runs the animation and keeps the
 * desktop hidden until it ends. Some launchers wait there for their hidden list
 * of recent apps to stop moving; Android gives up on them after about 3.5
 * seconds and leaves that list, empty, over the desktop. This brings the desktop
 * back then, once each time it comes to the screen. Main thread.
 *
 * A desktop the user has seen had the focus, so opening recent apps from it is
 * never undone.
 */
internal class HomeArrival(private val activity: Activity) {
    private val main = Handler(Looper.getMainLooper())
    private val back = Runnable { if (HomeApp.on) HomeApp.bringBack(activity) }
    /** When the desktop came to the screen, or 0 once it had the focus. */
    private var since = 0L

    fun started() {
        main.removeCallbacks(back)
        since = if (HomeApp.on && HomeApp.holdsDesktop()) SystemClock.elapsedRealtime() else 0
    }

    fun focused() {
        since = 0
    }

    fun stopped() {
        val waited = SystemClock.elapsedRealtime() - since
        val hidden = since != 0L && waited in GIVEN_UP_MS
        since = 0
        if (!hidden || activity.isFinishing) return
        if (activity.getSystemService(PowerManager::class.java)?.isInteractive == false) return
        if (activity.getSystemService(KeyguardManager::class.java)?.isKeyguardLocked == true) return
        Log.i("HomeArrival", "covered after $waited ms without being shown; bringing the desktop back")
        main.post(back)
    }

    private companion object {
        /** Sooner or later than this, something the user did covers the desktop. */
        val GIVEN_UP_MS = 2_500L..5_000L
    }
}
