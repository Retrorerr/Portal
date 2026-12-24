package app.polarbear

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Bitmap
import android.graphics.drawable.Icon
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Build
import android.util.Log
import org.json.JSONObject

/**
 * The Linux media player as an Android one: the lock screen, quick settings,
 * headset buttons and watches control it. UI thread only.
 */
internal object DesktopMedia {
    const val ART_PIXELS = 512
    private const val TAG = "DesktopMedia"
    private const val CHANNEL_ID = "portal-media"
    const val NOTIFICATION_ID = 1006
    private const val ACTION = "app.polarbear.MEDIA"
    private const val EXTRA_COMMAND = "command"

    private var session: MediaSession? = null
    private var receiver: BroadcastReceiver? = null
    private var playing = false
    private var inBackground = false
    private var focus: AudioFocusRequest? = null
    private var resumeWithFocus = false

    /** The output outlives the screen only while this says so. */
    @JvmStatic private external fun nativeMediaPlaying(playing: Boolean)

    /** Called as Portal enters and leaves the screen. */
    fun visibilityChanged(activity: PortalActivity) {
        inBackground = !activity.onScreen && activity.presentedDisplay == null
        playbackChanged(activity)
    }

    /**
     * In the background Portal is a media player like any other: calls and
     * other players take turns with it. On screen its sound mixes with theirs.
     */
    private fun playbackChanged(context: Context) {
        val alone = playing && inBackground
        DesktopWake.set(context, DesktopWake.Reason.Media, alone)
        if (alone) resumeWithFocus = false
        val wanted = alone || (resumeWithFocus && inBackground)
        // Focus belongs to the manager that asked for it, and every context has its own.
        val manager = context.applicationContext.getSystemService(AudioManager::class.java) ?: return
        if (wanted && focus == null) {
            val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                        .build(),
                )
                .setOnAudioFocusChangeListener(::focusChanged)
                .build()
            focus = request
            manager.requestAudioFocus(request)
        } else if (!wanted) {
            resumeWithFocus = false
            focus?.let(manager::abandonAudioFocusRequest)
            focus = null
        }
    }

    private fun focusChanged(change: Int) {
        when (change) {
            AudioManager.AUDIOFOCUS_LOSS -> {
                resumeWithFocus = false
                if (playing) command("pause")
            }
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> if (playing) {
                resumeWithFocus = true
                command("pause")
            }
            AudioManager.AUDIOFOCUS_GAIN -> if (resumeWithFocus) command("play")
        }
    }

    fun update(context: Context, player: JSONObject?, art: Bitmap?) {
        if (player == null) {
            release(context)
            return
        }
        val session = session ?: open(context)
        setPlaying(context, player.optString("status") == "Playing")
        val title = player.optString("title")
        val artist = player.optString("artist")
        session.setMetadata(
            MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, title)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, artist)
                .putString(MediaMetadata.METADATA_KEY_ALBUM, player.optString("album"))
                // Without a length Android shows no seek bar, as for a live stream.
                .putLong(MediaMetadata.METADATA_KEY_DURATION, player.optLong("duration_ms").takeIf { it > 0 } ?: -1)
                .apply { if (art != null) putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, art) }
                .build(),
        )
        var actions = PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PLAY_PAUSE or PlaybackState.ACTION_STOP
        if (player.optBoolean("can_pause")) actions = actions or PlaybackState.ACTION_PAUSE
        if (player.optBoolean("can_next")) actions = actions or PlaybackState.ACTION_SKIP_TO_NEXT
        if (player.optBoolean("can_previous")) actions = actions or PlaybackState.ACTION_SKIP_TO_PREVIOUS
        if (player.optBoolean("can_seek")) actions = actions or PlaybackState.ACTION_SEEK_TO
        session.setPlaybackState(
            PlaybackState.Builder()
                .setActions(actions)
                .setState(
                    if (playing) PlaybackState.STATE_PLAYING else PlaybackState.STATE_PAUSED,
                    player.optLong("position_ms"),
                    if (playing) player.optDouble("rate", 1.0).toFloat() else 0f,
                )
                .build(),
        )
        session.isActive = true
        show(context, session, player, title, artist, art)
    }

    private fun open(context: Context): MediaSession {
        val opened = MediaSession(context, "Portal").apply {
            setCallback(object : MediaSession.Callback() {
                override fun onPlay() = command("play")
                override fun onPause() = command("pause")
                override fun onStop() = command("stop")
                override fun onSkipToNext() = command("next")
                override fun onSkipToPrevious() = command("previous")
                override fun onSeekTo(position: Long) =
                    DesktopBridge.send(JSONObject().put("type", "media").put("command", "seek").put("position_ms", position))
            })
            setSessionActivity(DesktopBridge.openPortal(context))
        }
        session = opened
        val commands = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                if (intent.action == ACTION) {
                    intent.getStringExtra(EXTRA_COMMAND)?.let(::command)
                } else if (playing) {
                    // Headphones came out: Android expects the sound to stop, not to move to the speaker.
                    command("pause")
                }
            }
        }
        val filter = IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY).apply { addAction(ACTION) }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.registerReceiver(commands, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            // Another app could at most pause the music: older versions have no such flag.
            context.registerReceiver(commands, filter)
        }
        receiver = commands
        return opened
    }

    private fun command(name: String) =
        DesktopBridge.send(JSONObject().put("type", "media").put("command", name))

    private fun setPlaying(context: Context, now: Boolean) {
        if (playing == now) return
        playing = now
        nativeMediaPlaying(now)
        playbackChanged(context)
    }

    private fun release(context: Context) {
        setPlaying(context, false)
        val ended = session ?: return
        session = null
        receiver?.let { runCatching { context.unregisterReceiver(it) } }
        receiver = null
        context.getSystemService(NotificationManager::class.java)?.cancel(NOTIFICATION_ID)
        ended.isActive = false
        ended.release()
    }

    private fun show(context: Context, session: MediaSession, player: JSONObject, title: String, artist: String, art: Bitmap?) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        if (manager.getNotificationChannel(CHANNEL_ID) == null) {
            manager.createNotificationChannel(
                NotificationChannel(CHANNEL_ID, "Media controls", NotificationManager.IMPORTANCE_LOW).apply {
                    description = "Controls for what Linux apps are playing"
                    setShowBadge(false)
                },
            )
        }
        val builder = Notification.Builder(context, CHANNEL_ID)
            .setSmallIcon(portalNotificationSmallIcon(context))
            .setContentTitle(title)
            .setContentText(artist)
            .setContentIntent(DesktopBridge.openPortal(context))
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setCategory(Notification.CATEGORY_TRANSPORT)
            .setOngoing(playing)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
        if (art != null) builder.setLargeIcon(art)
        // Android 13 takes the buttons from the session. Older versions take these.
        if (player.optBoolean("can_previous")) {
            builder.addAction(action(context, "previous", "Previous", android.R.drawable.ic_media_previous))
        }
        builder.addAction(
            if (playing) action(context, "pause", "Pause", android.R.drawable.ic_media_pause)
            else action(context, "play", "Play", android.R.drawable.ic_media_play),
        )
        if (player.optBoolean("can_next")) {
            builder.addAction(action(context, "next", "Next", android.R.drawable.ic_media_next))
        }
        val buttons = 1 + listOf("can_previous", "can_next").count { player.optBoolean(it) }
        builder.style = Notification.MediaStyle()
            .setMediaSession(session.sessionToken)
            .setShowActionsInCompactView(*IntArray(buttons) { it })
        try {
            manager.notify(NOTIFICATION_ID, builder.build())
        } catch (error: RuntimeException) {
            Log.w(TAG, "Android refused the media controls", error)
        }
    }

    private fun action(context: Context, command: String, label: String, icon: Int): Notification.Action {
        val intent = PendingIntent.getBroadcast(
            context,
            command.hashCode(),
            Intent(ACTION).setPackage(context.packageName).putExtra(EXTRA_COMMAND, command),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return Notification.Action.Builder(Icon.createWithResource(context, icon), label, intent).build()
    }
}
