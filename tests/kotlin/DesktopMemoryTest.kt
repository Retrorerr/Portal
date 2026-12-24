package app.polarbear

import java.util.Locale
import kotlin.io.path.createTempDirectory

fun main() {
    Locale.setDefault(Locale.ROOT)
    val gb = 1L shl 30
    fun memory(asleep: Long = 0, stored: Long = 0, movesIn: Long = -1, low: Long = 0) = checkNotNull(
        DesktopMemory.of(longArrayOf(gb * 3 / 2, asleep, stored, 0, 0, 8 * gb, movesIn, 12 * gb, 4 * gb, 12 * gb, 9 * gb, low)),
    )
    check(memory().others == gb * 13 / 2 && memory().swapped == 3 * gb)

    fun text(memory: DesktopMemory) = BackgroundNotice(memory).text
    check(BackgroundNotice(memory()).title == "Portal is using 1.5 GB of memory")
    check(text(memory()) == "Tap to return to your desktop")
    check(text(memory(asleep = 3 * gb, movesIn = 481)) == "Compressed apps move to storage in 9 minutes")
    check(text(memory(asleep = 3 * gb, movesIn = 20)) == "Compressed apps move to storage in 1 minute")
    check(text(memory(asleep = 3 * gb, movesIn = 0)) == "Moving compressed apps to storage now")
    check(text(memory(asleep = 3 * gb, movesIn = 0, low = 1)) == "Memory is low. Moving compressed apps to storage now")
    check(text(memory(asleep = 3 * gb, stored = 2 * gb)) == "2.0 GB moved to storage")
    // Memory was low for a while, and the rest is still to go.
    check(text(memory(asleep = 3 * gb, stored = 2 * gb, movesIn = 400)) == "2.0 GB moved to storage")
    check(text(memory(asleep = 3 * gb, stored = 2 * gb, movesIn = 0)) == "Moving compressed apps to storage now")
    // Storage is turned off or has no room.
    check(text(memory(asleep = 3 * gb)) == "3.0 GB of idle apps compressed")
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
