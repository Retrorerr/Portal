package app.polarbear.keyboard

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioManager
import android.media.SoundPool
import android.os.Build
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import java.io.File

/**
 * On a thread of its own: each vibration and sound is a call into another process, which the
 * drawing of the key must not wait for. A key under the finger: a short, crisp tick, softer for letters than for keys that change
 * something. Made of the vibrator's own primitives where it has them.
 */
internal class KeyboardFeel(context: Context) {
    private val audio = context.getSystemService(AudioManager::class.java)
    private val vibrator: Vibrator? = motor(context)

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

    private var pool: SoundPool? = null
    private var lastSound = 0L
    private var nextSound = 0L
    private val sounds = IntArray(KeySounds.size)

    /** Reads the sounds, some time before the first key. */
    fun warm(sound: Int) { if (sound > 0) hand.post(::load) }

    /**
     * Android's own key sounds, played as media: as system sounds they are silent with the ringer,
     * which on many tablets is never on, whatever is chosen here.
     */
    private fun load() {
        if (pool != null) return
        val made = SoundPool.Builder().setMaxStreams(4).setAudioAttributes(
            AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build(),
        ).build()
        pool = made
        val folder = SoundFolders.firstOrNull { File(it, KeySounds[0]).canRead() } ?: return
        KeySounds.forEachIndexed { i, name -> sounds[i] = try { made.load("$folder/$name", 1) } catch (_: Exception) { 0 } }
    }

    /** [haptics] from 0 for none to 3, [sound] from 0 to 100. */
    fun play(feel: KeyFeel, haptics: Int, sound: Int, role: KeyRole?) {
        if (haptics > 0 || sound > 0) hand.post { playNow(feel, haptics, sound, role) }
    }

    private fun playNow(feel: KeyFeel, haptics: Int, sound: Int, role: KeyRole?) {
        if (haptics > 0) {
            if (haptics != level) prepare(haptics)
            try { effects[feel.ordinal]?.let { vibrator?.vibrate(it) } } catch (_: Exception) {}
        }
        if (sound <= 0 || feel != KeyFeel.Tap && feel != KeyFeel.Special) return
        load()
        val now = android.os.SystemClock.uptimeMillis()
        if (now < nextSound) return
        nextSound = now + if (now - lastSound > ASLEEP_AFTER_MS) WAKING_MS else SAME_STEP_MS
        lastSound = now
        val which = when (role) { KeyRole.Space -> 1; KeyRole.Backspace -> 2; KeyRole.Enter -> 3; else -> 0 }
        // As the ear hears it: half way along the slider is half as loud.
        val volume = (sound / 100f) * (sound / 100f)
        val id = sounds[which].takeIf { it != 0 } ?: sounds[0]
        if (id != 0) pool?.play(id, volume, volume, 1, 0, 1f)
        else audio?.playSoundEffect(SystemSounds[which], volume)
    }

    companion object {
        /**
         * Android mixes sound in steps of some 20 ms: two clicks in one step start together and
         * are one click, twice as loud. While it wakes from a silence, that step is longer.
         */
        private const val SAME_STEP_MS = 25L
        private const val WAKING_MS = 80L
        private const val ASLEEP_AFTER_MS = 2500L
        private val KeySounds = listOf("KeypressStandard.ogg", "KeypressSpacebar.ogg", "KeypressDelete.ogg", "KeypressReturn.ogg")
        private val SystemSounds = intArrayOf(
            AudioManager.FX_KEYPRESS_STANDARD, AudioManager.FX_KEYPRESS_SPACEBAR, AudioManager.FX_KEYPRESS_DELETE, AudioManager.FX_KEYPRESS_RETURN,
        )
        private val SoundFolders = listOf("/product/media/audio/ui", "/system/media/audio/ui", "/system_ext/media/audio/ui")

        /** Whether the device can vibrate at all: many tablets cannot. */
        fun vibrates(context: Context): Boolean = motor(context) != null

        private fun motor(context: Context): Vibrator? = try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) context.getSystemService(VibratorManager::class.java)?.defaultVibrator
            else @Suppress("DEPRECATION") (context.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator)
        } catch (_: Exception) { null }?.takeIf { it.hasVibrator() }
    }
}
