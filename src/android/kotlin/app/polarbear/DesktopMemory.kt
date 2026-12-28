package app.polarbear

import java.io.File

/** What the desktop takes up on the device, in bytes, from `hibernate.rs`. */
internal data class DesktopMemory(
    /** Memory and shared graphics buffers, with the little that compressed parts still take. */
    val used: Long,
    /** Of apps that Portal paused, at full size. */
    val asleep: Long,
    /** Of that, what is in storage. */
    val stored: Long,
    /** What pausing apps gave back the last time in the background. */
    val freed: Long,
    /** Written to storage within a day, and the most that may be. */
    val written: Long,
    val writable: Long,
    /** Seconds until paused apps go to storage, 0 for now. */
    val movesIn: Long?,
    val total: Long,
    val available: Long,
    val swap: Long,
    val swapFree: Long,
    /** Little is left for other apps. */
    val low: Boolean,
) {
    /** What Android and its apps take, and what graphics memory only Android can tell apart. */
    val others: Long get() = (total - available - used).coerceAtLeast(0)
    /** What Android compressed, at full size. */
    val swapped: Long get() = swap - swapFree

    companion object {
        /** Less is not worth a word. */
        const val WORTH_TELLING = 100L shl 20

        fun gigabytes(bytes: Long): String = "%.1f GB".format(bytes / (1L shl 30).toFloat())

        /** In the order of the properties. */
        fun of(values: LongArray?): DesktopMemory? = values?.takeIf { it.size == 12 }?.let {
            DesktopMemory(
                it[0], it[1], it[2], it[3], it[4], it[5], it[6].takeIf { time -> time >= 0 },
                it[7], it[8], it[9], it[10], it[11] != 0L,
            )
        }
    }
}

/** The two things to know of a desktop in the background: what it takes up, and what happens to it next. */
internal data class BackgroundNotice(val title: String, val text: String) {
    constructor(memory: DesktopMemory) : this(
        title = "Portal is using ${DesktopMemory.gigabytes(memory.used)} of memory",
        text = next(memory),
    )

    private companion object {
        fun next(memory: DesktopMemory): String {
            val seconds = memory.movesIn
            return when {
                seconds == 0L && memory.low -> "Memory is low. Moving compressed apps to storage now"
                seconds == 0L -> "Moving compressed apps to storage now"
                // A timer for the rest would read as if nothing had been moved.
                memory.stored >= DesktopMemory.WORTH_TELLING ->
                    "${DesktopMemory.gigabytes(memory.stored)} moved to storage"
                seconds != null -> {
                    val minutes = (seconds + 59) / 60
                    "Compressed apps move to storage in $minutes ${if (minutes == 1L) "minute" else "minutes"}"
                }
                memory.asleep >= DesktopMemory.WORTH_TELLING ->
                    "${DesktopMemory.gigabytes(memory.asleep)} of idle apps compressed"
                else -> "Tap to return to your desktop"
            }
        }
    }
}

/** What Portal may do with idle apps in the background. `hibernate.rs` reads it when Portal leaves the screen. */
internal enum class Hibernation(private val word: String?) {
    On(null),
    /** Only in compressed memory. */
    WithoutStorage("memory"),
    Off("off");

    fun save(files: File) {
        val file = File(files, FILE)
        if (word == null) file.delete() else file.writeText("$word\n")
    }

    companion object {
        private const val FILE = "hibernation"

        fun load(files: File): Hibernation {
            val word = runCatching { File(files, FILE).readText().trim() }.getOrNull()
            return entries.firstOrNull { it.word == word } ?: On
        }
    }
}
