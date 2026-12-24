package app.polarbear

/** Why Android, or the phone maker's own app killer, ended Portal while a desktop was running. */
internal enum class SessionEnd { MemoryUse, DeviceMemory, PowerSaving, ClearAll, BackgroundLimit }

// android.app.ApplicationExitInfo's reasons, which older devices lack.
private const val REASON_EXIT_SELF = 1
private const val REASON_SIGNALED = 2
private const val REASON_LOW_MEMORY = 3
private const val REASON_EXCESSIVE_RESOURCE_USAGE = 9
private const val REASON_OTHER = 13
private const val REASON_FREEZER = 14

/** OxygenOS, ColorOS and realme UI name the rule that chose the app: "o-kill(79)". */
private val OPLUS_RULE = Regex("""\bo-(?:kill|stop)\((\d+)\)""")

/**
 * Reads one of Android's exit records. Null when nobody needs telling: the
 * user closed Portal, updated it, or it crashed, which the next launch
 * handles by itself.
 */
internal fun sessionEnd(reason: Int, description: String?): SessionEnd? {
    val text = description.orEmpty()
    OPLUS_RULE.find(text)?.let { match ->
        return when (match.groupValues[1].toIntOrNull()) {
            70, 79 -> SessionEnd.MemoryUse
            4010, 4012 -> SessionEnd.DeviceMemory
            72 -> SessionEnd.PowerSaving
            2 -> SessionEnd.ClearAll
            40 -> null // Swiped away.
            else -> SessionEnd.BackgroundLimit
        }
    }
    return when {
        text.contains("MemoryLimiter", ignoreCase = true) -> SessionEnd.MemoryUse
        // Portal's own end, or a kill OxygenOS traced back to its sender.
        reason == REASON_EXIT_SELF || text.contains("exit_self") -> null
        reason == REASON_LOW_MEMORY -> SessionEnd.DeviceMemory
        reason == REASON_SIGNALED || reason == REASON_EXCESSIVE_RESOURCE_USAGE ||
            reason == REASON_OTHER || reason == REASON_FREEZER -> SessionEnd.BackgroundLimit
        else -> null
    }
}
