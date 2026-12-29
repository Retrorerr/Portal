package app.polarbear

import android.content.Context
import android.content.Intent
import android.content.pm.ShortcutInfo
import android.content.pm.ShortcutManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.drawable.Icon
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.util.LruCache
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import java.io.IOException
import java.security.MessageDigest
import java.util.concurrent.Executors
import kotlin.math.roundToInt
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject

/**
 * The Linux apps of each workspace, as its desktop last listed them
 * (assets/portal-app-catalog.py). Kept in files, so that an icon on the home
 * screen works while Linux is not running.
 */
internal object LinuxApps {
    private const val TAG = "LinuxApps"
    const val SCHEME = "portal-app"
    const val EXTRA_NAME = "app.polarbear.APP_NAME"
    /** An adaptive icon's full size, and the part no launcher crops, at the sharpest density. */
    private const val HOME_ICON = 432
    private const val HOME_ICON_SAFE = 264
    private const val LIGHT = 0xFFF5F2EC.toInt()
    private const val DARK = 0xFF24211D.toInt()

    data class App(
        val workspace: String,
        val id: String,
        val name: String,
        val about: String = "",
        /** Changes with the icon. */
        val icon: String = "",
        val types: List<String> = emptyList(),
    ) {
        val address: Uri get() = Uri.Builder().scheme(SCHEME).authority(workspace).appendPath(id).build()
        val shortcut: String get() = "linux-app/$workspace/$id"
    }

    data class Catalog(
        val workspace: String,
        val apps: List<App> = emptyList(),
        /** Type of file or address -> the app this workspace opens it with. */
        val defaults: Map<String, String> = emptyMap(),
    )

    /** The open workspace's, or an empty one until its desktop has run once. */
    var catalog by mutableStateOf(Catalog(""))
        private set
    /** Counts up as icons arrive, for what draws them. */
    var iconRevision by mutableIntStateOf(0)
        private set
    /** Shortcuts on the home screen, by [App.shortcut]. */
    var pinned by mutableStateOf<Set<String>>(emptySet())
        private set

    private val main = Handler(Looper.getMainLooper())
    private val io = Executors.newSingleThreadExecutor { Thread(it, "linux-apps").apply { isDaemon = true } }
    private val icons = LruCache<String, Bitmap>(64)

    fun find(id: String): App? = catalog.apps.firstOrNull { it.id == id }

    /** Whether the app has an icon on the home screen, and so a card of its own. Asks Android. */
    fun onHomeScreen(context: Context, app: App): Boolean = app.shortcut in (pinnedNow(context) ?: pinned)

    /** Also for a desktop's launcher whose default browser has an icon, see portal-open-apps.py. */
    fun opensInCard(context: Context, app: App, catalog: Catalog): Boolean {
        if (onHomeScreen(context, app)) return true
        if (catalog.defaults["x-scheme-handler/https"] != app.id) return false
        val browser = catalog.apps.firstOrNull { it.id == catalog.defaults["text/html"] } ?: return false
        return onHomeScreen(context, browser)
    }

    /** Null while Android does not say, as before the first unlock. */
    private fun pinnedNow(context: Context): Set<String>? = runCatching {
        context.getSystemService(ShortcutManager::class.java)?.pinnedShortcuts.orEmpty()
            .filter { it.isEnabled }.mapTo(HashSet()) { it.id }
    }.getOrNull()

    /** The app an [AppWindowActivity] was started for. */
    fun from(context: Context, intent: Intent): App? {
        val address = intent.data?.takeIf { it.scheme == SCHEME } ?: return null
        val workspace = address.authority ?: return null
        val id = address.lastPathSegment ?: return null
        val known = catalog.takeIf { it.workspace == workspace } ?: read(context, workspace)
        return known?.apps?.firstOrNull { it.id == id }
            ?: App(workspace, id, intent.getStringExtra(EXTRA_NAME) ?: id)
    }

    private var context: Context? = null

    /** Portal started. */
    fun attach(context: Context) {
        val app = context.applicationContext
        this.context = app
        io.execute {
            active(app)?.let { known ->
                OpenWithLinux.catalogChanged(app, known)
                main.post { if (catalog.workspace.isEmpty()) catalog = known }
            }
            forgetRemoved(app)
        }
        refreshPinned(app)
    }

    /**
     * The list of the workspace Portal opens next, also before Portal runs, or
     * null until its desktop has run once. Reads files.
     */
    fun active(context: Context): Catalog? {
        catalog.takeIf { it.workspace.isNotEmpty() }?.let { open -> return open.takeIf { it.apps.isNotEmpty() } }
        // There is no registry until something is not as it was installed.
        return read(context, registry(context) { it.getString("active") } ?: MAIN_WORKSPACE)
    }

    private fun <T> registry(context: Context, read: (JSONObject) -> T): T? = try {
        read(JSONObject(File(context.filesDir, "workspaces/registry.json").readText()))
    } catch (_: IOException) {
        null
    } catch (_: JSONException) {
        null
    }

    /** Deletes the lists of workspaces that are gone. */
    private fun forgetRemoved(context: Context) {
        val there = registry(context) { registry ->
            val all = registry.getJSONArray("workspaces")
            List(all.length()) { all.getJSONObject(it).getString("id") }
        } ?: return
        File(context.filesDir, "linux-apps").listFiles()?.filter { it.name !in there }?.forEach(File::deleteRecursively)
    }

    /** Reads the open workspace's list. Main thread. */
    fun open(workspace: String) {
        val app = context ?: return
        if (workspace.isEmpty()) return
        if (catalog.workspace != workspace) io.execute {
            // Android keeps what it was offered until there is a list to go by.
            // Without that, opening a new workspace would cost Portal its role as browser.
            val read = read(app, workspace)?.also { OpenWithLinux.catalogChanged(app, it) } ?: Catalog(workspace)
            main.post { if (catalog.workspace != workspace) catalog = read }
        }
    }

    /** The desktop's list, new or changed. On the connection's thread. */
    fun received(context: Context, message: JSONObject) {
        val workspace = Workspaces.state.value.active.ifEmpty { return }
        val directory = directory(context, workspace).apply { mkdirs() }
        try {
            File(directory, "catalog.new").apply { writeText(message.toString()) }
                .renameTo(File(directory, "catalog.json"))
        } catch (error: IOException) {
            Log.w(TAG, "could not keep the list of apps", error)
        }
        val listed = parse(workspace, message)
        main.post { catalog = listed }
        val missing = listed.apps.filter { it.icon.isNotEmpty() && !iconFile(context, it).exists() }
        if (missing.isNotEmpty()) {
            DesktopBridge.send(JSONObject().put("type", "linux-app-icons").put("apps", JSONArray(missing.map(App::id))))
        }
        val names = listed.apps.mapTo(HashSet()) { iconFile(context, it).name }
        directory.listFiles { file -> file.extension == "png" && file.name !in names }?.forEach(File::delete)
        OpenWithLinux.catalogChanged(context, listed)
    }

    fun iconReceived(context: Context, message: JSONObject, picture: ByteArray) {
        val workspace = Workspaces.state.value.active.ifEmpty { return }
        val app = App(workspace, message.optString("id"), "", icon = message.optString("icon"))
        val file = iconFile(context, app)
        try {
            File(file.path + ".new").apply { writeBytes(picture) }.renameTo(file)
        } catch (error: IOException) {
            Log.w(TAG, "could not keep an icon", error)
        }
        main.post { iconRevision++ }
    }

    fun iconInMemory(context: Context, app: App): Bitmap? = icons.get(iconFile(context, app).path)

    /** [then] runs on the main thread, at once if the icon is in memory. */
    fun icon(context: Context, app: App, then: (Bitmap?) -> Unit) {
        val file = iconFile(context, app)
        icons.get(file.path)?.let { return then(it) }
        io.execute {
            val icon = BitmapFactory.decodeFile(file.path)
            if (icon != null) icons.put(file.path, icon)
            main.post { then(icon) }
        }
    }

    /**
     * The icon as a home screen draws one: on a ground of its own, because a
     * Linux icon can have any outline and leave the rest transparent.
     */
    fun homeIcon(icon: Bitmap): Bitmap {
        val whole = Bitmap.createBitmap(HOME_ICON, HOME_ICON, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(whole)
        canvas.drawColor(if (isLight(icon)) DARK else LIGHT)
        val scale = HOME_ICON_SAFE / maxOf(icon.width, icon.height).toFloat()
        val width = (icon.width * scale).roundToInt()
        val height = (icon.height * scale).roundToInt()
        val left = (HOME_ICON - width) / 2
        val top = (HOME_ICON - height) / 2
        canvas.drawBitmap(icon, null, Rect(left, top, left + width, top + height), Paint(Paint.FILTER_BITMAP_FLAG or Paint.ANTI_ALIAS_FLAG))
        return whole
    }

    /** Whether it would be lost on a light ground. */
    private fun isLight(icon: Bitmap): Boolean {
        val small = Bitmap.createScaledBitmap(icon, 16, 16, true)
        var weight = 0L
        var light = 0L
        for (y in 0 until 16) for (x in 0 until 16) {
            val pixel = small.getPixel(x, y)
            val alpha = pixel ushr 24
            val value = ((pixel shr 16 and 255) * 299 + (pixel shr 8 and 255) * 587 + (pixel and 255) * 114) / 1000
            weight += alpha
            light += alpha.toLong() * value
        }
        return weight > 0 && light / weight > 214
    }

    /** Asks Android to put the app on the home screen. False when the launcher takes none. */
    fun pin(context: Context, app: App, done: (Boolean) -> Unit) {
        val shortcuts = context.getSystemService(ShortcutManager::class.java)
        if (shortcuts?.isRequestPinShortcutSupported != true) return done(false)
        icon(context, app) { icon ->
            val shortcut = ShortcutInfo.Builder(context, app.shortcut)
                .setShortLabel(app.name)
                .setLongLabel(app.name)
                .setIntent(AppWindowActivity.intent(context, app))
                .setIcon(
                    if (icon != null) Icon.createWithAdaptiveBitmap(homeIcon(icon))
                    else Icon.createWithResource(context, context.applicationInfo.icon),
                )
                .build()
            val asked = runCatching { shortcuts.requestPinShortcut(shortcut, null) }.onFailure { Log.w(TAG, "the launcher refused a shortcut", it) }.getOrDefault(false)
            done(asked)
        }
    }

    fun refreshPinned(context: Context) = io.execute {
        val now = pinnedNow(context).orEmpty()
        main.post { pinned = now }
    }

    private fun directory(context: Context, workspace: String) = File(context.filesDir, "linux-apps/$workspace")

    private fun iconFile(context: Context, app: App): File {
        val name = MessageDigest.getInstance("SHA-256").digest("${app.id}\n${app.icon}".toByteArray())
            .take(16).joinToString("") { "%02x".format(it) }
        return File(directory(context, app.workspace), "$name.png")
    }

    /** The list the workspace's desktop sent last, or null. */
    private fun read(context: Context, workspace: String): Catalog? = try {
        parse(workspace, JSONObject(File(directory(context, workspace), "catalog.json").readText()))
    } catch (_: IOException) {
        null
    } catch (error: JSONException) {
        Log.w(TAG, "unreadable list of apps", error)
        null
    }

    private fun parse(workspace: String, message: JSONObject): Catalog {
        val listed = message.optJSONArray("apps") ?: JSONArray()
        val apps = List(listed.length()) { listed.getJSONObject(it) }.map { entry ->
            val types = entry.optJSONArray("types") ?: JSONArray()
            App(
                workspace, entry.getString("id"), entry.getString("name"), entry.optString("about"),
                entry.optString("icon"), List(types.length(), types::getString),
            )
        }
        val defaults = message.optJSONObject("defaults") ?: JSONObject()
        return Catalog(workspace, apps, defaults.keys().asSequence().associateWith(defaults::getString))
    }
}
