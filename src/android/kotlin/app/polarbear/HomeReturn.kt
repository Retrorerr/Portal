package app.polarbear

import android.animation.ValueAnimator
import android.os.PowerManager
import android.view.View
import android.view.animation.DecelerateInterpolator

/**
 * The desktop coming back from an Android app while Portal is the Home app: it
 * settles into place as Android shrinks the app away. Main thread.
 *
 * The timing is Lawnchair's, from LawnchairFloatingSurfaceView.kt (GPL-3.0) and
 * AOSP's QuickstepTransitionManager (Apache-2.0). Its home screen grows from
 * smaller than the screen; the desktop fills the screen to its edges, so it
 * comes from larger instead and never shows what is behind it.
 */
internal class HomeReturn(private val desktop: View) {
    private var left = false

    /** The desktop left the screen. A screen that went dark brings it back as it was. */
    fun leaving() {
        val power = desktop.context.getSystemService(PowerManager::class.java)
        left = power?.isInteractive != false
        rest()
    }

    fun returning() {
        if (!left) return
        left = false
        if (!HomeApp.on || ComposeOverlay.isShowing() || !ValueAnimator.areAnimatorsEnabled()) return
        desktop.scaleX = FROM
        desktop.scaleY = FROM
        desktop.animate().scaleX(1f).scaleY(1f).setDuration(DURATION_MS)
            .setInterpolator(DecelerateInterpolator(1.5f)).withEndAction(::rest).start()
    }

    /** Puts the desktop exactly in place, also when something ends the animation early. */
    fun rest() {
        desktop.animate().cancel()
        desktop.scaleX = 1f
        desktop.scaleY = 1f
    }

    private companion object {
        const val FROM = 1.06f
        /** Lawnchair's three times 350 ms is for icons; a whole desktop still moving then feels late. */
        const val DURATION_MS = 525L
    }
}
