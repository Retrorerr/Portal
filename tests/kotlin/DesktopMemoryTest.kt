package app.polarbear

import java.util.Locale
import kotlin.io.path.createTempDirectory

fun main() {
    Locale.setDefault(Locale.ROOT)
    val gb = 1L shl 30
    fun memory(used: Long, asleep: Long, stored: Long) =
        checkNotNull(DesktopMemory.of(longArrayOf(used, asleep, stored, 0, 8 * gb, 12 * gb)))
    check(memory(gb * 3 / 2, 0, 0).summary() == "Using 1.5 GB of memory")
    check(memory(4 * gb, 3 * gb, 0).summary() == "Using 4.0 GB of memory, 3.0 GB of it hibernated")
    check(memory(gb, 3 * gb, 3 * gb).summary() == "Using 1.0 GB of memory, 3.0 GB more is in storage")
    check(DesktopMemory.of(null) == null && DesktopMemory.of(longArrayOf(1)) == null)

    val files = createTempDirectory().toFile()
    check(Hibernation.load(files) == Hibernation.On)
    for (choice in Hibernation.entries + Hibernation.On) {
        choice.save(files)
        check(Hibernation.load(files) == choice)
    }
    files.deleteRecursively()
    println("Desktop memory tests passed")
}
