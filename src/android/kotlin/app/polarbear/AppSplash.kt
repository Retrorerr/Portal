package app.polarbear

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RadialGradient
import android.graphics.Shader
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.util.TypedValue
import android.view.Choreographer
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.math.PI
import kotlin.math.sin

/**
 * A Linux app on its way: its icon in a glow of its own colour. Plain views,
 * so it is there in the card's first frame.
 */
@SuppressLint("ViewConstructor")
internal class AppSplash(context: Context, app: LinuxApps.App) : FrameLayout(context) {
    private val density = resources.displayMetrics.density
    private val glow = Glow(context)
    private val icon = ImageView(context)
    private val line = TextView(context).apply {
        setTextColor(INK)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
        typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
        gravity = Gravity.CENTER
        text = app.name
        alpha = 0f
    }

    private val name = app.name
    private val choice = TextView(context).apply {
        setTextColor(BACKGROUND)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
        typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
        gravity = Gravity.CENTER
        val side = (22 * density).toInt()
        setPadding(side, side / 2, side, side / 2)
        background = GradientDrawable().apply {
            setColor(INK)
            cornerRadius = 100 * density
        }
        visibility = GONE
    }

    init {
        setBackgroundColor(BACKGROUND)
        addView(glow, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        val middle = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            val side = (96 * density).toInt()
            addView(icon, LinearLayout.LayoutParams(side, side))
            addView(line, LinearLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT).apply {
                topMargin = (20 * density).toInt()
                marginStart = (32 * density).toInt()
                marginEnd = marginStart
            })
            addView(choice, LinearLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT).apply { topMargin = (24 * density).toInt() })
        }
        addView(middle, LayoutParams(WRAP_CONTENT, WRAP_CONTENT, Gravity.CENTER))
        // Only for a start that takes a moment: a quick one would flash it.
        line.animate().alpha(0.72f).setStartDelay(500).setDuration(300).start()
    }

    fun setIcon(bitmap: Bitmap?) {
        glow.breathe(true)
        if (bitmap == null) {
            line.animate().setStartDelay(0).start()
            return
        }
        icon.setImageBitmap(bitmap)
        icon.alpha = 0f
        icon.scaleX = 0.92f
        icon.scaleY = 0.92f
        icon.animate().alpha(1f).scaleX(1f).scaleY(1f).setDuration(220).start()
        glow.colour = colourOf(bitmap)
    }

    fun say(text: String) {
        glow.breathe(false)
        line.animate().cancel()
        line.text = text
        line.alpha = 0.9f
    }

    /** A question before the app can open. */
    fun ask(text: String, button: String, agreed: () -> Unit) {
        say(text)
        if (choice.visibility == VISIBLE) return
        choice.text = button
        choice.visibility = VISIBLE
        choice.setOnClickListener {
            withdraw()
            agreed()
        }
    }

    /** The question is answered, here or by another card. */
    fun withdraw() {
        if (choice.visibility == VISIBLE) moving()
    }

    /** Nobody sees it. */
    fun still() = wait(false)

    /** The app is on its way. */
    fun moving() = wait(true)

    private fun wait(breathing: Boolean) {
        choice.visibility = GONE
        line.text = name
        glow.breathe(breathing)
    }

    override fun onDetachedFromWindow() {
        super.onDetachedFromWindow()
        glow.breathe(false)
    }

    /** The most telling colour of an icon. */
    private fun colourOf(bitmap: Bitmap): Int {
        val small = Bitmap.createScaledBitmap(bitmap, 24, 24, true)
        val hsv = FloatArray(3)
        var best = INK
        var strongest = 0f
        val seen = HashMap<Int, Float>()
        for (y in 0 until small.height) for (x in 0 until small.width) {
            val pixel = small.getPixel(x, y)
            if (pixel ushr 24 < 128) continue
            android.graphics.Color.colorToHSV(pixel, hsv)
            val weight = hsv[1] * hsv[2]
            val hue = (hsv[0] / 24).toInt()
            val sum = (seen[hue] ?: 0f) + weight
            seen[hue] = sum
            if (sum > strongest) {
                strongest = sum
                best = pixel
            }
        }
        return best or (0xFF shl 24)
    }

    private class Glow(context: Context) : View(context), Choreographer.FrameCallback {
        var colour = INK
            set(value) {
                field = value
                shader()
            }
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.DITHER_FLAG)
        private var breathing = false
        private var began = 0L

        fun breathe(on: Boolean) {
            if (on == breathing) return
            breathing = on
            if (on) Choreographer.getInstance().postFrameCallback(this)
        }

        override fun doFrame(time: Long) {
            if (!breathing) return
            if (began == 0L) began = time
            invalidate()
            Choreographer.getInstance().postFrameCallback(this)
        }

        override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) = shader()

        private fun shader() {
            if (width == 0) return
            val rgb = colour and 0xFFFFFF
            paint.shader = RadialGradient(
                width / 2f, height / 2f, minOf(width, height) * 0.62f,
                intArrayOf(rgb or (0x52 shl 24), rgb or (0x1C shl 24), rgb), floatArrayOf(0f, 0.45f, 1f), Shader.TileMode.CLAMP,
            )
            invalidate()
        }

        override fun onDraw(canvas: Canvas) {
            val at = if (began == 0L) 0f else ((System.nanoTime() - began) / 1e9f) % PERIOD_S / PERIOD_S
            paint.alpha = (200 + 55 * sin(at * 2 * PI)).toInt()
            canvas.drawRect(0f, 0f, width.toFloat(), height.toFloat(), paint)
        }
    }

    companion object {
        const val BACKGROUND = 0xFF191B1C.toInt()
        private const val INK = 0xFFF2EDE4.toInt()
        private const val PERIOD_S = 2.6f
    }
}
