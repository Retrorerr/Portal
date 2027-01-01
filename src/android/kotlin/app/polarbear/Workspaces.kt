package app.polarbear

// The workspace switcher's state and actions. Native code owns the registry
// and the switch itself (src/android/workspace_switch.rs); this object only
// mirrors its JSON for Compose and keeps each workspace's last frame, which
// the Workspaces card shows so every workspace looks like itself before it
// is opened.
//
// Each workspace is a separate Debian install with its own home, apps and
// settings. A new one, or one whose install never finished, opens through a
// restart of Portal into the ordinary first-run installer, which runs in
// that workspace's empty folder.

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.util.Log
import android.view.PixelCopy
import android.view.SurfaceView
import android.widget.Toast
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlinx.coroutines.suspendCancellableCoroutine
import org.json.JSONObject
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.coroutines.resume

object Workspaces {
    private const val TAG = "PortalWorkspaces"
    const val DISTRO_DEBIAN = "debian-13"
    const val DISTRO_ARCH = "arch-arm"
    const val DISTRO_OMARCHY = "omarchy"

    private fun defaultDistroLabel(distro: String): String = when (distro) {
        DISTRO_ARCH -> "Arch Linux"
        DISTRO_OMARCHY -> "Omarchy"
        else -> "Debian"
    }
    /** Previews are a third of the desktop's size: sharp on a card, small on disk. */
    private const val PREVIEW_DIVISOR = 3
    private const val PREVIEW_QUALITY = 85
    /** Safety fallback if the veil somehow does not lift; normal lifts clear in onOverlayRemoved. */
    private const val OPENING_CLEAR_DELAY_MS = 2_200L

    @Immutable
    data class Workspace(
        val id: String,
        val name: String,
        val lastUsedUnix: Long,
        /** Its install hasn't finished; opening it resumes the installer. */
        val needsSetup: Boolean = false,
        val createdUnix: Long = 0,
        val distro: String = DISTRO_DEBIAN,
        val distroLabel: String = "Debian",
        val experimental: Boolean = false,
    )

    @Immutable
    data class State(
        val active: String = "",
        val activeDistro: String = DISTRO_DEBIAN,
        val openAtLaunch: String? = null,
        val workspaces: List<Workspace> = emptyList(),
        /** The workspace being opened, until its desktop starts. */
        val switching: String? = null,
        /** The open workspace while it is deleted before Portal restarts; nothing is opening then. */
        val deleting: String? = null,
        val error: String? = null,
        /** While the running workspace is being set up: where giving up goes back to. */
        val setupReturn: Workspace? = null,
        /** Where Portal goes if the open one is deleted; null when it is the only one. */
        val afterDelete: Workspace? = null,
        /** Distributions this device can't run, by id, with why (Arch without an Adreno GPU). */
        val unavailableDistros: Map<String, String> = emptyMap(),
    ) {
        fun name(id: String?) = workspaces.firstOrNull { it.id == id }?.name
        fun activeWorkspace() = workspaces.firstOrNull { it.id == active }
    }

    val state = mutableStateOf(State())
    /** Each workspace's last frame, keyed by id. */
    val previews = mutableStateMapOf<String, ImageBitmap>()

    /**
     * The workspace being opened, from the tap until the veil lifts onto its
     * desktop. Native state clears `switching` as soon as the new session
     * starts; the veil keeps saying "Opening …" until there is a desktop to
     * show.
     */
    val opening = mutableStateOf<String?>(null)
    /**
     * One low-resolution snapshot of the freshly settled desktop, captured right
     * before the post-switch veil lift so the frosted glass morphs smoothly from
     * the saved preview onto the live desktop before gliding up.
     */
    val settledFrost = mutableStateOf<ImageBitmap?>(null)
    /**
     * True while an in-flight switch is smoothly uncovering the current
     * workspace because an open app (e.g. an unsaved document) paused logout.
     */
    val logoutBlocked = mutableStateOf(false)
    private val returnAfterSwitch = AtomicBoolean(false)
    private val loadingPreviews = ConcurrentHashMap.newKeySet<String>()
    private val io = Executors.newSingleThreadExecutor { Thread(it, "portal-workspace-previews") }
    private val main = Handler(Looper.getMainLooper())
    private val clearOpening = Runnable {
        opening.value = null
        settledFrost.value = null
        logoutBlocked.value = false
    }
    private var previewDir: File? = null

    /** Main thread: also reads the list, so the Portal menu knows whether to offer Workspaces. */
    fun attach(context: Context) {
        if (previewDir == null) previewDir = File(context.filesDir, "workspaces/previews")
        refresh()
    }

    private fun parse(json: String): State? = try {
        val root = JSONObject(json)
        val list = root.optJSONArray("workspaces")
        val workspaces = (0 until (list?.length() ?: 0)).map { index ->
            val item = list!!.getJSONObject(index)
            val distro = item.optString("distro", DISTRO_DEBIAN).ifEmpty { DISTRO_DEBIAN }
            Workspace(
                id = item.getString("id"),
                name = item.getString("name"),
                lastUsedUnix = item.optLong("lastUsed"),
                needsSetup = item.optBoolean("needsSetup"),
                createdUnix = item.optLong("created"),
                distro = distro,
                distroLabel = item.optString("distroLabel", defaultDistroLabel(distro))
                    .ifEmpty { defaultDistroLabel(distro) },
                experimental = item.optBoolean("experimental", distro == DISTRO_ARCH || distro == DISTRO_OMARCHY),
            )
        }
        val active = root.optString("active")
        val activeDistro = root.optString("activeDistro", "").ifEmpty {
            workspaces.firstOrNull { it.id == active }?.distro ?: DISTRO_DEBIAN
        }
        State(
            active = active,
            activeDistro = activeDistro,
            openAtLaunch = root.optString("openAtLaunch").takeIf { !root.isNull("openAtLaunch") && it.isNotEmpty() },
            workspaces = workspaces,
            switching = root.optString("switching").takeIf { !root.isNull("switching") && it.isNotEmpty() },
            deleting = root.optString("deleting").takeIf { !root.isNull("deleting") && it.isNotEmpty() },
            error = root.optString("error").takeIf { !root.isNull("error") && it.isNotEmpty() },
            setupReturn = root.optJSONObject("setupReturn")?.let {
                Workspace(it.getString("id"), it.getString("name"), 0)
            },
            afterDelete = root.optJSONObject("afterDelete")?.let {
                Workspace(it.getString("id"), it.getString("name"), 0)
            },
            unavailableDistros = root.optJSONObject("unavailableDistros")?.let { reasons ->
                reasons.keys().asSequence().associateWith { reasons.optString(it) }
            } ?: emptyMap(),
        )
    } catch (e: Exception) {
        Log.e(TAG, "unreadable workspace state", e)
        null
    }

    /** Native push: any thread. */
    fun update(json: String) {
        val next = parse(json) ?: return
        main.post {
            // A failed switch reopens the old workspace; the veil stays so
            // the card can say why.
            if (next.switching == null && next.error != null) {
                main.removeCallbacks(clearOpening)
                returnAfterSwitch.set(false)
                // Keep the abort uncover's visual state steady while the veil
                // is gliding up; [onOverlayRemoved] clears it once offscreen.
                if (!logoutBlocked.value) {
                    opening.value = null
                    settledFrost.value = null
                }
            }
            applyState(next)
        }
    }

    private fun applyState(next: State) {
        val changed = state.value.active != next.active
        val distroChanged = state.value.activeDistro != next.activeDistro
        state.value = next
        if (changed) FileTransfers.resetWorkspaceBrowser()
        LinuxApps.open(next.active)
        if (changed || distroChanged) app.polarbear.setup.OptionalAppCatalog.refresh()
    }

    /** Read the state now, e.g. when the card opens. Main thread. */
    fun refresh() {
        val json = try {
            ComposeOverlay.nativeWorkspaces()
        } catch (_: UnsatisfiedLinkError) {
            Log.e(TAG, "nativeWorkspaces unavailable")
            null
        }
        json?.let(::parse)?.let(::applyState)
        loadPreviews(state.value.workspaces.map { it.id })
    }

    /**
     * Open another workspace. The running one's frame is saved first, so its
     * card shows it as it was left. Main thread.
     */
    suspend fun switchTo(id: String, surface: SurfaceView?): Boolean =
        suspendCancellableCoroutine { result ->
            val current = state.value.active
            capture(current, surface) {
                if (!result.isActive) return@capture
                transferRefusal()?.let { reason ->
                    state.value = state.value.copy(error = reason)
                    result.resume(false)
                    return@capture
                }
                val started = try {
                    ComposeOverlay.nativeSwitchWorkspace(id)
                } catch (_: UnsatisfiedLinkError) {
                    Log.e(TAG, "nativeSwitchWorkspace unavailable")
                    state.value = state.value.copy(error = "Portal couldn't open that workspace.")
                    false
                }
                if (started) {
                    main.removeCallbacks(clearOpening)
                    returnAfterSwitch.set(true)
                    settledFrost.value = null
                    logoutBlocked.value = false
                    opening.value = id
                    state.value = state.value.copy(switching = id, error = null)
                }
                result.resume(started)
            }
        }

    private fun transferRefusal(): String? =
        "Finish choosing or copying files before switching workspaces.".takeIf { FileTransfers.blocksWorkspaceSwitch }

    /** A switch started here is waiting for the new desktop. */
    fun switchPending(): Boolean = returnAfterSwitch.get()

    /**
     * Make a new workspace for [distro], and restart Portal into its installer.
     * Null when the restart has begun, else why it can't. [stayed] is called
     * if the running desktop then can't be closed. Main thread.
     */
    fun create(
        context: Context,
        name: String,
        distro: String = DISTRO_DEBIAN,
        surface: SurfaceView?,
        stayed: () -> Unit = {},
    ): String? {
        transferRefusal()?.let { return it }
        val refusal = try {
            ComposeOverlay.nativeCreateWorkspace(name, distro)
        } catch (_: UnsatisfiedLinkError) {
            "Portal couldn't make the workspace."
        }
        if (refusal == null) restartInto(context, surface, stayed)
        return refusal
    }

    /** [create] one under the first free name, which can be changed later. */
    fun createUnnamed(context: Context): String? {
        val taken = state.value.workspaces.mapTo(HashSet()) { it.name.lowercase() }
        val name = generateSequence(state.value.workspaces.size + 1) { it + 1 }
            .map { "Workspace $it" }.first { it.lowercase() !in taken }
        return create(context, name, surface = null)?.also { state.value = state.value.copy(error = it) }
    }

    /**
     * Open a workspace whose install hasn't finished: Portal restarts into
     * its installer, which carries on where it stopped. Null when the
     * restart has begun; [stayed] as for [create]. Main thread.
     */
    fun setUp(context: Context, id: String, surface: SurfaceView?, stayed: () -> Unit = {}): String? {
        transferRefusal()?.let { reason ->
            state.value = state.value.copy(error = reason)
            return reason
        }
        val refusal = try {
            ComposeOverlay.nativeSetUpWorkspace(id)
        } catch (_: UnsatisfiedLinkError) {
            "Portal couldn't open that workspace."
        }
        if (refusal == null) {
            main.removeCallbacks(clearOpening)
            opening.value = id
            restartInto(context, surface, stayed)
        }
        return refusal
    }

    /**
     * From the installer: give up the running workspace's unfinished setup,
     * delete it and restart into the workspace Portal goes back to. [refused]
     * gets the reason, on the main thread, if it can't.
     */
    fun abandonSetup(context: Context, refused: (String) -> Unit) {
        val activity = context.findActivity() ?: return refused("Portal couldn't restart.")
        io.execute {
            val refusal = try {
                ComposeOverlay.nativeAbandonWorkspaceSetup()
            } catch (_: UnsatisfiedLinkError) {
                "Portal couldn't remove that workspace."
            }
            main.post { if (refusal == null) relaunch(activity) else refused(refusal) }
        }
    }

    /**
     * Delete a workspace with its files and preview, Main included. [done]
     * gets null when deleted, else why not, on the main thread. Deleting the
     * open one switches to another in place, as a switch does ([opening]
     * names it); as the last one, Portal restarts into its setup and [done]
     * hears only a refusal.
     */
    fun delete(context: Context, id: String, done: (String?) -> Unit) {
        val dir = previewDir
        val open = id == state.value.active
        val activity = context.findActivity()
        io.execute {
            val refusal = try {
                ComposeOverlay.nativeDeleteWorkspace(id)
            } catch (_: UnsatisfiedLinkError) {
                "Portal couldn't delete that workspace."
            }
            if (refusal == null) dir?.let { File(it, "$id.jpg").delete() }
            main.post {
                if (open && refusal == null) refresh()
                // Held under the deleted one's own id, the guest waits for a
                // restart: no other workspace is arriving.
                val next = state.value.switching?.takeIf { it != id }
                when {
                    refusal != null -> done(refusal)
                    open && next != null -> {
                        // The veil shows the one arriving and lifts onto it.
                        main.removeCallbacks(clearOpening)
                        returnAfterSwitch.set(true)
                        settledFrost.value = null
                        logoutBlocked.value = false
                        opening.value = next
                        previews.remove(id)
                        done(null)
                    }
                    open -> relaunch(activity ?: context.applicationContext)
                    else -> {
                        // The list without it lands in this same frame.
                        refresh()
                        previews.remove(id)
                        done(null)
                    }
                }
            }
        }
    }

    /** Closes the desktop and opens the same workspace again, or calls [stayed] if it can't be closed. Main thread. */
    fun restart(context: Context, stayed: () -> Unit) {
        val refusal = transferRefusal() ?: try {
            ComposeOverlay.nativeReopenWorkspace()
        } catch (_: UnsatisfiedLinkError) {
            "Portal couldn't restart."
        }
        val app = context.applicationContext
        fun stays(reason: String?) {
            if (reason != null) Toast.makeText(app, reason, Toast.LENGTH_LONG).show()
            stayed()
        }
        if (refusal != null) return stays(refusal)
        restartInto(context, null) {
            refresh()
            stays(state.value.error)
        }
    }

    /** Save this desktop's frame, stop Plasma cleanly, then restart Portal. */
    private fun restartInto(context: Context, surface: SurfaceView?, stayed: () -> Unit) {
        val app = context.applicationContext
        val activity = context.findActivity()
        capture(state.value.active, surface) {
            Thread({
                val stopped = try {
                    ComposeOverlay.nativeStopForWorkspaceRestart()
                } catch (_: UnsatisfiedLinkError) {
                    Log.e(TAG, "nativeStopForWorkspaceRestart unavailable")
                    false
                }
                main.post {
                    if (stopped) {
                        relaunch(activity?.takeUnless { it.isFinishing || it.isDestroyed } ?: app)
                    } else {
                        stayed() // The native state says why.
                    }
                }
            }, "portal-workspace-restart").start()
        }
    }

    /**
     * A fresh process opens the workspace the registry names next. The new
     * task is queued before this process ends, and Android starts it in a
     * new one; the guest's processes end with this one.
     */
    internal fun relaunch(context: Context) {
        Log.i(TAG, "restarting Portal into another workspace")
        val home = HomeApp.restart(context)
        SessionService.endProcess(context)
        val inHomeTask = PortalActivity.current?.takeIf { home == null && HomeApp.holdsDesktop() }
        if (inHomeTask != null) {
            HomeApp.openOutside(inHomeTask)
            Process.killProcess(Process.myPid())
            return
        }
        val intent = home ?: PortalActivity.openIntent(context)
            .setFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK)
        runCatching { context.startActivity(intent) }
            .onSuccess {
                // The Home screen would open the desktop in the task it still has.
                if (home != null) PortalActivity.current?.takeIf { it.isTaskRoot }?.finishAndRemoveTask()
            }
            .onFailure { Log.e(TAG, "could not relaunch Portal", it) }
        Process.killProcess(Process.myPid())
    }

    internal tailrec fun Context.findActivity(): Activity? = when (this) {
        is Activity -> this
        is ContextWrapper -> baseContext.findActivity()
        else -> null
    }

    /**
     * The new desktop has settled past Plasma's splash: lift the veil onto
     * it, so the first thing seen is the workspace itself. Main thread.
     */
    fun onDesktopSettled(lift: () -> Unit) {
        if (!returnAfterSwitch.getAndSet(false)) return
        lift()
        // Normal lifts clear [opening] in [onOverlayRemoved] once offscreen;
        // this timer is only a safety fallback if the veil could not lift.
        main.removeCallbacks(clearOpening)
        main.postDelayed(clearOpening, OPENING_CLEAR_DELAY_MS)
    }

    /** Main thread: no desktop came up to open onto, so nothing is opening any more. */
    fun onDesktopFailed(context: Context) {
        main.removeCallbacks(clearOpening)
        returnAfterSwitch.set(false)
        opening.value = null
        settledFrost.value = null
        logoutBlocked.value = false
        attach(context)
    }

    /** Main thread: the veil has completely left the screen. */
    fun onOverlayRemoved() {
        main.removeCallbacks(clearOpening)
        settledFrost.value = null
        // Megabytes each, and [refresh] reads them again for the next veil.
        previews.clear()
        logoutBlocked.value = false
        if (!returnAfterSwitch.get()) {
            opening.value = null
        }
    }

    /**
     * Capture one 1/6-resolution frame of the newly settled desktop for the
     * veil's frosted glass handoff, then run [then] on the main thread.
     */
    fun captureSettledFrost(surface: SurfaceView?, then: () -> Unit) = copyForFrost(surface) { copy ->
        if (copy != null) settledFrost.value = copy
        then()
    }

    /** One small copy of the desktop, or null where there is none. Main thread. */
    fun copyForFrost(surface: SurfaceView?, done: (ImageBitmap?) -> Unit) {
        val divisor = app.polarbear.setup.components.PortalFrostStyle.SnapshotDivisor
        val width = (surface?.width ?: 0) / divisor
        val height = (surface?.height ?: 0) / divisor
        if (Build.VERSION.SDK_INT < 31 || surface == null ||
            width < 8 || height < 8 || surface.holder.surface?.isValid != true
        ) {
            done(null)
            return
        }
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        try {
            PixelCopy.request(surface, bitmap, { code ->
                if (code == PixelCopy.SUCCESS) bitmap.prepareToDraw()
                done(bitmap.takeIf { code == PixelCopy.SUCCESS }?.asImageBitmap())
            }, main)
        } catch (_: IllegalArgumentException) {
            done(null)
        } catch (_: IllegalStateException) {
            done(null)
        }
    }

    /** Null when renamed, else the reason shown under the name. Main thread. */
    fun rename(id: String, name: String): String? = try {
        ComposeOverlay.nativeRenameWorkspace(id, name)
    } catch (_: UnsatisfiedLinkError) {
        "Portal couldn't save the name."
    }

    fun setOpenAtLaunch(id: String?) {
        try {
            ComposeOverlay.nativeSetOpenAtLaunch(id ?: "")
        } catch (_: UnsatisfiedLinkError) {
            Log.e(TAG, "nativeSetOpenAtLaunch unavailable")
        }
    }

    /** For a launch that starts now. Null on success, else why this workspace can't open. */
    fun openNext(id: String): String? = try {
        ComposeOverlay.nativeOpenWorkspaceNext(id)
    } catch (_: UnsatisfiedLinkError) {
        "Portal couldn't open the workspace."
    }

    /**
     * Change the active workspace's distribution before its setup begins.
     * Null on success, else why it was refused. Main thread.
     */
    fun setActiveDistro(distro: String): String? {
        val refusal = try {
            ComposeOverlay.nativeSetActiveWorkspaceDistro(distro)
        } catch (_: UnsatisfiedLinkError) {
            "Portal couldn't change the selected system."
        }
        if (refusal == null) refresh()
        return refusal
    }

    /** Record whether Arch first-run setup should automatically set up AUR tooling. */
    fun setArchAurSetup(enabled: Boolean) {
        try {
            ComposeOverlay.nativeSetArchAurSetup(enabled)
        } catch (_: UnsatisfiedLinkError) {
            Log.e(TAG, "nativeSetArchAurSetup unavailable")
        }
    }

    fun setArchShellSetup(shellId: String, apps: Int) {
        try {
            ComposeOverlay.nativeSetArchShellSetup(shellId, apps)
        } catch (_: UnsatisfiedLinkError) {
            Log.e(TAG, "nativeSetArchShellSetup unavailable")
        }
    }

    /**
     * Copy the desktop into the running workspace's preview, then run [then]
     * on the main thread whether or not the copy worked.
     */
    fun capture(id: String, surface: SurfaceView?, then: () -> Unit = {}) {
        val dir = previewDir
        val width = (surface?.width ?: 0) / PREVIEW_DIVISOR
        val height = (surface?.height ?: 0) / PREVIEW_DIVISOR
        if (id.isEmpty() || dir == null || surface == null ||
            width < 8 || height < 8 || surface.holder.surface?.isValid != true
        ) {
            then()
            return
        }
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        try {
            PixelCopy.request(surface, bitmap, { code ->
                if (code == PixelCopy.SUCCESS) {
                    bitmap.prepareToDraw()
                    previews[id] = bitmap.asImageBitmap()
                    io.execute { save(dir, id, bitmap) }
                } else {
                    Log.i(TAG, "desktop copy for $id unavailable (code=$code)")
                }
                then()
            }, main)
        } catch (_: IllegalArgumentException) {
            then()
        } catch (_: IllegalStateException) {
            then()
        }
    }

    private fun save(dir: File, id: String, bitmap: Bitmap) {
        try {
            dir.mkdirs()
            val part = File(dir, "$id.jpg.part")
            part.outputStream().use { bitmap.compress(Bitmap.CompressFormat.JPEG, PREVIEW_QUALITY, it) }
            if (!part.renameTo(File(dir, "$id.jpg"))) part.delete()
        } catch (e: Exception) {
            Log.w(TAG, "could not save the preview for $id", e)
        }
    }

    private fun loadPreviews(ids: List<String>) {
        // Without a veil nothing shows them; it refreshes when it comes down.
        val dir = previewDir?.takeIf { ComposeOverlay.isShowing() } ?: return
        val missing = ids.filter { it !in previews && loadingPreviews.add(it) }
        if (missing.isEmpty()) return
        // Straight into graphics memory, without a second copy in the app's.
        val hardware = BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.HARDWARE }
        io.execute {
            for (id in missing) {
                try {
                    val file = File(dir, "$id.jpg")
                    if (!file.isFile) continue
                    val bitmap = BitmapFactory.decodeFile(file.path, hardware) ?: continue
                    main.post { if (id !in previews) previews[id] = bitmap.asImageBitmap() }
                } finally {
                    loadingPreviews.remove(id)
                }
            }
        }
    }
}
