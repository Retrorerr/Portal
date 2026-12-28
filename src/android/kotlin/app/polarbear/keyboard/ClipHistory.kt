package app.polarbear.keyboard

import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.polarbear.ClipboardWatch
import app.polarbear.Workspaces

/**
 * What was copied lately, in Linux or in Android. Kept in memory only, until Portal closes;
 * pinned texts are kept for good. Clips marked as sensitive are never taken.
 */
internal class ClipHistory(private val context: Context, private val settings: KeyboardSettings) {
    private val store = context.getSharedPreferences("portal_keyboard_clips", Context.MODE_PRIVATE)
    private val clipboard = context.getSystemService(ClipboardManager::class.java)

    var recent by mutableStateOf<List<String>>(emptyList()); private set
    var pinned by mutableStateOf(store.getString("pinned", null)?.split(SEPARATOR)?.filter { it.isNotEmpty() }.orEmpty()); private set

    init {
        clipboard?.addPrimaryClipChangedListener(::take)
    }

    private fun take() {
        if (!settings.clipboardHistory) return
        val clip = try { clipboard?.primaryClip } catch (_: Exception) { null } ?: return
        if (clip.description.extras?.getBoolean(sensitive) == true) return
        // The workspace's own switch for clips from Android counts here too.
        val workspace = Workspaces.state.value.activeWorkspace()
        if (workspace != null && !ClipboardWatch.allow(context, "${workspace.id}/${workspace.createdUnix}", false, clip)) return
        val text = clip.takeIf { it.itemCount > 0 }?.getItemAt(0)?.text?.toString()?.take(MOST_LETTERS) ?: return
        if (text.isBlank() || text in pinned) return
        recent = (listOf(text) + recent.filter { it != text }).take(MOST_CLIPS)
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
        const val MOST_LETTERS = 20_000
        val sensitive = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) ClipDescription.EXTRA_IS_SENSITIVE
            else "android.content.extra.IS_SENSITIVE"
    }
}
