package app.polarbear

import android.app.ActivityManager
import android.app.ActivityOptions
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.widget.Toast
import androidx.lifecycle.lifecycleScope
import kotlin.concurrent.thread
import kotlinx.coroutines.launch
import org.json.JSONObject

/**
 * Linux apps with a card of their own among Android's recent apps.
 *
 * There is one desktop and one screen it draws. The card in front holds it
 * ([PortalActivity.hostDesktop]) with everything that comes with it: touch,
 * keyboards, controllers and Portal's own controls. The desktop then shows that
 * card's app alone (assets/portal-app-windows.py), and the other cards keep a
 * picture of theirs. Opening Portal itself brings the whole desktop back.
 *
 * Main thread.
 */
internal object AppWindows {
    private const val TAG = "AppWindows"
    /** An unseen desktop, with no card left, is kept this long for the next app. */
    private const val KEEP_DESKTOP_MS = 120_000L
    private const val DESKTOP_PATIENCE_MS = 1_500L
    /** Longer than a cover takes to lift. */
    private const val CHECK_MS = 1_200L
    private const val MAX_UNANSWERED = 5

    private val main = Handler(Looper.getMainLooper())
    private val windows = LinkedHashSet<AppWindowActivity>()

    /** The app the desktop was asked to show alone, or null for all of it. */
    private var showing: String? = null
        set(app) {
            field = app
            onScreen = false
        }

    /** The desktop was last told to show one app, which may have closed since. */
    private var alone = false

    /** Linux said that [showing] is there. */
    private var onScreen = false

    /**
     * Portal was started for an app, and nothing is on its desktop that needs
     * Portal opened. Its card is among the recent apps all the same: Android
     * ends a task that is hidden there as soon as another one is used.
     */
    private var behind = false

    /** The veil goes away for an app that came in front of it, whose card must not open up for it. */
    private var veilLeaves = false

    /** A link or file opens in the desktop, so nobody should have to open the veil first. */
    private var skipsVeil = false

    /** Apps with files on their way to Linux, once for each time. */
    private val bringing = mutableListOf<String>()

    private val endUnseen = Runnable {
        if (windows.isEmpty() && behind) thread(name = "unseen-desktop", isDaemon = true) {
            val working = ComposeOverlay.nativeWorkGoingOn()
            main.post { endUnless(working || Snapshots.transfer != null || FileTransfers.busy) }
        }
    }

    /** Ends the desktop nobody looks at, unless Portal is [working], as on an update started from a card. */
    private fun endUnless(working: Boolean) {
        if (windows.isNotEmpty() || !behind) return
        if (working) {
            main.postDelayed(endUnseen, KEEP_DESKTOP_MS)
            return
        }
        Log.i(TAG, "no app is left and the desktop was never opened; ending it")
        PortalActivity.current?.closeAfterLogout()
    }

    /** Any card is on screen. */
    val visible: Boolean get() = windows.any { it.started }

    fun created(window: AppWindowActivity) {
        windows += window
        main.removeCallbacks(endUnseen)
    }

    /** [window] is the one in use now: give it the desktop. */
    fun inFront(window: AppWindowActivity) {
        val portal = PortalActivity.current
        if (portal == null) {
            startPortalBehind(window)
            return
        }
        if (portal.presentedDisplay != null) {
            // The desktop is on a monitor, and so is the app.
            DesktopBridge.openApps(listOf(window.app.id))
            openPortal(window)
            window.endWithApp()
            return
        }
        if (elsewhere(window, portal)) return
        // The veil was opened over another app, or the desktop.
        val veil = portal.appWindow !== window && ComposeOverlay.isShowing() && ComposeOverlay.sessionMode
        if (veil) veilLeaves = true
        portal.hostDesktop(window)
        show(window)
        if (veil) main.post {
            ComposeOverlay.skipToDesktop()
            veilLeaves = false
        } else overlayChanged()
    }

    /** The app is in a workspace that is not open. True when the user has to agree first. */
    private fun elsewhere(window: AppWindowActivity, portal: PortalActivity): Boolean {
        val state = Workspaces.state.value
        val wanted = window.app.workspace
        if (state.switching == wanted) {
            // On its way. The new desktop asks for its app itself, see [desktopStarted].
            portal.hostDesktop(window)
            return true
        }
        if (state.active == wanted || state.active.isEmpty()) {
            window.withdrawQuestion()
            return false
        }
        val name = state.name(wanted)
        if (name == null) {
            window.say("The workspace it was in is gone.")
            return true
        }
        val open = state.name(state.active) ?: "the other workspace"
        window.ask("${window.app.name} is in $name", "Opening it closes $open and its apps.", "Open $name") {
            windows.filter { it.app.workspace != wanted }.forEach(AppWindowActivity::endWithApp)
            portal.hostDesktop(window)
            showing = null
            window.lifecycleScope.launch {
                if (!Workspaces.switchTo(wanted, portal.desktopSurface())) {
                    window.say(Workspaces.state.value.error ?: "Portal couldn't open $name")
                }
            }
        }
        return true
    }

    private fun show(window: AppWindowActivity) {
        watchCover()
        val app = window.app.id
        val open = window.takeAddresses()
        if (showing == app && open.isEmpty()) {
            if (onScreen) window.desktopShows()
            return
        }
        showing = app
        if (open.none { it.startsWith("content:") }) {
            // It starts with the files that are on their way, not before them.
            if (open.isNotEmpty() || app !in bringing) showAlone(app, open)
            return
        }
        bringing += app
        thread(name = "open-with-linux", isDaemon = true) {
            val brought = OpenWithLinux.bring(window, open)
            main.post {
                bringing -= app
                // Another app may have come in front meanwhile. This one opens them when it is back.
                if (showing == app) showAlone(app, brought) else window.openLater(brought)
            }
        }
    }

    private var unanswered = 0
    private val check = Runnable(::checkCover)

    /**
     * What a window shows follows from messages, and one of them can be missing
     * or come at a bad moment. So as long as the window in front covers the
     * desktop, Linux is asked how things stand, and that counts.
     */
    private fun watchCover() {
        main.removeCallbacks(check)
        main.postDelayed(check, CHECK_MS)
    }

    private fun checkCover() {
        val portal = PortalActivity.current ?: return
        val window = portal.appWindow
        val covered = if (window == null) portal.inFront && portal.desktopCovered else window.started && window.waitsForDesktop
        if (!covered) {
            unanswered = 0
            return
        }
        watchCover()
        if (window != null && !(DesktopBridge.connected && opensHere(window))) return
        if (++unanswered > MAX_UNANSWERED) {
            // Whatever the desktop shows is better than a picture of it.
            Log.w(TAG, "the desktop does not answer")
            unanswered = 0
            if (window == null) portal.desktopReturned() else window.reveal()
            return
        }
        DesktopBridge.send(JSONObject().put("type", "app-state"))
    }

    /** Nothing else has to happen before the desktop can show the app. */
    private fun opensHere(window: AppWindowActivity): Boolean {
        val state = Workspaces.state.value
        return state.switching == null && (state.active == window.app.workspace || state.active.isEmpty()) &&
            window.app.id !in bringing
    }

    /** How things stand, see [watchCover]. [app] is the one Linux shows alone. */
    private fun standsAt(app: String?, last: JSONObject?) {
        unanswered = 0
        val portal = PortalActivity.current ?: return
        val window = portal.appWindow
        when {
            window == null -> if (!portal.desktopCovered) Unit else if (app != null) showWhole() else portal.desktopReturned()
            !window.waitsForDesktop || !opensHere(window) -> Unit
            app != window.app.id -> {
                Log.w(TAG, "the desktop shows $app instead of ${window.app.id}")
                showing = null
                show(window)
            }
            last != null -> received(last)
        }
    }

    private fun showAlone(app: String, open: List<String>) {
        alone = true
        DesktopBridge.showApp(app, open)
    }

    private fun showWhole() {
        showing = null
        alone = false
        DesktopBridge.showApp(null, emptyList())
    }

    /** Portal's own window is the one in use now. */
    fun portalInFront(portal: PortalActivity) {
        val starting = windows.firstOrNull { it.startingPortal }
        if (starting != null) {
            // Android put Portal in front although it was started for this card.
            starting.bringToFront()
            return
        }
        showDesktop(portal)
    }

    private fun showDesktop(portal: PortalActivity) {
        behind = false
        main.removeCallbacks(endUnseen)
        // The desktop is back in this window already when an app closed by itself,
        // but still shows only that app, below this window's last picture.
        if (portal.appWindow == null && !alone && !portal.desktopCovered) return
        watchCover()
        portal.hostDesktop(null)
        if (!alone) {
            portal.desktopReturned()
            return
        }
        showWhole()
        // Linux says when it is done, unless it has ended.
        main.postDelayed({ if (showing == null) portal.desktopReturned() }, DESKTOP_PATIENCE_MS)
    }

    /** Portal's activity exists, so the desktop can move to the card that waits for it. */
    fun portalCreated(portal: PortalActivity) {
        LinuxApps.attach(portal)
        endOtherPortals(portal, portal.taskId)
        val waiting = windows.lastOrNull { it.startingPortal } ?: return
        behind = true
        portal.window.decorView.post {
            if (waiting !in windows) return@post
            portal.hostDesktop(waiting)
            show(waiting)
            // Portal is the newer of the two, but the card is the one in use.
            waiting.bringToFront()
        }
        main.postDelayed({ waiting.startingPortal = false }, 3_000)
    }

    /** Ends Portal's cards from earlier processes. Opening one of them would start everything anew. */
    private fun endOtherPortals(context: Context, own: Int?) {
        for (task in context.getSystemService(ActivityManager::class.java)?.appTasks.orEmpty()) runCatching {
            val info = task.taskInfo
            if (info.baseIntent.component?.className != PortalActivity::class.java.name || info.taskId == own) return@runCatching
            task.finishAndRemoveTask()
            Log.i(TAG, "ended Portal's earlier card ${info.taskId}")
        }.onFailure { Log.w(TAG, "could not end an earlier card", it) }
    }

    /**
     * Before Portal starts: its card may still be there from a process Android
     * ended, and it can only be there once. Android would also open that one as
     * it was, and only then hand over what Portal is opened with now.
     */
    fun endEarlierPortals(context: Context) {
        endOtherPortals(context, null)
        if (HomeApp.replaced(context)) HomeApp.endHomeTask(context)
    }

    private fun startPortalBehind(window: AppWindowActivity) {
        if (window.startingPortal) return
        Workspaces.openNext(window.app.workspace)?.let { reason ->
            window.say(reason)
            return
        }
        window.startingPortal = true
        endEarlierPortals(window)
        // There Portal belongs above the Home screen, and one that Android ended
        // is still listed there: a second one would end the process.
        HomeApp.restart(window)?.let { return window.startActivity(it) }
        // The icon's own intent, so that the icon finds this task.
        val portal = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
            .setClass(window, PortalActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NEW_DOCUMENT)
        window.startActivity(portal, ActivityOptions.makeTaskLaunchBehind().toBundle())
    }

    fun open(context: Context, app: LinuxApps.App) = context.startActivity(AppWindowActivity.intent(context, app))

    /** From Portal's own list: an app without an icon on the home screen is a window of the desktop. */
    fun openFromPortal(context: Context, app: LinuxApps.App) {
        if (LinuxApps.onHomeScreen(context, app)) return open(context, app)
        DesktopBridge.openApps(listOf(app.id))
        ComposeOverlay.skipToDesktop()
    }

    /** Has the app open a link or file among the desktop's other windows. [portalIntent] was started before. */
    fun openInDesktop(context: Context, app: LinuxApps.App, address: String) {
        skipsVeil = true
        overlayChanged()
        if (!address.startsWith("content:")) return DesktopBridge.openWith(app.id, listOf(address))
        val everywhere = context.applicationContext
        thread(name = "open-with-linux", isDaemon = true) {
            val brought = OpenWithLinux.bring(everywhere, listOf(address))
            if (brought.isNotEmpty()) DesktopBridge.openWith(app.id, brought)
        }
    }

    fun openPortal(context: Context) = context.startActivity(portalIntent(context))

    fun portalIntent(context: Context): Intent = HomeApp.wayIn(context, PortalActivity.openIntent(context))

    /**
     * What the desktop shows before it is ready. The way in after a start is
     * skipped for a card, which has a picture of its own until the app is there.
     * What needs the user (the first setup, a desktop that did not start) is Portal's.
     */
    fun overlayChanged() {
        val portal = PortalActivity.current ?: return
        val window = portal.appWindow
        if (window == null) {
            if (!skipsVeil) return
            when {
                RecoveryScreen.isShowing() || ComposeOverlay.setsUp() -> skipsVeil = false
                !ComposeOverlay.desktopIsReady() -> Unit
                else -> {
                    skipsVeil = false
                    main.post { ComposeOverlay.skipToDesktop() }
                }
            }
            return
        }
        when {
            RecoveryScreen.isShowing() -> window.reveal()
            !ComposeOverlay.isShowing() -> Unit
            ComposeOverlay.sessionMode -> if (showing == window.app.id && !veilLeaves) window.reveal()
            ComposeOverlay.setsUp() -> {
                window.startingPortal = false
                openPortal(window)
                window.endWithApp()
            }
            ComposeOverlay.desktopIsReady() -> main.post { ComposeOverlay.skipToDesktop() }
        }
    }

    /** The desktop tells what became of an app, see portal-app-windows.py. */
    fun received(message: JSONObject) {
        val app = message.optString("app")
        val state = message.optString("state")
        if (state == "now") {
            standsAt(if (message.isNull("app")) null else app, message.optJSONObject("last"))
            return
        }
        Log.i(TAG, "$state $app")
        val window = windows.firstOrNull { it.app.id == app }
        when (state) {
            "desktop" -> if (showing == null) PortalActivity.current?.desktopReturned()
            "shown" -> {
                if (showing == app) onScreen = true
                window?.desktopShows()
            }
            "empty" -> {
                if (showing == app) onScreen = false
                window?.waitForApp()
                watchCover()
            }
            "minimized" -> window?.moveTaskToBack(true)
            "closed" -> {
                if (showing == app) showing = null
                window?.endWithApp()
            }
            "failed", "missing" -> {
                if (showing == app) showing = null
                window?.couldNotOpen(missing = state == "missing")
            }
            "asks" -> if (window == null) PortalActivity.current?.let {
                // Unsaved work, most likely: Linux must not end with it, whichever app closes next.
                behind = false
                main.removeCallbacks(endUnseen)
                val name = LinuxApps.find(app)?.name ?: app
                Toast.makeText(it.applicationContext, "$name is still open. Open Portal to see why.", Toast.LENGTH_LONG).show()
            }
            "front" -> LinuxApps.find(app)?.let { other ->
                // It opened a link or a file with another app.
                val from = PortalActivity.current?.appWindow ?: return
                val instead = message.optBoolean("instead") && from.app.id != app
                // Without an icon on the home screen it is an ordinary window of the desktop.
                val inCard = window != null || LinuxApps.onHomeScreen(from, other) ||
                    instead && LinuxApps.onHomeScreen(from, from.app)
                if (instead) {
                    // It only passed the link on and never has a window to show.
                    // It ends first, or Android may take it for the other's card.
                    if (showing == from.app.id) showing = null
                    from.endWithApp()
                }
                if (inCard) from.startActivity(AppWindowActivity.intent(from, other)) else openPortal(from)
            }
        }
    }

    /** The desktop is tried again: back to the app's own picture until it is there. */
    fun desktopStarts() {
        showing = null
        alone = false
        PortalActivity.current?.appWindow?.waitForApp()
    }

    /** The desktop ended or was replaced, and shows itself when it starts. */
    fun desktopStarted() {
        showing = null
        alone = false
        val active = Workspaces.state.value.active
        windows.filter { it.app.workspace == active }.forEach(AppWindowActivity::withdrawQuestion)
        val window = PortalActivity.current?.appWindow ?: return
        if (active.isNotEmpty() && active != window.app.workspace) {
            // Another workspace was opened from this card.
            openPortal(window)
            window.endWithApp()
            return
        }
        show(window)
    }

    /** The user logged out or shut down. */
    fun desktopEnded() = windows.toList().forEach(AppWindowActivity::endWithApp)

    /** The user swiped the card away, or its app closed. */
    fun destroyed(window: AppWindowActivity) {
        windows -= window
        val portal = PortalActivity.current ?: return
        val had = portal.appWindow === window
        if (had) portal.hostDesktop(null)
        if (window.closesApp) DesktopBridge.send(JSONObject().put("type", "close-app").put("app", window.app.id))
        if (window.isFinishing && showing == window.app.id) {
            // One that stays open to ask something is an ordinary window of the desktop again.
            showWhole()
        }
        if (windows.isEmpty() && behind) main.postDelayed(endUnseen, KEEP_DESKTOP_MS)
    }
}
