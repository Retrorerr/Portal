package app.polarbear

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Typeface
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.animation.PathInterpolator
import android.widget.FrameLayout
import java.lang.ref.WeakReference
import kotlin.math.min

/**
 * The F1–F12 strip shown on the desktop while the physical function-key layer
 * key is held, so you can see that the number row is F keys and which one
 * the desktop just got. It disappears the moment the layer key is let go.
 *
 * Native code decides what each key does (function_keys.rs) and calls
 * [update] from whichever thread the key arrived on; this only draws it. The
 * strip never takes focus or touches.
 */
internal object FunctionKeyStrip {
    private val main = Handler(Looper.getMainLooper())
    private var host = WeakReference<PortalActivity>(null)
    private var strip: StripView? = null

    fun attach(activity: PortalActivity) {
        host = WeakReference(activity)
        nativeAttach()
    }

    /** Any thread: the layer's state after one key, from native code. */
    @JvmStatic
    fun update(layer: Int, held: Boolean, functionKey: Int, down: Boolean, modifiers: Int) {
        main.post { apply(layer, held, functionKey, down, modifiers) }
    }

    /** The window lost the keyboard: the layer can't be held for it any more. */
    fun hide() {
        strip?.dismiss()
        // Native code sends only changes; it must show the strip again on
        // the next hold, even one with the same modifiers.
        nativeHidden()
    }

    private fun apply(layer: Int, held: Boolean, functionKey: Int, down: Boolean, modifiers: Int) {
        if (!held) {
            strip?.dismiss()
            return
        }
        val activity = host.get() ?: return
        val parent = activity.keyStripHost()
        val view = strip?.takeIf { it.parent === parent } ?: StripView(parent.context).also { view ->
            strip?.let { (it.parent as? ViewGroup)?.removeView(it) }
            parent.addView(view, FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.BOTTOM))
            strip = view
        }
        val name = FunctionKeyModifier.entries.firstOrNull { it.evdevCode == layer }?.label ?: "Layer key"
        view.show(name, modifiers, functionKey, down)
    }

    @JvmStatic private external fun nativeAttach()
    @JvmStatic private external fun nativeHidden()

    private class StripView(context: Context) : View(context) {
        private val density = resources.displayMetrics.density
        private val keyNames = arrayOf("1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "-", "=")
        private val down = BooleanArray(12)
        private var lastKey = 0
        private var layerName = ""
        private var modifiers = 0
        private var shown = 0f
        /** Where [shown] is heading: 1 while the layer key is held. */
        private var target = 0f
        private var animator: ValueAnimator? = null
        private val ease = PathInterpolator(0.2f, 0f, 0f, 1f)

        private val panel = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.argb(0xEB, 0x19, 0x1B, 0x1C) }
        private val outline = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE; strokeWidth = density; color = Color.argb(0x24, 0xF1, 0xEB, 0xDD)
        }
        private val keyFill = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.argb(0x16, 0xF1, 0xEB, 0xDD) }
        private val keyLit = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.rgb(0xF0, 0x79, 0x49) }
        private val label = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.rgb(0xF1, 0xEB, 0xDD); textAlign = Paint.Align.CENTER
            typeface = Typeface.create(Typeface.DEFAULT, Typeface.BOLD)
        }
        private val hint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.argb(0xC4, 0xBD, 0xB7, 0xAA) }
        private val combo = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.rgb(0xF1, 0xEB, 0xDD); textAlign = Paint.Align.RIGHT
            typeface = Typeface.create(Typeface.DEFAULT, Typeface.BOLD)
        }
        private val box = RectF()

        init {
            isFocusable = false
            isClickable = false
            importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
            visibility = GONE
        }

        fun show(name: String, held: Int, functionKey: Int, pressed: Boolean) {
            layerName = name
            modifiers = held
            if (target != 1f) {
                // Appearing, or held again while fading out: start clean.
                down.fill(false)
                lastKey = 0
                visibility = VISIBLE
                animate(1f)
            }
            if (functionKey in 1..12) {
                down[functionKey - 1] = pressed
                if (pressed) lastKey = functionKey
            }
            invalidate()
        }

        fun dismiss() {
            if (target != 0f) animate(0f)
        }

        private fun animate(to: Float) {
            target = to
            animator?.cancel()
            animator = ValueAnimator.ofFloat(shown, to).apply {
                duration = if (to > 0f) 140 else 180
                interpolator = ease
                addUpdateListener { shown = it.animatedValue as Float; invalidate() }
                if (to == 0f) addListener(object : android.animation.AnimatorListenerAdapter() {
                    override fun onAnimationEnd(animation: android.animation.Animator) {
                        if (target == 0f) {
                            visibility = GONE
                            down.fill(false)
                            lastKey = 0
                        }
                    }
                })
                start()
            }
        }

        override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
            setMeasuredDimension(MeasureSpec.getSize(widthMeasureSpec), (HEIGHT_DP * density).toInt())
        }

        override fun onDraw(canvas: Canvas) {
            if (shown <= 0f) return
            val d = density
            val margin = 16 * d
            val gap = 6 * d
            val pad = 12 * d
            val keyWidth = min(52 * d, (width - 2 * margin - 2 * pad - 11 * gap) / 12)
            val panelWidth = keyWidth * 12 + gap * 11 + pad * 2
            val headerHeight = 26 * d
            val keyHeight = 50 * d
            val panelHeight = pad + headerHeight + keyHeight + pad
            val left = (width - panelWidth) / 2
            val bottomMargin = 72 * d
            val top = height - bottomMargin - panelHeight + (1f - shown) * 12 * d
            val alpha = (shown * 255).toInt().coerceIn(0, 255)
            canvas.saveLayerAlpha(0f, 0f, width.toFloat(), height.toFloat(), alpha)

            box.set(left, top, left + panelWidth, top + panelHeight)
            canvas.drawRoundRect(box, 18 * d, 18 * d, panel)
            canvas.drawRoundRect(box, 18 * d, 18 * d, outline)

            val baseline = top + pad + 16 * d
            hint.textSize = 12.5f * d
            canvas.drawText("$layerName held", left + pad + 2 * d, baseline, hint)
            combo.textSize = 13.5f * d
            val held = modifierNames()
            val text = when {
                lastKey != 0 && down[lastKey - 1] -> (held + "F$lastKey").joinToString(" + ")
                held.isNotEmpty() -> (held + "…").joinToString(" + ")
                else -> ""
            }
            canvas.drawText(text, left + panelWidth - pad - 2 * d, baseline, combo)

            val keysTop = top + pad + headerHeight
            for (index in 0 until 12) {
                val x = left + pad + index * (keyWidth + gap)
                box.set(x, keysTop, x + keyWidth, keysTop + keyHeight)
                canvas.drawRoundRect(box, 10 * d, 10 * d, if (down[index]) keyLit else keyFill)
                label.textSize = 15f * d
                label.color = Color.rgb(0xF1, 0xEB, 0xDD)
                canvas.drawText("F${index + 1}", box.centerX(), keysTop + 24 * d, label)
                label.textSize = 11f * d
                label.color = if (down[index]) Color.rgb(0xF1, 0xEB, 0xDD) else Color.argb(0xC4, 0xBD, 0xB7, 0xAA)
                canvas.drawText(keyNames[index], box.centerX(), keysTop + 41 * d, label)
            }
            canvas.restore()
        }

        private fun modifierNames(): List<String> = buildList {
            if (modifiers and KeyEvent.META_CTRL_ON != 0) add("Ctrl")
            if (modifiers and KeyEvent.META_ALT_ON != 0) add("Alt")
            if (modifiers and KeyEvent.META_SHIFT_ON != 0) add("Shift")
            if (modifiers and KeyEvent.META_META_ON != 0) add("Meta")
        }

        companion object {
            /** Panel plus the gap above Plasma's panel. */
            const val HEIGHT_DP = 72 + 12 + 26 + 50 + 12 + 16
        }
    }
}
