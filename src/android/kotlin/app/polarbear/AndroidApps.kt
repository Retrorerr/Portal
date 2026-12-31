package app.polarbear

import android.content.ActivityNotFoundException
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.LauncherApps
import android.graphics.Bitmap
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.UserHandle
import android.provider.Settings
import android.util.Log
import android.widget.Toast
import androidx.core.graphics.drawable.toBitmap
import java.io.ByteArrayOutputStream
import java.text.Collator
import java.util.concurrent.Executors
import org.json.JSONArray
import org.json.JSONObject

/** An app of Android's, as its launcher lists it. */
internal class AndroidApp(val component: ComponentName, val name: String, val updated: Long, val category: String, val icon: Bitmap) {
    val id: String get() = component.flattenToString()

    fun open(context: Context) {
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER).setComponent(component)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED)
        try {
            context.startActivity(intent)
        } catch (error: ActivityNotFoundException) {
            couldNotOpen(context, error)
        } catch (error: SecurityException) {
            couldNotOpen(context, error)
        }
    }

    /** Android asks the user first. An app that came with the device is only turned off, on its own page. */
    fun uninstall(context: Context) {
        val own = runCatching {
            context.packageManager.getApplicationInfo(component.packageName, 0).flags and ApplicationInfo.FLAG_SYSTEM == 0
        }.getOrDefault(true)
        val page = if (own) Intent.ACTION_DELETE else Settings.ACTION_APPLICATION_DETAILS_SETTINGS
        try {
            context.startActivity(
                Intent(page, Uri.fromParts("package", component.packageName, null)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            )
        } catch (error: ActivityNotFoundException) {
            Log.w(TAG, "could not uninstall $component", error)
            Toast.makeText(context, "$name could not be uninstalled.", Toast.LENGTH_SHORT).show()
        }
    }

    private fun couldNotOpen(context: Context, error: RuntimeException) {
        Log.w(TAG, "could not open $component", error)
        Toast.makeText(context, "$name could not be opened.", Toast.LENGTH_SHORT).show()
    }

    companion object {
        private const val TAG = "AndroidApp"
        private const val ICON_PX = 168

        /** Every app but this one. The icons of [known] ones are kept. */
        fun all(context: Context, known: List<AndroidApp>): List<AndroidApp> {
            val packages = context.packageManager
            val before = known.associateBy { it.component }
            val names = Collator.getInstance()
            return packages.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)
                .filter { it.activityInfo.packageName != context.packageName }
                .mapNotNull { found ->
                    val component = ComponentName(found.activityInfo.packageName, found.activityInfo.name)
                    runCatching {
                        val updated = packages.getPackageInfo(component.packageName, 0).lastUpdateTime
                        val icon = before[component]?.takeIf { it.updated == updated }?.icon
                            ?: found.loadIcon(packages).toBitmap(ICON_PX, ICON_PX)
                        AndroidApp(component, found.loadLabel(packages).toString(), updated, menu(found.activityInfo.applicationInfo), icon)
                    }.onFailure { Log.w(TAG, "left out $component", it) }.getOrNull()
                }
                .distinctBy { it.component }
                .sortedWith { a, b -> names.compare(a.name, b.name) }
        }

        /** Where a Linux menu files it. */
        private fun menu(app: ApplicationInfo): String = when (app.category) {
            ApplicationInfo.CATEGORY_GAME -> "Game"
            ApplicationInfo.CATEGORY_AUDIO, ApplicationInfo.CATEGORY_VIDEO -> "AudioVideo"
            ApplicationInfo.CATEGORY_IMAGE -> "Graphics"
            ApplicationInfo.CATEGORY_SOCIAL, ApplicationInfo.CATEGORY_NEWS, ApplicationInfo.CATEGORY_MAPS -> "Network"
            ApplicationInfo.CATEGORY_PRODUCTIVITY -> "Office"
            else -> "Utility"
        }
    }
}

/** Puts Android's apps in the desktop's menu while Portal is the Home app: see assets/portal-android-apps.py. */
internal object AndroidApps {
    private const val SETTLE_MS = 1_000L

    private val main = Handler(Looper.getMainLooper())
    private val io = Executors.newSingleThreadExecutor { Thread(it, "android-apps").apply { isDaemon = true } }
    @Volatile private var apps: List<AndroidApp> = emptyList()
    private var context: Context? = null
    private val changed = Runnable { send() }

    /** Portal started. */
    fun attach(context: Context) {
        if (this.context != null) return
        this.context = context.applicationContext
        context.getSystemService(LauncherApps::class.java)?.registerCallback(object : LauncherApps.Callback() {
            override fun onPackageRemoved(name: String, user: UserHandle) = settle()
            override fun onPackageAdded(name: String, user: UserHandle) = settle()
            override fun onPackageChanged(name: String, user: UserHandle) = settle()
            override fun onPackagesAvailable(names: Array<out String>, user: UserHandle, replacing: Boolean) = settle()
            override fun onPackagesUnavailable(names: Array<out String>, user: UserHandle, replacing: Boolean) = settle()
        }, main)
    }

    private fun settle() {
        main.removeCallbacks(changed)
        main.postDelayed(changed, SETTLE_MS)
    }

    /** Tells the desktop what there is, or that there is nothing to list. */
    fun send() {
        val context = context ?: return
        if (DesktopBridge.connected) io.execute {
            apps = if (HomeApp.isHome(context)) AndroidApp.all(context, apps) else emptyList()
            val list = apps.map {
                JSONObject().put("id", it.id).put("name", it.name).put("icon", it.updated.toString()).put("category", it.category)
            }
            DesktopBridge.send(JSONObject().put("type", "android-apps").put("apps", JSONArray(list)))
        }
    }

    fun sendIcons(wanted: JSONArray) = io.execute {
        val ids = List(wanted.length(), wanted::getString).toSet()
        apps.filter { it.id in ids }.forEach { app ->
            val picture = ByteArrayOutputStream().also { app.icon.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
            DesktopBridge.send(JSONObject().put("type", "android-app-icon").put("id", app.id).put("icon", app.updated.toString()), picture)
        }
    }

    /** Main thread. */
    fun open(id: String) {
        val app = apps.firstOrNull { it.id == id } ?: return
        app.open(PortalActivity.current ?: context ?: return)
    }

    /** Main thread. */
    fun uninstall(id: String) {
        val app = apps.firstOrNull { it.id == id } ?: return
        app.uninstall(PortalActivity.current ?: context ?: return)
    }
}
