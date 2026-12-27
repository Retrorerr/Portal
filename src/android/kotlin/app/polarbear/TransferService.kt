package app.polarbear

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.util.Log

/** Holds user-started transfers alive when Android's picker takes focus. */
class TransferService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null
    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val notification = notification(this)
        try {
            if (Build.VERSION.SDK_INT >= 29) startForeground(ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
            else startForeground(ID, notification)
            instance = this
            if (!wanted) finish()
        } catch (error: Exception) {
            Log.w(TAG, "file transfers may stop in the background", error)
            wanted = false
            stopSelf()
        }
        // Android takes back the right to read shared files once a start is
        // done with, which for this answer is when the service stops.
        return if (intent?.clipData != null) START_REDELIVER_INTENT else START_NOT_STICKY
    }
    override fun onDestroy() { if (instance === this) instance = null; super.onDestroy() }
    override fun onTimeout(startId: Int, fgsType: Int) {
        wanted = false
        FileTransfers.cancelAll()
        if (Snapshots.transfer != null) Snapshots.cancel()
        finish()
    }
    private fun finish() {
        if (instance === this) instance = null
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }
    companion object {
        private const val TAG = "TransferService"
        private const val ID = 1002
        private const val CHANNEL = "portal-files"
        private var wanted = false
        private var instance: TransferService? = null
        fun sync(context: Context, running: Boolean) {
            val wasWanted = wanted
            wanted = running || Snapshots.transfer != null
            if (!wanted) { instance?.finish(); return }
            if (wasWanted) return
            try {
                val app = context.applicationContext
                val intent = Intent(app, TransferService::class.java)
                app.startForegroundService(intent)
            } catch (error: Exception) {
                Log.w(TAG, "file transfers may stop in the background", error)
                wanted = false
            }
        }
        /** For files another app shared: they stay readable while transfers run. */
        fun keepReadable(context: Context, files: ClipData) {
            wanted = true
            val intent = Intent(context, TransferService::class.java).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            intent.clipData = files
            try {
                context.startForegroundService(intent)
            } catch (error: Exception) {
                Log.w(TAG, "shared files may become unreadable", error)
            }
        }
        private fun notification(context: Context): Notification {
            val manager = context.getSystemService(NotificationManager::class.java)
            if (manager != null && manager.getNotificationChannel(CHANNEL) == null) {
                manager.createNotificationChannel(
                    NotificationChannel(CHANNEL, "File transfers", NotificationManager.IMPORTANCE_LOW).apply {
                        description = "Keeps active Portal file imports and saves running"
                        setShowBadge(false)
                    },
                )
            }
            val open = Intent(context, PortalActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            val backup = when (Snapshots.transfer) {
                Snapshots.Job.BackUp -> "Backing up a workspace"
                Snapshots.Job.OpenBackup -> "Restoring a workspace"
                else -> null
            }
            if (backup == null) open.putExtra("portal_open_files", true)
            val pending = PendingIntent.getActivity(context, ID, open, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
            val builder = Notification.Builder(context, CHANNEL)
            return builder.setSmallIcon(portalNotificationSmallIcon(context))
                .setContentTitle(backup ?: "Transferring files")
                .setContentText(if (backup == null) "Tap to open Portal Files" else "Tap to open Portal")
                .setContentIntent(pending)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                .setCategory(Notification.CATEGORY_PROGRESS)
                .setProgress(0, 0, true)
                .build()
        }
    }
}
