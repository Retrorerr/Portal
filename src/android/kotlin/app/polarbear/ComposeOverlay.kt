package app.polarbear

// Minimal Jetpack Compose
// fullscreen setup UI hosted as a normal sibling View in the GameActivity
// window.
//
// Architecture: the ComposeView lives in a MATCH_PARENT FrameLayout added to
// GameActivity's own root FrameLayout (see PortalActivity.overlayHost),
// directly above the native InputEnabledSurfaceView. Same window, same
// Activity, no PopupWindow, no Dialog, no second Activity, no second window,
// no Window.takeSurface(). The native SurfaceView is never reparented,
// detached or recreated: showing and removing the overlay only adds/removes
// the sibling frame.
//
// Lifecycle/SavedState/ViewModel ownership comes from the real
// AppCompatActivity owners: GameActivity derives from AppCompatActivity, so
// the window decor already carries them and the ComposeView resolves them by
// walking up the tree. There is no manual owner and no ViewTree tagging.
//
// Input needs no custom routing: the overlay frame is the topmost View while
// visible, so normal Android hit-testing delivers touch, mouse, hover,
// scroll and generic motion to Compose; once removed,
// GameActivity/android-activity/Winit receive native input normally.
//
// At Compose Ready the host becomes transparent while the ambient veil owns
// its controlled final compositing alpha. The final gesture translates that
// complete visual layer, exposing the live SurfaceView directly. Removal
// happens only after the veil is completely offscreen.

import android.app.Activity
import android.os.Build
import android.util.Log
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.platform.ComposeView
import app.polarbear.setup.InstallPlan
import app.polarbear.setup.PortalLaunchTransition
import java.util.concurrent.atomic.AtomicBoolean

object ComposeOverlay {
    private const val TAG = "PortalComposeOverlay"
    const val STATE_IDLE = "Idle"
    const val STATE_READY = "Desktop ready"
    const val STATE_ERROR = "Error"

    init {
        try {
            System.loadLibrary("localdesktop")
        } catch (_: UnsatisfiedLinkError) {
            // Already loaded by GameActivity; harmless.
        }
    }

    @JvmStatic external fun nativeOnRevealCommitted()
    @JvmStatic external fun nativeOnOverlayRemoved()
    @JvmStatic external fun nativeOnOverlayShown()
    @JvmStatic external fun nativeOnOverlayShowFailed(reason: String)
    @JvmStatic external fun nativeBeginInstall(planJson: String): Boolean
    /** Retry only an already-persisted native plan; never synthesize UI defaults. */
    @JvmStatic external fun nativeRetryInstall(): Boolean
    /** Pause the running install; false when it can't be paused now. */
    @JvmStatic external fun nativePauseInstall(): Boolean
    /** Go on with a paused install. */
    @JvmStatic external fun nativeResumeInstall(): Boolean
    /** Off the main thread: stop the install and erase it; null once setup is back at its choices. */
    @JvmStatic external fun nativeCancelInstall(): String?
    /** Explicit repair action for an already-installed QPainter/legacy runtime. */
    @JvmStatic external fun nativeRepairEnableAnland(): Boolean
    /** Return to the existing committed-runtime recovery page after a repair failure. */
    @JvmStatic external fun nativeRequestAnlandRepairRecovery(): Boolean
    /**
     * Install the updates offered on the Return screen; [includeApp] is false
     * when Portal may not install apps, so everything else still updates.
     */
    @JvmStatic external fun nativeBeginSystemUpdate(includeApp: Boolean): Boolean
    /** AppUpdateInstaller's result: 0 installed, 1 cancelled, 2 needs permission, 3 failed. */
    @JvmStatic external fun nativeOnAppInstallResult(code: Int, message: String)
    /** The optional-app catalog: one tab-separated line per app. */
    @JvmStatic external fun nativeOptionalAppCatalog(): String?
    /** Queue an install (true) or removal (false) of one allowlisted app. */
    @JvmStatic external fun nativeRequestOptionalApp(appId: String, install: Boolean): Boolean
    /** Build the diagnostics archive and open the share sheet; false while one is running. */
    @JvmStatic external fun nativeExportDiagnostics(): Boolean
    /** The Workspaces card's state as JSON (see Workspaces). */
    @JvmStatic external fun nativeWorkspaces(): String?
    @JvmStatic external fun nativePanelEdges(): String?
    /** Open another workspace; false, with the reason in the state, when it can't. */
    @JvmStatic external fun nativeSwitchWorkspace(id: String): Boolean
    /** Rename a workspace; null on success, else why it was refused. */
    @JvmStatic external fun nativeRenameWorkspace(id: String, name: String): String?
    /** The workspace to open at launch; empty for the last one used. */
    @JvmStatic external fun nativeSetOpenAtLaunch(id: String): Boolean
    /** Have the launch that comes now open this workspace; null on success. */
    @JvmStatic external fun nativeOpenWorkspaceNext(id: String): String?
    /** Whether an update, install, backup or switch is running, which must not be cut off. Not on the main thread. */
    @JvmStatic external fun nativeWorkGoingOn(): Boolean
    /** Have the open workspace open again after a restart; null on success, else why not. */
    @JvmStatic external fun nativeReopenWorkspace(): String?
    /** Make a workspace the next launch opens; null on success, else why not. */
    @JvmStatic external fun nativeCreateWorkspace(name: String, distro: String): String?
    /** Have the next launch resume a workspace's install; null on success. */
    @JvmStatic external fun nativeSetUpWorkspace(id: String): String?
    /** Off the main thread: give up the running workspace's setup; null on success. */
    @JvmStatic external fun nativeAbandonWorkspaceSetup(): String?
    /** Off the main thread: delete a workspace that isn't running; null on success. */
    @JvmStatic external fun nativeDeleteWorkspace(id: String): String?
    /** Off the main thread: stop the session before a restart into another workspace. */
    @JvmStatic external fun nativeStopForWorkspaceRestart(): Boolean
    /** Change the running workspace's distribution before setup starts; null on success. */
    @JvmStatic external fun nativeSetActiveWorkspaceDistro(distro: String): String?
    /** Record whether Arch setup should install AUR tooling (base-devel, git, yay). */
    @JvmStatic external fun nativeSetArchAurSetup(enabled: Boolean)
    /** Record the mutually exclusive desktop choice for Arch first-run setup. */
    @JvmStatic external fun nativeSetArchShellSetup(shellId: String, apps: Int)
    /** Current Arch desktop shell state as JSON (active, installed, progress). */
    @JvmStatic external fun nativeArchShellState(): String?
    /** Switch (installing if needed) the active Arch workspace's desktop shell. */
    @JvmStatic external fun nativeSwitchArchShell(shellId: String): Boolean
    /** Unified Workspace Settings state (Linux user + Arch AUR) as JSON. */
    @JvmStatic external fun nativeWorkspaceSettingsState(): String?
    /** Rename the active workspace's Linux user and restart the desktop behind the veil. */
    @JvmStatic external fun nativeRenameDesktopUser(username: String): Boolean
    /** Set up AUR tooling (base-devel, git, yay) on the active Arch workspace. */
    @JvmStatic external fun nativeSetupArchAur(): Boolean

    /** Native workspace switcher bridge; the state lives in Workspaces. */
    @JvmStatic fun updateWorkspacesState(json: String) {
        Workspaces.update(json)
    }

    /** Native Arch shell switcher bridge. */
    @JvmStatic fun updateArchShellState(json: String) {
        applyArchShellState(json)
    }

    /** Native unified Workspace Settings bridge. */
    @JvmStatic fun updateWorkspaceSettingsState(json: String) {
        applyWorkspaceSettingsState(json)
    }

    init {
        // The pickers read the catalog through SetupModels, which stays free
        // of Android types so its host tests can feed it a fixture instead.
        app.polarbear.setup.OptionalAppCatalog.loader = {
            try {
                nativeOptionalAppCatalog()
            } catch (_: UnsatisfiedLinkError) {
                Log.e(TAG, "nativeOptionalAppCatalog unavailable")
                null
            }
        }
    }

    // Native readiness is independent of installation progress. A KWin frame
    // can latch this before the Compose hierarchy has finished presenting.
    private val desktopReadyLatched = AtomicBoolean(false)
    private val desktopReadyState = mutableStateOf(false)
    /** Main thread: the ready desktop is past Plasma's splash (see DesktopSettle). */
    private var desktopSettled = false
    data class InstallUiState(
        val phase: String,
        val progress: Int,
        val message: String,
        val error: String?,
        val complete: Boolean,
    ) {
        val failed: Boolean get() = error != null || phase == "Failed"
        val paused: Boolean get() = phase == "Paused" && !failed
        val running: Boolean get() = !complete && !failed && !paused && phase != "Idle"
    }

    const val ANLAND_REPAIR_UNAVAILABLE = 0
    const val ANLAND_REPAIR_AVAILABLE = 1
    const val ANLAND_REPAIR_RUNNING = 2
    const val ANLAND_REPAIR_FAILED = 3
    const val ANLAND_REPAIR_COMPLETE = 4

    data class AnlandRepairUiState(
        val status: Int,
        val progress: Int,
        val message: String,
        val error: String?,
    ) {
        val available: Boolean get() = status == ANLAND_REPAIR_AVAILABLE
        val running: Boolean get() = status == ANLAND_REPAIR_RUNNING
        val failed: Boolean get() = status == ANLAND_REPAIR_FAILED
        val complete: Boolean get() = status == ANLAND_REPAIR_COMPLETE
    }

    const val SYSTEM_UPDATE_NONE = 0
    const val SYSTEM_UPDATE_AVAILABLE = 1
    const val SYSTEM_UPDATE_RUNNING = 2
    const val SYSTEM_UPDATE_FAILED = 3
    const val SYSTEM_UPDATE_COMPLETE = 4

    data class PendingPackage(val name: String, val security: Boolean)

    /** A pending update outside the system's packages: `app` or `driver`. */
    data class UpdateComponent(
        val kind: String,
        val title: String,
        val detail: String,
        /** The release's web page; empty when there is none. */
        val page: String = "",
        /** What the release changes, one short line each. */
        val changes: List<String> = emptyList(),
    )

    const val STEP_PENDING = 0
    const val STEP_ACTIVE = 1
    const val STEP_DONE = 2
    const val STEP_FAILED = 3
    const val STEP_SKIPPED = 4

    /** One part of an update run: `driver`, `debian` or `app`. */
    data class RunStep(val kind: String, val state: Int, val title: String, val note: String)

    data class SystemUpdateUiState(
        val status: Int,
        val progress: Int,
        val message: String,
        val total: Int,
        val security: Int,
        /** A previous update stopped before it finished. */
        val interrupted: Boolean,
        /** Security fixes first; the Return screen previews the head of it. */
        val packages: List<PendingPackage>,
        /** Portal itself, the graphics driver, ChatGPT. */
        val components: List<UpdateComponent>,
        /** The current or last run, in order. */
        val steps: List<RunStep>,
    ) {
        val app: UpdateComponent? get() = components.firstOrNull { it.kind == "app" }
        /** Debian work: pending packages or an interrupted run to finish. */
        val debian: Boolean get() = total > 0 || interrupted
        val count: Int get() = total + components.size
        val available: Boolean get() = status == SYSTEM_UPDATE_AVAILABLE
        val running: Boolean get() = status == SYSTEM_UPDATE_RUNNING
        val failed: Boolean get() = status == SYSTEM_UPDATE_FAILED
        val complete: Boolean get() = status == SYSTEM_UPDATE_COMPLETE
    }

    private val defaultInstallState = InstallUiState(
        phase = "Idle",
        progress = 0,
        message = "Portal setup is ready to begin.",
        error = null,
        complete = false,
    )
    // The native worker may publish while the overlay is absent (or while an
    // Activity is being recreated). Keep the latest snapshot outside the
    // Compose hierarchy, then apply it on the main thread when available.
    @Volatile private var installStateSnapshot = defaultInstallState
    private val installStateValue = mutableStateOf(defaultInstallState)
    private val defaultAnlandRepairState = AnlandRepairUiState(
        status = ANLAND_REPAIR_UNAVAILABLE,
        progress = 0,
        message = "",
        error = null,
    )
    @Volatile private var anlandRepairStateSnapshot = defaultAnlandRepairState
    private val anlandRepairStateValue = mutableStateOf(defaultAnlandRepairState)
    private val defaultSystemUpdateState = SystemUpdateUiState(
        status = SYSTEM_UPDATE_NONE,
        progress = 0,
        message = "",
        total = 0,
        security = 0,
        interrupted = false,
        packages = emptyList(),
        components = emptyList(),
        steps = emptyList(),
    )
    @Volatile private var systemUpdateStateSnapshot = defaultSystemUpdateState
    private val systemUpdateStateValue = mutableStateOf(defaultSystemUpdateState)

    const val APP_ABSENT = 0
    const val APP_INSTALLED = 1
    const val APP_QUEUED = 2
    const val APP_INSTALLING = 3
    const val APP_REMOVING = 4
    const val APP_FAILED = 5

    data class OptionalAppUiState(val state: Int, val progress: Int, val message: String) {
        val installed: Boolean get() = state == APP_INSTALLED
        val busy: Boolean get() = state == APP_QUEUED || state == APP_INSTALLING || state == APP_REMOVING
        val failed: Boolean get() = state == APP_FAILED
    }

    @Volatile private var optionalAppsSnapshot: Map<String, OptionalAppUiState> = emptyMap()
    private val optionalAppsValue = mutableStateOf<Map<String, OptionalAppUiState>>(emptyMap())

    data class ArchShellUiState(
        val available: Boolean = false,
        val active: String = "plasma",
        val installed: Set<String> = setOf("plasma"),
        val switching: String? = null,
        val progress: Int = 0,
        val message: String = "",
        val error: String? = null,
    ) {
        val busy: Boolean get() = switching != null
    }

    @Volatile private var archShellSnapshot = ArchShellUiState()
    private val archShellValue = mutableStateOf(ArchShellUiState())

    data class WorkspaceSettingsUiState(
        val username: String = "desktop",
        val displayName: String = "Desktop",
        val userHome: String = "/home/desktop",
        val userRenaming: Boolean = false,
        val userRenameTarget: String? = null,
        val userRenameProgress: Int = 0,
        val userRenameMessage: String = "",
        val userRenameError: String? = null,
        val aurAvailable: Boolean = false,
        val aurInstalled: Boolean = false,
        val aurBusy: Boolean = false,
        val aurProgress: Int = 0,
        val aurMessage: String = "",
        val aurError: String? = null,
    ) {
        val anyBusy: Boolean get() = userRenaming || aurBusy
    }

    @Volatile private var workspaceSettingsSnapshot = WorkspaceSettingsUiState()
    private val workspaceSettingsValue = mutableStateOf(WorkspaceSettingsUiState())
    // First app-owned frame handshake for the system splash: set on the
    // Compose content pre-draw (CONFIGURE and launch destination measured), or when
    // showing fails so the fallback screen can draw instead. PortalActivity
    // holds the system splash until this flips; there is no timed wait
    // anywhere.
    private val firstFrameReady = AtomicBoolean(false)
    // System-splash layer signal: set once by PortalActivity's splash exit
    // listener when the platform splash view is actually removed (or
    // immediately if splash install failed and there is nothing to wait
    // for, or by the launch intro when a launch had no splash to hand over).
    // The launch intro stays frozen at t=0 until this AND the
    // CONFIGURE/destination pre-draw gate both hold. Observed by composition via
    // systemSplashRemovedState; every caller runs on the main thread.
    private val systemSplashRemoved = AtomicBoolean(false)
    private val systemSplashRemovedState = mutableStateOf(false)
    private val revealCommitted = AtomicBoolean(false)
    private val removalRequested = AtomicBoolean(false)
    private val recoveryDismissRequested = AtomicBoolean(false)
    private val readyPreludeActive = AtomicBoolean(false)
    private val mainHandler = android.os.Handler(android.os.Looper.getMainLooper())
    private var container: FrameLayout? = null
    @Volatile private var composeView: ComposeView? = null
    private var launchIntroResolved = false
    // Return-to-Plasma mode for already-installed launches: same overlay
    // host, same transition, same veil — only the content screen differs.
    // Decided fresh by each show() / showReturn() call.
    private var returnMode = false
    var sessionMode = false; private set
    private val activePanelState = mutableStateOf<String?>(null)
    // A Files request after the final reveal commits has no veil left to open
    // in, so removeNow issues it again once the overlay is gone.
    private var filesAfterReveal = false

    var activePanel: String?
        get() = activePanelState.value
        set(value) {
            if (value != "files") filesAfterReveal = false
            else if (revealCommitted.get() && composeView != null && FileTransfers.filesRequested) filesAfterReveal = true
            activePanelState.value = value; SessionControls.overlayChanged()
        }
    fun desktopIsReady() = desktopReadyLatched.get()
    val isDesktopReady get() = desktopReadyState.value
    fun controlsVisible() = isShowing() && (sessionMode || returnMode && desktopReadyLatched.get())
    private val dismissSignal = mutableStateOf(0)
    private val dismissGentle = mutableStateOf(false)
    private var switchLiftHandoff: Runnable? = null

    private fun cancelSwitchLiftHandoff() {
        switchLiftHandoff?.let(mainHandler::removeCallbacks)
        switchLiftHandoff = null
    }

    fun requestReturnToDesktop(gentle: Boolean = false) {
        if (desktopReadyLatched.get()) {
            dismissGentle.value = gentle
            dismissSignal.value++
        }
    }

    /** The screen up now is for a first setup, not on the way into a desktop. */
    fun setsUp(): Boolean = isShowing() && !returnMode

    /** Take the veil of a ready desktop away at once: something else covers it. */
    fun skipToDesktop() {
        if (!isShowing() || setsUp() || removalRequested.get()) return
        if (!sessionMode && !desktopIsReady()) return
        acknowledgeRevealCommitted()
        removeNow()
    }

    fun backFromControls() {
        if (activePanel == "files" && FileTransfers.back()) return
        if (activePanel != null) activePanel = null else requestReturnToDesktop()
    }

    /**
     * Show the fullscreen overlay. Fire-and-forget: success or failure is
     * reported back through nativeOnOverlayShown/nativeOnOverlayShowFailed,
     * which is the only signal Rust trusts. Safe to call from any thread.
     */
    @JvmStatic fun show(activity: Activity) {
        activity.runOnUiThread { doShow(activity, returnMode = false) }
    }

    /**
     * Show the overlay in Return-to-Plasma mode (already installed): same
     * host, same launch intro, READY prelude and veil — the minimal return
     * screen replaces the installer as the final destination.
     */
    @JvmStatic fun showReturn(activity: Activity) {
        activity.runOnUiThread { doShow(activity, returnMode = true) }
    }
    @JvmStatic fun showSession(activity: Activity) {
        activity.runOnUiThread { doShow(activity, returnMode = true, sessionMode = true) }
    }

    /** System-splash gate: true once an app-owned frame (or the fallback path) exists. */
    @JvmStatic fun isFirstFrameReady(): Boolean = firstFrameReady.get()

    /** UI thread: whether a Portal screen covers the desktop. */
    @JvmStatic fun isShowing(): Boolean = composeView != null

    /** Called by PortalActivity when the system splash view is actually removed. */
    fun markSystemSplashRemoved() {
        if (systemSplashRemoved.compareAndSet(false, true)) {
            systemSplashRemovedState.value = true
            Log.i(TAG, "system splash removal confirmed; launch intro may leave t=0")
        }
    }

    /** Another Portal screen (the recovery screen) owns the next frame: release the splash. */
    internal fun releaseSystemSplash() = markFirstFrameReady()

    private fun markFirstFrameReady() {
        if (firstFrameReady.compareAndSet(false, true)) {
            Log.i(TAG, "first app frame drawn; releasing system splash")
        }
    }

    /** Publish native desktop readiness without changing overlay visibility. */
    @JvmStatic fun updateDesktopReady(ready: Boolean) {
        val changed = desktopReadyLatched.getAndSet(ready) != ready
        if (ready && changed) {
            Log.i(TAG, "native desktop READY latched; Compose overlay remains attached")
            mainHandler.post { AppWindows.overlayChanged() }
        }
        mainHandler.post {
            val isReady = ready && desktopReadyLatched.get()
            if (isReady) {
                if (changed) Workspaces.refresh()
                FileTransfers.cleanInterruptedImports()
            }
            if (isReady && !Workspaces.switchPending()) {
                // At launch the veil turns ready at once, as it always has:
                // sampling the desktop here held its reveal back by seconds
                // and made the intro stutter.
                desktopSettled = true
            } else if (isReady) {
                // A workspace switch stays on "Opening …" until the new
                // desktop shows past Plasma's splash, then lifts onto it.
                val panels = try {
                    nativePanelEdges()?.split(',')?.filter { it.isNotEmpty() }?.toSet().orEmpty()
                } catch (_: UnsatisfiedLinkError) {
                    emptySet()
                }
                // The surface the desktop draws on: the monitor's while it is
                // presented there, not this screen's empty one.
                val surface = (composeView?.context as? PortalActivity)?.desktopSurface()
                DesktopSettle.watch(surface, panels) {
                    if (!desktopReadyLatched.get()) return@watch
                    desktopSettled = true
                    if (Workspaces.switchPending()) {
                        val presenting = TouchControls.presenting.value
                        val finishSettle = {
                            if (desktopReadyLatched.get()) {
                                desktopReadyState.value = true
                                SessionControls.overlayChanged()
                                Workspaces.onDesktopSettled {
                                    cancelSwitchLiftHandoff()
                                    // Brief beat so the frosted veil begins morphing from the
                                    // saved preview onto the live settled desktop before gliding up.
                                    val handoffMs = if (!presenting && android.animation.ValueAnimator.areAnimatorsEnabled()) 150L else 0L
                                    if (handoffMs > 0L) {
                                        val task = Runnable {
                                            switchLiftHandoff = null
                                            if (desktopReadyLatched.get() && isShowing()) {
                                                requestReturnToDesktop(gentle = true)
                                            }
                                        }
                                        switchLiftHandoff = task
                                        mainHandler.postDelayed(task, handoffMs)
                                    } else {
                                        requestReturnToDesktop(gentle = true)
                                    }
                                }
                            }
                        }
                        if (presenting) finishSettle()
                        else Workspaces.captureSettledFrost(surface) { finishSettle() }
                    } else {
                        desktopReadyState.value = true
                        SessionControls.overlayChanged()
                    }
                }
            } else if (!ready) {
                cancelSwitchLiftHandoff()
                Workspaces.logoutBlocked.value = false
                Workspaces.settledFrost.value = null
                DesktopSettle.cancel()
                desktopSettled = false
            }
            desktopReadyState.value = desktopReadyLatched.get() && desktopSettled
            SessionControls.desktopReadyChanged(ready)
            SessionControls.overlayChanged()
            // Recover the intended Ready translucency after an underlying
            // runtime error temporarily restored the safety charcoal.
            if (isReady && readyPreludeActive.get()) {
                applyReadyHost(container, active = true)
            }
        }
    }

    /**
     * Native provisioning bridge. This is a snapshot, not a timer tick: the
     * Rust coordinator only advances it when real work advances, and it sends
     * `complete=true` after the durable installation marker validates.
     */
    @JvmStatic fun updateInstallState(
        phase: String,
        progress: Int,
        message: String,
        error: String?,
        complete: Boolean,
    ) {
        val next = InstallUiState(
            phase = phase,
            progress = progress.coerceIn(0, 100),
            message = message,
            error = error,
            complete = complete,
        )
        installStateSnapshot = next
        mainHandler.post { installStateValue.value = installStateSnapshot }
        appContext?.let { SetupService.sync(it, next) }
    }

    /** How far the install's bar is, 0 to 1, and whether the user can pause or cancel it now. */
    data class InstallPace(val shown: Float = 0f, val stoppable: Boolean = false) {
        val percent: Int get() = (shown * 100f).toInt().coerceIn(0, 100)
    }
    @Volatile internal var installPaceSnapshot = InstallPace()
        private set
    private val installPaceValue = mutableStateOf(InstallPace())

    @Composable
    fun installPace(): State<InstallPace> = installPaceValue

    /** Native: the bar moved, twice a second while setup works. */
    @JvmStatic fun updateInstallProgress(shown: Float, stoppable: Boolean) {
        installPaceSnapshot = InstallPace(shown.coerceIn(0f, 1f), stoppable)
        mainHandler.post { installPaceValue.value = installPaceSnapshot }
        appContext?.let { SetupService.sync(it, installStateSnapshot) }
    }

    @JvmStatic fun pauseInstall(): Boolean = asked("nativePauseInstall") { nativePauseInstall() }

    @JvmStatic fun resumeInstall(): Boolean = asked("nativeResumeInstall") { nativeResumeInstall() }

    private inline fun asked(name: String, ask: () -> Boolean): Boolean = try {
        ask()
    } catch (e: Throwable) {
        Log.e(TAG, "$name failed", e)
        false
    }

    /** Stop the install and erase it. [done], on the main thread, gets why it couldn't, or null. */
    fun cancelInstall(done: (String?) -> Unit) {
        Thread({
            val refusal = try {
                nativeCancelInstall()
            } catch (e: Throwable) {
                Log.e(TAG, "nativeCancelInstall failed", e)
                "Portal couldn’t cancel setup."
            }
            mainHandler.post { done(refusal) }
        }, "portal-cancel-setup").start()
    }

    // For the setup foreground service, which must outlive the overlay.
    @Volatile private var appContext: android.content.Context? = null

    @JvmStatic fun attachContext(context: android.content.Context) {
        appContext = context.applicationContext
        Workspaces.attach(context)
        // A setup resumed before the Activity existed starts its service now.
        SetupService.sync(context, installStateSnapshot)
    }

    /** Subscribe to the process-lifetime native provisioning snapshot. */
    @Composable
    fun installState(): State<InstallUiState> = installStateValue

    /** Subscribe to the process-lifetime explicit Anland repair state. */
    @Composable
    fun anlandRepairState(): State<AnlandRepairUiState> = anlandRepairStateValue

    /** The setup screen's diagnostics export: the line to show, and whether it is still going. */
    data class DiagnosticsExportUiState(val running: Boolean, val message: String)
    private val diagnosticsExportValue = mutableStateOf<DiagnosticsExportUiState?>(null)

    @Composable
    fun diagnosticsExportState(): State<DiagnosticsExportUiState?> = diagnosticsExportValue

    /** Export diagnostics from the setup screen, as the recovery screen does. Main thread. */
    @JvmStatic fun exportDiagnostics() {
        if (diagnosticsExportValue.value?.running == true) return
        diagnosticsExportValue.value = DiagnosticsExportUiState(running = true, message = "Preparing diagnostics…")
        val started = try {
            nativeExportDiagnostics()
        } catch (_: UnsatisfiedLinkError) {
            Log.e(TAG, "nativeExportDiagnostics unavailable")
            false
        }
        if (!started) {
            diagnosticsExportValue.value =
                DiagnosticsExportUiState(running = false, message = "Export is unavailable right now")
        }
    }

    /** Native: the export finished (share sheet opened, or failed). */
    @JvmStatic fun onDiagnosticsExportResult(ok: Boolean, message: String) {
        if (!ok) Log.w(TAG, "diagnostics export failed: $message")
        val next = DiagnosticsExportUiState(running = false, message = message)
        mainHandler.post { diagnosticsExportValue.value = next }
    }

    /** Publish native repair availability/progress without coupling it to install completion. */
    @JvmStatic fun updateAnlandRepairState(
        status: Int,
        progress: Int,
        message: String,
        error: String?,
    ) {
        val next = AnlandRepairUiState(
            status = status.coerceIn(ANLAND_REPAIR_UNAVAILABLE, ANLAND_REPAIR_COMPLETE),
            progress = progress.coerceIn(0, 100),
            message = message,
            error = error,
        )
        anlandRepairStateSnapshot = next
        mainHandler.post { anlandRepairStateValue.value = anlandRepairStateSnapshot }
    }

    /** Subscribe to the update state shown on the Return screen. */
    @Composable
    fun systemUpdateState(): State<SystemUpdateUiState> = systemUpdateStateValue

    /**
     * Native update bridge; `packages` holds one `name	security` line per
     * Debian update, `components` one `kind	title	detail` line per other,
     * `steps` one `kind	state	title	note` line per part of the run.
     */
    @JvmStatic fun updateSystemUpdateState(
        status: Int,
        progress: Int,
        message: String,
        total: Int,
        security: Int,
        interrupted: Boolean,
        packages: String,
        components: String,
        steps: String,
    ) {
        // Debug: a running UpdatePreview owns the panel until it is turned off.
        if (previewBegin != null) return
        applySystemUpdateState(status, progress, message, total, security, interrupted, packages, components, steps)
    }

    internal fun applySystemUpdateState(
        status: Int,
        progress: Int,
        message: String,
        total: Int,
        security: Int,
        interrupted: Boolean,
        packages: String,
        components: String,
        steps: String,
    ) {
        val next = SystemUpdateUiState(
            status = status.coerceIn(SYSTEM_UPDATE_NONE, SYSTEM_UPDATE_COMPLETE),
            progress = progress.coerceIn(0, 100),
            message = message,
            total = total.coerceAtLeast(0),
            security = security.coerceAtLeast(0),
            interrupted = interrupted,
            packages = packages.lineSequence()
                .filter { it.isNotBlank() }
                .map { line ->
                    val name = line.substringBefore('	')
                    PendingPackage(name, line.substringAfter('	', "0") == "1")
                }
                .toList(),
            components = components.lineSequence()
                .mapNotNull { line ->
                    val fields = line.split('	', limit = 5)
                    if (fields.size < 2 || fields[0].isBlank()) return@mapNotNull null
                    UpdateComponent(
                        kind = fields[0],
                        title = fields[1],
                        detail = fields.getOrElse(2) { "" },
                        page = fields.getOrElse(3) { "" },
                        changes = fields.getOrElse(4) { "" }.split('\u001f').filter { it.isNotBlank() },
                    )
                }
                .toList(),
            steps = steps.lineSequence()
                .mapNotNull { line ->
                    val fields = line.split('	', limit = 4)
                    if (fields.size < 3 || fields[0].isBlank()) return@mapNotNull null
                    RunStep(
                        kind = fields[0],
                        state = fields[1].toIntOrNull()?.coerceIn(STEP_PENDING, STEP_SKIPPED) ?: STEP_PENDING,
                        title = fields[2],
                        note = fields.getOrElse(3) { "" },
                    )
                }
                .toList(),
        )
        systemUpdateStateSnapshot = next
        mainHandler.post { systemUpdateStateValue.value = systemUpdateStateSnapshot }
    }

    /** Subscribe to the app manager's per-app state (keyed by app ID). */
    @Composable
    fun optionalAppsState(): State<Map<String, OptionalAppUiState>> = optionalAppsValue

    /** Native app manager bridge: `id	state	progress	message` per line. */
    @JvmStatic fun updateOptionalAppsState(text: String) {
        val next = text.lineSequence()
            .filter { it.isNotBlank() }
            .mapNotNull { line ->
                val fields = line.split('	', limit = 4)
                if (fields.size < 3) return@mapNotNull null
                fields[0] to OptionalAppUiState(
                    state = fields[1].toIntOrNull()?.coerceIn(APP_ABSENT, APP_FAILED) ?: APP_ABSENT,
                    progress = fields[2].toIntOrNull()?.coerceIn(0, 100) ?: 0,
                    message = fields.getOrElse(3) { "" },
                )
            }
            .toMap()
        optionalAppsSnapshot = next
        mainHandler.post { optionalAppsValue.value = optionalAppsSnapshot }
    }

    /** Ask the native app manager to install or remove one app. */
    @JvmStatic fun requestOptionalApp(appId: String, install: Boolean): Boolean = try {
        nativeRequestOptionalApp(appId, install)
    } catch (_: UnsatisfiedLinkError) {
        Log.e(TAG, "nativeRequestOptionalApp unavailable")
        false
    } catch (e: Exception) {
        Log.e(TAG, "nativeRequestOptionalApp failed", e)
        false
    }

    /** Subscribe to the active Arch workspace's desktop shell switcher state. */
    @Composable
    fun archShellState(): State<ArchShellUiState> = archShellValue

    /** Refresh Arch desktop shell state from native. */
    @JvmStatic fun refreshArchShellState() {
        val json = try {
            nativeArchShellState()
        } catch (_: UnsatisfiedLinkError) {
            Log.e(TAG, "nativeArchShellState unavailable")
            null
        } catch (e: Exception) {
            Log.e(TAG, "nativeArchShellState failed", e)
            null
        }
        if (json != null) applyArchShellState(json)
    }

    /** Switch (or install and switch) the active Arch workspace's desktop shell. */
    @JvmStatic fun switchArchShell(shellId: String): Boolean = try {
        nativeSwitchArchShell(shellId)
    } catch (_: UnsatisfiedLinkError) {
        Log.e(TAG, "nativeSwitchArchShell unavailable")
        false
    } catch (e: Exception) {
        Log.e(TAG, "nativeSwitchArchShell failed", e)
        false
    }

    private fun applyArchShellState(json: String) {
        val parsed = runCatching {
            val obj = org.json.JSONObject(json)
            val installedArray = obj.optJSONArray("installed")
            val installed = buildSet {
                if (installedArray != null) {
                    for (i in 0 until installedArray.length()) {
                        val id = installedArray.optString(i, "")
                        if (id.isNotBlank()) add(id)
                    }
                }
                if (isEmpty()) add("plasma")
            }
            ArchShellUiState(
                available = obj.optBoolean("available", false),
                active = obj.optString("active", "plasma"),
                installed = installed,
                switching = obj.optString("switching", "").takeIf { !obj.isNull("switching") && it.isNotBlank() },
                progress = obj.optInt("progress", 0).coerceIn(0, 100),
                message = obj.optString("message", ""),
                error = obj.optString("error", "").takeIf { !obj.isNull("error") && it.isNotBlank() },
            )
        }.getOrNull() ?: return
        val wasBusy = archShellSnapshot.busy
        archShellSnapshot = parsed
        mainHandler.post {
            archShellValue.value = archShellSnapshot
            if (wasBusy && !parsed.busy && parsed.error != null) reopenWorkspaceSettings()
        }
    }

    /**
     * A shell switch or rename restarts the desktop, which folds the settings
     * card away; when one fails, open the card again so its reason is seen.
     */
    private fun reopenWorkspaceSettings() {
        if (activePanel == null) activePanel = app.polarbear.setup.WORKSPACE_SETTINGS_PANEL
    }

    /** Subscribe to the active workspace's unified settings state (Linux user & AUR). */
    @Composable
    fun workspaceSettingsState(): State<WorkspaceSettingsUiState> = workspaceSettingsValue

    /** Refresh Workspace Settings state from native. */
    @JvmStatic fun refreshWorkspaceSettingsState() {
        val json = try {
            nativeWorkspaceSettingsState()
        } catch (_: UnsatisfiedLinkError) {
            Log.e(TAG, "nativeWorkspaceSettingsState unavailable")
            null
        } catch (e: Exception) {
            Log.e(TAG, "nativeWorkspaceSettingsState failed", e)
            null
        }
        if (json != null) applyWorkspaceSettingsState(json)
    }

    /** Rename the active workspace's Linux user and restart its desktop behind the veil. */
    @JvmStatic fun renameDesktopUser(username: String): Boolean = try {
        nativeRenameDesktopUser(username)
    } catch (_: UnsatisfiedLinkError) {
        Log.e(TAG, "nativeRenameDesktopUser unavailable")
        false
    } catch (e: Exception) {
        Log.e(TAG, "nativeRenameDesktopUser failed", e)
        false
    }

    /** Set up AUR (base-devel, git, yay) on the active Arch workspace. */
    @JvmStatic fun setupArchAur(): Boolean = try {
        nativeSetupArchAur()
    } catch (_: UnsatisfiedLinkError) {
        Log.e(TAG, "nativeSetupArchAur unavailable")
        false
    } catch (e: Exception) {
        Log.e(TAG, "nativeSetupArchAur failed", e)
        false
    }

    private fun applyWorkspaceSettingsState(json: String) {
        val parsed = runCatching {
            val obj = org.json.JSONObject(json)
            WorkspaceSettingsUiState(
                username = obj.optString("username", "desktop").ifBlank { "desktop" },
                displayName = obj.optString("displayName", "Desktop").ifBlank { "Desktop" },
                userHome = obj.optString("userHome", "/home/desktop").ifBlank { "/home/desktop" },
                userRenaming = obj.optBoolean("userRenaming", false),
                userRenameTarget = obj.optString("userRenameTarget", "")
                    .takeIf { !obj.isNull("userRenameTarget") && it.isNotBlank() },
                userRenameProgress = obj.optInt("userRenameProgress", 0).coerceIn(0, 100),
                userRenameMessage = obj.optString("userRenameMessage", ""),
                userRenameError = obj.optString("userRenameError", "")
                    .takeIf { !obj.isNull("userRenameError") && it.isNotBlank() },
                aurAvailable = obj.optBoolean("aurAvailable", false),
                aurInstalled = obj.optBoolean("aurInstalled", false),
                aurBusy = obj.optBoolean("aurBusy", false),
                aurProgress = obj.optInt("aurProgress", 0).coerceIn(0, 100),
                aurMessage = obj.optString("aurMessage", ""),
                aurError = obj.optString("aurError", "")
                    .takeIf { !obj.isNull("aurError") && it.isNotBlank() },
            )
        }.getOrNull() ?: return
        val prevUser = workspaceSettingsSnapshot.username
        val wasRenaming = workspaceSettingsSnapshot.userRenaming
        workspaceSettingsSnapshot = parsed
        mainHandler.post {
            workspaceSettingsValue.value = workspaceSettingsSnapshot
            if (prevUser != parsed.username) {
                FileTransfers.resetWorkspaceBrowser()
            }
            if (wasRenaming && !parsed.userRenaming && parsed.userRenameError != null) {
                reopenWorkspaceSettings()
            }
        }
    }

    /** Debug builds: UpdatePreview's scripted run stands in for the coordinator. */
    @Volatile internal var previewBegin: ((Boolean) -> Boolean)? = null

    /**
     * Ask the native coordinator to stop Plasma and install updates. Main
     * thread only. The coordinator publishes the run before it returns; the
     * panel takes that state now rather than from the posted update, which
     * a run failing at once would overtake (Failed, then Failed again, with
     * no Running in between for the panel to see).
     */
    @JvmStatic fun beginSystemUpdate(includeApp: Boolean): Boolean = try {
        val started = if (FileTransfers.blocksWorkspaceSwitch) {
            appContext?.let { android.widget.Toast.makeText(it,
                "Finish choosing or copying files before updating.", android.widget.Toast.LENGTH_LONG).show() }
            false
        } else previewBegin?.invoke(includeApp) ?: nativeBeginSystemUpdate(includeApp)
        if (started) systemUpdateStateValue.value = systemUpdateStateSnapshot
        started
    } catch (_: UnsatisfiedLinkError) {
        Log.e(TAG, "nativeBeginSystemUpdate unavailable")
        false
    } catch (e: Exception) {
        Log.e(TAG, "nativeBeginSystemUpdate failed", e)
        false
    }

    /** Native update worker: hand a verified Portal APK to Android's installer. */
    @JvmStatic fun installAppUpdate(path: String): Boolean {
        val context = appContext ?: return false
        return AppUpdateInstaller.install(context, path) { code, message ->
            try {
                nativeOnAppInstallResult(code, message)
            } catch (e: Throwable) {
                Log.e(TAG, "nativeOnAppInstallResult failed", e)
            }
        }
    }

    /** Persist and start exactly the immutable first-run plan accepted by the user. */
    @JvmStatic fun beginInstall(plan: InstallPlan): Boolean = try {
        nativeBeginInstall(plan.toNativeJson())
    } catch (_: UnsatisfiedLinkError) {
        Log.e(TAG, "nativeBeginInstall unavailable")
        false
    } catch (e: Exception) {
        Log.e(TAG, "nativeBeginInstall failed", e)
        false
    }

    /** Attach to the durable pending plan after a failed or restarted install. */
    @JvmStatic fun retryInstall(): Boolean = try {
        nativeRetryInstall()
    } catch (_: UnsatisfiedLinkError) {
        Log.e(TAG, "nativeRetryInstall unavailable")
        false
    } catch (e: Exception) {
        Log.e(TAG, "nativeRetryInstall failed", e)
        false
    }

    /** Ask the process-lifetime native coordinator to migrate graphics only. */
    @JvmStatic fun repairEnableAnland(): Boolean = try {
        nativeRepairEnableAnland()
    } catch (_: UnsatisfiedLinkError) {
        Log.e(TAG, "nativeRepairEnableAnland unavailable")
        false
    } catch (e: Exception) {
        Log.e(TAG, "nativeRepairEnableAnland failed", e)
        false
    }

    /** Ask native recovery to show the existing Retry Plasma page. */
    @JvmStatic fun requestAnlandRepairRecovery(): Boolean = try {
        nativeRequestAnlandRepairRecovery()
    } catch (_: UnsatisfiedLinkError) {
        Log.e(TAG, "nativeRequestAnlandRepairRecovery unavailable")
        false
    } catch (e: Exception) {
        Log.e(TAG, "nativeRequestAnlandRepairRecovery failed", e)
        false
    }

    /** Retained recovery-state bridge for the launch transition. */
    @JvmStatic fun updateState(value: String) {
        when (value) {
            STATE_READY -> updateDesktopReady(true)
            STATE_ERROR -> {
                updateDesktopReady(false)
                revealCommitted.set(false)
                mainHandler.post {
                    applyReadyHost(container, active = false)
                }
            }
        }
    }

    /**
     * Smoothly uncover the current desktop when Plasma holds logout open for an
     * app prompt (such as an unsaved-document dialog): crossfade the frosted
     * glass back onto the live desktop, show why we're returning, then glide
     * the veil upward with the slow reverse-pill lift.
     */
    @JvmStatic fun uncoverForLogoutPrompt(activity: Activity) {
        activity.runOnUiThread {
            if (!isShowing() || !desktopReadyLatched.get() || revealCommitted.get() || removalRequested.get()) {
                return@runOnUiThread
            }
            cancelSwitchLiftHandoff()
            if (activePanel != null) activePanel = null
            Workspaces.logoutBlocked.value = true
            val surface = (activity as? PortalActivity)?.desktopSurface()
            val presenting = TouchControls.presenting.value
            val startUncover = {
                if (isShowing() && desktopReadyLatched.get() && !revealCommitted.get() && !removalRequested.get()) {
                    val handoffMs = if (android.animation.ValueAnimator.areAnimatorsEnabled()) 520L else 0L
                    if (handoffMs > 0L) {
                        val task = Runnable {
                            switchLiftHandoff = null
                            if (isShowing() && desktopReadyLatched.get() && !revealCommitted.get() && !removalRequested.get()) {
                                requestReturnToDesktop(gentle = true)
                            }
                        }
                        switchLiftHandoff = task
                        mainHandler.postDelayed(task, handoffMs)
                    } else {
                        requestReturnToDesktop(gentle = true)
                    }
                }
            }
            if (presenting) startUncover()
            else Workspaces.captureSettledFrost(surface) { startUncover() }
        }
    }

    /**
     * Remove the Compose veil immediately so the existing runtime-error page
     * can present its Retry Plasma action after a committed install fails to
     * bind or resume Wayland. No native surface is recreated or touched.
     */
    @JvmStatic fun dismissForRuntimeRecovery(activity: Activity) {
        recoveryDismissRequested.set(true)
        activity.runOnUiThread {
            if (!recoveryDismissRequested.compareAndSet(true, false)) return@runOnUiThread
            revealCommitted.set(false)
            val frame = container
            if (frame == null) {
                acknowledgeOverlayRemoved()
                return@runOnUiThread
            }
            frame.animate()?.cancel()
            frame.alpha = 1f
            // removeNow is guarded so the recovery path cannot race a final
            // reveal callback that was queued on this same UI thread.
            removalRequested.set(false)
            removeNow()
        }
    }

    internal fun requestFrameRate(view: View, rate: Float) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) return
        view.requestedFrameRate = rate
        if (view is ViewGroup) {
            for (i in 0 until view.childCount) requestFrameRate(view.getChildAt(i), rate)
        }
    }

    private fun doShow(activity: Activity, returnMode: Boolean, sessionMode: Boolean = false) {
        filesAfterReveal = false
        // A recovery dismissal may have been requested before a queued show
        // runnable reached the UI thread. Consume it rather than attaching a
        // new veil after the runtime error page was selected.
        if (recoveryDismissRequested.compareAndSet(true, false)) {
            if (container == null) {
                acknowledgeOverlayRemoved()
            } else {
                removalRequested.set(false)
                removeNow()
            }
            return
        }
        if (container != null) {
            // Recovery racing a committed reveal: restore a solid host
            // immediately while Compose returns its veil to rest.
            container?.animate()?.cancel()
            container?.alpha = 1f
            revealCommitted.set(false)
            if (!this.sessionMode) {
                container?.setBackgroundColor(app.polarbear.setup.PortalColors.windowBackgroundArgb(activity))
            }
            ackShown()
            return
        }
        val host = (activity as? PortalActivity)?.overlayHost()
        if (host == null) {
            Log.e(TAG, "overlay show failed: host Activity is not a PortalActivity")
            ackShowFailed("GameActivity root unavailable")
            return
        }
        try {
            revealCommitted.set(false)
            removalRequested.set(false)
            readyPreludeActive.set(false)
            this.returnMode = returnMode
            this.sessionMode = sessionMode
            cancelSwitchLiftHandoff()
            dismissGentle.value = false
            dismissSignal.value = 0
            val enterFromAbove = sessionMode || (returnMode && Workspaces.switchPending())
            val frame = FrameLayout(activity).apply {
                layoutParams = FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                )
                // Match the active theme surface from pixel one (dark charcoal or light cream).
                setBackgroundColor(
                    if (enterFromAbove) 0x00000000
                    else app.polarbear.setup.PortalColors.windowBackgroundArgb(activity),
                )
                isClickable = true
                isFocusable = true
                isFocusableInTouchMode = true
            }
            val view = ComposeView(activity).apply {
                layoutParams = FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                )
            }
            // Lifecycle/SavedState/ViewModel owners resolve from the window
            // decor (real AppCompatActivity owners); nothing is tagged here.
            view.setContent {
                app.polarbear.setup.PortalTheme {
                    app.polarbear.setup.components.PortalUiDensity {
                        PortalLaunchTransition(
                            playIntro = !sessionMode && !launchIntroResolved,
                            splashRemoved = systemSplashRemovedState.value,
                            desktopReady = desktopReadyState.value,
                            onContentPreDraw = { markFirstFrameReady() },
                            onIntroResolved = { launchIntroResolved = true },
                            onReadyPreludeChanged = { active ->
                                val changed = readyPreludeActive.getAndSet(active) != active
                                // Setup Ready owns this transition; native Ready only
                                // controls gesture availability. The ambient layer
                                // owns the fragment blur and composites at 0.83; the
                                // transparent host lets the live SurfaceView show through.
                                applyReadyHost(frame, active)
                                if (active && changed) {
                                    Log.i(TAG, "setup READY prelude; overlay host transparent for live SurfaceView")
                                }
                            },
                            onRevealCommitted = { acknowledgeRevealCommitted() },
                            onRevealFinished = { removeNow() },
                            isReturn = returnMode,
                            sessionControls = sessionMode,
                            enterFromAbove = enterFromAbove,
                            dismissSignal = dismissSignal.value,
                            dismissGentle = dismissGentle.value,
                        )
                    }
                }
            }
            // Sibling above the native SurfaceView in the SAME window: no
            // second window is created and the SurfaceView is untouched.
            host.addView(
                frame,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                ),
            )
            frame.addView(view)
            view.requestFocus()
            container = frame
            composeView = view
            SessionControls.overlayChanged()
            (activity as? PortalActivity)?.let { portal ->
                portal.setOverlayHighRefresh(true)
                // Android 15 votes per drawing View: the Compose view's
                // default "normal" category is 60 Hz on OxygenOS and
                // outranks the window's mode request. AndroidComposeView is
                // created on attach, so apply once the hierarchy exists.
                val rate = portal.highRefreshTargetMillihz() / 1000f
                if (rate > 0f) frame.post { requestFrameRate(frame, rate) }
            }
            // Catch readiness that arrived before or while the Compose
            // hierarchy was being attached, always from this UI thread.
            desktopReadyState.value = desktopReadyLatched.get() && desktopSettled
            installStateValue.value = installStateSnapshot
            installPaceValue.value = installPaceSnapshot
            anlandRepairStateValue.value = anlandRepairStateSnapshot
            systemUpdateStateValue.value = systemUpdateStateSnapshot
            optionalAppsValue.value = optionalAppsSnapshot
            frame.alpha = 1f
            Log.i(
                TAG,
                "overlay shown as GameActivity sibling; host solid through CONFIGURE/INSTALLING",
            )
            ackShown()
        } catch (e: Exception) {
            Log.e(TAG, "overlay show failed", e)
            ackShowFailed(e.toString())
        }
    }

    private fun ackShown() {
        try {
            nativeOnOverlayShown()
        } catch (_: UnsatisfiedLinkError) {
        } catch (_: Exception) {
        }
    }

    private fun ackShowFailed(reason: String) {
        // Release the system splash too: the fallback screen owns the next frame.
        markFirstFrameReady()
        try {
            // Best effort: also tear down any half-constructed hierarchy so a
            // later fallback screen is never covered by a stale frame.
            val frame = container
            (frame?.parent as? ViewGroup)?.removeView(frame)
            container = null
            composeView = null
            sessionMode = false
            activePanelState.value = null
            FileTransfers.closeSave()
            SessionControls.overlayChanged()
            readyPreludeActive.set(false)
            returnMode = false
            recoveryDismissRequested.set(false)
            nativeOnOverlayShowFailed(reason)
        } catch (_: UnsatisfiedLinkError) {
        } catch (_: Exception) {
        }
    }

    private fun acknowledgeRevealCommitted() {
        if (!revealCommitted.compareAndSet(false, true)) return
        Log.i(TAG, "final upward reveal committed; native desktop was already ready")
        try {
            nativeOnRevealCommitted()
        } catch (_: UnsatisfiedLinkError) {
            Log.e(TAG, "nativeOnRevealCommitted unavailable")
        } catch (e: Exception) {
            Log.e(TAG, "nativeOnRevealCommitted failed", e)
        }
    }

    private fun removeNow() {
        if (!removalRequested.compareAndSet(false, true)) return
        try {
            val frame = container
            (frame?.parent as? ViewGroup)?.removeView(frame)
            try {
                composeView?.disposeComposition()
            } catch (_: Exception) {
            }
        } catch (e: Exception) {
            Log.e(TAG, "overlay remove failed", e)
        } finally {
            val portal = container?.context as? PortalActivity
            portal?.setOverlayHighRefresh(false)
            cancelSwitchLiftHandoff()
            Workspaces.onOverlayRemoved()
            val reopenFiles = filesAfterReveal && revealCommitted.get()
            filesAfterReveal = false
            container = null
            composeView = null
            sessionMode = false
            activePanelState.value = null
            FileTransfers.closeSave()
            SessionControls.overlayChanged()
            readyPreludeActive.set(false)
            returnMode = false
            recoveryDismissRequested.set(false)
            Log.i(TAG, "overlay removed; native surface undisturbed")
            acknowledgeOverlayRemoved()
            if (reopenFiles && portal != null) {
                mainHandler.post { SessionControls.requestFiles(portal) }
            }
        }
    }

    private fun acknowledgeOverlayRemoved() {
        try {
            nativeOnOverlayRemoved()
        } catch (_: UnsatisfiedLinkError) {
        } catch (_: Exception) {
        }
    }

    private fun applyReadyHost(frame: FrameLayout?, active: Boolean) {
        val target = frame ?: return
        target.setBackgroundColor(
            if (active) 0x00000000
            else app.polarbear.setup.PortalColors.windowBackgroundArgb(target.context),
        )
    }
}
