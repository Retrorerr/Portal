package app.polarbear

import android.view.SurfaceView
import android.view.ViewGroup.LayoutParams
import android.widget.FrameLayout
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.platform.ComposeView
import app.polarbear.setup.PortalTheme
import app.polarbear.setup.WakingVeil
import app.polarbear.setup.components.PortalUiDensity

/**
 * The moment a desktop with large apps takes to wake (`hibernate.rs`). A veil
 * covers it, and lifts by itself once those the user is back for go on.
 * Main thread.
 */
internal object DesktopSleep {
    @JvmStatic private external fun nativeWaitAhead(): Long
    @JvmStatic private external fun nativeWaking(): Boolean
    @JvmStatic private external fun nativeMemory(look: Boolean): LongArray?
    @JvmStatic private external fun nativeProtectDesktop()

    /** Android's own animation covers a shorter wait. */
    private const val WORTH_A_VEIL_MS = 400L

    /** The desktop as it was left. */
    private var picture: ImageBitmap? = null
    private var veil: ComposeView? = null

    /**
     * What a desktop in the background holds, or null for one on screen, unless
     * asked to [look] now, which takes a few milliseconds.
     */
    fun memory(look: Boolean): DesktopMemory? =
        try { DesktopMemory.of(nativeMemory(look)) } catch (_: UnsatisfiedLinkError) { null }

    /** While memory is low, has Linux end a large app before the desktop. Takes a few milliseconds then. */
    fun protectDesktop() = try { nativeProtectDesktop() } catch (_: UnsatisfiedLinkError) {}

    /** Whether apps the user is back for still sleep. */
    fun waking(): Boolean = try { nativeWaking() } catch (_: UnsatisfiedLinkError) { false }

    /** Portal may leave the screen, and only now can its desktop be copied. */
    fun leaving(surface: SurfaceView?) {
        if (veil == null) Workspaces.copyForFrost(surface) { picture = it }
    }

    /** Portal is about to draw its first frame on screen again. */
    fun returning(activity: PortalActivity) {
        over()
        val wait = try { nativeWaitAhead() } catch (_: UnsatisfiedLinkError) { 0L }
        if (wait < WORTH_A_VEIL_MS || ComposeOverlay.isShowing()) return
        val screen = activity.resources.displayMetrics
        val left = picture?.takeIf { (it.width > it.height) == (screen.widthPixels > screen.heightPixels) }
        val view = ComposeView(activity)
        view.setContent {
            PortalTheme { PortalUiDensity { WakingVeil(left, onGone = ::over) } }
        }
        activity.overlayHost().addView(view, FrameLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        veil = view
        val rate = activity.highRefreshTargetMillihz() / 1000f
        if (rate > 0f) view.post { ComposeOverlay.requestFrameRate(view, rate) }
    }

    /** Portal is off the screen, or the veil has lifted. */
    fun over() {
        val view = veil ?: return
        veil = null
        (view.parent as? FrameLayout)?.removeView(view)
        view.disposeComposition()
    }
}
