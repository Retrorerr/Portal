package app.polarbear.setup

// Plain-language reading of the native install snapshot. The native side
// reports overall progress (download 5..45, verify 45..52, unpack 52..70,
// configure 70..99, finish 99..100) and a technical message; the setup
// screen and the progress notification both show this instead.

/** The four steps the user sees, in order. */
val INSTALL_STEP_TITLES = listOf("Download", "Unpack", "Set up", "Finish")

data class InstallStep(
    /** Index into [INSTALL_STEP_TITLES]. */
    val index: Int,
    /** What Portal is doing, stable while it keeps doing it. */
    val label: String,
    /** The live count that goes with [label], if any ("58 of 964 MB"). */
    val figure: String? = null,
    /** Portal is waiting on the network rather than working. */
    val waiting: Boolean = false,
) {
    /** One line for places that cannot animate the figure on its own. */
    val detail: String get() = figure?.let { "$label · $it" } ?: "$label…"
}

private val DOWNLOADED = Regex("""Downloading (.+?) runtime: (\d+) / (\d+) MiB""")
private val EXTRACTED = Regex("""Extracting (.+?) runtime: (\d+) entries""")
private val STAGE = Regex("""(?:Configuring Portal \(|Portal setup stage complete: )([a-z0-9-]+)""")
private val APP = Regex("""Installing optional app (\d+) of (\d+): (.+) \((downloading|installing)\)""")
private val STEAM_CLIENT = Regex("""Downloading Steam client(?:: (\d+) / (\d+) MB)?""")
// Match the display names reported by the Arch installer, including AUR combinations.
private const val ARCH_TARGET = """((?:AUR and )?(?:[^:()]+?)(?: \(Hyprland\))?)"""
private val ARCH_EXTRAS_DL = Regex("""Setting up $ARCH_TARGET: downloading (\d+) / (\d+) MB""")
private val ARCH_EXTRAS_DL_OPEN = Regex("""Setting up $ARCH_TARGET: downloading \((\d+) MB\)""")
private val ARCH_EXTRAS_INSTALL = Regex("""Setting up $ARCH_TARGET: installing (\d+) of (\d+)""")
private val ARCH_EXTRAS_PHASE = Regex("""Setting up $ARCH_TARGET(?: \(([^)]+)\))?$""")
private val NEXTKDE_BUILD_STEP = Regex("""Building NextKde Shell: (\d+) of (\d+)""")

fun installStep(progress: Int, message: String, distroLabel: String = "Debian"): InstallStep {
    val index = when {
        progress < 45 -> 0
        progress < 70 -> 1
        progress < 99 -> 2
        else -> 3
    }
    if (message.contains("arch-keyring")) return InstallStep(index, "Setting up Arch package keys")
    if (message.startsWith("Waiting for an internet connection")) {
        return InstallStep(index, "Waiting for an internet connection", waiting = true)
    }
    if (message.startsWith("Something went wrong")) {
        return InstallStep(index, "Something went wrong, trying again")
    }
    DOWNLOADED.find(message)?.let { match ->
        val (distro, done, total) = match.destructured
        return InstallStep(index, "Downloading $distro", "${mb(done)} of ${mb(total)} MB")
    }
    EXTRACTED.find(message)?.let { match ->
        val distro = match.groupValues[1]
        val count = match.groupValues[2].toIntOrNull() ?: 0
        return InstallStep(index, "Unpacking $distro", "${"%,d".format(count)} files")
    }
    // Optional apps, one at a time: "Downloading GIMP · 3 of 9".
    APP.find(message)?.let { match ->
        val (number, count, name, action) = match.destructured
        val verb = if (action == "installing") "Installing" else "Downloading"
        return InstallStep(index, "$verb $name", "$number of $count")
    }
    STEAM_CLIENT.find(message)?.let { match ->
        val (done, total) = match.destructured
        val figure = if ((total.toLongOrNull() ?: 0L) > 0L) "$done of $total MB" else null
        return InstallStep(index, "Downloading Steam", figure)
    }
    ARCH_EXTRAS_DL.find(message)?.let { match ->
        val (target, done, total) = match.destructured
        return InstallStep(index, "Downloading $target", "$done of $total MB")
    }
    ARCH_EXTRAS_DL_OPEN.find(message)?.let { match ->
        val (target, done) = match.destructured
        return InstallStep(index, "Downloading $target", "$done MB")
    }
    ARCH_EXTRAS_INSTALL.find(message)?.let { match ->
        val (target, done, total) = match.destructured
        return InstallStep(index, "Installing $target", "$done of $total")
    }
    if (message.startsWith("Configuring Caelestia Shell")) {
        return InstallStep(index, "Configuring Caelestia Shell")
    }
    if (message.startsWith("Configuring Noctalia Shell")) {
        return InstallStep(index, "Configuring Noctalia Shell")
    }
    if (message.startsWith("Downloading NextKde Shell")) {
        return InstallStep(index, "Downloading NextKde Shell")
    }
    NEXTKDE_BUILD_STEP.find(message)?.let { match ->
        val (done, total) = match.destructured
        return InstallStep(index, "Building NextKde Shell", "$done of $total")
    }
    if (message.startsWith("Building NextKde Shell")) {
        return InstallStep(index, "Building NextKde Shell")
    }
    if (message.startsWith("Configuring NextKde Shell")) {
        return InstallStep(index, "Configuring NextKde Shell")
    }
    ARCH_EXTRAS_PHASE.find(message)?.let { match ->
        val target = match.groupValues[1]
        val phase = match.groupValues[2]
        val label = when (phase) {
            "downloading" -> "Downloading $target"
            "installing" -> "Installing $target"
            else -> "Setting up $target"
        }
        return InstallStep(index, label)
    }
    if (message.startsWith("Installing optional apps")) {
        return InstallStep(index, "Getting your apps ready")
    }
    val label = when (index) {
        0 -> "Downloading $distroLabel"
        1 -> if (progress < 52) "Checking the download" else "Unpacking $distroLabel"
        2 -> when (STAGE.find(message)?.groupValues?.get(1)) {
            "mesa-kgsl-layer", "flatpak-gl", "va-layer", "omarchy-gpu" -> "Setting up graphics"
            "desktop-login" -> "Preparing your account"
            "mozilla-firefox" -> "Installing Firefox"
            "optional-apps" -> "Installing your apps"
            else -> if (message.contains("graphics", ignoreCase = true)) {
                "Setting up graphics"
            } else if (distroLabel == "Omarchy") {
                "Setting up Omarchy"
            } else if (distroLabel.startsWith("Arch")) {
                "Setting up your desktop"
            } else {
                "Setting up KDE Plasma"
            }
        }
        else -> when {
            // GPU acceleration did not start; setup retries without it.
            message.contains("compatibility graphics", ignoreCase = true) ->
                "Starting with compatibility graphics"
            message.contains("appearance", ignoreCase = true) -> "Applying your appearance and size"
            distroLabel.startsWith("Arch") -> "Starting your desktop"
            else -> if (distroLabel == "Omarchy") "Starting Omarchy" else "Starting Plasma"
        }
    }
    return InstallStep(index, label)
}

/** Where setup stopped, said from the user's side of the step track. */
fun pausedLabel(index: Int): String = when (index) {
    0 -> "Stopped while downloading"
    1 -> "Stopped while unpacking"
    2 -> "Stopped while setting up"
    else -> "Stopped while finishing"
}

/** "Installed in 4 min 12 s", for an install this screen watched from start to end. */
fun installedIn(millis: Long): String {
    val seconds = ((millis + 500) / 1000).coerceAtLeast(1)
    return if (seconds < 60) {
        "Installed in $seconds s"
    } else {
        val rest = seconds % 60
        "Installed in ${seconds / 60} min" + if (rest > 0) " $rest s" else ""
    }
}

/** MiB as the rounded MB a user expects to read. */
private fun mb(mib: String): String = ((mib.toLongOrNull() ?: 0L) * 1_048_576L / 1_000_000L).toString()
