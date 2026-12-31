package app.polarbear

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.LocalServerSocket
import android.net.LocalSocket
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.util.Log
import app.polarbear.keyboard.TypingEngine
import androidx.compose.ui.geometry.Offset
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.IOException
import java.util.concurrent.Callable
import java.util.concurrent.Executors
import kotlin.concurrent.thread
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject

/**
 * Linux notifications, media players and printing on Android. The guest end is
 * assets/portal-desktop-bridge.py, which documents the messages.
 *
 * A notification appears on Android only while the desktop is out of sight:
 * otherwise the desktop shows it itself.
 */
internal object DesktopBridge {
    private const val TAG = "DesktopBridge"
    private const val CHANNEL_ID = "portal-linux-apps"
    private const val NOTIFICATION_TAG = "linux"
    // Android drops what an app posts beyond 50, which must leave room for
    // Portal's own.
    private const val MAX_SHOWN = 30
    private const val MAX_JSON = 1 shl 20
    private const val MAX_PICTURE = 32 shl 20
    private const val ICON_PIXELS = 256
    private const val APP_WINDOW = "app-window"

    private val main = Handler(Looper.getMainLooper())
    private val writer = Executors.newSingleThreadExecutor { Thread(it, "desktop-bridge-write").apply { isDaemon = true } }
    private val shown = LinkedHashSet<Int>() // Oldest first.
    private var desktopVisible: () -> Boolean = { true }
    @Volatile private var connection: LocalSocket? = null

    /** [visible] tells, on the UI thread, whether someone can see the desktop, here or on a monitor. */
    fun start(context: Context, visible: () -> Boolean) {
        val app = context.applicationContext
        desktopVisible = visible
        // What an earlier process left behind belongs to a desktop that is gone.
        removeAll(app)
        val server = try {
            // The desktop launcher passes the same per-process name to the guest.
            LocalServerSocket("portal-desktop-bridge.${Process.myPid()}")
        } catch (error: IOException) {
            Log.w(TAG, "Could not listen for the desktop", error)
            return
        }
        thread(name = "desktop-bridge", isDaemon = true) {
            // One desktop runs at a time, so one connection is served at a time.
            while (true) {
                val socket = try {
                    server.accept()
                } catch (error: IOException) {
                    Log.w(TAG, "Desktop listener stopped", error)
                    break
                }
                serve(app, socket)
            }
        }
    }

    /** For the end of the process, which Android's notifications outlive. */
    fun removeAll(context: Context) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        runCatching {
            manager.activeNotifications
                .filter { it.tag == NOTIFICATION_TAG || it.id == DesktopMedia.NOTIFICATION_ID }
                .forEach { manager.cancel(it.tag, it.id) }
        }
    }

    private fun serve(context: Context, socket: LocalSocket) {
        try {
            if (socket.peerCredentials.uid != Process.myUid()) return
            connection = socket
            ClipboardPictures.desktopStarted(context)
            AndroidApps.send()
            HomeWallpaper.ask()
            if (!sendWaiting().contains(APP_WINDOW)) main.post { AppWindows.desktopStarted() }
            val input = DataInputStream(socket.inputStream.buffered())
            while (true) {
                val length = input.readInt()
                val pictureLength = input.readInt()
                if (length !in 1..MAX_JSON || pictureLength !in 0..MAX_PICTURE) break
                val data = ByteArray(length).also(input::readFully)
                val picture = ByteArray(pictureLength).also(input::readFully)
                receive(context, JSONObject(String(data, Charsets.UTF_8)), picture)
            }
        } catch (_: IOException) {
            // The desktop closed.
        } catch (error: JSONException) {
            Log.w(TAG, "Unreadable message from the desktop", error)
        } finally {
            connection = null
            runCatching { socket.close() }
            main.post {
                clearNotifications(context)
                DesktopMedia.update(context, null, null)
                TypingEngine.appInFront("")
                ShellPanel.inFront(null)
            }
        }
    }

    /** Pictures are decoded here, on the connection's own thread. */
    private fun receive(context: Context, message: JSONObject, picture: ByteArray) {
        when (message.optString("type")) {
            "notify" -> {
                val icon = decode(picture, ICON_PIXELS)
                main.post { show(context, message, icon) }
            }
            "closed" -> {
                val id = message.optInt("id")
                main.post { if (shown.remove(id)) cancel(context, id) }
            }
            "player" -> {
                val player = message.optJSONObject("player")
                val art = decode(picture, DesktopMedia.ART_PIXELS)
                main.post { DesktopMedia.update(context, player, art) }
            }
            "apps" -> SessionEnds.appsOpen(context, message.optJSONArray("apps"))
            "linux-apps" -> LinuxApps.received(context, message)
            "linux-app-icon" -> LinuxApps.iconReceived(context, message, picture)
            "app-window" -> main.post { AppWindows.received(message) }
            "active-window" -> TypingEngine.appInFront(message.optString("kind"))
            "shell-panel" -> {
                val at = message.optJSONArray("at")?.let { Offset(it.optDouble(0).toFloat(), it.optDouble(1).toFloat()) }
                main.post { ShellPanel.inFront(at) }
            }
            "file-lost" -> OpenWithLinux.couldNotOpen(context)
            "image" -> ClipboardPictures.copiedInLinux(context, picture)
            "android-app-icons" -> AndroidApps.sendIcons(message.getJSONArray("apps"))
            "open-android-app" -> main.post { AndroidApps.open(message.optString("id")) }
            "uninstall-android-app" -> main.post { AndroidApps.uninstall(message.optString("id")) }
            "wallpaper" -> HomeWallpaper.received(message, picture)
            "print-data" -> LinuxPrinting.receive(context, message.getLong("job"), picture)
            "print" -> LinuxPrinting.finish(
                context, message.getLong("job"), message.optString("title"), message.optBoolean("whole"),
            )
        }
    }

    private fun decode(data: ByteArray, pixels: Int): Bitmap? {
        if (data.isEmpty()) return null
        val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(data, 0, data.size, options)
        var sample = 1
        while (maxOf(options.outWidth, options.outHeight) / (sample * 2) >= pixels) sample *= 2
        return BitmapFactory.decodeByteArray(data, 0, data.size, BitmapFactory.Options().apply { inSampleSize = sample })
    }

    // What to open in a desktop that is not up yet, the newest of each kind.
    private val waiting = LinkedHashMap<String, JSONObject>()

    fun openLink(address: String) = whenConnected(JSONObject().put("type", "open").put("address", address))

    fun openApps(ids: List<String>) = whenConnected(JSONObject().put("type", "start").put("apps", JSONArray(ids)))

    /** Has an app open the addresses, as an ordinary window of the desktop. */
    fun openWith(app: String, open: List<String>) = whenConnected(
        JSONObject().put("type", "start").put("apps", JSONArray(listOf(app))).put("open", JSONArray(open)),
        "start $app $open",
    )

    /** Shows one app alone and has it open the addresses, or all of the desktop for null. */
    fun showApp(app: String?, open: List<String>) = whenConnected(
        JSONObject().put("type", APP_WINDOW).put("app", app ?: JSONObject.NULL).put("open", JSONArray(open)),
    )

    private fun whenConnected(message: JSONObject, kind: String = message.getString("type")) {
        synchronized(waiting) { waiting[kind] = message }
        if (connected) sendWaiting()
    }

    private fun sendWaiting(): Set<String> {
        val messages = synchronized(waiting) { waiting.toMap().also { waiting.clear() } }
        messages.values.forEach { send(it) }
        return messages.keys
    }

    /** Portal left the screen, where Android may end it: note which apps are open. */
    fun left() {
        if (connected) send(JSONObject().put("type", "windows"))
    }

    val connected: Boolean get() = connection != null

    /**
     * For a file's pieces, so that a large one is not all in memory. False when
     * the desktop has gone. Not on the main thread.
     */
    fun sendAndWait(message: JSONObject, data: ByteArray = ByteArray(0)): Boolean =
        writer.submit(Callable { write(message, data) }).get()

    fun send(message: JSONObject, picture: ByteArray = ByteArray(0)) {
        if (picture.size <= MAX_PICTURE) writer.execute { write(message, picture) }
    }

    private fun write(message: JSONObject, picture: ByteArray): Boolean {
        val socket = connection ?: return false
        return try {
            val data = message.toString().toByteArray()
            DataOutputStream(socket.outputStream).apply {
                writeInt(data.size)
                writeInt(picture.size)
                write(data)
                write(picture)
                flush()
            }
            true
        } catch (_: IOException) {
            // The reader notices the closed connection.
            false
        }
    }

    /** UI thread. The desktop is in view again, with its own record of them. */
    fun clearNotifications(context: Context) {
        shown.forEach { cancel(context, it) }
        shown.clear()
    }

    private fun cancel(context: Context, id: Int) {
        context.getSystemService(NotificationManager::class.java)?.cancel(NOTIFICATION_TAG, id)
    }

    private fun show(context: Context, message: JSONObject, icon: Bitmap?) {
        if (desktopVisible()) return
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        if (manager.getNotificationChannel(CHANNEL_ID) == null) {
            manager.createNotificationChannel(
                NotificationChannel(CHANNEL_ID, "Linux apps", NotificationManager.IMPORTANCE_DEFAULT).apply {
                    description = "Notifications from Linux apps while Portal is in the background"
                },
            )
        }
        val id = message.optInt("id")
        val body = message.optString("body")
        val app = message.optString("app")
        val title = message.optString("title").ifEmpty { app }
        val builder = Notification.Builder(context, CHANNEL_ID)
            .setSmallIcon(portalNotificationSmallIcon(context))
            .setContentTitle(title)
            .setContentText(body)
            .setStyle(Notification.BigTextStyle().bigText(body))
            .setContentIntent(openPortal(context))
            .setAutoCancel(true)
            .setOnlyAlertOnce(true)
            .setCategory(if (message.optBoolean("critical")) Notification.CATEGORY_ERROR else Notification.CATEGORY_MESSAGE)
        if (app.isNotEmpty() && app != title) builder.setSubText(app)
        if (icon != null) builder.setLargeIcon(icon)
        if (!message.isNull("progress")) builder.setProgress(100, message.optInt("progress"), false)
        try {
            shown.remove(id)
            while (shown.size >= MAX_SHOWN) {
                val oldest = shown.first()
                shown.remove(oldest)
                cancel(context, oldest)
            }
            manager.notify(NOTIFICATION_TAG, id, builder.build())
            shown.add(id)
        } catch (error: RuntimeException) {
            Log.w(TAG, "Android refused a notification", error)
        }
    }

    fun openPortal(context: Context): PendingIntent = PendingIntent.getActivity(
        context,
        0,
        Intent(context, PortalActivity::class.java)
            .setFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )
}
