package app.polarbear

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.util.AtomicFile
import android.widget.Toast
import android.view.DragEvent
import android.webkit.MimeTypeMap
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.lang.ref.WeakReference
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger

enum class TransferKind { Import, Save }
enum class TransferPhase { Queued, Running, Canceling, Done, Failed, Canceled, Interrupted }
internal val TransferPhase.inProgress: Boolean
    get() = this == TransferPhase.Queued || this == TransferPhase.Running || this == TransferPhase.Canceling

internal val TransferPhase.failed: Boolean
    get() = this == TransferPhase.Failed || this == TransferPhase.Interrupted

internal const val MAIN_WORKSPACE = "main"

data class TransferItem(
    val id: String = UUID.randomUUID().toString(), val name: String,
    val kind: TransferKind, val phase: TransferPhase = TransferPhase.Queued,
    val bytes: Long = 0, val total: Long = -1, val error: String? = null,
    val source: String, val destination: String,
    val output: String? = null, val permission: String? = null,
    /** An interrupted save whose output was already checked after a restart. */
    val cleaned: Boolean = false,
    val workspace: String = MAIN_WORKSPACE,
    val workspaceCreated: Long = 0,
    /** The guest verifies this length before opening the source for copying. */
    val expectedSaveSize: Long? = null,
    val expectedModified: Long? = null,
    val expectedIdentity: String? = null,
)

/** A retry supersedes a failure, but canceled attempts and parallel copies stay visible. */
internal fun List<TransferItem>.visibleAttempts(): List<TransferItem> {
    if (none { it.phase.failed }) return this
    val latest = HashMap<Pair<TransferKind, String>, Int>()
    forEachIndexed { index, item ->
        if (item.phase != TransferPhase.Canceled) latest[item.kind to item.source] = index
    }
    return filterIndexed { index, item -> !item.phase.failed || latest[item.kind to item.source] == index }
}

data class GuestFile(val id: String, val name: String, val directory: Boolean, val size: Long, val modified: Long, val identity: String)
data class GuestFolder(
    val id: String = "", val parent: String = "", val name: String = "Downloads",
    val entries: List<GuestFile> = emptyList(), val loading: Boolean = false,
    val more: Boolean = false, val error: String? = null, val cursor: String = "",
)

/** Process-owned transfers. No worker or URI permission is owned by a composition. */
object FileTransfers {
    @JvmStatic private external fun nativeRun(request: String, input: Int, output: Int, job: String): String
    @JvmStatic private external fun nativeCancel(job: String)
    @JvmStatic private external fun nativeForget(job: String)

    private var records by mutableStateOf<List<TransferItem>>(emptyList())
    private val workspaceState get() = Workspaces.state.value
    private val workspace get() = workspaceState.active.ifEmpty { MAIN_WORKSPACE }
    private val workspaceCreated get() = workspaceState.workspaces.firstOrNull { it.id == workspace }?.createdUnix ?: 0L
    private val itemsState = derivedStateOf {
        val owner = workspace
        val created = workspaceCreated
        records.filter { it.workspace.ifEmpty { MAIN_WORKSPACE } == owner && it.workspaceCreated == created }
    }
    val items: List<TransferItem> get() = itemsState.value
    /** Copies queued or running now. */
    private val activeCountState = derivedStateOf { itemsState.value.count { it.phase.inProgress } }
    val activeCount: Int get() = activeCountState.value
    // The Files capsule and details share retry filtering. Cleanup still uses the full history.
    internal val hasItems by derivedStateOf { items.isNotEmpty() }
    internal val visibleItems by derivedStateOf { items.visibleAttempts() }
    val failedCount by derivedStateOf { visibleItems.count { it.phase.failed } }
    var folder by mutableStateOf(GuestFolder()); private set
    var importDirectory by mutableStateOf(""); private set
    var importLabel by mutableStateOf("Downloads"); private set
    var savingFiles by mutableStateOf(false); private set
    var selected by mutableStateOf<Set<String>>(emptySet()); private set
    var showHidden by mutableStateOf(false); private set
    var message by mutableStateOf<String?>(null); private set
    var dragInside by mutableStateOf(false); private set
    var filesRequested by mutableStateOf(false)
    // Android View coordinates, in the stable root's coordinate space.
    var dropBounds = android.graphics.RectF()
        set(value) { field = value; if (incomingDrag) dragInside = value.contains(dragX, dragY) }
    private var incomingDrag = false
    private var dragX = Float.NaN
    private var dragY = Float.NaN

    private lateinit var app: Context
    private var activity = WeakReference<PortalActivity>(null)
    private val main = Handler(Looper.getMainLooper())
    private val work = Executors.newSingleThreadExecutor()
    private val listings = Executors.newSingleThreadExecutor()
    private val journal = Executors.newSingleThreadExecutor()
    private val canceled = ConcurrentHashMap.newKeySet<String>()
    private val running = ConcurrentHashMap.newKeySet<String>()
    private val signals = ConcurrentHashMap<String, android.os.CancellationSignal>()
    private var initialized = false
    private var initializing = false
    private var listingGeneration = 0
    private var home = ""
    private var interruptedImports = emptySet<String>()
    private var cleaningImports = false
    private var pendingImportWorkspace: String? = null
    private var pendingSave = emptyList<GuestFile>()
    private var pick: (() -> Unit)? = null
    private var save: ((Intent) -> Unit)? = null
    private var tree: ((Intent) -> Unit)? = null
    private val busyState = derivedStateOf { records.any { it.phase.inProgress } }
    val busy: Boolean get() = busyState.value
    internal val blocksWorkspaceSwitch: Boolean
        get() = busy || shared.isNotEmpty() || pendingImportWorkspace != null || pendingSave.isNotEmpty()

    fun attach(host: PortalActivity) {
        app = host.applicationContext
        activity = WeakReference(host)
        val picker = host.registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
            val origin = pendingImportWorkspace
            pendingImportWorkspace = null
            if (result.resultCode == Activity.RESULT_OK && origin == workspace) {
                val data = result.data
                val uris = data?.clipData?.let { clip -> (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri } }
                    ?: listOfNotNull(data?.data)
                importUris(uris)
            }
        }
        val saver = host.registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
            val selection = pendingSave.also { pendingSave = emptyList() }
            if (result.resultCode == Activity.RESULT_OK) {
                result.data?.data?.let { uri -> selection.singleOrNull()?.let {
                    enqueueSave(it, uri, false, retainSavePermission(result.data)); closeSave()
                } }
            }
        }
        val directory = host.registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
            val selection = pendingSave.also { pendingSave = emptyList() }
            if (result.resultCode == Activity.RESULT_OK && selection.isNotEmpty()) {
                result.data?.data?.let { uri ->
                    val permission = retainSavePermission(result.data)
                    selection.forEach { enqueueSave(it, uri, true, permission) }; closeSave()
                }
            }
        }
        pick = { picker.launch(Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE); type = "*/*"
            putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }) }
        save = saver::launch
        tree = directory::launch
        if (!initialized) {
            initialized = true
            restore()
            // Remove temporary drag snapshots left by earlier preview builds.
            work.execute { File(app.cacheDir, "file-exports").deleteRecursively() }
        }
        host.overlayHost().setOnDragListener { _, event -> receiveDrag(event) }
    }

    internal fun resetWorkspaceBrowser() {
        dropShared()
        listingGeneration++
        initializing = false
        home = ""
        importDirectory = ""
        importLabel = "Downloads"
        folder = GuestFolder()
        showHidden = false
        message = null
        pendingImportWorkspace = null
        pendingSave = emptyList()
        closeSave()
    }

    // Shared before Portal knew the desktop's Downloads folder.
    private var shared by mutableStateOf(emptyList<Uri>())

    /**
     * Files from Android's share sheet, into Downloads. [host] opens the Files
     * card to show them. False when Portal has no activity to copy for.
     */
    fun importShared(host: PortalActivity?, uris: List<Uri>): Boolean {
        if (host == null && activity.get() == null) return false
        shared = shared + uris
        host?.let(SessionControls::requestFiles)
        open()
        importWaiting()
        return true
    }

    /** They cannot be copied: say so, as their app is likely in front, and end the wait for them. */
    private fun dropShared() {
        if (shared.isEmpty()) return
        shared = emptyList()
        TransferService.sync(app, busy)
        Toast.makeText(app, "Portal could not copy the shared files. Open the desktop and share them again.", Toast.LENGTH_LONG).show()
    }

    private fun importWaiting() {
        if (shared.isEmpty() || importDirectory.isEmpty()) return
        val uris = shared
        shared = emptyList()
        importUris(uris)
    }

    fun open() {
        cleanInterruptedImports()
        if (home.isNotEmpty()) {
            if (!folder.loading && folder.id.isNotEmpty()) browse(folder.id, keepSelection = true)
            return
        }
        if (initializing) return
        val owner = workspace
        val generation = listingGeneration
        message = null
        initializing = true
        listings.execute {
            val defaults = runCatching { run(JSONObject().put("action", "defaults"), owner) }
            main.post {
                if (generation != listingGeneration) return@post
                initializing = false
                defaults.onSuccess {
                    home = it.getString("home")
                    importDirectory = it.getString("downloads")
                    importLabel = it.optString("label", "Downloads")
                    importWaiting()
                    browse(importDirectory)
                }.onFailure {
                    message = it.message ?: "Could not open desktop files"
                    dropShared()
                }
            }
        }
    }

    fun browse(id: String, append: Boolean = false, keepSelection: Boolean = false) {
        if (id.isEmpty()) return
        val owner = workspace
        val generation = ++listingGeneration
        val previousFolder = folder
        val previous = if (append) previousFolder.entries else emptyList()
        folder = if (id == previousFolder.id) previousFolder.copy(loading = true, error = null)
            else GuestFolder(id = id, parent = previousFolder.id, name = "Opening…", loading = true)
        if (!append && !keepSelection) selected = emptySet()
        val hidden = showHidden
        listings.execute {
            val result = runCatching { run(JSONObject().put("action", "list").put("directory", id)
                .put("hidden", hidden).put("cursor", if (append) previousFolder.cursor else ""), owner) }
            main.post {
                if (generation != listingGeneration) return@post
                result.onSuccess { value ->
                    val entries = value.getJSONArray("entries")
                    val restart = value.getBoolean("restart")
                    val retained = if (restart) emptyList() else previous
                    folder = GuestFolder(value.getString("directory"), value.getString("parent"),
                        value.getString("name"), (retained + (0 until entries.length()).map {
                            entries.getJSONObject(it).let { entry -> GuestFile(entry.getString("id"),
                                entry.getString("name"), entry.getBoolean("directory"), entry.getLong("size"), entry.getLong("modified"), entry.getString("identity")) }
                        }).distinctBy { it.id }, more = value.getBoolean("more"), cursor = value.getString("cursor"))
                    if (keepSelection || restart) {
                        val old = previousFolder.entries.associateBy { it.id }
                        selected = selected.intersect(folder.entries.filter { it == old[it.id] }.map { it.id }.toSet())
                    }
                }.onFailure {
                    folder = if (previousFolder.id.isNotEmpty() && id != previousFolder.id) {
                        previousFolder.copy(loading = false, error = it.message ?: "Could not open folder")
                    } else {
                        folder.copy(loading = false, error = it.message ?: "Could not open folder")
                    }
                }
            }
        }
    }

    fun home() = browse(home)
    fun hidden() { showHidden = !showHidden; browse(folder.id) }
    fun toggle(entry: GuestFile) { selected = if (entry.id in selected) selected - entry.id else selected + entry.id }
    fun beginSave() {
        savingFiles = true
        dragInside = false
        message = null
        selected = emptySet()
        browse(importDirectory)
    }
    fun closeSave() { savingFiles = false; selected = emptySet() }
    fun back(): Boolean {
        if (savingFiles) { closeSave(); return true }
        if (selected.isNotEmpty()) { selected = emptySet(); return true }
        return false
    }
    fun chooseFiles() {
        if (importDirectory.isEmpty()) { open(); message = "Desktop files are still opening"; return }
        if (pendingImportWorkspace != null || pendingSave.isNotEmpty() || Workspaces.state.value.switching != null) return
        message = null
        pendingImportWorkspace = workspace
        runCatching { checkNotNull(pick).invoke() }.onFailure {
            pendingImportWorkspace = null
            message = "Android's file picker is unavailable"
        }
    }

    fun saveSelection() {
        val selection = folder.entries.filter { it.id in selected && !it.directory }
        if (selection.isEmpty()) return
        chooseSaveDestination(selection)
    }

    private fun chooseSaveDestination(selection: List<GuestFile>) {
        if (pendingSave.isNotEmpty() || pendingImportWorkspace != null || Workspaces.state.value.switching != null) return
        pendingSave = selection
        runCatching {
            if (selection.size == 1) checkNotNull(save).invoke(Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE); type = mime(selection[0].name)
                putExtra(Intent.EXTRA_TITLE, selection[0].name)
            }) else checkNotNull(tree).invoke(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE))
        }.onFailure { pendingSave = emptyList(); message = "Android's save dialog is unavailable" }
    }

    private fun receiveDrag(event: DragEvent): Boolean {
        return when (event.action) {
            DragEvent.ACTION_DRAG_STARTED -> {
                incomingDrag = false
                event.clipDescription != null
            }
            DragEvent.ACTION_DRAG_ENTERED, DragEvent.ACTION_DRAG_LOCATION -> {
                dragX = event.x; dragY = event.y
                if (!incomingDrag) {
                    incomingDrag = true
                    val host = activity.get() ?: return false
                    filesRequested = true
                    if (!ComposeOverlay.isShowing()) SessionControls.open(host, requireFocus = false)
                    open()
                }
                dragInside = dropBounds.contains(dragX, dragY)
                true
            }
            DragEvent.ACTION_DROP -> {
                dragInside = false
                if (!dropBounds.contains(event.x, event.y) || importDirectory.isEmpty()) return false
                val host = activity.get() ?: return false
                val clip = event.clipData ?: return false
                val uris = (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri }
                if (uris.isEmpty() || uris.any { it.scheme != "content" }) {
                    message = "Drop files here. Text, links and folders cannot be transferred."; return false
                }
                val permission = host.requestDragAndDropPermissions(event)
                importUris(uris, permission?.let { { it.release() } }); true
            }
            DragEvent.ACTION_DRAG_EXITED, DragEvent.ACTION_DRAG_ENDED -> {
                incomingDrag = false; dragInside = false; dragX = Float.NaN; dragY = Float.NaN; true
            }
            else -> true
        }
    }

    fun importUris(uris: List<Uri>, releasePermission: (() -> Unit)? = null, destination: String = importDirectory) {
        if (destination.isEmpty()) { releasePermission?.invoke(); message = "Open Files before choosing a transfer"; return }
        if (Workspaces.state.value.switching != null) { releasePermission?.invoke(); return }
        val owner = workspace
        val created = workspaceCreated
        val candidates = uris.distinct()
        if (candidates.isEmpty()) { releasePermission?.invoke(); return }
        val remaining = AtomicInteger(candidates.size)
        val batch = candidates.map { uri ->
            uri to TransferItem(name = uri.lastPathSegment?.substringAfterLast('/') ?: "File",
                kind = TransferKind.Import, source = uri.toString(), destination = destination,
                workspace = owner, workspaceCreated = created)
        }
        message = null
        records = records + batch.map { it.second }
        val durable = persist()
        TransferService.sync(app, true)
        batch.forEach { (uri, item) ->
            scheduleEnqueued(item, durable, completed = { if (remaining.decrementAndGet() == 0) releasePermission?.invoke() }) { current ->
                    require(uri.scheme == "content") { "Choose a file from Android's file picker" }
                    require(app.contentResolver.getType(uri) != DocumentsContract.Document.MIME_TYPE_DIR) {
                        "Folders cannot be transferred. Choose files or a ZIP archive."
                    }
                    var name = current.name
                    var size = -1L
                    app.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { cursor ->
                        if (cursor.moveToFirst()) {
                            val nameIndex = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                            val sizeIndex = cursor.getColumnIndex(OpenableColumns.SIZE)
                            if (nameIndex >= 0 && !cursor.isNull(nameIndex)) name = cursor.getString(nameIndex)
                            if (sizeIndex >= 0 && !cursor.isNull(sizeIndex)) size = cursor.getLong(sizeIndex)
                        }
                    }
                    update(current.id) { it.copy(name = name, total = size) }
                    val signal = android.os.CancellationSignal()
                    signals[current.id] = signal
                    if (current.id in canceled) signal.cancel()
                    val request = JSONObject().put("action", "import").put("directory", current.destination)
                        .put("name", name).put("size", size).put("job", current.id).put("defer_publish", true)
                    try {
                        app.contentResolver.openFileDescriptor(uri, "r", signal)?.use { input ->
                            check(current.id !in canceled) { "Transfer canceled" }
                            run(request, current.workspace, input = input.fd, job = current.id)
                            try { input.checkError() } catch (error: java.io.IOException) {
                                throw IllegalStateException("The source app could not finish sending this file. Choose it again.", error)
                            }
                        } ?: error("This document is unavailable. Choose it again.")
                        check(current.id !in canceled) { "Transfer canceled" }
                        run(request.put("action", "commit"), current.workspace, job = current.id).optString("name", name)
                    } catch (error: Exception) {
                        runCatching {
                            run(JSONObject().put("action", "cleanup").put("directory", current.destination)
                                .put("job", current.id), current.workspace)
                        }
                        throw error
                    }
            }
        }
    }

    private fun enqueueSave(file: GuestFile, destination: Uri, directory: Boolean, permission: String? = null) {
        val transfer = TransferItem(name = file.name, kind = TransferKind.Save, total = file.size,
            source = file.id, destination = (if (directory) "tree:" else "") + destination,
            output = if (directory) null else destination.toString(), permission = permission,
            workspace = workspace, workspaceCreated = workspaceCreated, expectedSaveSize = file.size,
            expectedModified = file.modified, expectedIdentity = file.identity)
        var started = false
        enqueue(transfer, completed = {
            // The picker made an empty document, unless the user chose to
            // replace a file they already had, which is still whole here.
            if (!started && !directory && documentSize(destination) == 0L) {
                runCatching { DocumentsContract.deleteDocument(app.contentResolver, destination) }
            }
        }) { item ->
            started = true
            var target: Uri? = null
            val replaced = if (directory) 0L else documentSize(destination) ?: 0L
            try {
                target = if (directory) {
                    val parent = DocumentsContract.buildDocumentUriUsingTree(destination, DocumentsContract.getTreeDocumentId(destination))
                    DocumentsContract.createDocument(app.contentResolver, parent, mime(file.name), file.name)
                        ?: error("This Android folder cannot create files")
                } else destination
                // Record the provider's exact new URI (including any collision
                // rename) before writing bytes. Recovery never guesses a name.
                val checkpoint = java.util.concurrent.FutureTask {
                    records = records.map { if (it.id == item.id) it.copy(output = target.toString()) else it }
                    persist()
                }
                main.post(checkpoint)
                checkpoint.get().get()
                val signal = android.os.CancellationSignal()
                signals[item.id] = signal
                if (item.id in canceled) signal.cancel()
                app.contentResolver.openFileDescriptor(target, "w", signal)?.use { output ->
                    check(item.id !in canceled) { "Transfer canceled" }
                    val request = JSONObject().put("action", "export").put("entry", file.id)
                        .put("size", item.expectedSaveSize).put("modified", item.expectedModified).put("identity", item.expectedIdentity)
                    run(request, item.workspace, output = output.fd, job = item.id)
                    output.checkError()
                } ?: error("This Android destination is unavailable")
                file.name
            } catch (error: Exception) {
                // Nothing was written yet to a file that still has its old size.
                target?.takeUnless { replaced > 0L && documentSize(it) == replaced }
                    ?.let { runCatching { DocumentsContract.deleteDocument(app.contentResolver, it) } }
                throw error
            }
        }
    }

    fun retry(item: TransferItem) {
        if (item.workspace.isEmpty()) {
            message = "Choose the files again. This transfer predates workspace tracking."
            return
        }
        if (item.workspace != workspace || item.workspaceCreated != workspaceCreated) return
        when (item.kind) {
            TransferKind.Import -> importUris(listOf(Uri.parse(item.source)), destination = item.destination)
            TransferKind.Save -> listings.execute {
                val version = runCatching {
                    run(JSONObject().put("action", "file_info").put("entry", item.source), item.workspace)
                        .also {
                            check(it.getLong("size") == item.expectedSaveSize &&
                                it.getLong("modified") == item.expectedModified &&
                                it.getString("identity") == item.expectedIdentity)
                        }
                }
                main.post {
                    if (item.workspace != workspace || item.workspaceCreated != workspaceCreated ||
                        Workspaces.state.value.switching != null
                    ) return@post
                    version.onSuccess { chooseSaveDestination(listOf(GuestFile(item.source, item.name, false,
                        it.getLong("size"), it.getLong("modified"), it.getString("identity")))) }
                        .onFailure { message = "Could not open this desktop file again. Choose it again in Save files." }
                }
            }
        }
    }

    /**
     * Forget a copy that failed or was cut off, with its earlier attempts, so
     * one that can never succeed stops asking for attention. A cut-off import
     * still waiting for its partial file to be cleaned up keeps its record,
     * marked canceled, until that is done.
     */
    fun dismiss(item: TransferItem) {
        val same = { other: TransferItem ->
            other.workspace == item.workspace && other.workspaceCreated == item.workspaceCreated && other.kind == item.kind &&
                other.source == item.source && other.phase.failed
        }
        records = records.mapNotNull { when {
            !same(it) -> it
            it.id in interruptedImports -> it.copy(phase = TransferPhase.Canceled, error = null)
            else -> null
        } }
        persist()
    }

    fun cancel(item: TransferItem) {
        if (records.none { it.id == item.id && it.phase.inProgress }) return
        canceled.add(item.id)
        signals[item.id]?.cancel()
        if (item.id in running) nativeCancel(item.id)
        // A queued save can already own an Android document from the picker.
        // Keep its cleanup recoverable until the worker finishes.
        records = records.map { if (it.id == item.id) it.copy(phase = TransferPhase.Canceling, error = null) else it }
        persist()
        TransferService.sync(app, busy)
    }
    internal fun cancelAll() = records.filter { it.phase.inProgress }.forEach(::cancel)

    private fun enqueue(item: TransferItem, completed: () -> Unit = {}, operation: (TransferItem) -> String) {
        message = null
        records = records + item
        val durable = persist()
        TransferService.sync(app, true)
        scheduleEnqueued(item, durable, completed, operation)
    }

    private fun scheduleEnqueued(
        item: TransferItem,
        durable: java.util.concurrent.Future<*>,
        completed: () -> Unit = {},
        operation: (TransferItem) -> String,
    ) {
        work.execute {
            try { durable.get() } catch (error: Exception) {
                runCatching(completed); finish(item, null, IllegalStateException("Could not record this transfer. Free some storage and try again.", error)); return@execute
            }
            if (item.id in canceled) { runCatching(completed); finish(item, null, null); return@execute }
            running.add(item.id)
            update(item.id) { if (item.id in canceled) it else it.copy(phase = TransferPhase.Running) }
            var name: String? = null
            var failure: Exception? = null
            try {
                check(item.id !in canceled) { "Transfer canceled" }
                name = operation(item)
            } catch (error: Exception) { failure = error }
            finally { signals.remove(item.id); runCatching(completed) }
            // A cancel may arrive immediately after the helper atomically
            // commits. A successful operation still reports the completed file.
            finish(item, name, failure)
        }
    }

    private fun finish(item: TransferItem, name: String?, failure: Exception?) {
        running.remove(item.id)
        nativeForget(item.id)
        main.post {
            val phase = when {
                name != null -> TransferPhase.Done
                item.id in canceled -> TransferPhase.Canceled
                else -> TransferPhase.Failed
            }
            records = records.map { if (it.id == item.id) it.copy(name = name ?: it.name, phase = phase, error = when (failure) {
                is SecurityException -> "Android no longer allows access to this file. Choose it again."
                is java.io.FileNotFoundException -> "This file is unavailable. Choose it again."
                else -> failure?.message
            }) else it }
            canceled.remove(item.id)
            val durable = persist()
            item.permission?.let { permission -> work.execute {
                runCatching { durable.get() }.onSuccess { main.post { releaseSavePermission(permission) } }
            } }
            TransferService.sync(app, busy)
            if (item.workspace == workspace && item.kind == TransferKind.Import &&
                phase == TransferPhase.Done && folder.id == item.destination &&
                (ComposeOverlay.activePanel == "files" || savingFiles)
            ) browse(folder.id, keepSelection = true)
        }
    }

    private fun update(id: String, transform: (TransferItem) -> TransferItem) {
        main.post { records = records.map { if (it.id == id) transform(it) else it } }
    }
    @JvmStatic fun onNativeProgress(id: String, bytes: Long, total: Long) {
        if (id in canceled) nativeCancel(id)
        update(id) { it.copy(bytes = bytes, total = total) }
    }
    private fun run(request: JSONObject, owner: String, input: Int = -1, output: Int = -1, job: String = UUID.randomUUID().toString()): JSONObject {
        val result = JSONObject(nativeRun(request.put("workspace", owner).toString(), input, output, job))
        check(result.optBoolean("ok")) { result.optString("error", "File transfer failed") }
        return result
    }

    private fun persist(): java.util.concurrent.Future<*> {
        val state = JSONArray()
        val retained = records.filter { it.phase.inProgress }.map { it.id }.toSet() +
            interruptedImports + records.takeLast(200).map { it.id }
        records.filter { it.id in retained }.forEach { item -> state.put(JSONObject().put("id", item.id).put("name", item.name)
            .put("kind", item.kind.name).put("phase", item.phase.name).put("source", item.source)
            .put("destination", item.destination).put("total", item.total)
            .put("output", item.output).put("permission", item.permission).put("cleaned", item.cleaned)
            .put("workspace", item.workspace).put("workspaceCreated", item.workspaceCreated)
            .put("expectedModified", item.expectedModified).put("expectedIdentity", item.expectedIdentity)
            .put("expectedSaveSize", item.expectedSaveSize).put("importCleanupPending", item.id in interruptedImports)) }
        val bytes = state.toString().toByteArray()
        return journal.submit {
            val atomic = AtomicFile(File(app.filesDir, "file-transfers.json"))
            var output: java.io.FileOutputStream? = null
            try { output = atomic.startWrite(); output.write(bytes); atomic.finishWrite(output) }
            catch (error: Exception) { output?.let(atomic::failWrite); throw error }
        }
    }

    private fun restore() {
        journal.execute {
            val restored = runCatching {
                val file = File(app.filesDir, "file-transfers.json")
                if (!file.isFile) return@execute
                val state = JSONArray(String(AtomicFile(file).readFully()))
                val pendingImports = mutableSetOf<String>()
                // Before workspaces existed, all journal records belonged to Main.
                // If a registry already exists, an untagged path has no reliable owner.
                val legacyOwner = if (File(app.filesDir, "workspaces/registry.json").exists()) "" else MAIN_WORKSPACE
                val parsed = (0 until state.length()).mapNotNull { index ->
                    runCatching {
                        val value = state.getJSONObject(index)
                        if (value.getString("kind") == "Prepare") return@mapNotNull null
                        val id = value.getString("id")
                        val kind = TransferKind.valueOf(value.getString("kind"))
                        var phase = TransferPhase.valueOf(value.getString("phase"))
                        val wasActive = phase.inProgress
                        val owner = value.optString("workspace", legacyOwner)
                        if (kind == TransferKind.Import && owner.isNotEmpty() &&
                            (wasActive || value.optBoolean("importCleanupPending", phase == TransferPhase.Interrupted))) {
                            pendingImports.add(id)
                        }
                        if (wasActive) phase = TransferPhase.Interrupted
                        TransferItem(id, value.getString("name"), kind,
                            phase, total = value.optLong("total", -1), source = value.getString("source"),
                            destination = value.getString("destination"),
                            output = value.optString("output").takeUnless { it.isEmpty() || it == "null" },
                            permission = value.optString("permission").takeUnless { it.isEmpty() || it == "null" },
                            cleaned = value.optBoolean("cleaned"), workspace = owner,
                            workspaceCreated = value.optLong("workspaceCreated"),
                            expectedModified = if (value.has("expectedModified")) value.getLong("expectedModified") else null,
                            expectedIdentity = value.optString("expectedIdentity").takeIf { it.isNotEmpty() },
                            expectedSaveSize = value.optLong("expectedSaveSize", -1).takeIf { it >= 0 })
                    }.getOrNull()
                }
                parsed to pendingImports.toSet()
            }.getOrNull() ?: return@execute

            main.post {
                val (parsed, pendingImports) = restored
                records = if (records.isEmpty()) parsed else parsed + records
                interruptedImports = interruptedImports + pendingImports
                cleanInterruptedImports()
                val interruptedSaves = parsed.filter { it.phase == TransferPhase.Interrupted && it.kind == TransferKind.Save && !it.cleaned }
                val permissions = parsed.mapNotNull { it.permission }.toSet()
                if (interruptedSaves.isEmpty() && permissions.isEmpty()) return@post
                work.execute {
                    // The bytes can all land before Done reaches the journal. Keep a
                    // whole file and remove only a verified partial one.
                    val handled = interruptedSaves.map { it.id }.toSet()
                    val completed = interruptedSaves.filter { item ->
                        val output = (item.output ?: item.destination.takeUnless { it.startsWith("tree:") })
                            ?.let(Uri::parse) ?: return@filter false
                        val size = documentSize(output)
                        val whole = item.total >= 0 && size == item.total
                        val expected = item.expectedSaveSize
                        if (size != null && expected != null && size < expected) {
                            runCatching { DocumentsContract.deleteDocument(app.contentResolver, output) }
                        }
                        whole
                    }.map { it.id }.toSet()
                    main.post {
                        if (handled.isNotEmpty()) {
                            records = records.map {
                                if (it.id !in handled) it
                                else it.copy(cleaned = true, phase = if (it.id in completed) TransferPhase.Done else it.phase)
                            }
                            persist()
                        }
                        permissions.forEach(::releaseSavePermission)
                    }
                }
            }
        }
    }

    /** The Activity can restore the journal before native startup or guest assets are ready. */
    internal fun cleanInterruptedImports() {
        if (!ComposeOverlay.desktopIsReady() || cleaningImports || interruptedImports.isEmpty()) return
        val owner = workspace
        val pending = items.filter { it.id in interruptedImports }
        if (pending.isEmpty()) return
        cleaningImports = true
        work.execute {
            val cleaned = pending.filter { item ->
                runCatching {
                    run(JSONObject().put("action", "cleanup").put("directory", item.destination)
                        .put("job", item.id), item.workspace)
                }.isSuccess
            }
            main.post {
                cleaningImports = false
                if (cleaned.isNotEmpty()) {
                    interruptedImports = interruptedImports - cleaned.map { it.id }.toSet()
                    persist()
                }
                if (owner != workspace) cleanInterruptedImports()
            }
        }
    }

    private fun documentSize(uri: Uri): Long? = runCatching {
        app.contentResolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use { cursor ->
            val index = cursor.getColumnIndex(OpenableColumns.SIZE)
            if (cursor.moveToFirst() && index >= 0 && !cursor.isNull(index)) cursor.getLong(index) else null
        }
    }.getOrNull()?.takeIf { it >= 0 }

    private fun retainSavePermission(result: Intent?): String? {
        val uri = result?.data ?: return null
        if (result.flags and Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION == 0) return null
        val modes = result.flags and (Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        return runCatching {
            app.contentResolver.takePersistableUriPermission(uri, modes)
            uri.toString()
        }.getOrNull()
    }

    private fun releaseSavePermission(permission: String) {
        if (records.any { it.permission == permission && it.phase.inProgress }) return
        runCatching {
            val uri = Uri.parse(permission)
            val grant = app.contentResolver.persistedUriPermissions.firstOrNull { it.uri == uri } ?: return@runCatching
            val modes = (if (grant.isReadPermission) Intent.FLAG_GRANT_READ_URI_PERMISSION else 0) or
                (if (grant.isWritePermission) Intent.FLAG_GRANT_WRITE_URI_PERMISSION else 0)
            app.contentResolver.releasePersistableUriPermission(uri, modes)
        }
    }

    internal fun mime(name: String) = MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase()) ?: "application/octet-stream"
}
