package app.polarbear

import android.app.Activity
import android.app.role.RoleManager
import android.content.ClipData
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.util.Log
import android.webkit.MimeTypeMap
import android.widget.Toast
import java.io.IOException
import java.util.concurrent.atomic.AtomicInteger
import org.json.JSONObject

/**
 * Links, files and mail addresses from other Android apps, opened by the Linux
 * app the workspace opens them with: in that app's own card if it is on the home
 * screen, and in Portal's desktop otherwise. Android offers
 * Portal for a kind of thing only while such an app is installed.
 */
internal object OpenWithLinux {
    private const val TAG = "OpenWithLinux"
    private const val CHUNK = 1 shl 20
    private const val START_PATIENCE_MS = 180_000L
    /** Room a file has to leave, for Android and for Linux itself. */
    private const val KEEP_FREE = 512L shl 20

    /** The app for a link's scheme, or for a file's type. */
    fun appFor(catalog: LinuxApps.Catalog, scheme: String?, type: String?): LinuxApps.App? {
        val id = if (scheme == "content") {
            val kind = type?.substringBefore(';')?.trim()?.lowercase().orEmpty()
            catalog.defaults[kind]
                // Linux has the plain types under the names they are all a kind of.
                ?: catalog.defaults["text/plain"].takeIf { kind.startsWith("text/") }
                ?: catalog.apps.firstOrNull { kind in it.types }?.id
        } else catalog.defaults["x-scheme-handler/$scheme"]
        return catalog.apps.firstOrNull { it.id == id }
    }

    /** Offers to Android what the open workspace can do. Any thread. */
    fun catalogChanged(context: Context, catalog: LinuxApps.Catalog) {
        enable(context, OpenLinkActivity::class.java, catalog.defaults.containsKey("x-scheme-handler/https"))
        enable(context, OpenMailActivity::class.java, catalog.defaults.containsKey("x-scheme-handler/mailto"))
        enable(context, OpenFileActivity::class.java, catalog.defaults.keys.any { !it.startsWith("x-scheme-handler/") })
    }

    private fun enable(context: Context, activity: Class<*>, on: Boolean) {
        val wanted = if (on) PackageManager.COMPONENT_ENABLED_STATE_ENABLED else PackageManager.COMPONENT_ENABLED_STATE_DISABLED
        val component = ComponentName(context, activity)
        runCatching {
            val packages = context.packageManager
            if (packages.getComponentEnabledSetting(component) != wanted) {
                packages.setComponentEnabledSetting(component, wanted, PackageManager.DONT_KILL_APP)
            }
        }.onFailure { Log.w(TAG, "could not change what Portal opens", it) }
    }

    fun isBrowser(context: Context): Boolean = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
        context.getSystemService(RoleManager::class.java)?.isRoleHeld(RoleManager.ROLE_BROWSER) == true

    /** Android's own question whether Portal is to open links. */
    fun askToBeBrowser(activity: Activity) {
        val role = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            activity.getSystemService(RoleManager::class.java)?.takeIf { it.isRoleAvailable(RoleManager.ROLE_BROWSER) }
                ?.createRequestRoleIntent(RoleManager.ROLE_BROWSER)
        } else null
        val settings = Intent(android.provider.Settings.ACTION_MANAGE_DEFAULT_APPS_SETTINGS)
        try {
            // Android ends its question at once unless it was asked for a result.
            if (role != null) activity.startActivityForResult(role, 0) else activity.startActivity(settings)
        } catch (error: RuntimeException) {
            Log.w(TAG, "Android has no page for default apps", error)
        }
    }

    /**
     * Copies files into Linux, where the app can also save them, and gives the
     * addresses it is to open. Waits for a desktop that is starting. Not on the
     * main thread.
     */
    fun bring(context: Context, addresses: List<String>): List<String> = addresses.mapNotNull { address ->
        if (address.startsWith("content:")) bringFile(context, Uri.parse(address)) else address
    }

    private val lastFile = AtomicInteger()

    private fun bringFile(context: Context, uri: Uri): String? {
        val until = System.currentTimeMillis() + START_PATIENCE_MS
        while (!DesktopBridge.connected) {
            if (System.currentTimeMillis() > until) return null
            Thread.sleep(200)
        }
        val id = lastFile.incrementAndGet()
        return try {
            send(piece(id).put("name", nameOf(context, uri)))
            val input = context.contentResolver.openInputStream(uri) ?: throw IOException("nothing to read")
            input.use {
                val buffer = ByteArray(CHUNK)
                while (true) {
                    val read = it.read(buffer)
                    if (read < 0) break
                    if (context.filesDir.usableSpace < KEEP_FREE) throw StorageFull()
                    send(piece(id), buffer.copyOf(read))
                }
            }
            "portal-file:$id"
        } catch (error: Exception) {
            // The file is another app's to give, which can fail in any way there is.
            Log.w(TAG, "could not bring a file", error)
            DesktopBridge.send(piece(id).put("broken", true))
            if (error is StorageFull) say(context, "There is not enough storage left to open this file.") else couldNotOpen(context)
            null
        }
    }

    private class StorageFull : IOException("storage is full")

    private fun piece(id: Int) = JSONObject().put("type", "open-file").put("id", id)

    private fun send(piece: JSONObject, data: ByteArray = ByteArray(0)) {
        if (!DesktopBridge.sendAndWait(piece, data)) throw IOException("the desktop has gone")
    }

    /** Any thread. */
    fun couldNotOpen(context: Context) = say(context, "The file could not be opened.")

    private fun say(context: Context, text: String) {
        Handler(Looper.getMainLooper()).post { Toast.makeText(context.applicationContext, text, Toast.LENGTH_LONG).show() }
    }

    private fun nameOf(context: Context, uri: Uri): String {
        val named = runCatching {
            context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst()) it.getString(0) else null
            }
        }.getOrNull()
        val name = (named ?: uri.lastPathSegment ?: "File").substringAfterLast('/').ifBlank { "File" }
        if ('.' in name) return name
        val kind = MimeTypeMap.getSingleton().getExtensionFromMimeType(context.contentResolver.getType(uri))
        return if (kind == null) name else "$name.$kind"
    }
}

/** Passes on what another app opens with Portal. */
abstract class OpenWithLinuxActivity : Activity() {
    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val address = intent.data
        if (address != null) open(address)
        finish()
    }

    private fun open(address: Uri) {
        val scheme = address.scheme?.lowercase()
        if (scheme == LinuxApps.SCHEME && applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0) {
            // For tests from a computer, which can only start what is exported.
            LinuxApps.from(this, intent)?.let { AppWindows.open(this, it) }
            return
        }
        val type = if (scheme == "content") intent.type ?: runCatching { contentResolver.getType(address) }.getOrNull() else null
        val catalog = LinuxApps.active(this)
        val app = catalog?.let { OpenWithLinux.appFor(it, scheme, type) }
        if (app == null) {
            val reason = if (catalog == null) "Open Portal once first, so that it knows this workspace’s apps."
            else "No Linux app in this workspace opens this."
            Toast.makeText(applicationContext, reason, Toast.LENGTH_LONG).show()
            return
        }
        val inCard = LinuxApps.opensInCard(this, app, catalog)
        val card = if (inCard) AppWindowActivity.intent(this, app, listOf(address.toString())) else PortalActivity.openIntent(this)
        if (scheme == "content") {
            card.clipData = ClipData.newRawUri(null, address)
            card.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        try {
            startActivity(if (inCard) card else HomeApp.wayIn(this, card))
            if (!inCard) AppWindows.openInDesktop(this, app, address.toString())
        } catch (_: SecurityException) {
            Toast.makeText(applicationContext, "The other app did not let Portal read this.", Toast.LENGTH_SHORT).show()
        }
    }
}

class OpenLinkActivity : OpenWithLinuxActivity()

class OpenMailActivity : OpenWithLinuxActivity()

class OpenFileActivity : OpenWithLinuxActivity()
