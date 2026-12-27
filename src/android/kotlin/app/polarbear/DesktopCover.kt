package app.polarbear

import android.content.Context
import android.graphics.Bitmap
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Choreographer
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.animation.DecelerateInterpolator
import android.widget.FrameLayout
import android.widget.ImageView
import androidx.compose.ui.graphics.asAndroidBitmap

/**
 * What a window shows while the desktop is in another one: the last picture of
 * it, or [blank] before there is one. It lifts once the desktop has drawn here.
 * Main thread.
 */
internal class DesktopCover(context: Context, private val blank: View) : FrameLayout(context) {
    private val main = Handler(Looper.getMainLooper())
    private val picture = ImageView(context).apply { scaleType = ImageView.ScaleType.FIT_XY }
    private var copy: DesktopSnapshot? = null
    private var lifting = 0

    init {
        // The desktop below must not get a touch meant for a picture.
        isClickable = true
        addView(blank, LayoutParams(MATCH_PARENT, MATCH_PARENT))
        addView(picture, LayoutParams(MATCH_PARENT, MATCH_PARENT))
        visibility = GONE
    }

    /** The desktop may leave the screen, and only now can it be copied. [then] runs once it has been. */
    fun remember(surface: SurfaceView?, then: () -> Unit = {}) {
        if (visibility == VISIBLE) {
            then()
            return
        }
        lateinit var taken: DesktopSnapshot
        taken = DesktopSnapshot.take(surface) {
            // One that was too late for a copy leaves the one from before.
            if (taken.image != null) copy = taken
            then()
        }
    }

    fun show() {
        lifting++
        animate().cancel()
        alpha = 1f
        visibility = VISIBLE
        val image: Bitmap? = copy?.image?.asAndroidBitmap()
        // A picture from before the screen was turned would be stretched.
        val fits = image != null && (width == 0 || (image.width > image.height) == (width > height))
        picture.setImageBitmap(image.takeIf { fits })
        blank.visibility = if (fits) GONE else VISIBLE
    }

    /** Forget the picture, so that [blank] shows. */
    fun forget() {
        copy = null
    }

    /** The desktop is right now: lift once [drawn] tells that this window shows it. */
    fun lift(drawn: () -> Boolean) {
        if (visibility != VISIBLE) return
        val turn = ++lifting
        val began = SystemClock.uptimeMillis()
        val frames = SessionControls.desktopFrames()
        val look = object : Choreographer.FrameCallback {
            override fun doFrame(time: Long) {
                if (turn != lifting) return
                val ready = drawn() && SessionControls.desktopFrames() - frames >= SETTLED_FRAMES
                // An idle desktop has nothing to draw.
                if (!ready && SystemClock.uptimeMillis() - began < PATIENCE_MS) {
                    Choreographer.getInstance().postFrameCallback(this)
                    return
                }
                animate().alpha(0f).setDuration(LIFT_MS).setInterpolator(DecelerateInterpolator()).withEndAction {
                    if (turn == lifting) gone()
                }.start()
            }
        }
        Choreographer.getInstance().postFrameCallback(look)
    }

    private fun gone() {
        visibility = GONE
        picture.setImageBitmap(null)
        copy = null
        main.removeCallbacksAndMessages(null)
    }

    private companion object {
        const val SETTLED_FRAMES = 2
        const val PATIENCE_MS = 700L
        const val LIFT_MS = 160L
    }
}
