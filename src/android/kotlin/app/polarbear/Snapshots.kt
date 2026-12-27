package app.polarbear

// Snapshots and backup files of the open workspace, for Compose. Native code
// (src/android/guest/snapshots.rs) takes them, decides when to go back to one
// and owns the state mirrored here; this adds Android's file pickers.

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.text.format.DateUtils
import android.util.Log
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.launch
import org.json.JSONException
import org.json.JSONObject
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import kotlin.concurrent.thread

object Snapshots {
    private const val TAG = "PortalSnapshots"

    @JvmStatic private external fun nativeState(): String?
    @JvmStatic private external fun nativeSetAutomatic(on: Boolean)
    @JvmStatic private external fun nativeTake()
    @JvmStatic private external fun nativeGoBack(id: Long, settings: Boolean)
    @JvmStatic private external fun nativeUndoRecovery()
    @JvmStatic private external fun nativeForgetRecovery()
    @JvmStatic private external fun nativeDelete(id: Long)
    @JvmStatic private external fun nativeCancel()
    @JvmStatic private external fun nativeBackUp(fd: Int): Boolean
    /** The workspace made of a backup, "" when Portal has to restart to open it, or null. */
    @JvmStatic private external fun nativeOpenBackup(fd: Int, size: Long): String?

    @Immutable
    data class Snapshot(val id: Long, val createdUnix: Long, val reason: String)

    enum class Job(val wire: String) {
        Snapshot("snapshot"),
        GoBack("go-back"),
        Delete("delete"),
        BackUp("back-up"),
        OpenBackup("open-backup"),
        Check("check"),
        Wait("wait"),
        PutBack("put-back"),
    }

    @Immutable
    data class State(
        val automatic: Boolean = true,
        /** Newest first. */
        val snapshots: List<Snapshot> = emptyList(),
        val storageBytes: Long = 0,
        val job: Job? = null,
        /** What [Job.GoBack] goes back to, if known. */
        val toUnix: Long? = null,
        val progress: Int = 0,
        /** Why the last job failed, until the user has seen it. */
        val error: String? = null,
        /** Portal went back to this by itself, and the user has not said they know. */
        val wentBackToUnix: Long? = null,
        /** What there was before that is still kept. */
        val canUndo: Boolean = false,
    )

    var state by mutableStateOf(State())
        private set

    /** Workspace settings open on the backups next. */
    var pageWanted = false

    /** A backup is being written or read, which goes on when Portal is not on screen. */
    @Volatile internal var transfer: Job? = null
        private set

    private val main = Handler(Looper.getMainLooper())
    private lateinit var appContext: Context
    private var saver: ((Intent) -> Unit)? = null
    private var opener: ((Intent) -> Unit)? = null

    fun attach(host: PortalActivity) {
        appContext = host.applicationContext
        val save = host.registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
            result.data?.data?.takeIf { result.resultCode == Activity.RESULT_OK }?.let(::backUp)
        }
        val open = host.registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
            result.data?.data?.takeIf { result.resultCode == Activity.RESULT_OK }?.let { restore(host, it) }
        }
        saver = save::launch
        opener = open::launch
        refresh()
    }

    /** Native push: any thread. */
    @JvmStatic fun update(json: String) {
        val next = parse(json) ?: return
        main.post {
            val wentWrong = state.job == Job.GoBack && next.job == null && next.error != null
            // Native code says why once; the next job or the page forgets it.
            state = next.copy(error = next.error ?: state.error.takeIf { next.job == null })
            // Going back folds the card away; its reason needs it.
            if (wentWrong && ComposeOverlay.activePanel == null && !RecoveryScreen.isShowing()) showPage()
        }
    }

    fun refresh() {
        thread(name = "portal-snapshots") {
            try {
                nativeState()?.let(::update)
            } catch (error: UnsatisfiedLinkError) {
                Log.e(TAG, "snapshots are unavailable", error)
            }
        }
    }

    private fun parse(json: String): State? = try {
        val root = JSONObject(json)
        val list = root.getJSONArray("snapshots")
        State(
            automatic = root.getBoolean("automatic"),
            snapshots = List(list.length()) { index ->
                list.getJSONObject(index).run { Snapshot(getLong("id"), getLong("created"), getString("reason")) }
            },
            storageBytes = root.getLong("storage"),
            job = root.optString("job").let { name -> Job.entries.firstOrNull { it.wire == name } },
            toUnix = root.optLong("to").takeIf { it > 0 },
            progress = root.getInt("progress"),
            error = root.optString("error").takeIf { !root.isNull("error") },
            wentBackToUnix = root.optLong("wentBackTo").takeIf { it > 0 },
            canUndo = root.getBoolean("canUndo"),
        )
    } catch (error: JSONException) {
        Log.e(TAG, "unreadable snapshot state", error)
        null
    }

    /** Main thread, with a veil on screen. */
    fun showPage() {
        pageWanted = true
        ComposeOverlay.activePanel = app.polarbear.setup.WORKSPACE_SETTINGS_PANEL
    }

    fun setAutomatic(on: Boolean) = nativeSetAutomatic(on)
    fun take() = nativeTake()
    fun delete(id: Long) = nativeDelete(id)
    fun cancel() = nativeCancel()
    fun forgetRecovery() = nativeForgetRecovery()
    fun forgetError() { state = state.copy(error = null) }

    fun goBack(id: Long, settings: Boolean) {
        if (mayRestart()) nativeGoBack(id, settings)
    }

    fun undoRecovery() {
        if (mayRestart()) nativeUndoRecovery()
    }

    private fun mayRestart(): Boolean {
        if (FileTransfers.blocksWorkspaceSwitch) state = state.copy(error = "Finish choosing or copying files first.")
        return !FileTransfers.blocksWorkspaceSwitch
    }

    fun chooseBackupPlace() {
        val name = Workspaces.state.value.activeWorkspace()?.name ?: "workspace"
        val file = "Portal ${name.replace(Regex("""[\\/:*?"<>|]"""), " ")} ${LocalDate.now()}.tar.zst"
        pick(saver, Intent(Intent.ACTION_CREATE_DOCUMENT).setType("application/octet-stream").putExtra(Intent.EXTRA_TITLE, file))
    }

    fun chooseBackup() = pick(opener, Intent(Intent.ACTION_OPEN_DOCUMENT).setType("*/*"))

    private fun pick(launch: ((Intent) -> Unit)?, intent: Intent) {
        try {
            launch?.invoke(intent.addCategory(Intent.CATEGORY_OPENABLE))
        } catch (error: android.content.ActivityNotFoundException) {
            Log.w(TAG, "no file picker", error)
            state = state.copy(error = "Android’s file picker is unavailable.")
        }
    }

    private fun backUp(uri: Uri) = work(Job.BackUp) {
        val files = appContext.contentResolver
        val complete = files.openFileDescriptor(uri, "wt")?.use { nativeBackUp(it.fd) } ?: false
        if (!complete) {
            // Half a backup looks like one. Emptied first, since OxygenOS says
            // that it deleted a download and keeps it.
            try {
                files.openFileDescriptor(uri, "wt")?.close()
                DocumentsContract.deleteDocument(files, uri)
            } catch (error: Exception) {
                Log.w(TAG, "an unfinished backup is still there", error)
            }
        }
        main.post { if (complete) say("Backup saved") else sayFailure() }
    }

    private fun restore(host: PortalActivity, uri: Uri) = work(Job.OpenBackup) {
        val size = appContext.contentResolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)
            ?.use { if (it.moveToFirst() && !it.isNull(0)) it.getLong(0) else null } ?: 0L
        val workspace = appContext.contentResolver.openFileDescriptor(uri, "r")?.use { nativeOpenBackup(it.fd, size) }
        main.post {
            when {
                workspace == null -> sayFailure()
                workspace.isEmpty() -> Workspaces.relaunch(host)
                else -> open(host, workspace)
            }
        }
    }

    /** Opens a restored workspace, unless the user went on in this one. */
    private fun open(host: PortalActivity, workspace: String) {
        Workspaces.refresh()
        if (ComposeOverlay.isShowing()) {
            host.lifecycleScope.launch { Workspaces.switchTo(workspace, host.desktopSurface()) }
        } else {
            say("“${Workspaces.state.value.name(workspace)}” is restored. You find it in Workspaces.")
        }
    }

    private fun work(job: Job, run: () -> Unit) {
        if (transfer != null) return
        transfer = job
        state = state.copy(error = null)
        TransferService.sync(appContext, true)
        thread(name = "portal-backup") {
            try {
                run()
            } catch (error: Exception) {
                Log.w(TAG, "a backup's file is unavailable", error)
                main.post {
                    state = state.copy(error = "Portal couldn’t open that file.")
                    sayFailure()
                }
            } finally {
                main.post {
                    transfer = null
                    TransferService.sync(appContext, FileTransfers.busy)
                }
            }
        }
    }

    private fun say(text: String) = Toast.makeText(appContext, text, Toast.LENGTH_LONG).show()

    /** The page says why, if it is on screen. */
    private fun sayFailure() {
        if (!ComposeOverlay.isShowing()) state.error?.let(::say)
    }

    /** As in "Going back to yesterday, 14:32". */
    fun time(context: Context, unix: Long): String {
        val day = Instant.ofEpochSecond(unix).atZone(ZoneId.systemDefault()).toLocalDate()
        val clock = DateUtils.formatDateTime(context, unix * 1000, DateUtils.FORMAT_SHOW_TIME)
        val date = when (day) {
            LocalDate.now() -> "today"
            LocalDate.now().minusDays(1) -> "yesterday"
            else -> DateUtils.formatDateTime(context, unix * 1000, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_ABBREV_MONTH)
        }
        return "$date, $clock"
    }
}
