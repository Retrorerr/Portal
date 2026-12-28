package app.polarbear.keyboard

import android.content.Context
import android.media.AudioManager
import android.os.Build
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager

/**
 * On a thread of its own: each vibration and sound is a call into another process, which the
 * drawing of the key must not wait for. A key under the finger: a short, crisp tick, softer for letters than for keys that change
 * something. Made of the vibrator's own primitives where it has them.
 */
internal class KeyboardFeel(context: Context) {
    private val audio = context.getSystemService(AudioManager::class.java)
    private val vibrator: Vibrator? = try {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) context.getSystemService(VibratorManager::class.java)?.defaultVibrator
        else @Suppress("DEPRECATION") (context.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator)
    } catch (_: Exception) { null }?.takeIf { it.hasVibrator() }

    private val hand = android.os.Handler(
        android.os.HandlerThread("portal-feel", android.os.Process.THREAD_PRIORITY_URGENT_DISPLAY).apply { start() }.looper,
    )
    private var level = -1
    private var effects = arrayOfNulls<VibrationEffect>(KeyFeel.entries.size)

    private fun prepare(level: Int) {
        this.level = level
        val vibrator = vibrator ?: return
        val strength = when (level) { 1 -> 0.35f; 2 -> 0.6f; else -> 1f }
        for (feel in KeyFeel.entries) effects[feel.ordinal] = try { effect(vibrator, feel, strength) } catch (_: Exception) { null }
    }

    private fun effect(vibrator: Vibrator, feel: KeyFeel, strength: Float): VibrationEffect? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
            vibrator.areAllPrimitivesSupported(VibrationEffect.Composition.PRIMITIVE_CLICK, VibrationEffect.Composition.PRIMITIVE_TICK)
        ) {
            val (primitive, scale) = when (feel) {
                KeyFeel.Tap -> VibrationEffect.Composition.PRIMITIVE_TICK to 0.75f
                KeyFeel.Special -> VibrationEffect.Composition.PRIMITIVE_TICK to 1f
                KeyFeel.Step -> VibrationEffect.Composition.PRIMITIVE_TICK to 0.35f
                KeyFeel.Hold -> VibrationEffect.Composition.PRIMITIVE_CLICK to 0.6f
            }
            return VibrationEffect.startComposition().addPrimitive(primitive, scale * strength).compose()
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) return when (feel) {
            KeyFeel.Hold -> VibrationEffect.createPredefined(VibrationEffect.EFFECT_CLICK)
            // A plain motor smears many small steps into one long buzz.
            KeyFeel.Step -> null
            else -> VibrationEffect.createPredefined(VibrationEffect.EFFECT_TICK)
        }
        if (feel == KeyFeel.Step) return null
        val amplitude = if (vibrator.hasAmplitudeControl()) (150 * strength).toInt().coerceIn(1, 255) else VibrationEffect.DEFAULT_AMPLITUDE
        return VibrationEffect.createOneShot(if (feel == KeyFeel.Hold) 16 else 10, amplitude)
    }

    fun play(feel: KeyFeel, haptics: Int, sound: Boolean, role: KeyRole?) {
        if (haptics > 0 || sound) hand.post { playNow(feel, haptics, sound, role) }
    }

    private fun playNow(feel: KeyFeel, haptics: Int, sound: Boolean, role: KeyRole?) {
        if (haptics > 0) {
            if (haptics != level) prepare(haptics)
            try { effects[feel.ordinal]?.let { vibrator?.vibrate(it) } } catch (_: Exception) {}
        }
        if (sound && (feel == KeyFeel.Tap || feel == KeyFeel.Special)) audio?.playSoundEffect(when (role) {
            KeyRole.Space -> AudioManager.FX_KEYPRESS_SPACEBAR
            KeyRole.Backspace -> AudioManager.FX_KEYPRESS_DELETE
            KeyRole.Enter -> AudioManager.FX_KEYPRESS_RETURN
            else -> AudioManager.FX_KEYPRESS_STANDARD
        }, 0.6f)
    }
}
