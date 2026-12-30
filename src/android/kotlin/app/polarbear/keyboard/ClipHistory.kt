package app.polarbear.keyboard

import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.polarbear.ClipboardWatch
import app.polarbear.Workspaces
import java.util.concurrent.Executors

/**
 * What was copied lately, in Linux or in Android. Kept in memory only, until Portal closes;
 * pinned texts are kept for good. Clips marked as sensitive are never taken.
 */
internal class ClipHistory(private val context: Context, private val settings: KeyboardSettings, private val onCopied: (String) -> Unit) {
    private val store = context.getSharedPreferences("portal_keyboard_clips", Context.MODE_PRIVATE)
    private val clipboard = context.getSystemService(ClipboardManager::class.java)

    var recent by mutableStateOf<List<String>>(emptyList()); private set
    var pinned by mutableStateOf(store.getString("pinned", null)?.split(SEPARATOR)?.filter { it.isNotEmpty() }.orEmpty()); private set

    /** What the keyboard itself puts on the clipboard to paste it, which is no news. Main thread. */
    var own: String? = null
    private val main = Handler(Looper.getMainLooper())
    private val reader = Executors.newSingleThreadExecutor { Thread(it, "portal-clips").apply { isDaemon = true } }
    /** The copy last looked at, by its time: one removed here does not come back. Reader's thread only. */
    private var seen = 0L

    init {
        clipboard?.addPrimaryClipChangedListener { look() }
        look()
    }

    /**
     * Takes what is on Android's clipboard, if that is new. Android reports a copy only to the app
     * in front, so Portal also looks each time it comes back there. For a moment then it may still
     * be refused, which looks like an empty clipboard: hence the [tries].
     */
    fun look(tries: Int = LOOKS) {
        if (!settings.clipboardHistory) return
        val workspace = Workspaces.state.value.activeWorkspace()
        reader.execute {
            val time = try { clipboard?.primaryClipDescription?.timestamp } catch (_: Exception) { null }
            if (time == null && tries > 1) main.postDelayed({ look(tries - 1) }, LOOK_AGAIN_MS)
            if (time == null || time == seen) return@execute
            val clip = try { clipboard?.primaryClip } catch (_: Exception) { null } ?: return@execute
            seen = clip.description.timestamp
            if (clip.description.extras?.getBoolean(sensitive) == true) return@execute
            // The workspace's own switch for clips from Android counts here too.
            if (workspace != null && !ClipboardWatch.allow(context, "${workspace.id}/${workspace.createdUnix}", false, clip)) return@execute
            val text = clip.takeIf { it.itemCount > 0 }?.getItemAt(0)?.text?.toString()?.take(MOST_LETTERS) ?: return@execute
            if (text.isBlank()) return@execute
            val fresh = System.currentTimeMillis() - time < FRESH_MS
            main.post {
                if (text !in pinned) recent = (listOf(text) + recent.filter { it != text }).take(MOST_CLIPS)
                if (fresh && text != own) onCopied(text)
                own = null
            }
        }
    }

    fun pin(text: String, on: Boolean) {
        pinned = if (on) listOf(text) + pinned.filter { it != text } else pinned.filter { it != text }
        recent = if (on) recent.filter { it != text } else (listOf(text) + recent).take(MOST_CLIPS)
        store.edit().putString("pinned", pinned.joinToString(SEPARATOR)).apply()
    }

    fun remove(text: String) { recent = recent.filter { it != text } }

    fun clear() { recent = emptyList() }

    private companion object {
        const val SEPARATOR = "\u001f"
        const val MOST_CLIPS = 30
        const val LOOKS = 5
        /** Copied longer ago than this, it is not what the person came back to paste. */
        const val FRESH_MS = 60_000L
        const val LOOK_AGAIN_MS = 300L
        const val MOST_LETTERS = 20_000
        val sensitive = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) ClipDescription.EXTRA_IS_SENSITIVE
            else "android.content.extra.IS_SENSITIVE"
    }
}
