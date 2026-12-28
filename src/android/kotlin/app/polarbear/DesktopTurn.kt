package app.polarbear

import android.graphics.Bitmap
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.view.Choreographer
import android.view.PixelCopy
import android.view.SurfaceView

/**
 * Android turns the screen by turning a picture of it into the new one, once
 * every window says it has drawn. This says so for the desktop when Linux has
 * drawn it for the turned screen, all of it: a shell's wallpaper comes a few
 * frames after the first, which are black where it will be. Main thread.
 */
internal class DesktopTurn {
    private val main = Handler(Looper.getMainLooper())
    private val limit = Runnable { finish("time limit") }
    private var rotation: Int? = null
    private var finished: Runnable? = null
    private var turn = 0
    private var began = 0L

    /** [surface] is null when it shows no desktop, or something covers it. */
    fun redraw(surface: SurfaceView?, displayRotation: Int?, drawingFinished: Runnable) {
        finish("another redraw")
        val turned = rotation != null && displayRotation != rotation
        rotation = displayRotation
        val native = surface?.holder?.surface
        if (!turned || native == null || !SessionControls.desktopRenderedOn(native)) {
            drawingFinished.run()
            return
        }
        finished = drawingFinished
        began = SystemClock.uptimeMillis()
        main.postDelayed(limit, LIMIT_MS)
        val mine = ++turn
        // What is in the surface is still the desktop from before the turn.
        blackness(surface, mine) { before -> await(surface, mine, before) }
    }

    fun finish(reason: String) {
        val done = finished ?: return
        finished = null
        turn++
        main.removeCallbacks(limit)
        Log.i(TAG, "desktop turned after ${SystemClock.uptimeMillis() - began}ms ($reason)")
        done.run()
    }

    private fun await(surface: SurfaceView, mine: Int, before: Float) {
        Choreographer.getInstance().postFrameCallback {
            if (mine != turn) return@postFrameCallback
            val frame = surface.holder.surfaceFrame
            if (!SessionControls.desktopRenderedFor(frame.width(), frame.height())) {
                await(surface, mine, before)
            } else {
                blackness(surface, mine) { now ->
                    if (now <= before + MORE_BLACK) finish("drawn") else await(surface, mine, before)
                }
            }
        }
    }

    /** How much of the picture in [surface] is black, for as long as this turn lasts. */
    private fun blackness(surface: SurfaceView, mine: Int, then: (Float) -> Unit) {
        val sample = Bitmap.createBitmap(SAMPLE, SAMPLE, Bitmap.Config.ARGB_8888)
        try {
            PixelCopy.request(surface, sample, { code ->
                if (mine != turn) return@request
                if (code != PixelCopy.SUCCESS) {
                    finish("no copy: $code")
                    return@request
                }
                val pixels = IntArray(SAMPLE * SAMPLE)
                sample.getPixels(pixels, 0, SAMPLE, 0, 0, SAMPLE, SAMPLE)
                then(pixels.count { it and 0xfcfcfc == 0 } / pixels.size.toFloat())
            }, main)
        } catch (_: IllegalArgumentException) {
            finish("no surface")
        }
    }

    private companion object {
        const val TAG = "PortalDesktopTurn"
        const val SAMPLE = 32
        const val MORE_BLACK = 0.04f
        const val LIMIT_MS = 700L
    }
}
