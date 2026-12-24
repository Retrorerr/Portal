package app.polarbear

import java.io.File

/** What the desktop and its apps hold, in bytes. */
internal data class DesktopMemory(
    /** In memory, hibernated apps included. */
    val used: Long,
    /** Of apps that hibernate, wherever it is. */
    val asleep: Long,
    /** Of that, what is in storage. */
    val stored: Long,
    /** Written to storage for it within a day, and the most that may be. */
    val written: Long,
    val writable: Long,
    val device: Long,
) {
    /** For the notification while Portal is in the background. */
    fun summary(): String {
        val using = "Using ${gigabytes(used)} of memory"
        return when {
            stored >= WORTH_TELLING -> "$using, ${gigabytes(stored)} more is in storage"
            asleep >= WORTH_TELLING -> "$using, ${gigabytes(asleep)} of it hibernated"
            else -> using
        }
    }

    companion object {
        private const val WORTH_TELLING = 100L shl 20

        fun gigabytes(bytes: Long): String = "%.1f GB".format(bytes / (1L shl 30).toFloat())

        /** From `hibernate.rs`, in the order of the properties. */
        fun of(values: LongArray?): DesktopMemory? = values?.takeIf { it.size == 6 }?.let {
            DesktopMemory(it[0], it[1], it[2], it[3], it[4], it[5])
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
