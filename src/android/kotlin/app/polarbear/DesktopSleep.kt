package app.polarbear

import android.view.SurfaceView
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.graphics.ImageBitmap

/**
 * The veil over a desktop whose large apps take a while to wake
 * (`hibernate.rs`). It shows the desktop as it was left, frosted, and how far
 * the apps are, and lifts by itself once those the user is back for go on.
 * Main thread.
 */
internal object DesktopSleep {
    @JvmStatic private external fun nativeWaitAhead(): Long
    @JvmStatic private external fun nativeWaking(): Long
    @JvmStatic private external fun nativeShowVeil(): Boolean
    @JvmStatic private external fun nativeMemory(look: Boolean): LongArray?
    @JvmStatic private external fun nativeProtectDesktop()

    /**
     * For a shorter wait the desktop opens straight away: Android's own
     * animation covers the start of it, and the veil would take as long to
     * come and go.
     */
    private const val WORTH_A_VEIL_MS = 1500L

    /** Megabytes in place again, of those waited for. */
    data class Progress(val back: Int, val wanted: Int) {
        val fraction get() = back.toFloat() / wanted
    }

    /** From the return to the desktop until the veil has told of it. */
    val waking = mutableStateOf(false)
    /** The desktop as it was left. */
    val picture = mutableStateOf<ImageBitmap?>(null)
    /** Counts the returns, each with progress of its own. */
    val returns = mutableIntStateOf(0)
    private var ownVeil = false

    /**
     * What a desktop in the background holds, or null for one on screen, unless
     * asked to [look] now, which takes a few milliseconds.
     */
    fun memory(look: Boolean): DesktopMemory? =
        try { DesktopMemory.of(nativeMemory(look)) } catch (_: UnsatisfiedLinkError) { null }

    /** While memory is low, has Linux end a large app before the desktop. Takes a few milliseconds then. */
    fun protectDesktop() = try { nativeProtectDesktop() } catch (_: UnsatisfiedLinkError) {}

    /** Null once there is nothing left to wait for. */
    fun progress(): Progress? {
        val packed = try { nativeWaking() } catch (_: UnsatisfiedLinkError) { 0L }
        return if (packed == 0L) null else Progress(back = packed.toInt(), wanted = (packed shr 32).toInt())
    }

    /** Portal may leave the screen, and only now can its desktop be copied. */
    fun leaving(surface: SurfaceView?) {
        Workspaces.copyForFrost(surface) { copy -> if (!waking.value) picture.value = copy }
    }

    /** Portal is about to draw its first frame on screen again. */
    fun returning() {
        val wait = try { nativeWaitAhead() } catch (_: UnsatisfiedLinkError) { 0L }
        if (wait < WORTH_A_VEIL_MS) return
        waking.value = true
        returns.intValue++
        if (ComposeOverlay.isShowing()) return
        ownVeil = true
        if (!nativeShowVeil()) over()
    }

    /** The apps go on. */
    fun awake() {
        // A page that was opened on the veil stays.
        if (ownVeil && ComposeOverlay.activePanel == null) ComposeOverlay.requestReturnToDesktop(gentle = true)
        else over()
    }

    /** The veil is gone, or is the ordinary one again. */
    fun over() {
        ownVeil = false
        waking.value = false
        picture.value = null
    }
}
