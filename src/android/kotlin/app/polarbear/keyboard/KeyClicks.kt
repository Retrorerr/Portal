package app.polarbear.keyboard

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.os.Process
import android.os.SystemClock
import android.util.Log
import java.io.File
import kotlin.math.PI
import kotlin.math.exp
import kotlin.math.sin

/**
 * The sound under each key: Android's own, written into one stream that runs while someone types.
 *
 * Not a SoundPool: Android fades in each player it starts again, and a click is over before the
 * fade is, so every other one was ten times quieter; two started close together were twice as loud.
 * Played as media: system sounds are silent with the ringer, which on many tablets is never on.
 */
internal class KeyClicks {
    private val lock = Object()
    private var next = -1
    private var volume = 0f
    private var lastKey = 0L
    private var thread: Thread? = null

    /** Reads the sounds, some time before the first key. */
    fun warm() = synchronized(lock) {
        if (thread == null) thread = Thread(::run, "portal-clicks").apply { isDaemon = true; start() }
    }

    /** [which] counts through [Files]; [volume] is from 0 to 1. */
    fun play(which: Int, volume: Float) = synchronized(lock) {
        warm()
        next = which; this.volume = volume; lastKey = SystemClock.uptimeMillis()
        lock.notifyAll()
    }

    private fun run() {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        val rate = AudioTrack.getNativeOutputSampleRate(AudioManager.STREAM_MUSIC).takeIf { it > 0 } ?: 48_000
        val sounds = Files.map { name -> Folders.map { File(it, name) }.firstOrNull { it.canRead() }?.let { read(it, rate) } ?: madeUp(rate) }
        while (true) {
            synchronized(lock) { while (next < 0) lock.wait() }
            try { stream(rate, sounds) } catch (e: Exception) {
                Log.w("PortalKeyboard", "no key sounds", e)
                synchronized(lock) { next = -1 }
            }
        }
    }

    /** Runs from a first key until the last one is a while ago. */
    private fun stream(rate: Int, sounds: List<ShortArray>) {
        val block = ShortArray(rate / 250)
        val format = AudioFormat.Builder().setSampleRate(rate).setEncoding(AudioFormat.ENCODING_PCM_16BIT).setChannelMask(AudioFormat.CHANNEL_OUT_MONO).build()
        val least = AudioTrack.getMinBufferSize(rate, AudioFormat.CHANNEL_OUT_MONO, AudioFormat.ENCODING_PCM_16BIT) / 2
        val most = maxOf(rate / 8, least * 2)
        val track = AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build(),
            )
            .setAudioFormat(format).setTransferMode(AudioTrack.MODE_STREAM)
            .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
            .setBufferSizeInBytes(most * 2)
            .build()
        try {
            // It starts once full, and with silence, so nothing of the first click is lost.
            // The fast path takes it a few milliseconds at a time, the ordinary one much more.
            val fast = track.performanceMode == AudioTrack.PERFORMANCE_MODE_LOW_LATENCY
            var ahead = track.setBufferSizeInFrames(if (fast) block.size * BLOCKS_AHEAD else least * 2)
            repeat(ahead / block.size) { track.write(block, 0, block.size, AudioTrack.WRITE_NON_BLOCKING) }
            track.play()
            var gaps = 0
            var sound = sounds[0]
            var at = sound.size
            var gain = 0f
            while (true) {
                synchronized(lock) {
                    // A new click takes the place of the last, never on top of it.
                    if (next >= 0) { sound = sounds[next]; at = 0; gain = volume; next = -1 }
                    else if (at >= sound.size && SystemClock.uptimeMillis() - lastKey > REST_MS) return
                }
                for (i in block.indices) block[i] = if (at < sound.size) (sound[at++] * gain).toInt().toShort() else 0
                if (track.write(block, 0, block.size) < 0) return
                if (track.underrunCount > gaps) {
                    gaps = track.underrunCount
                    ahead = track.setBufferSizeInFrames(minOf(ahead + block.size, most))
                }
            }
        } finally {
            track.release()
        }
    }

    /** One of Android's sounds as plain samples at [rate], or null. */
    private fun read(file: File, rate: Int): ShortArray? {
        val source = MediaExtractor()
        var codec: MediaCodec? = null
        try {
            source.setDataSource(file.path)
            var format = source.getTrackFormat(0)
            source.selectTrack(0)
            val decoder = MediaCodec.createDecoderByType(format.getString(MediaFormat.KEY_MIME) ?: return null).also { codec = it }
            decoder.configure(format, null, null, 0)
            decoder.start()
            var samples = ShortArray(0)
            val info = MediaCodec.BufferInfo()
            var fed = false
            val until = SystemClock.uptimeMillis() + 2000
            while (SystemClock.uptimeMillis() < until) {
                if (!fed) {
                    val slot = decoder.dequeueInputBuffer(10_000)
                    if (slot >= 0) {
                        val size = source.readSampleData(decoder.getInputBuffer(slot) ?: return null, 0)
                        fed = size < 0
                        decoder.queueInputBuffer(slot, 0, maxOf(size, 0), source.sampleTime.coerceAtLeast(0), if (fed) MediaCodec.BUFFER_FLAG_END_OF_STREAM else 0)
                        source.advance()
                    }
                }
                val slot = decoder.dequeueOutputBuffer(info, 10_000)
                if (slot < 0) continue
                val some = decoder.getOutputBuffer(slot)?.order(java.nio.ByteOrder.nativeOrder())?.asShortBuffer()
                if (some != null && info.size > 0) samples += ShortArray(info.size / 2).also { some.get(it) }
                decoder.releaseOutputBuffer(slot, false)
                if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) break
            }
            format = decoder.outputFormat
            val channels = format.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
            val step = format.getInteger(MediaFormat.KEY_SAMPLE_RATE).toFloat() / rate
            val frames = samples.size / channels
            if (frames == 0) return null
            return ShortArray((frames / step).toInt().coerceAtMost(rate / 5)) { i ->
                val from = i * step
                val here = from.toInt()
                val a = samples[here * channels]; val b = samples[minOf(here + 1, frames - 1) * channels]
                (a + (b - a) * (from - here)).toInt().toShort()
            }
        } catch (e: Exception) {
            Log.w("PortalKeyboard", "cannot read $file", e)
            return null
        } finally {
            try { codec?.release() } catch (_: Exception) {}
            source.release()
        }
    }

    /** For a device without them: a short, dull tick. */
    private fun madeUp(rate: Int) = ShortArray(rate / 100) { i ->
        val time = i.toDouble() / rate
        (2700 * sin(2 * PI * 1800 * time) * exp(-time * 900)).toInt().toShort()
    }

    companion object {
        const val LETTER = 0
        const val SPACE = 1
        const val BACKSPACE = 2
        const val ENTER = 3
        private val Files = listOf("KeypressStandard.ogg", "KeypressSpacebar.ogg", "KeypressDelete.ogg", "KeypressReturn.ogg")
        private val Folders = listOf("/product/media/audio/ui", "/system/media/audio/ui", "/system_ext/media/audio/ui")
        /** Of 4 ms each. */
        private const val BLOCKS_AHEAD = 4
        private const val REST_MS = 3000L
    }
}
