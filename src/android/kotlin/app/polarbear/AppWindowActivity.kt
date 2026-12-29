package app.polarbear

import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.PixelFormat
import android.os.Build
import android.os.Bundle
import android.util.Log
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.WindowManager
import android.widget.FrameLayout
import androidx.appcompat.app.AppCompatActivity
import app.polarbear.setup.PortalColors

/**
 * One Linux app as an app of its own: its card among the recent apps, with its
 * name and icon, and the window the desktop is in while the card is in front.
 * [AppWindows] decides which window that is. Everything the desktop needs from
 * its window, such as keys, goes on to [PortalActivity], where it lives.
 */
class AppWindowActivity : AppCompatActivity() {
    internal lateinit var app: LinuxApps.App
        private set

    /** Where the desktop goes, below [cover]. */
    internal lateinit var frame: FrameLayout
        private set
    internal lateinit var cover: DesktopCover
        private set
    private lateinit var splash: AppSplash

    internal var started = false
        private set

    /** Linux was not running, so this card started Portal behind itself. */
    internal var startingPortal = false

    /** What the app is to open, until the desktop is asked. */
    private var addresses = emptyList<String>()

    /** The app is gone already, so ending the card does not close it. */
    private var appGone = false

    internal val closesApp: Boolean get() = isFinishing && !appGone

    private val portal: PortalActivity? get() = PortalActivity.current?.takeIf { it.appWindow === this }

    override fun getSystemService(name: String): Any? =
        if (name == "content_capture") null else super.getSystemService(name)

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val wanted = LinuxApps.from(this, intent)
        if (wanted == null) {
            Log.w(TAG, "no app in ${intent.data}")
            finishAndRemoveTask()
            return
        }
        app = wanted
        if (state == null) addresses = open(intent)
        window.setFormat(PixelFormat.RGBA_8888)
        window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING)
        splash = AppSplash(this, app, ::endWithApp)
        cover = DesktopCover(this, splash)
        frame = ArrowHidingFrame(this).apply {
            setBackgroundColor(PortalColors.windowBackgroundArgb(this@AppWindowActivity))
            addView(cover, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
        }
        cover.show()
        setContentView(frame)
        window.coverScreen("card")
        window.decorView.setOnCapturedPointerListener { _, event -> portal?.dispatchCaptured(event) == true }
        describe()
        AppWindows.created(this)
    }

    @Suppress("DEPRECATION")
    private fun describe() = LinuxApps.icon(this, app) { icon ->
        splash.setIcon(icon)
        setTaskDescription(ActivityManager.TaskDescription(app.name, icon?.let(LinuxApps::homeIcon)))
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        val wanted = LinuxApps.from(this, intent) ?: return
        if (!::app.isInitialized || wanted.address != app.address) {
            // After an update or a restart Android brings a card back without its
            // document flag, and then takes it for the card of any app.
            endWithApp()
            startActivity(Intent(intent).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NEW_DOCUMENT))
            return
        }
        setIntent(intent)
        val more = open(intent)
        if (more.isEmpty()) return
        addresses = addresses + more
        if (portal != null) AppWindows.inFront(this)
    }

    internal fun takeAddresses(): List<String> = addresses.also { addresses = emptyList() }

    /** What to open once the app is in front again. */
    internal fun openLater(more: List<String>) {
        addresses = more + addresses
    }

    override fun onStart() {
        super.onStart()
        started = true
        PortalActivity.current?.screenChanged()
    }

    override fun onStop() {
        super.onStop()
        started = false
        PortalActivity.current?.screenChanged()
    }

    override fun onResume() {
        super.onResume()
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) AppWindows.inFront(this)
        portal?.desktopResumed()
    }

    // In split screen both windows are resumed, and this tells which is in use.
    override fun onTopResumedActivityChanged(top: Boolean) {
        super.onTopResumedActivityChanged(top)
        if (top && ::app.isInitialized) AppWindows.inFront(this)
    }

    override fun onPause() {
        portal?.let {
            cover.remember(it.desktopSurface())
            it.desktopPaused()
        }
        super.onPause()
    }

    override fun onDestroy() {
        if (::app.isInitialized) AppWindows.destroyed(this)
        super.onDestroy()
    }

    /** The app covers the desktop's screen, or did all along. */
    internal fun desktopShows() {
        val portal = portal ?: return
        startingPortal = false
        splash.clear()
        cover.lift { portal.hasLocalDesktopFrame() }
    }

    /** The desktop is to show the app here, and this window still covers it. */
    internal val waitsForDesktop: Boolean get() = cover.visibility == View.VISIBLE && !splash.tells

    internal fun waitForApp() {
        splash.clear()
        cover.show()
    }

    /** Portal has something to say in this window. */
    internal fun reveal() = cover.lift { true }

    internal fun couldNotOpen(missing: Boolean) =
        say(if (missing) "It is not installed in this workspace any more." else "It did not open a window.")

    /** Why the app can't open. */
    internal fun say(text: String) {
        showSplash()
        splash.say(text)
    }

    internal fun ask(title: String, text: String, button: String, agreed: () -> Unit) {
        showSplash()
        splash.ask(title, text, button, agreed)
    }

    /** Words would be behind the last picture of the app. */
    private fun showSplash() {
        cover.forget()
        cover.show()
    }

    internal fun withdrawQuestion() = splash.withdraw()

    internal fun endWithApp() {
        appGone = true
        finishAndRemoveTask()
    }

    internal fun bringToFront() {
        try {
            getSystemService(ActivityManager::class.java)?.appTasks?.firstOrNull { it.taskInfo?.id == taskId }?.moveToFront()
        } catch (error: RuntimeException) {
            Log.w("AppWindow", "${app.name} stays behind", error)
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) window.coverScreen("card focus")
        portal?.desktopFocusChanged(hasFocus)
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        portal?.desktopConfigurationChanged()
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean =
        portal?.interceptKey(event) == true || super.dispatchKeyEvent(event)

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean =
        portal?.onKeyDown(keyCode, event) ?: super.onKeyDown(keyCode, event)

    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean =
        portal?.onKeyUp(keyCode, event) ?: super.onKeyUp(keyCode, event)

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean =
        portal?.interceptMotion(event) == true || super.dispatchGenericMotionEvent(event)

    override fun dispatchTouchEvent(event: MotionEvent): Boolean =
        portal?.interceptTouch(event, window) == true || super.dispatchTouchEvent(event)

    override fun dispatchTrackballEvent(event: MotionEvent): Boolean =
        portal?.dispatchCaptured(event) == true || super.dispatchTrackballEvent(event)

    override fun onPointerCaptureChanged(hasCapture: Boolean) {
        super.onPointerCaptureChanged(hasCapture)
        portal?.onPointerCaptureChanged(hasCapture)
    }

    companion object {
        private const val TAG = "AppWindow"
        private const val EXTRA_OPEN = "app.polarbear.OPEN"

        /** Brings the app's card forward, or makes it. [open] is what the app is to open. */
        internal fun intent(context: Context, app: LinuxApps.App, open: List<String> = emptyList()): Intent =
            Intent(Intent.ACTION_VIEW, app.address, context, AppWindowActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NEW_DOCUMENT)
                .putExtra(LinuxApps.EXTRA_NAME, app.name)
                .putExtra(EXTRA_OPEN, open.toTypedArray())

        private fun open(intent: Intent): List<String> =
            intent.getStringArrayExtra(EXTRA_OPEN).orEmpty().toList()
    }
}
