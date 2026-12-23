package app.polarbear

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.PersistableBundle
import android.util.Log
import java.util.UUID

/**
 * Tells native code when Android's primary clip changes, so a copy made
 * while Portal stays focused (a heads-up notification's Copy button, a
 * cross-device clipboard, a floating window) reaches the guest without
 * polling. Android only delivers this to the focused app; resume and focus
 * regain are covered by the native resync (src/android/clipboard.rs).
 */
object ClipboardWatch {
    private const val TAG = "PortalClipboard"

    @JvmStatic private external fun nativeClipChanged()
    @JvmStatic private external fun nativePictureCopied()

    /** A picture replaced the text on both sides, so the same text copied again is news. */
    fun pictureCopied() = nativePictureCopied()

    private var attached = false

    private fun key(owner: String, outgoing: Boolean) = "clipboard/$owner/$outgoing"

    fun enabled(context: Context, owner: String, outgoing: Boolean): Boolean =
        context.getSharedPreferences("portal_sharing", Context.MODE_PRIVATE)
            .getBoolean(key(owner, outgoing), true)

    /**
     * Whether a workspace may take or give [clip]. One made in a workspace is
     * marked as its own, never with the workspace's name, and stays there.
     */
    fun allow(context: Context, owner: String, outgoing: Boolean, clip: ClipData?): Boolean {
        if (!enabled(context, owner, outgoing)) return false
        val description = clip?.description ?: return true
        val key = "app.polarbear.clipboard.WORKSPACE"
        val digest = UUID.nameUUIDFromBytes(owner.toByteArray()).toString()
        if (outgoing) {
            description.extras = PersistableBundle().apply { putString(key, digest) }
            return true
        }
        val from = description.extras?.getString(key)
        return from == null || from == digest
    }

    fun set(context: Context, owner: String, outgoing: Boolean, value: Boolean) {
        context.getSharedPreferences("portal_sharing", Context.MODE_PRIVATE)
            .edit().putBoolean(key(owner, outgoing), value).apply()
        if (value && !outgoing) nativeClipChanged()
    }

    fun attach(context: Context) {
        if (attached) return
        val manager = context.applicationContext.getSystemService(ClipboardManager::class.java) ?: return
        manager.addPrimaryClipChangedListener {
            ClipboardPictures.androidMayHaveCopied(context)
            try {
                nativeClipChanged()
            } catch (e: UnsatisfiedLinkError) {
                Log.w(TAG, "native clipboard bridge unavailable", e)
            }
        }
        attached = true
    }
}
