package app.polarbear

import android.os.Handler
import android.os.Looper
import android.view.Surface
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import android.view.View
import androidx.core.view.ViewCompat
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import java.lang.ref.WeakReference

/** All recall entry points converge on the native overlay readiness gate. */
object SessionControls {
    private val BACK_KEYS = setOf(KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_ESCAPE)
    @JvmStatic private external fun nativeOpen(): Boolean
    @JvmStatic private external fun nativeUtilityInput(open: Boolean): Boolean
    @JvmStatic private external fun nativeTextInputActive(): Boolean
    @JvmStatic private external fun nativeUtilityKeyboard(active: Boolean)
    @JvmStatic private external fun nativeUtilityKeyboardInput(): Boolean
    @JvmStatic private external fun nativeKeyboardWanted(): Boolean
    @JvmStatic private external fun nativeDesktopFrames(): Long
    @JvmStatic private external fun nativeDesktopRenderedOn(surface: Surface): Boolean
    @JvmStatic private external fun nativeDesktopRenderedSize(): Long
    /** Frames Portal presented to the desktop surface; 0 (unknown) means sample anyway. */
    internal fun desktopFrames(): Long = try { nativeDesktopFrames() } catch (_: UnsatisfiedLinkError) { 0L }
    /** Whether the most recent desktop frame was drawn on this surface. */
    internal fun desktopRenderedOn(surface: Surface): Boolean =
        surface.isValid && try { nativeDesktopRenderedOn(surface) } catch (_: UnsatisfiedLinkError) { false }
    /** Whether the most recent desktop frame was drawn for a window of this size. */
    internal fun desktopRenderedFor(width: Int, height: Int): Boolean =
        try { nativeDesktopRenderedSize() == (width.toLong() shl 32 or height.toLong()) } catch (_: UnsatisfiedLinkError) { true }
    var desktopKeyboardVisible by androidx.compose.runtime.mutableStateOf(false)
        private set
    internal var desktopKeyboardRevision by androidx.compose.runtime.mutableIntStateOf(0)
        private set
    internal val desktopKeyboard = DesktopKeyboardState(app.polarbear.keyboard.TypingEngine::key, { desktopKeyboardRevision++ })
    fun setDesktopKeyboard(active: Boolean) {
        desktopKeyboard.reset()
        desktopKeyboardVisible = active
        try { nativeUtilityKeyboard(active) } catch (_: UnsatisfiedLinkError) {}
    }
    fun resetDesktopKeyboard() { desktopKeyboard.reset() }
    val textInputFocused = mutableStateOf(false)
    /** Portal's keyboard stands in for Android's wherever that one would appear. */
    @Volatile internal var replaceAndroidKeyboard = false
    private val main = Handler(Looper.getMainLooper())
    /** A field wanted a keyboard when last asked. */
    private var keyboardWanted = false
    /** Portal's was asked for while it could not come up, as in the first moment back in Portal. */
    private var keyboardDue = false
    // Focus hopping between two fields reports the loss first. Wait for the gain.
    private val putKeyboardAside = object : Runnable {
        override fun run() { if (!TouchControls.textKeyboardUnwanted()) main.postDelayed(this, FOCUS_HOP_MS) }
    }
    private const val FOCUS_HOP_MS = 350L

    /**
     * Called where Android's keyboard is about to show; true when Portal's takes its place: always
     * if the person chose so, and also while its small button is out. Before it can come up it is
     * only due, and Android's does not fill in for it.
     */
    @JvmStatic fun showPortalKeyboard(): Boolean {
        if (!replaceAndroidKeyboard && !TouchControls.keyboardIsMinimized) return false
        main.removeCallbacks(putKeyboardAside)
        keyboardDue = !TouchControls.showTextKeyboard()
        return replaceAndroidKeyboard || !keyboardDue
    }

    /** The edge tab is at rest, so a keyboard that is due can come out of it. */
    internal fun tabRests() {
        if (!keyboardDue) return
        keyboardDue = false
        refreshTextInput()
        if (keyboardWanted && replaceAndroidKeyboard) showPortalKeyboard()
    }
    @Volatile private var utilityVisible = false
    private var utilityOwner: Any? = null
    private var activity = WeakReference<PortalActivity>(null)
    private var shortcutHeld = false
    private var pendingFiles = false
    private var backCallback: androidx.activity.OnBackPressedCallback? = null

    fun attach(host: PortalActivity) {
        activity = WeakReference(host)
        refreshTextInput()
        host.overlayHost().importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_YES
        backCallback = object : androidx.activity.OnBackPressedCallback(false) {
            override fun handleOnBackPressed() {
                when {
                    PortalPreview.isShowing() -> PortalPreview.hide()
                    DisplaySetup.isShowing() -> DisplaySetup.cancel()
                    utilityVisible -> TouchControls.closeUtilityMenu()
                    TouchControls.handleBack() -> Unit
                    else -> ComposeOverlay.backFromControls()
                }
            }
        }.also { host.onBackPressedDispatcher.addCallback(host, it) }
        ViewCompat.addAccessibilityAction(host.overlayHost(), "Open Portal controls") { _, _ -> open(host) }
    }

    /** The guest focus signal includes fields used with a physical keyboard. */
    @JvmStatic fun refreshTextInput() {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post { refreshTextInput() }
            return
        }
        textInputFocused.value = try { nativeTextInputActive() } catch (_: UnsatisfiedLinkError) { false }
        val wanted = try { nativeKeyboardWanted() } catch (_: UnsatisfiedLinkError) { false }
        if (!wanted) keyboardDue = false
        if (wanted == keyboardWanted) return
        keyboardWanted = wanted
        main.removeCallbacks(putKeyboardAside)
        if (!wanted) main.postDelayed(putKeyboardAside, FOCUS_HOP_MS)
    }

    fun requestFiles(host: PortalActivity) = requestPanel(host, "files")
    fun requestPanel(host: PortalActivity, panel: String?) {
        if (panel == "files") {
            FileTransfers.filesRequested = true
            ComposeOverlay.activePanel = panel
            pendingFiles = true
            finishPendingFiles(host)
        } else {
            FileTransfers.filesRequested = false
            pendingFiles = false
            if (ComposeOverlay.isShowing() || open(host)) {
                ComposeOverlay.activePanel = panel
            }
        }
    }
    @JvmStatic fun isUtilityVisible() = utilityVisible

    internal fun blocksDesktopInput(): Boolean =
        DisplaySetup.blocksInput() || ComposeOverlay.isShowing() || utilityVisible

    /**
     * UI thread, for Compose: the desktop is ready and nothing of Portal's
     * covers it, so it can take a mouse. The touchpad page hands a connected
     * mouse back when this turns true, however long a Portal screen (a
     * workspace switch, an update) kept it away.
     */
    internal val desktopTakesInput = mutableStateOf(false)
    private fun refreshDesktopTakesInput() {
        desktopTakesInput.value = ComposeOverlay.desktopIsReady() && !blocksDesktopInput()
    }

    /** [isUtilityVisible] for Compose: the phone's touchpad page steps aside while a capsule page is open. */
    internal val utilityOpen = mutableStateOf(false)
    /**
     * A capsule page is showing, for what the touchpad page draws: false as soon
     * as the page starts closing, while [utilityOpen] waits until it has closed
     * and let go of input.
     */
    internal val utilityShown = mutableStateOf(false)
    fun utilityPageChanged(open: Boolean) { utilityShown.value = open && utilityVisible }
    fun acquireUtility(owner: Any, keyboard: Boolean = false): Boolean {
        if (utilityOwner === owner) return true
        val ok = try {
            if (keyboard) nativeUtilityKeyboardInput() else nativeUtilityInput(true)
        } catch (_: UnsatisfiedLinkError) {
            false
        }
        if (!ok) return false
        utilityOwner = owner
        publishUtilityVisible(true)
        return true
    }
    fun releaseUtility(owner: Any): Boolean {
        if (utilityOwner !== owner) return false
        utilityOwner = null
        try { nativeUtilityInput(false) } catch (_: UnsatisfiedLinkError) {}
        publishUtilityVisible(false)
        return true
    }
    private fun publishUtilityVisible(visible: Boolean) {
        utilityVisible = visible
        utilityOpen.value = visible
        utilityShown.value = visible
        displaySetupChanged()
    }

    internal fun displaySetupChanged() {
        backCallback?.isEnabled = PortalPreview.isShowing() ||
            DisplaySetup.isShowing() ||
            utilityVisible ||
            TouchControls.hasBackTarget() ||
            ComposeOverlay.controlsVisible()
        activity.get()?.overlayInputChanged()
        refreshDesktopTakesInput()
    }
    fun desktopReadyChanged(ready: Boolean) {
        refreshDesktopTakesInput()
        if (!ready) return
        val host = activity.get() ?: return
        finishPendingFiles(host)
        // Fetches the word lists the first time, so they are there when typing starts.
        app.polarbear.keyboard.TypingEngine.start(host)
    }
    fun focused() { activity.get()?.let(::finishPendingFiles) }
    private fun finishPendingFiles(host: PortalActivity) {
        if (!pendingFiles || !host.hasWindowFocus()) return
        if (ComposeOverlay.isShowing()) {
            pendingFiles = false
            ComposeOverlay.activePanel = "files"
            FileTransfers.open()
        } else if (open(host)) pendingFiles = false
    }

    fun overlayChanged() {
        if (ComposeOverlay.isShowing() && ComposeOverlay.activePanel == "files") pendingFiles = false
        displaySetupChanged()
        TouchControls.overlayChanged()
        AppWindows.overlayChanged()
    }
    fun onBackKey(event: KeyEvent): Boolean {
        if (event.keyCode !in BACK_KEYS) return false
        val host = activity.get()
        if (PortalPreview.isShowing() || ComposeOverlay.controlsVisible()) {
            if (event.action == KeyEvent.ACTION_UP) {
                if (host != null && host.onBackPressedDispatcher.hasEnabledCallbacks()) {
                    host.onBackPressedDispatcher.onBackPressed()
                } else if (PortalPreview.isShowing()) {
                    PortalPreview.hide()
                } else {
                    ComposeOverlay.backFromControls()
                }
            }
            return true
        }
        return false
    }

    fun open(host: PortalActivity, requireFocus: Boolean = true): Boolean {
        if (requireFocus && !host.hasWindowFocus() || ComposeOverlay.isShowing()) return false
        val opened = try { nativeOpen() } catch (_: UnsatisfiedLinkError) { false }
        if (opened) host.desktopWindow.decorView.performHapticFeedback(HapticFeedbackConstants.CONTEXT_CLICK)
        return opened
    }

    @JvmStatic fun onShortcut(event: KeyEvent): Boolean {
        val host = activity.get() ?: return false
        if (!host.hasWindowFocus()) return false
        if (event.keyCode != KeyEvent.KEYCODE_P) return false
        if (event.action == KeyEvent.ACTION_UP && shortcutHeld) { shortcutHeld = false; return true }
        if (event.action != KeyEvent.ACTION_DOWN || !event.isCtrlPressed || !event.isAltPressed) return false
        if (event.repeatCount == 0) {
            shortcutHeld = true
            main.post {
                if (utilityVisible) TouchControls.openVeilFromUtility()
                else if (ComposeOverlay.isShowing()) ComposeOverlay.requestReturnToDesktop() else requestPanel(host, null)
            }
        }
        return true
    }

    fun reset() { shortcutHeld = false }
}
