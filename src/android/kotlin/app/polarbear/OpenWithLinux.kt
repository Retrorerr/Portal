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
import android.provider.OpenableColumns
import android.util.Log
import android.webkit.MimeTypeMap
import android.widget.Toast
import java.io.IOException
import org.json.JSONObject

/**
 * Links, files and mail addresses from other Android apps, opened by the Linux
 * app the workspace opens them with, in that app's own card. Android offers
 * Portal for a kind of thing only while such an app is installed.
 */
internal object OpenWithLinux {
    private const val TAG = "OpenWithLinux"
    private const val CHUNK = 1 shl 20
    private const val START_PATIENCE_MS = 180_000L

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
        if (!address.startsWith("content:")) return@mapNotNull address
        try {
            bringFile(context, Uri.parse(address))
        } catch (error: IOException) {
            Log.w(TAG, "could not read a file", error)
            null
        } catch (error: SecurityException) {
            Log.w(TAG, "may not read a file", error)
            null
        }
    }

    private var lastFile = 0

    @Synchronized
    private fun bringFile(context: Context, uri: Uri): String? {
        val until = System.currentTimeMillis() + START_PATIENCE_MS
        while (!DesktopBridge.connected) {
            if (System.currentTimeMillis() > until) return null
            Thread.sleep(200)
        }
        val id = ++lastFile
        val name = nameOf(context, uri)
        context.contentResolver.openInputStream(uri)?.use { input ->
            val buffer = ByteArray(CHUNK)
            while (true) {
                val read = input.read(buffer)
                if (read < 0) break
                DesktopBridge.sendAndWait(piece(id, name), buffer.copyOf(read))
            }
        } ?: return null
        return "portal-file:$id"
    }

    private fun piece(id: Int, name: String) = JSONObject().put("type", "open-file").put("id", id).put("name", name)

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
        val type = if (scheme == "content") intent.type ?: contentResolver.getType(address) else null
        val app = LinuxApps.active(this)?.let { OpenWithLinux.appFor(it, scheme, type) }
        if (app == null) {
            Toast.makeText(applicationContext, "No Linux app in this workspace opens this.", Toast.LENGTH_LONG).show()
            return
        }
        val card = AppWindowActivity.intent(this, app, listOf(address.toString()))
        if (scheme == "content") {
            card.clipData = ClipData.newRawUri(null, address)
            card.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        try {
            startActivity(card)
        } catch (_: SecurityException) {
            Toast.makeText(applicationContext, "The other app did not let Portal read this.", Toast.LENGTH_SHORT).show()
        }
    }
}

class OpenLinkActivity : OpenWithLinuxActivity()

class OpenMailActivity : OpenWithLinuxActivity()

class OpenFileActivity : OpenWithLinuxActivity()
