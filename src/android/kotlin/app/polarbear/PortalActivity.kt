package app.polarbear

// Native Android launch host.
//
// A com.google.androidgamesdk.GameActivity (4.4.0) subclass. It preserves
// Portal's Android-native shell behaviour while giving the app a normal
// AndroidX/AppCompat Activity window instead of a NativeActivity:
//
//   - GameActivity builds its own root FrameLayout holding the native
//     InputEnabledSurfaceView and reads the launcher Activity's
//     android.app.lib_name metadata (emitted by xbuild as "localdesktop")
//     to load the native library; android-activity 0.6.1 supplies the
//     matching Rust JNI glue, so no Games SDK C++ Prefab code is linked.
//     Rust android_main() is unchanged.
//   - installs the AndroidX system splash before super.onCreate(), holds
//     it until Portal draws its first app-owned frame (see
//     ComposeOverlay.isFirstFrameReady), and owns the exit boundary via
//     setOnExitAnimationListener: the splash view is removed atomically
//     with no platform exit animation, and Compose is told the layer is
//     actually gone before the launch intro leaves t=0. The splash is
//     released by a real readiness signal, never by a timer. (GameActivity.onCreate runs its
//     surface/lib/native setup before delegating to AppCompatActivity, so
//     the install still precedes the effective super init.)
//   - owns fullscreen/immersive geometry via the modern window/insets path
//     (edge-to-edge + WindowInsetsController, transient bars by swipe) so
//     the splash, first frame, Compose sibling and native surface all share
//     one stable fullscreen coordinate space from the beginning. No legacy
//     SYSTEM_UI_FLAG_* calls anywhere in this path.
//   - overrides GameActivity.onSetUpWindow policy: the default pins the
//     window to RGB_565 with SOFT_INPUT_ADJUST_RESIZE, which would cap host
//     quality and resize the KDE desktop coordinate space when Android IME
//     appears. Portal keeps full RGBA_8888 quality (Anland configures the
//     SurfaceView BufferQueue geometry itself later) and an overlay-style
//     non-resizing IME policy.
//   - exposes the GameActivity root FrameLayout as the host for the Compose
//     setup sibling view. Compose is a normal topmost View above the native
//     SurfaceView, so normal Android hit-testing delivers input; no custom
//     event routing, no PopupWindow, no second window.

import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.ShortcutManager
import android.content.res.Configuration
import android.graphics.PixelFormat
import android.media.audiofx.AudioEffect
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.provider.Settings
import android.util.Log
import android.view.Display
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.PointerIcon
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.view.WindowInsets
import android.view.WindowManager
import android.widget.FrameLayout
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.splashscreen.SplashScreen.Companion.installSplashScreen
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.google.androidgamesdk.GameActivity
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.abs

open class PortalActivity : GameActivity() {
    internal val portalDisplays by lazy { PortalDisplays(this) }
    private var activityDisplayId: Int? = null
    private val audioIo = Executors.newSingleThreadExecutor { Thread(it, "portal-audio-pref").apply { isDaemon = true } }
    private var restoreSurfaceRunnable: Runnable? = null

    /**
     * No content capture (Android's on-screen suggestions). Compose feeds it by
     * walking every element on screen ten times a second, which cost panels
     * frames as they opened, and the desktop's contents are not Android's to read.
     */
    override fun getSystemService(name: String): Any? =
        if (name == CONTENT_CAPTURE_SERVICE) null else super.getSystemService(name)

    override fun onSetUpWindow() {
        super.onSetUpWindow()
        // Portal window policy, applied after the GameActivity defaults:
        // full-quality window format (the SurfaceView BufferQueue itself is
        // configured to RGBA_8888 by Anland later) and a non-resizing IME
        // policy so the desktop coordinate space stays stable.
        try {
            window.setFormat(PixelFormat.RGBA_8888)
        } catch (e: Exception) {
            Log.e(TAG, "window format override failed", e)
        }
        try {
            window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING)
        } catch (e: Exception) {
            Log.e(TAG, "soft input mode override failed", e)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        // The native side serves one Activity per process (see onDestroy), and
        // GameActivity.onCreate blocks forever on a second one: a black screen
        // until Android kills the app as not responding. Android can do this
        // when a clear-task launch arrives before the previous Activity is
        // destroyed (OxygenOS relaunches Portal this way during an update).
        // End the process; Android restarts this not-yet-resumed Activity in a
        // fresh one, the same as when onDestroy wins that race.
        if (!processHostsActivity.get()) HomeApp.place(this)
        if (!processHostsActivity.compareAndSet(false, true)) {
            Log.w(TAG, "second Activity in one process; restarting in a fresh process")
            SessionService.endProcess(this)
            Process.killProcess(Process.myPid())
        }
        try {
            installSplashScreen().apply {
                setKeepOnScreenCondition {
                    !ComposeOverlay.isFirstFrameReady()
                }
                // Own the splash boundary explicitly: no platform exit
                // animation. The moment Android is ready to dismiss the
                // splash, remove its view atomically (suppressing the
                // icon-fade/radial-reveal transition) and tell Compose the
                // layer is actually gone, so the launch intro starts from
                // its t=0 mark with no blink and no progress hidden behind
                // the exiting splash.
                setOnExitAnimationListener { provider ->
                    try {
                        provider.remove()
                    } catch (e: Exception) {
                        Log.e(TAG, "splash exit removal failed", e)
                    }
                    try {
                        val icon = provider.iconView
                        Log.i(TAG, "system splash removed; iconView=${icon.width}x${icon.height} at (${icon.x},${icon.y})")
                    } catch (e: Exception) {
                        Log.i(TAG, "system splash removed; icon bounds unreadable", e)
                    }
                    ComposeOverlay.markSystemSplashRemoved()
                }
            }
        } catch (e: Exception) {
            Log.e(TAG, "splash install failed; continuing with theme fallback", e)
            // No splash to wait for: never freeze the Compose intro on it.
            ComposeOverlay.markSystemSplashRemoved()
        }
        super.onCreate(savedInstanceState)
        current = this
        SessionEnds.read(this)
        val preferences = getPreferences(MODE_PRIVATE)
        androidCursorHidden = preferences.getBoolean(PREF_HIDE_ANDROID_CURSOR, true)
        useAndroidScreenTimeout = preferences.getBoolean(PREF_USE_ANDROID_SCREEN_TIMEOUT, true)
        usePortalKeyboard = preferences.getBoolean(PREF_USE_PORTAL_KEYBOARD, false)
        SessionControls.replaceAndroidKeyboard = usePortalKeyboard
        touchPointer = preferences.getBoolean(PREF_TOUCH_POINTER, false)
        nativeSetTouchPointer(touchPointer)
        val savedModifier = preferences.getInt(PREF_FUNCTION_KEY_MODIFIER, 0)
        functionKeyModifier = FunctionKeyModifier.entries.firstOrNull {
            it.evdevCode == savedModifier
        } ?: FunctionKeyModifier.Off
        nativeSetFunctionKeyModifier(functionKeyModifier.evdevCode)
        FunctionKeyStrip.attach(this)
        lowLatencyAudio = runCatching { audioOutputFile().readText().trim() == "low-latency" }.getOrDefault(false)
        screenInhibition.start(applicationContext)
        LinuxPrinting.start(this)
        AndroidApps.attach(this)
        HomeWallpaper.attach(this)
        DesktopBridge.start(this) { onScreen || presentedDisplay != null }
        retireMenuShortcut()
        AndroidBattery.start(this)
        RemovableDrives.start(this, AndroidBattery.handler)
        DesktopBrightness.start(this)
        watchEnvironment()
        applyScreenTimeout()
        applyDesktopPointerIcon()
        ComposeOverlay.attachContext(this)
        SessionControls.attach(this)
        DesktopControlActivity.bindDesktop(this)
        FileTransfers.attach(this)
        Snapshots.attach(this)
        if (intent.getBooleanExtra("portal_open_files", false)) SessionControls.requestFiles(this)
        ShareActivity.receive(this, intent)
        applyImmersive("onCreate")
        activityDisplayId = currentDisplay()?.displayId
        GamepadBridge.attach(this)
        ClipboardWatch.attach(this)
        window.decorView.setOnCapturedPointerListener { _, event -> dispatchCaptured(event) }
        AppWindows.portalCreated(this)
    }

    // Controller keys and sticks go to the guest's evdev pads before the view tree.
    // Volume, brightness and the like return unhandled, so Android's own
    // handling (the window's volume keys, the system's brightness) takes them.
    override fun dispatchKeyEvent(event: KeyEvent): Boolean = !HardwareKeys.staysWithAndroid(event.keyCode) &&
        (interceptKey(event) || super.dispatchKeyEvent(event))

    /** What comes before the views of the window the desktop is in: this one, or an [AppWindowActivity]. */
    internal fun interceptKey(event: KeyEvent): Boolean = !HardwareKeys.staysWithAndroid(event.keyCode) && (
        DisplaySetup.dispatchKey(event) || SessionControls.onShortcut(event) || SessionControls.onBackKey(event) || TouchControls.dispatchUtilityKey(event) || dispatchMouseSideButton(event) || TouchControls.onBackKey(event) || GamepadBridge.dispatchKey(event))

    /**
     * Android sends a mouse's side buttons as Back/Forward keys rather than
     * button presses. Send them on as BTN_SIDE/BTN_EXTRA so browsers go
     * back/forward and games see mouse 4/5; as keys, Back became Esc and
     * Forward was dropped.
     */
    private fun dispatchMouseSideButton(event: KeyEvent): Boolean {
        if (presentation != null || !KeyboardAccessibilityService.isMouseSideButton(event)) return false
        if (event.repeatCount == 0 &&
            (event.action == KeyEvent.ACTION_DOWN || event.action == KeyEvent.ACTION_UP)
        ) {
            val code = if (event.keyCode == KeyEvent.KEYCODE_BACK) 0x113 else 0x114
            nativeCapturedButton(code, event.action == KeyEvent.ACTION_DOWN, event.eventTime * 1_000_000L)
        }
        return true
    }

    /**
     * GameActivity's root, inside one that shows Android's empty icon over
     * every view of this window while a routed grab holds the mouse: the
     * events [offerToCursorShield] takes set the arrow's icon from this window.
     */
    override fun setContentView(view: View) {
        desktopTree = view as FrameLayout
        frame = ArrowHidingFrame(this).apply {
            addView(view, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        }
        super.setContentView(frame)
    }

    // The desktop's views, and where they are while they are in this window.
    private lateinit var desktopTree: FrameLayout
    private lateinit var frame: FrameLayout
    private val homeReturn by lazy { HomeReturn(desktopTree) }
    private val homeArrival = HomeArrival(this)

    /** The Linux app's card the desktop is in, or null while it is in this window. */
    internal var appWindow: AppWindowActivity? = null
        private set

    /** The window that shows the desktop on this screen and gets its input. */
    internal val desktopWindow: Window get() = appWindow?.window ?: window

    /** Over this window while the desktop is in a card. */
    private val cover by lazy {
        val blank = View(this).apply { setBackgroundColor(app.polarbear.setup.PortalColors.windowBackgroundArgb(this@PortalActivity)) }
        DesktopCover(this, blank).also {
            frame.addView(it, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        }
    }

    /**
     * Moves the desktop, all of its views, to a card's window, or back here for
     * null. Native code sees one surface go and the next one come, as when
     * Portal leaves the screen and returns.
     */
    internal fun hostDesktop(card: AppWindowActivity?) {
        val from = appWindow
        if (from === card || card?.isDestroyed == true) return
        val left = desktopWindow
        homeReturn.rest()
        // What is held in one window is not held in the other. The old one's
        // own loss of the focus comes later, or never in split screen.
        screenTouchpad?.reset()
        if (left.decorView.hasWindowFocus()) desktopFocusChanged(false)
        if (left.decorView.hasPointerCapture()) left.decorView.releasePointerCapture()
        val leaving = from?.cover ?: cover
        leaving.show()
        val focused = desktopTree.findFocus()
        (desktopTree.parent as ViewGroup).removeView(desktopTree)
        val surface = mSurfaceView
        surface?.visibility = View.INVISIBLE
        appWindow = card
        val whole = FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        (card?.frame ?: frame).addView(desktopTree, 0, whole)
        onceLeft(left) {
            surface?.visibility = View.VISIBLE
            (focused ?: desktopTree).requestFocus()
        }
        Log.i(TAG, "the desktop is in ${card?.app?.id ?: "Portal"}")
        desktopWindow.attributes = desktopWindow.attributes.apply { screenBrightness = left.attributes.screenBrightness }
        left.attributes = left.attributes.apply {
            screenBrightness = WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE
            preferredDisplayModeId = 0
        }
        applyScreenTimeout()
        applyHighRefresh()
        applyPointerCapture()
        screenChanged()
        if (desktopWindow.decorView.hasWindowFocus()) desktopFocusChanged(true)
    }

    private var moves = 0

    /**
     * Runs [then] once [window] has drawn without the desktop. Its first frame
     * without a SurfaceView makes Android hide the surface that view has by
     * then, so the view must not have its next one yet.
     */
    private fun onceLeft(window: Window, then: () -> Unit) {
        val move = ++moves
        val view = window.decorView
        val once = Runnable {
            if (move != moves) return@Runnable
            moves++
            then()
        }
        // One that is off the screen gave up all it had drawn as it left.
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q || view.windowVisibility != View.VISIBLE) {
            once.run()
            return
        }
        val main = Handler(Looper.getMainLooper())
        view.viewTreeObserver.registerFrameCommitCallback { main.post(once) }
        view.invalidate()
        main.postDelayed(once, LEAVING_MS)
    }

    internal val inFront: Boolean get() = started

    /** This window still shows a picture of the desktop, from when it went to a card. */
    internal val desktopCovered: Boolean get() = cover.visibility == View.VISIBLE

    /** All of the desktop is in this window again. */
    internal fun desktopReturned() = cover.lift(::hasLocalDesktopFrame)

    override fun hasWindowFocus(): Boolean =
        if (appWindow == null) super.hasWindowFocus() else desktopWindow.decorView.hasWindowFocus()

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean =
        interceptMotion(event) || super.dispatchGenericMotionEvent(event)

    internal fun interceptMotion(event: MotionEvent): Boolean =
        offerToCursorShield(event) || dispatchCaptured(event) || GamepadBridge.dispatchMotion(event)

    // Debug A/B. Request only for a finger stream, never for the pen or
    // captured pointer. Android resets this request at the end of the stream.
    private var rawFinger = false

    override fun dispatchTouchEvent(event: MotionEvent): Boolean =
        interceptTouch(event, window) || super.dispatchTouchEvent(event)

    internal fun interceptTouch(event: MotionEvent, window: Window): Boolean {
        if (offerToCursorShield(event)) return true
        if (rawFinger && event.actionMasked == MotionEvent.ACTION_DOWN &&
            event.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER &&
            !SessionControls.blocksDesktopInput()
        ) window.decorView.requestUnbufferedDispatch(event)
        return false
    }

    /**
     * This activity can be the window under the arrow while [AndroidCursorShield]
     * arms: moved to the monitor Android keeps its arrow on, or on the tablet
     * before Android has made the shield touchable. Its mouse events are then
     * the shield's, as the presented desktop's are, rather than positions the
     * desktop cursor would jump to.
     */
    private fun offerToCursorShield(event: MotionEvent): Boolean =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
            event.isFromSource(InputDevice.SOURCE_MOUSE) && AndroidCursorShield.hidesArrow() &&
            AndroidCursorShield.offerToActive(event, "Portal on display ${currentDisplay()?.displayId}")

    // A captured mouse reports as SOURCE_MOUSE_RELATIVE, a trackball-class
    // source, which reaches the activity here when no view consumed it.
    override fun dispatchTrackballEvent(event: MotionEvent): Boolean =
        dispatchCaptured(event) || super.dispatchTrackballEvent(event)

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (ShareActivity.receive(this, intent)) return
        if ((applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
            rawFinger = intent.getBooleanExtra("portal_raw_finger", rawFinger)
        }
        if (intent.action == Intent.ACTION_MAIN && intent.hasCategory(Intent.CATEGORY_LAUNCHER) &&
            !intent.getBooleanExtra(PortalDisplays.EXTRA_DISPLAY_MOVE, false) && !intent.getBooleanExtra(EXTRA_OWN, false)
        ) {
            DesktopControlActivity.showOnTablet(this)
        }
        if (intent.getBooleanExtra("portal_open_files", false)) {
            SessionControls.requestFiles(this)
        }
        // Debug builds only: open the first-run stages on demand.
        //   adb shell am start -n app.polarbear/.PortalActivity --activity-single-top --ez portal_preview_setup true
        //   (add --es portal_preview_install ok|fail to play a scripted install,
        //   --es portal_preview_stage welcome|prepare|look|apps to open on a stage,
        //   --es portal_preview_workspace <name> to set up a new workspace by that name)
        if ((applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0 &&
            intent.getBooleanExtra(PortalPreview.EXTRA, false)
        ) {
            PortalPreview.show(
                this,
                intent.getFloatExtra(PortalPreview.EXTRA_SLOW, 1f),
                intent.getBooleanExtra(PortalPreview.EXTRA_GATE, false),
                intent.getStringExtra(PortalPreview.EXTRA_INSTALL),
                intent.getStringExtra(PortalPreview.EXTRA_STAGE),
                intent.getStringExtra(PortalPreview.EXTRA_WORKSPACE),
            )
        }
        //   adb shell am start -n app.polarbear/.PortalActivity --activity-single-top --es portal_preview_updates full
        if ((applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
            intent.getStringExtra(UpdatePreview.EXTRA)?.let(UpdatePreview::play)
        }
        // Debug builds: show the desktop on a display as External display would.
        //   adb shell am start -n app.polarbear/.PortalActivity --activity-single-top --es portal_display 5
        //   (add --ef portal_display_slow 8 to slow the touchpad's transitions down for screenshots,
        //   --ez portal_display_setup true to go through every step of the monitor setup first)
        if ((applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
            if (intent.hasExtra(EXTRA_DEBUG_DISPLAY_SLOW)) {
                PresentedDesktopPad.slow = intent.getFloatExtra(EXTRA_DEBUG_DISPLAY_SLOW, 1f).coerceIn(1f, 20f)
            }
            // Without portal_display, the setup plays for the next monitor chosen in Portal settings.
            val setup = intent.getBooleanExtra(EXTRA_DEBUG_DISPLAY_SETUP, false)
            when (val display = intent.getStringExtra(EXTRA_DEBUG_DISPLAY)?.toIntOrNull()) {
                null -> if (setup) DisplaySetup.previewNext = true
                else -> if (setup) DisplaySetup.preview(this, display) else portalDisplays.moveTo(display)
            }
        }
        // Return to phone in the notification. A moved activity is already
        // back from the launch display; a presented desktop comes back here.
        if (intent.getBooleanExtra(PortalDisplays.EXTRA_RETURN, false)) endPresentation()
    }

    /** This screen shows Portal or a Linux app's card: while presenting, the touchpad page. */
    internal var onScreen = false
        private set
    private var started = false

    /** The phone's touchpad page is on screen, with its own Control desktop. */
    internal val showsPresentedPad: Boolean get() = onScreen && presentedPad != null

    override fun onStart() {
        super.onStart()
        started = true
        screenChanged()
        if (appWindow == null && presentation == null) {
            homeReturn.returning()
            homeArrival.started()
        }
    }

    override fun onStop() {
        super.onStop()
        started = false
        screenChanged()
        homeReturn.leaving()
        homeArrival.stopped()
    }

    /** This window or a card came to the screen or left it. */
    internal fun screenChanged() {
        val now = started || AppWindows.visible
        if (now == onScreen) return
        onScreen = now
        KeyboardAccessibilityService.setPortalVisible(now)
        if (now) {
            DesktopSleep.returning(this)
            SessionService.sync(this)
        } else {
            DesktopSleep.over()
            DesktopBridge.left()
            HomeWallpaper.ask()
        }
        SetupService.setPortalVisible(this, now)
        DesktopMedia.visibilityChanged(this)
        DesktopWake.visibilityChanged(this)
        if (now) DesktopBridge.clearNotifications(this)
        // A presented desktop stays on the monitor; the floating controls take over here.
        DesktopControlActivity.displayChanged()
    }

    // The native session worker coalesces these hints and rereads the active
    // default network. No paths are captured across workspace changes.
    private fun watchEnvironment() {
        AndroidNetwork.start(this, AndroidBattery.handler) { nativeEnvironmentChanged() }
        applicationContext.registerReceiver(object : android.content.BroadcastReceiver() {
            override fun onReceive(context: android.content.Context, intent: android.content.Intent) = nativeEnvironmentChanged()
        }, android.content.IntentFilter(android.content.Intent.ACTION_TIMEZONE_CHANGED))
    }

    override fun onResume() {
        super.onResume()
        AppUpdateInstaller.onActivityResumed(this)
        HomeApp.refresh(this)
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) AppWindows.portalInFront(this)
        if (appWindow == null) desktopResumed()
    }

    // In split screen both windows are resumed, and this tells which is in use.
    override fun onTopResumedActivityChanged(top: Boolean) {
        super.onTopResumedActivityChanged(top)
        if (top) AppWindows.portalInFront(this)
    }

    /** The window the desktop is in was resumed. */
    internal fun desktopResumed() {
        nativeEnvironmentChanged()
        TouchControls.attach(this)
        CapturePermissions.refresh(this)
        // Back from Android's permission pages, or a revoke.
        portalDisplays.refreshPermissions()
        DesktopControlActivity.displayChanged()
        LinuxPrinting.resumed(this)
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (appWindow == null) desktopConfigurationChanged()
    }

    internal fun desktopConfigurationChanged() {
        updateDisplayMode()
        CapturePermissions.reportRotation(this)
    }

    /** Called from native code when a Linux app starts using the mic or a camera. */
    fun requestCapturePermission(kind: Int) {
        runOnUiThread { CapturePermissions.request(this, kind) }
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        CapturePermissions.onResult(this, requestCode, grantResults)
    }

    /** In the Home task, another app's page would stay over the desktop when Home is pressed. */
    @Suppress("DEPRECATION")
    @Deprecated("Deprecated in Java")
    override fun startActivityForResult(intent: Intent, requestCode: Int, options: Bundle?) {
        if (requestCode < 0 && !isTaskRoot) intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        super.startActivityForResult(intent, requestCode, options)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == HomeApp.REQUEST) HomeApp.answered(this)
    }

    override fun onPause() {
        AppUpdateInstaller.onActivityPaused(this)
        if (appWindow == null) {
            if (presentation == null) cover.remember(mSurfaceView)
            desktopPaused()
        }
        super.onPause()
    }

    internal fun desktopPaused() {
        SessionControls.reset()
        TouchControls.pause()
        GamepadBridge.releaseAll()
        LinuxPrinting.paused(this)
        DesktopSleep.leaving(desktopSurface())
    }

    /**
     * GameActivity's native onDestroy blocks this thread until Rust
     * android_main returns, and Portal's never does: the event loop and the
     * Plasma session live for the whole process. If the process outlives the
     * Activity (swiped from recents while the session keeps it alive), the
     * UI thread deadlocks here and the next launch sits on the splash
     * forever. End the process instead, like closeAfterLogout; the next
     * launch starts clean. Config changes are handled in place, so this
     * only runs when the Activity is really going away.
     */
    override fun onDestroy() {
        Log.i(TAG, "Activity destroyed (finishing=$isFinishing); ending the process")
        TouchControls.detach()
        FunctionKeyStrip.detach()
        SessionService.endProcess(this)
        Process.killProcess(Process.myPid())
        super.onDestroy()
    }

    /** Called from native clipboard workers. */
    fun allowWorkspaceClip(owner: String, outgoing: Boolean, clip: android.content.ClipData?): Boolean =
        ClipboardWatch.allow(this, owner, outgoing, clip)

    /** Native guest-worker ownership; surface suspension deliberately does not end the session. */
    fun setDesktopSessionActive(owner: Long, active: Boolean) {
        SessionService.setActive(this, owner, active)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        if (hasFocus) homeArrival.focused()
        if (appWindow == null) desktopFocusChanged(hasFocus)
    }

    /** The window the desktop is in gained or lost the focus. */
    internal fun desktopFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        // Android lets only the focused app read a copy made elsewhere.
        if (hasFocus) {
            ClipboardPictures.androidMayHaveCopied(this)
            app.polarbear.keyboard.KeyboardModel.returned()
        }
        // Android legitimately clears bar visibility on focus changes;
        // reapply without touching geometry.
        if (hasFocus) {
            if (appWindow == null) applyImmersive("focus")
            updateDisplayMode()
            // Android drops pointer capture with window focus; take it back
            // if the guest still holds its pointer lock.
            if (DisplaySetup.blocksInput()) overlayInputChanged() else applyPointerCapture()
            SessionControls.focused()
        } else {
            screenTouchpad?.reset()
            TouchControls.cancelInput()
            GamepadBridge.releaseAll()
            FunctionKeyStrip.hide()
        }
    }

    /**
     * Native (any thread): give the desktop a fresh Android surface. Anland
     * connects the window to the CPU buffer API and Android has no public
     * call that disconnects it, so an EGL renderer cannot use that surface
     * afterwards. Hiding the SurfaceView releases its surface and showing it
     * again creates a new one through the usual native window callbacks; the
     * view itself is never detached or recreated.
     */
    fun recycleNativeSurface() {
        runOnUiThread {
            // The presented monitor's view while the desktop is shown there.
            val surface = desktopSurface()
            if (surface == null) {
                Log.w(TAG, "No native SurfaceView to recycle")
                return@runOnUiThread
            }
            restoreSurfaceRunnable?.let(surface::removeCallbacks)
            surface.visibility = android.view.View.GONE
            val restore = Runnable {
                restoreSurfaceRunnable = null
                surface.visibility = android.view.View.VISIBLE
            }
            restoreSurfaceRunnable = restore
            surface.postDelayed(restore, 300)
        }
    }

    /**
     * Native (any thread): a guest client took (or released) a pointer lock,
     * see src/android/utils/pointer_capture.rs. While it is held, Android
     * pointer capture hides the system cursor and turns the mouse into raw
     * relative motion, so a game's view keeps turning at the screen edges.
     */
    fun setPointerCaptureWanted(capture: Boolean) {
        runOnUiThread {
            pointerCaptureWanted = capture
            applyPointerCapture()
        }
    }

    internal var pointerCaptureWanted = false
        private set
    // UI thread only. A synthetic release after capture loss must never
    // inherit a previous sample's time.
    private var capturedTimeNs = 0L
    private val capturedPointer = CapturedDesktopPointer(
        { dx, dy -> nativeCapturedMotion(dx, dy, capturedTimeNs) },
        { code, down -> nativeCapturedButton(code, down, capturedTimeNs) },
        { h, v -> nativeCapturedWheel(h, v, capturedTimeNs) },
    )

    internal fun moveLockedDesktopPointer(dx: Float, dy: Float, timeNs: Long) =
        nativeCapturedMotion(dx, dy, timeNs)

    // Only the standalone terminal reflows above a docked phone/tablet IME.
    // Floating keyboards and a desktop on a separate display take no space.
    fun fitTerminalKeyboard(insets: WindowInsets?) {
        val surface = mSurfaceView ?: return
        val params = surface.layoutParams as? ViewGroup.MarginLayoutParams ?: return
        val bottom = if (insets != null && presentation == null) {
            WindowInsetsCompat.toWindowInsetsCompat(insets, surface)
                .getInsets(WindowInsetsCompat.Type.ime()).bottom
        } else 0
        if (params.bottomMargin == bottom) return
        params.bottomMargin = bottom
        surface.layoutParams = params
    }

    override fun createSurfaceView(): InputEnabledSurfaceView = DesktopSurfaceView()

    /** The desktop on this screen as its own touchpad, in touch pointer mode. */
    private var screenTouchpad: DesktopTouchpad? = null

    private inner class DesktopSurfaceView : InputEnabledSurfaceView(this@PortalActivity) {
        // Decided as the first finger lands, so switching modes never splits a touch.
        private var movesPointer = false

        override fun dispatchTouchEvent(event: MotionEvent): Boolean {
            if (event.actionMasked == MotionEvent.ACTION_DOWN) {
                // A pen, a mouse and injected touches always act where they are.
                val finger = touchPointer && DesktopControlView.isDirectTouch(event) &&
                    event.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER
                if (movesPointer && !finger) screenTouchpad?.reset()
                movesPointer = finger
            }
            if (!movesPointer) {
                followMouse(event)
                ShellPanel.touched(event, this)
                return super.dispatchTouchEvent(event)
            }
            val touchpad = screenTouchpad ?: DesktopTouchpad(
                this@PortalActivity, this,
                // As a direct touch does, a tap in a text field brings back a dismissed keyboard.
                onTap = { SoftKeyboardBridge.reshow(this@PortalActivity) },
            ).also { screenTouchpad = it }
            touchpad.dispatch(event)
            return true
        }

        // Android holds pointer motion back until the next frame unless asked
        // for it at once, which a finger on a touchpad feels as lag.
        private var followsTouchpad = false

        override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean {
            val touchpad = event.source == InputDevice.SOURCE_MOUSE &&
                event.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER
            if (touchpad != followsTouchpad && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                followsTouchpad = touchpad
                requestUnbufferedDispatch(
                    if (touchpad) InputDevice.SOURCE_CLASS_POINTER else InputDevice.SOURCE_CLASS_NONE)
            }
            followMouse(event)
            return super.dispatchGenericMotionEvent(event)
        }

        private fun followMouse(event: MotionEvent) {
            if (event.isFromSource(InputDevice.SOURCE_MOUSE)) DesktopCursor.place(this, event.x, event.y)
        }

        override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
            super.onMeasure(widthMeasureSpec, heightMeasureSpec)
            setMeasuredDimension(desktopSurfaceSide(measuredWidth), desktopSurfaceSide(measuredHeight))
        }
    }

    /** Where the function-key strip shows: on the monitor while the desktop is presented there. */
    internal fun keyStripHost(): ViewGroup = presentation?.window?.decorView as? ViewGroup ?: overlayHost()

    /** The view the desktop is drawn in: on a presented monitor, or this activity's own. */
    internal fun desktopSurface(): SurfaceView? = presentation?.desktopView ?: mSurfaceView

    internal fun hasLocalDesktopFrame(): Boolean =
        mSurfaceView?.holder?.surface?.let(SessionControls::desktopRenderedOn) == true

    /**
     * Where [overlayHost] takes views drawn over the desktop (touch controls,
     * the capsule): above the native SurfaceView (child 0) and, while the
     * desktop is presented, the touchpad, but below Portal's own screens.
     */
    internal fun desktopLayerTop(): Int {
        val host = overlayHost()
        val base = presentedPad?.let(host::indexOfChild)?.takeIf { it >= 0 } ?: 0
        return (base + 1).coerceAtMost(host.childCount)
    }

    // Where the desktop draws. GameActivity gives native code its own
    // SurfaceView's surface; while the desktop is presented on a monitor
    // ([DesktopPresentation]) native code gets that window's surface instead,
    // through the same callbacks, so every renderer just sees a new window.
    // The phone's SurfaceView stays (it holds the IME connection) under the
    // touchpad.
    @Volatile private var presentation: DesktopPresentation? = null
    private var presentedPad: PresentedDesktopPad? = null
    /** The touchpad page after the desktop came back, until the desktop shows through it here. */
    private var leavingPad: PresentedDesktopPad? = null

    /**
     * Native code keeps drawing here while the touchpad copies the desktop from
     * this screen, so the copy is the desktop and not a surface it has left.
     */
    private var holdingPhoneSurface = false

    /** The holder whose surface native code currently draws into. */
    private var nativeHolder: SurfaceHolder? = null

    private fun desktopHolder(): SurfaceHolder? =
        presentation?.holder?.takeUnless { holdingPhoneSurface } ?: mSurfaceView?.holder

    override fun surfaceCreated(holder: SurfaceHolder) {
        if (holder !== desktopHolder()) return
        releaseNativeSurface()
        nativeHolder = holder
        super.surfaceCreated(holder)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        if (holder === nativeHolder) super.surfaceChanged(holder, format, width, height)
    }

    override fun surfaceRedrawNeeded(holder: SurfaceHolder) {
        if (holder === nativeHolder) super.surfaceRedrawNeeded(holder)
    }

    private val desktopTurn = DesktopTurn()

    // Android keeps the old picture and turns it once every window has drawn
    // at its new size. The desktop does so a moment after this returns.
    override fun surfaceRedrawNeededAsync(holder: SurfaceHolder, drawingFinished: Runnable) {
        surfaceRedrawNeeded(holder)
        val surface = mSurfaceView?.takeIf { it.holder === holder && holder === nativeHolder && !ComposeOverlay.isShowing() }
        desktopTurn.redraw(surface, mSurfaceView?.display?.rotation, drawingFinished)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        if (holder === mSurfaceView?.holder) desktopTurn.finish("surface gone")
        if (holder === nativeHolder) releaseNativeSurface()
    }

    /** Takes the desktop off its surface; native code suspends rendering until the next one. */
    private fun releaseNativeSurface() {
        val holder = nativeHolder ?: return
        nativeHolder = null
        super.surfaceDestroyed(holder)
    }

    /** Hands native code the desktop holder's surface when it already exists; otherwise its creation will. */
    private fun attachNativeSurface() {
        val holder = desktopHolder() ?: return
        if (holder === nativeHolder || holder.surface?.isValid != true) return
        releaseNativeSurface()
        nativeHolder = holder
        super.surfaceCreated(holder)
        val frame = holder.surfaceFrame
        super.surfaceChanged(holder, PixelFormat.RGBA_8888, frame.width(), frame.height())
    }

    /** The display the desktop is presented on, while this activity stays here. */
    internal val presentedDisplay: Display? get() = presentation?.display

    /**
     * Shows the desktop on [display] in a Presentation; this screen becomes
     * its touchpad. False when Android refuses the window.
     */
    internal fun presentDesktop(display: Display): Boolean {
        val previous = presentation
        if (previous?.display?.displayId == display.displayId) return true
        val shown = DesktopPresentation(this, display, this) { ended ->
            if (presentation === ended) {
                Log.i(TAG, "Presentation on display ${ended.display.displayId} ended")
                endPresentation()
            }
        }
        try {
            shown.show()
        } catch (error: RuntimeException) {
            // InvalidDisplayException included: the monitor went, or Android refused the window.
            Log.w(TAG, "Could not present the desktop on display ${display.displayId}", error)
            return false
        }
        finishLeavingPad()
        // Only the touchpad's controller may capture input while presenting.
        val fromHere = previous == null
        if (fromHere) {
            screenTouchpad?.reset()
            val view = desktopWindow.decorView
            if (view.hasPointerCapture()) view.releasePointerCapture()
        }
        presentation = shown
        holdingPhoneSurface = fromHere
        desktopRefreshLevel = REFRESH_RELEASED
        if (previous != null) {
            presentedPad?.let { overlayHost().removeView(it) }
            dismissPresentation(previous)
        }
        Log.i(TAG, "Presenting the desktop on display ${display.displayId} (${display.name})")
        applyScreenTimeout()
        // The touchpad carries the desktop as this screen shows it into its
        // monitor chip. Native code moves to the monitor once that copy is
        // taken, or when the Presentation's surface is created.
        val snapshot = if (fromHere) {
            DesktopSnapshot.take(mSurfaceView) {
                if (presentation === shown && holdingPhoneSurface) {
                    holdingPhoneSurface = false
                    attachNativeSurface()
                }
            }
        } else null
        attachNativeSurface()
        val pad = PresentedDesktopPad(this, snapshot)
        // Attaching the pad can create the capsule. Register it first so the
        // capsule is placed above it during that callback.
        presentedPad = pad
        overlayHost().addView(pad, desktopLayerTop(),
            FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        applyHighRefresh()
        desktopDisplayChanged()
        return true
    }

    /** Brings the desktop back to this activity's own surface. */
    internal fun endPresentation() {
        val ending = presentation ?: return
        presentation = null
        holdingPhoneSurface = false
        presentedPad?.let { pad ->
            finishLeavingPad()
            leavingPad = pad
            // The touchpad stays until the desktop shows here again, then opens onto it.
            pad.leave {
                if (leavingPad === pad) {
                    leavingPad = null
                    overlayHost().removeView(pad)
                }
            }
        }
        presentedPad = null
        FunctionKeyStrip.detach()
        dismissPresentation(ending)
        attachNativeSurface()
        applyPointerCapture()
        applyHighRefresh()
        desktopDisplayChanged()
    }

    private fun dismissPresentation(ending: DesktopPresentation) {
        if (nativeHolder === ending.holder) releaseNativeSurface()
        try {
            ending.dismiss()
        } catch (error: RuntimeException) {
            Log.w(TAG, "Presentation was already gone", error)
        }
    }

    private fun finishLeavingPad() {
        val pad = leavingPad ?: return
        leavingPad = null
        overlayHost().removeView(pad)
    }

    private fun desktopDisplayChanged() {
        DesktopControlActivity.displayChanged()
        SessionService.refreshNotification()
    }

    /** Native (any thread): the display the desktop is shown on. */
    fun desktopDisplay(): Display? = presentation?.display ?: currentDisplay()

    // Avoid transient display IDs and changing window bounds. Only a local
    // digest reaches Linux. Some docks expose the same name for two monitors.
    fun desktopProfileKey(): Long {
        val display = desktopDisplay() ?: return 0
        val mode = display.mode
        val role = if (display.displayId == Display.DEFAULT_DISPLAY) "internal" else "external"
        val short = minOf(mode.physicalWidth, mode.physicalHeight)
        val long = maxOf(mode.physicalWidth, mode.physicalHeight)
        val material = "$role/$short/$long/${display.name}"
        val digest = java.security.MessageDigest.getInstance("SHA-256").digest(material.toByteArray())
        return java.nio.ByteBuffer.wrap(digest).long
    }

    /** Native (any thread): density of the display the desktop is shown on. */
    fun desktopDensityDpi(): Int = presentation?.densityDpi ?: resources.displayMetrics.densityDpi

    /**
     * Native (any thread): refresh rate in millihertz to advertise for the
     * desktop's output at a [setDesktopRefreshLevel] level; see
     * [highRefreshTargetMillihz].
     */
    fun desktopRefreshTargetMillihz(level: Int): Int {
        val output = desktopDisplay()
        if (output == null || output.displayId == Display.DEFAULT_DISPLAY) {
            return if (level == REFRESH_CONTENT) contentRefreshTargetMillihz() else highRefreshTargetMillihz()
        }
        val rate = output.mode.refreshRate
        return Math.round(rate * 1000f)
    }

    private fun applyPointerCapture() {
        if (presentation != null) return
        val view = desktopWindow.decorView
        if (pointerCaptureWanted && !SessionControls.blocksDesktopInput()) {
            if (hasWindowFocus() && !view.hasPointerCapture()) view.requestPointerCapture()
        } else if (view.hasPointerCapture()) {
            view.releasePointerCapture()
        }
    }

    internal var androidCursorHidden by mutableStateOf(true)
        private set

    internal fun setHideAndroidCursor(hidden: Boolean) {
        androidCursorHidden = hidden
        getPreferences(MODE_PRIVATE).edit().putBoolean(PREF_HIDE_ANDROID_CURSOR, hidden).apply()
        applyDesktopPointerIcon()
    }

    private val screenInhibition = ScreenInhibition { runOnUiThread(::applySleepRequests) }

    private fun applySleepRequests() {
        applyScreenTimeout()
        DesktopWake.set(this, DesktopWake.Reason.LinuxApp, screenInhibition.working)
    }

    internal var useAndroidScreenTimeout by mutableStateOf(true)
        private set

    internal fun setAndroidScreenTimeoutEnabled(enabled: Boolean) {
        useAndroidScreenTimeout = enabled
        getPreferences(MODE_PRIVATE).edit().putBoolean(PREF_USE_ANDROID_SCREEN_TIMEOUT, enabled).apply()
        applyScreenTimeout()
    }

    internal var usePortalKeyboard by mutableStateOf(false)
        private set

    internal fun setPortalKeyboardEnabled(enabled: Boolean) {
        usePortalKeyboard = enabled
        getPreferences(MODE_PRIVATE).edit().putBoolean(PREF_USE_PORTAL_KEYBOARD, enabled).apply()
        SessionControls.replaceAndroidKeyboard = enabled
    }

    /**
     * Fingers on this screen move the desktop's mouse pointer instead of
     * touching what is under them. The desktop shows it once the page this
     * was switched on from has closed ([overlayInputChanged]).
     */
    internal var touchPointer by mutableStateOf(false)
        private set

    internal fun setTouchPointerEnabled(enabled: Boolean) {
        if (touchPointer == enabled) return
        touchPointer = enabled
        getPreferences(MODE_PRIVATE).edit().putBoolean(PREF_TOUCH_POINTER, enabled).apply()
        if (!enabled) screenTouchpad?.reset()
        nativeSetTouchPointer(enabled)
    }

    /** Portal's first setup: small buttons are hard to hit with a finger on a phone. */
    internal fun chooseTouchPointer() {
        if (deviceNoun(this) != "phone" || getPreferences(MODE_PRIVATE).contains(PREF_TOUCH_POINTER)) return
        setTouchPointerEnabled(true)
    }

    /**
     * 3.2.1 published a "Portal menu" launcher shortcut for the Linux Portal
     * app's hidden-capsule mode. Both are gone; drop the shortcut so a pinned
     * copy shows as disabled instead of failing to open.
     */
    private fun retireMenuShortcut() {
        runCatching {
            val manager = getSystemService(ShortcutManager::class.java) ?: return
            manager.removeDynamicShortcuts(listOf("portal-menu"))
            manager.disableShortcuts(listOf("portal-menu"))
        }.onFailure { Log.w(TAG, "launcher shortcut cleanup failed", it) }
    }

    internal var functionKeyModifier by mutableStateOf(FunctionKeyModifier.Off)
        private set

    internal fun selectFunctionKeyModifier(modifier: FunctionKeyModifier) {
        functionKeyModifier = modifier
        getPreferences(MODE_PRIVATE).edit().putInt(PREF_FUNCTION_KEY_MODIFIER, modifier.evdevCode).apply()
        nativeSetFunctionKeyModifier(modifier.evdevCode)
    }

    // The native audio supervisor reads this file when it starts the output.
    private fun audioOutputFile() = File(filesDir, "audio-output")

    internal var lowLatencyAudio by mutableStateOf(false)
        private set

    internal fun setLowLatencyAudioEnabled(enabled: Boolean) {
        lowLatencyAudio = enabled
        audioIo.execute {
            runCatching {
                if (enabled) audioOutputFile().writeText("low-latency\n") else audioOutputFile().delete()
            }
            runCatching { nativeAudioOutputChanged() }
        }
    }

    private var audioEffectSession = 0

    /**
     * The audio session Portal plays on, or 0 when it has none. Announced the way media
     * players do, so equalizer and sound-effect apps can attach to Portal's sound.
     */
    @Suppress("unused") // called from native code
    fun setAudioEffectSession(session: Int) = runOnUiThread {
        if (session == audioEffectSession) return@runOnUiThread
        if (audioEffectSession > 0) {
            announceAudioEffectSession(AudioEffect.ACTION_CLOSE_AUDIO_EFFECT_CONTROL_SESSION, audioEffectSession)
        }
        audioEffectSession = session
        if (session > 0) {
            announceAudioEffectSession(AudioEffect.ACTION_OPEN_AUDIO_EFFECT_CONTROL_SESSION, session)
        }
    }

    private fun announceAudioEffectSession(action: String, session: Int) {
        sendBroadcast(
            Intent(action)
                .putExtra(AudioEffect.EXTRA_AUDIO_SESSION, session)
                .putExtra(AudioEffect.EXTRA_PACKAGE_NAME, packageName)
                .putExtra(AudioEffect.EXTRA_CONTENT_TYPE, AudioEffect.CONTENT_TYPE_MUSIC),
        )
    }

    internal fun applyScreenTimeout() {
        val flag = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
        // A stopped desktop has nothing to stay awake for, and may sit there for hours.
        val keepOn = !RecoveryScreen.isShowing() && (!useAndroidScreenTimeout || screenInhibition.active)
        // A presented desktop's window too: after Home it is the only one on screen.
        for (target in listOfNotNull(window, appWindow?.window, presentation?.window)) {
            if (keepOn) target.addFlags(flag) else target.clearFlags(flag)
        }
    }

    private fun applyDesktopPointerIcon() {
        // Plasma draws the desktop cursor. TYPE_NULL only changes Android's icon.
        mSurfaceView?.pointerIcon = if (androidCursorHidden && !ComposeOverlay.isShowing()) {
            PointerIcon.getSystemIcon(this, PointerIcon.TYPE_NULL)
        } else {
            null
        }
    }

    fun overlayInputChanged() {
        applyDesktopPointerIcon()
        applyPointerCapture()
        if (SessionControls.blocksDesktopInput()) {
            screenTouchpad?.reset()
            presentedPad?.releaseMouse()
            DesktopControlActivity.releaseTabletInput()
            // Their releases go to the page from now on, not to the game.
            GamepadBridge.releaseAll()
        } else if (touchPointer && presentation == null && ComposeOverlay.desktopIsReady()) {
            mSurfaceView?.takeIf { it.width > 1 && it.height > 1 }?.let { DesktopCursor.show(this, it) }
        }
    }

    override fun onPointerCaptureChanged(hasCapture: Boolean) {
        super.onPointerCaptureChanged(hasCapture)
        Log.i(TAG, "pointer capture=$hasCapture (wanted=$pointerCaptureWanted)")
        if (!hasCapture) capturedPointer.releaseHeldButtons()
        capturedPointer.reset()
    }

    /** Captured mouse/touchpad input goes straight to the Anland session. */
    internal fun dispatchCaptured(event: MotionEvent): Boolean {
        if (presentation != null || DisplaySetup.isShowing() || !desktopWindow.decorView.hasPointerCapture()) return false
        capturedTimeNs = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            event.eventTimeNanos
        } else event.eventTime * 1_000_000L
        return try {
            capturedPointer.dispatch(event)
        } finally {
            capturedTimeNs = 0L
        }
    }

    /**
     * The GameActivity root FrameLayout (created in super.onCreate): first
     * child is the native InputEnabledSurfaceView, and the Compose setup UI
     * attaches as a normal sibling above it. All of it moves together, see
     * [hostDesktop].
     */
    fun overlayHost(): FrameLayout = desktopTree

    /**
     * Native (any thread): the user logged out of the desktop or chose Shut
     * down. Leave the task, then end the process so its guest
     * processes go with it and the next launch starts a fresh session.
     */
    fun closeAfterLogout() {
        runOnUiThread {
            Log.i(TAG, "Plasma session ended by the user; closing Portal")
            SessionEnds.mark(this, false)
            AppWindows.desktopEnded()
            finishAndRemoveTask()
            Handler(Looper.getMainLooper()).postDelayed({ Process.killProcess(Process.myPid()) }, 500)
        }
    }

    /**
     * Native (any thread): ask for the fastest display mode the user allows
     * while the desktop is actively presenting, and drop the request when it
     * goes idle.
     *
     * OxygenOS votes unrecognised GameActivity windows down to 60 Hz at the
     * window/app-request level, which the SurfaceView's
     * ANativeWindow_setFrameRate hint cannot outrank. A window
     * preferredDisplayModeId is the supported app-level request that the
     * platform (and OxygenOS's "app request first" policy) honours; the
     * user's peak-refresh setting still caps it. Releasing it when idle
     * returns the panel to the system's normal low-rate policy.
     */
    fun setHighRefreshPreferred(enable: Boolean) = setDesktopRefreshLevel(if (enable) REFRESH_PEAK else REFRESH_RELEASED)

    /**
     * Native (any thread): the desktop's display-mode request. [REFRESH_PEAK]
     * while the user drives the desktop; [REFRESH_CONTENT] while it plays
     * something by itself (video, an animation): the fastest mode that shows
     * 24, 30 and 60 fps at an even cadence (120 Hz rather than 144, where
     * 60 fps alternates 2 and 3 refreshes per frame, or the idle 50-60 Hz,
     * which drops frames or judders); [REFRESH_RELEASED] when idle.
     */
    fun setDesktopRefreshLevel(level: Int) {
        // A Presentation has its own window and display mode vote.
        if (presentation != null) return
        runOnUiThread {
            if (presentation != null || desktopRefreshLevel == level) return@runOnUiThread
            desktopRefreshLevel = level
            applyHighRefresh()
        }
    }

    /**
     * UI thread: Portal's own animated screens (setup, install progress, the
     * launch and return transitions) also want the panel's full rate; without
     * this request they ran at OxygenOS's 60 Hz app vote.
     */
    fun setOverlayHighRefresh(enable: Boolean) {
        overlayHighRefresh = enable
        applyHighRefresh()
    }

    fun setUtilityHighRefresh(enable: Boolean) {
        utilityHighRefresh = enable
        applyHighRefresh()
    }
    private var utilityHighRefresh = false
    private var desktopRefreshLevel = REFRESH_RELEASED
    private var overlayHighRefresh = false

    @Suppress("DEPRECATION")
    internal fun currentDisplay(): Display? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
        display
    } else {
        windowManager.defaultDisplay
    }

    private fun updateDisplayMode() {
        val displayId = currentDisplay()?.displayId ?: return
        if (activityDisplayId == displayId) return
        activityDisplayId = displayId
        portalDisplays.onDisplayMoved(displayId)
        if (presentation != null) {
            endPresentation()
            return
        }
        applyHighRefresh()
        DesktopControlActivity.displayChanged()
        SessionService.refreshNotification()
    }

    private fun applyHighRefresh() {
        // While presenting on an external monitor, keep peak refresh on this
        // screen when the whole-screen controller is active; otherwise release.
        val desktopLevel = when {
            presentation == null -> desktopRefreshLevel
            TouchControls.screenController.value -> REFRESH_PEAK
            else -> REFRESH_RELEASED
        }
        val level = if (overlayHighRefresh || utilityHighRefresh) REFRESH_PEAK else desktopLevel
        val enable = level != REFRESH_RELEASED
        refreshHandler.removeCallbacks(idleRefreshCheck)
        val modeId = when (level) {
            REFRESH_PEAK -> highRefreshModeId()
            REFRESH_CONTENT -> contentRefreshMode()?.modeId ?: highRefreshModeId()
            else -> 0
        }
        requestDisplayMode(modeId, "level=$level")
        if (!enable) {
            refreshHandler.postDelayed(idleRefreshCheck, IDLE_REFRESH_CHECK_MS)
        }
    }

    private fun requestDisplayMode(modeId: Int, reason: String) {
        try {
            val attributes = desktopWindow.attributes
            if (attributes.preferredDisplayModeId != modeId) {
                desktopWindow.attributes = attributes.apply { preferredDisplayModeId = modeId }
                Log.i(TAG, "display mode request: $reason modeId=$modeId")
            }
        } catch (e: Exception) {
            Log.e(TAG, "display mode request failed ($reason)", e)
        }
    }

    private val refreshHandler = Handler(Looper.getMainLooper())

    /**
     * Releasing the request normally lets the system drop an idle panel to
     * its low rate. A per-app refresh override (OxygenOS's per-app setting,
     * game lists) instead holds a minimum of the panel's peak for as long as
     * Portal is in front, however idle the desktop is. When the panel is
     * still fast some time after the release, ask for the idle mode
     * explicitly; the next interaction replaces it with the peak mode.
     */
    private val idleRefreshCheck = Runnable {
        if ((desktopRefreshLevel != REFRESH_RELEASED && presentation == null) ||
            (presentation != null && TouchControls.screenController.value) ||
            overlayHighRefresh || utilityHighRefresh
        ) return@Runnable
        try {
            val modeId = idleRefreshModeId()
            if (modeId != 0) requestDisplayMode(modeId, "idle panel still fast")
        } catch (e: Exception) {
            Log.e(TAG, "idle display mode check failed", e)
        }
    }

    /**
     * The mode to hold on an idle desktop when the system keeps the panel
     * fast by itself: same size as the active mode, seamless, and the slowest
     * rate that still shows 60 fps content. 0 when the panel is already slow,
     * varies its own rate (ARR), or has no such mode.
     */
    private fun idleRefreshModeId(): Int {
        val display = currentDisplay() ?: return 0
        if (display.refreshRate <= IDLE_REFRESH_HZ + 0.5f) return 0
        if (Build.VERSION.SDK_INT >= 36) {
            val arr = try {
                Display::class.java.getMethod("hasArrSupport").invoke(display) as? Boolean
            } catch (e: Exception) {
                null
            }
            if (arr == true) return 0
        }
        val active = display.mode
        val seamless = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            active.alternativeRefreshRates
        } else {
            return 0
        }
        return display.supportedModes
            .filter {
                it.physicalWidth == active.physicalWidth &&
                    it.physicalHeight == active.physicalHeight &&
                    abs(it.refreshRate - IDLE_REFRESH_HZ) <= 0.5f &&
                    seamless.any { rate -> abs(rate - it.refreshRate) < 0.5f }
            }
            .maxByOrNull { it.refreshRate }
            ?.modeId ?: 0
    }

    /**
     * Native (any thread): refresh rate in millihertz of the mode
     * [setHighRefreshPreferred] requests, re-resolved against the current
     * peak-refresh setting, so the output rate advertised to KWin follows a
     * setting changed while Portal runs. 0 when unavailable.
     */
    fun highRefreshTargetMillihz(): Int = try {
        highRefreshMode()?.let { Math.round(it.refreshRate * 1000f) } ?: 0
    } catch (e: Exception) {
        0
    }

    private fun highRefreshModeId(): Int = highRefreshMode()?.modeId ?: 0

    private fun contentRefreshTargetMillihz(): Int = try {
        (contentRefreshMode() ?: highRefreshMode())?.let { Math.round(it.refreshRate * 1000f) } ?: 0
    } catch (e: Exception) {
        0
    }

    /**
     * The fastest mode [highRefreshMode] could also pick whose rate is a
     * multiple of 120 Hz, else of 60 Hz: every 24, 30 and 60 fps frame then
     * lasts the same number of refreshes. Null when there is none.
     */
    private fun contentRefreshMode(): Display.Mode? {
        val all = refreshModeCandidates()
        val peak = all.maxByOrNull { it.refreshRate } ?: return null
        val candidates = all.filter { it.refreshRate <= peak.refreshRate + 0.5f }
        fun multipleOf(rate: Float, base: Float): Boolean {
            val ratio = rate / base
            return ratio >= 0.99f && abs(ratio - Math.round(ratio)) < 0.01f
        }
        return candidates.filter { multipleOf(it.refreshRate, 120f) }.maxByOrNull { it.refreshRate }
            ?: candidates.filter { multipleOf(it.refreshRate, 60f) }.maxByOrNull { it.refreshRate }
    }

    /**
     * Same physical size as the active mode, highest refresh within the
     * user's peak-refresh setting (absent/unreadable = no cap). On API 31+
     * only rates the panel can switch to seamlessly qualify: the request
     * follows every interaction burst, and a preferredDisplayModeId outranks
     * the surface's ONLY_IF_SEAMLESS hint, so a non-seamless mode would blank
     * the panel each time it toggles.
     */
    private fun highRefreshMode(): Display.Mode? = refreshModeCandidates().maxByOrNull { it.refreshRate }

    private fun refreshModeCandidates(): List<Display.Mode> {
        val display = currentDisplay() ?: return emptyList()
        val active = display.mode
        val peak = try {
            Settings.System.getFloat(contentResolver, "peak_refresh_rate", Float.POSITIVE_INFINITY)
        } catch (e: Exception) {
            Float.POSITIVE_INFINITY
        }
        val seamless = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            active.alternativeRefreshRates
        } else {
            null
        }
        return display.supportedModes
            .filter {
                it.physicalWidth == active.physicalWidth &&
                    it.physicalHeight == active.physicalHeight &&
                    it.refreshRate <= peak + 0.5f &&
                    (
                        seamless == null ||
                            it.modeId == active.modeId ||
                            seamless.any { rate -> abs(rate - it.refreshRate) < 0.5f }
                        )
            }
    }

    private fun applyImmersive(reason: String) = window.coverScreen(reason)

    companion object {
        /** The one there is in this process. Main thread. */
        internal var current: PortalActivity? = null
            private set

        private const val TAG = "PortalActivity"
        private const val PREF_HIDE_ANDROID_CURSOR = "hide_android_cursor"
        private const val PREF_USE_ANDROID_SCREEN_TIMEOUT = "use_android_screen_timeout"
        private const val PREF_USE_PORTAL_KEYBOARD = "use_portal_keyboard"
        private const val PREF_TOUCH_POINTER = "touch_pointer"
        private const val PREF_FUNCTION_KEY_MODIFIER = "function_key_modifier"
        private const val EXTRA_DEBUG_DISPLAY = "portal_display"
        private const val EXTRA_DEBUG_DISPLAY_SLOW = "portal_display_slow"
        private const val EXTRA_DEBUG_DISPLAY_SETUP = "portal_display_setup"
        private const val IDLE_REFRESH_CHECK_MS = 1000L
        /** For a window that draws nothing more, as one that closes. */
        private const val LEAVING_MS = 100L
        /** Context.CONTENT_CAPTURE_MANAGER_SERVICE, which the SDK hides. */
        private const val CONTENT_CAPTURE_SERVICE = "content_capture"
        const val REFRESH_RELEASED = 0
        const val REFRESH_CONTENT = 1
        const val REFRESH_PEAK = 2
        private const val IDLE_REFRESH_HZ = 60f
        private val processHostsActivity = AtomicBoolean(false)

        /** Portal's own code opens the desktop, rather than its icon. */
        private const val EXTRA_OWN = "app.polarbear.extra.OWN"

        /**
         * Brings the desktop forward, or starts it. A page opened from it, such
         * as Android's file picker, may be over it in the same task: that one is
         * closed, because Android would otherwise put a second desktop on top,
         * which ends the process and the session with it. The action is that of
         * the icon, so the icon finds a task this started.
         */
        fun openIntent(context: android.content.Context): Intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
            .setClass(context, PortalActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .putExtra(EXTRA_OWN, true)

        @JvmStatic private external fun nativeEnvironmentChanged()
        @JvmStatic private external fun nativeAudioOutputChanged()
        @JvmStatic private external fun nativeSetFunctionKeyModifier(code: Int)
        @JvmStatic private external fun nativeSetTouchPointer(enabled: Boolean)
        @JvmStatic private external fun nativeCapturedMotion(dx: Float, dy: Float, timeNs: Long)
        // Also carries mouse side buttons, captured or not.
        @JvmStatic private external fun nativeCapturedButton(code: Int, pressed: Boolean, timeNs: Long)
        // Android axis values: vertical > 0 is wheel up, horizontal > 0 is right.
        @JvmStatic private external fun nativeCapturedWheel(horizontal: Float, vertical: Float, timeNs: Long)

    }
}

/** The whole display, with Android's bars only by a swipe from its edges. */
internal fun Window.coverScreen(reason: String) {
    try {
        // Content always lays out in the full display space; transient
        // system bars overlay it instead of resizing it.
        WindowCompat.setDecorFitsSystemWindows(this, false)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            val wantedCutout = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
            } else {
                WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
            val attrs = attributes
            if (attrs.layoutInDisplayCutoutMode != wantedCutout) {
                attrs.layoutInDisplayCutoutMode = wantedCutout
                attributes = attrs
            }
        }
        WindowInsetsControllerCompat(this, decorView).apply {
            hide(
                WindowInsetsCompat.Type.statusBars() or
                    WindowInsetsCompat.Type.navigationBars(),
            )
            systemBarsBehavior =
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        }
    } catch (e: Exception) {
        Log.e("PortalActivity", "immersive apply failed ($reason)", e)
    }
}
