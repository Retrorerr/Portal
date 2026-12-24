package app.polarbear

fun main() {
    // Descriptions as OxygenOS writes them.
    check(sessionEnd(13, "o-kill(79)") == SessionEnd.MemoryUse)
    check(sessionEnd(13, "o-kill(70)") == SessionEnd.MemoryUse)
    check(sessionEnd(13, "o-kill(4012)") == SessionEnd.DeviceMemory)
    check(sessionEnd(13, "o-kill(72)") == SessionEnd.PowerSaving)
    check(sessionEnd(13, "o-kill(2)") == SessionEnd.ClearAll)
    check(sessionEnd(13, "o-kill(322)") == SessionEnd.BackgroundLimit)
    check(sessionEnd(10, "o-stop(40)") == null)
    check(sessionEnd(13, "exit_self_13112_10230") == null)

    check(sessionEnd(3, null) == SessionEnd.DeviceMemory)
    check(sessionEnd(9, "excessive cpu") == SessionEnd.BackgroundLimit)
    check(sessionEnd(13, "MemoryLimiter:AnonSwap") == SessionEnd.MemoryUse)
    // The user closed or updated Portal, or it ended by itself.
    for (reason in listOf(1, 4, 5, 6, 10, 11, 16)) check(sessionEnd(reason, "x") == null)
    println("Session end tests passed")
}
