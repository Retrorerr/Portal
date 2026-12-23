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
import android.util.Base64
import android.util.Log
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.IOException
import java.util.concurrent.Executors
import kotlin.concurrent.thread
import org.json.JSONException
import org.json.JSONObject

/**
 * Linux notifications and media players on Android. The guest end is
 * assets/portal-desktop-bridge.py, which documents the messages.
 *
 * A notification appears on Android only while the desktop is out of sight:
 * otherwise the desktop shows it itself.
 */
internal object DesktopBridge {
    private const val TAG = "DesktopBridge"
    private const val CHANNEL_ID = "portal-linux-apps"
    private const val NOTIFICATION_TAG = "linux"
    private const val MAX_FRAME = 4 shl 20
    private const val ICON_PIXELS = 256

    private val main = Handler(Looper.getMainLooper())
    private val writer = Executors.newSingleThreadExecutor { Thread(it, "desktop-bridge-write").apply { isDaemon = true } }
    private val shown = mutableSetOf<Int>()
    private var desktopVisible: () -> Boolean = { true }
    @Volatile private var connection: LocalSocket? = null

    /** [visible] tells, on the UI thread, whether someone can see the desktop, here or on a monitor. */
    fun start(context: Context, visible: () -> Boolean) {
        val app = context.applicationContext
        desktopVisible = visible
        // What an earlier process left behind belongs to a desktop that is gone.
        val manager = app.getSystemService(NotificationManager::class.java)
        runCatching {
            manager?.activeNotifications?.filter { it.tag == NOTIFICATION_TAG }?.forEach { manager.cancel(it.tag, it.id) }
        }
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

    private fun serve(context: Context, socket: LocalSocket) {
        try {
            if (socket.peerCredentials.uid != Process.myUid()) return
            connection = socket
            val input = DataInputStream(socket.inputStream.buffered())
            while (true) {
                val length = input.readInt()
                if (length !in 1..MAX_FRAME) break
                val data = ByteArray(length)
                input.readFully(data)
                receive(context, JSONObject(String(data, Charsets.UTF_8)))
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
            }
        }
    }

    /** Pictures are decoded here, on the connection's own thread. */
    private fun receive(context: Context, message: JSONObject) {
        when (message.optString("type")) {
            "notify" -> {
                val icon = picture(message, "icon", ICON_PIXELS)
                main.post { show(context, message, icon) }
            }
            "closed" -> {
                val id = message.optInt("id")
                main.post { if (shown.remove(id)) cancel(context, id) }
            }
            "player" -> {
                val player = message.optJSONObject("player")
                val art = player?.let { picture(it, "art", DesktopMedia.ART_PIXELS) }
                main.post { DesktopMedia.update(context, player, art) }
            }
        }
    }

    private fun picture(message: JSONObject, name: String, pixels: Int): Bitmap? {
        if (message.isNull(name)) return null
        return try {
            val data = Base64.decode(message.getString(name), Base64.DEFAULT)
            val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeByteArray(data, 0, data.size, options)
            var sample = 1
            while (maxOf(options.outWidth, options.outHeight) / (sample * 2) >= pixels) sample *= 2
            BitmapFactory.decodeByteArray(data, 0, data.size, BitmapFactory.Options().apply { inSampleSize = sample })
        } catch (_: IllegalArgumentException) {
            null
        }
    }

    fun send(message: JSONObject) {
        writer.execute {
            val socket = connection ?: return@execute
            try {
                val data = message.toString().toByteArray()
                DataOutputStream(socket.outputStream).apply {
                    writeInt(data.size)
                    write(data)
                    flush()
                }
            } catch (_: IOException) {
                // The reader notices the closed connection.
            }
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
