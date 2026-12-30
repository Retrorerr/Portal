package app.polarbear

// Keeps first setup alive while the user is in another app. Without a
// foreground service Android cuts a backgrounded app's network within a second
// and soon freezes it, which used to stall the download until the user came
// back and tapped Retry. The service owns no work: the native installer runs
// regardless, this only tells Android a user-started download is in progress
// and shows its progress in the notification shade.

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.Log

class SetupService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        try {
            val notification = buildNotification(this, lastState)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
        } catch (e: Exception) {
            // Android refused (for example a start from the background on 12+).
            // Setup still runs while Portal is open; nothing else depends on it.
            Log.w(TAG, "setup foreground service refused", e)
            synchronized(stateLock) { running = false }
            stopSelf()
            return START_NOT_STICKY
        }
        val shouldStop = synchronized(stateLock) {
            instance = this
            !running
        }
        // Setup may have ended between startForegroundService() and now; only
        // after startForeground() may the service stop without crashing.
        if (shouldStop) finish()
        // A killed process restarts setup itself when Portal opens again.
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        synchronized(stateLock) {
            if (instance === this) instance = null
        }
        super.onDestroy()
    }

    // Android 15 caps dataSync services at six hours a day.
    override fun onTimeout(startId: Int, fgsType: Int) {
        synchronized(stateLock) {
            running = false
            letSleep()
        }
        finish()
    }

    private fun finish() {
        synchronized(stateLock) {
            if (instance === this) instance = null
        }
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    companion object {
        private const val TAG = "PortalSetupService"
        private const val CHANNEL_ID = "portal-setup"
        private const val NOTIFICATION_ID = 1001
        private const val NOTIFICATION_PERMISSION_REQUEST = 1001

        private val stateLock = Any()
        @Volatile private var running = false
        @Volatile private var lastState: ComposeOverlay.InstallUiState? = null
        private var lastShownPercent = -1
        private var lastShownMessage = ""
        @Volatile private var portalVisible = true

        // Unpacking and package installs would stand still with the screen off.
        // Every new percent renews the lock, so a setup that waits hours for a
        // connection does not keep the device awake.
        private const val AWAKE_PER_PERCENT_MS = 30 * 60_000L
        private var wakeLock: PowerManager.WakeLock? = null

        private fun stayAwake(context: Context) {
            val lock = wakeLock ?: context.getSystemService(PowerManager::class.java)
                ?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "Portal:setup")
                ?.apply { setReferenceCounted(false) }
                ?.also { wakeLock = it }
            lock?.acquire(AWAKE_PER_PERCENT_MS)
        }

        private fun letSleep() {
            wakeLock?.takeIf { it.isHeld }?.release()
        }

        /**
         * Android 13+ hides the notification until the user allows it. Ask
         * once, when the user starts setup; setup runs either way.
         */
        fun requestNotificationPermission(context: Context) {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
            var activity: Context? = context
            while (activity is android.content.ContextWrapper && activity !is android.app.Activity) {
                activity = activity.baseContext
            }
            if (activity !is android.app.Activity) return
            val permission = android.Manifest.permission.POST_NOTIFICATIONS
            if (activity.checkSelfPermission(permission) == android.content.pm.PackageManager.PERMISSION_GRANTED) return
            activity.requestPermissions(arrayOf(permission), NOTIFICATION_PERMISSION_REQUEST)
        }

        /**
         * The last setup step runs Plasma in Portal's own window, so it waits
         * while Portal is in the background; the notification says so instead
         * of sitting on 99%.
         */
        fun setPortalVisible(context: Context, visible: Boolean) {
            val stateToNotify: ComposeOverlay.InstallUiState? = synchronized(stateLock) {
                portalVisible = visible
                val state = lastState ?: return
                if (!running) return
                val status = friendlyStatus(state)
                if (status == lastShownMessage) return
                lastShownMessage = status
                state
            }
            if (stateToNotify != null) {
                notify(context.applicationContext, buildNotification(context.applicationContext, stateToNotify))
            }
        }

        private fun needsPortalOpen(state: ComposeOverlay.InstallUiState?): Boolean =
            !portalVisible && state != null && state.progress >= 99 &&
                state.message.contains("appearance", ignoreCase = true)

        /** Follow the native install state: run while installing, stop otherwise. */
        fun sync(context: Context, state: ComposeOverlay.InstallUiState) {
            val app = context.applicationContext
            var shouldStart = false
            var shouldNotify = false
            var shouldStop = false
            synchronized(stateLock) {
                lastState = state
                if (state.running) {
                    val percent = shownPercent()
                    val status = friendlyStatus(state)
                    // The last step draws the desktop, so it needs the screen.
                    if (state.progress >= 99) {
                        letSleep()
                    } else if (!running || percent != lastShownPercent) {
                        stayAwake(app)
                    }
                    if (!running) {
                        running = true
                        lastShownPercent = percent
                        lastShownMessage = status
                        shouldStart = true
                    } else if (percent != lastShownPercent || status != lastShownMessage) {
                        // Only whole-percent or wording changes reach the shade.
                        lastShownPercent = percent
                        lastShownMessage = status
                        shouldNotify = true
                    }
                } else if (running) {
                    running = false
                    shouldStop = true
                    letSleep()
                }
            }
            if (shouldStart) {
                try {
                    ensureChannel(app)
                    val intent = Intent(app, SetupService::class.java)
                    app.startForegroundService(intent)
                } catch (e: Exception) {
                    Log.w(TAG, "could not start the setup foreground service", e)
                    synchronized(stateLock) { running = false }
                }
            } else if (shouldNotify) {
                notify(app, buildNotification(app, state))
            } else if (shouldStop) {
                // Never stopService() here: a service that has not reached
                // startForeground() yet would crash the app. A started one is
                // stopped now; one still starting stops itself in onStartCommand.
                mainHandler.post {
                    val active = synchronized(stateLock) { if (!running) instance else null }
                    active?.finish()
                }
            }
        }

        @Volatile private var instance: SetupService? = null
        private val mainHandler = Handler(Looper.getMainLooper())

        private fun ensureChannel(context: Context) {
            val manager = context.getSystemService(NotificationManager::class.java) ?: return
            if (manager.getNotificationChannel(CHANNEL_ID) != null) return
            manager.createNotificationChannel(
                NotificationChannel(CHANNEL_ID, "Setup", NotificationManager.IMPORTANCE_LOW).apply {
                    description = "Progress while Portal installs"
                    setShowBadge(false)
                },
            )
        }

        private fun notify(context: Context, notification: Notification) {
            try {
                context.getSystemService(NotificationManager::class.java)?.notify(NOTIFICATION_ID, notification)
            } catch (e: Exception) {
                // No notification permission: the service still runs.
                Log.d(TAG, "setup notification not shown", e)
            }
        }

        /** What the setup screen's own bar shows. */
        private fun shownPercent(): Int = ComposeOverlay.installPaceSnapshot.percent

        private fun friendlyStatus(state: ComposeOverlay.InstallUiState?): String {
            if (state == null) return "Getting ready…"
            if (needsPortalOpen(state)) return "Open Portal to finish setup"
            val distroLabel = Workspaces.state.value.activeWorkspace()?.distroLabel ?: "Debian"
            return app.polarbear.setup.installStep(state.progress, state.message, distroLabel).detail
        }

        private fun buildNotification(context: Context, state: ComposeOverlay.InstallUiState?): Notification {
            val open = PendingIntent.getActivity(
                context,
                0,
                Intent(context, PortalActivity::class.java)
                    .setFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            val builder = Notification.Builder(context, CHANNEL_ID)
            val percent = shownPercent()
            val title = if (needsPortalOpen(state)) "Almost done · tap to open Portal" else "Installing Portal · $percent%"
            return builder
                .setSmallIcon(portalNotificationSmallIcon(context))
                .setContentTitle(title)
                .setContentText(friendlyStatus(state))
                .setProgress(100, percent, state == null)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                .setContentIntent(open)
                .setCategory(Notification.CATEGORY_PROGRESS)
                .build()
        }
    }
}
