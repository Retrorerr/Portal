package app.polarbear.setup

/** The choices shown by the first-run screen, independent of Compose state. */
enum class AppearanceMode(val wireValue: String) {
    System("system"),
    Dark("dark"),
    Light("light"),
}

/** An appearance target hint; native resolves System again at commit time. */
enum class CommittedAppearance(val wireValue: String) {
    Dark("dark"),
    Light("light"),
}

/**
 * These are bounded multipliers of the Android device baseline, never
 * device-specific Plasma scale presets. The native installer applies the
 * resulting fractional scale once through KScreen/KWin when an output exists.
 */
enum class InterfaceSize(val wireValue: String, val deviceScaleMultiplier: Double) {
    Compact("compact", 0.85),
    Balanced("balanced", 1.0),
    Large("large", 1.15),
    ;

    /** Plasma captures use the same scale factors as the initial install. */
    internal fun debianPreviewId(dark: Boolean): String {
        val theme = if (dark) "dark" else "light"
        if (this == Balanced) return if (dark) "debian" else "debian-light"
        return "debian-$theme-$wireValue"
    }
}

const val INSTALL_PLAN_VERSION = 1

/**
 * Metrics captured at acceptance time. They are deliberately part of the
 * durable plan so a retry never derives a different scale from later UI state.
 */
data class InstallDisplayMetrics(
    val densityDpi: Int,
    val logicalWidthPx: Int,
    val logicalHeightPx: Int,
) {
    init {
        // Keep the Kotlin-side acceptance gate identical to native validation;
        // malformed Android metrics should never cross JNI as a proposed plan.
        require(densityDpi in MIN_INSTALL_DENSITY_DPI..MAX_INSTALL_DENSITY_DPI) {
            "densityDpi would produce an unsupported KScreen output scale"
        }
        require(logicalWidthPx in 1..MAX_INSTALL_DISPLAY_EXTENT_PX) {
            "logicalWidthPx is outside supported bounds"
        }
        require(logicalHeightPx in 1..MAX_INSTALL_DISPLAY_EXTENT_PX) {
            "logicalHeightPx is outside supported bounds"
        }
    }

    /** Android's established Portal baseline: densityDpi / 160. */
    val deviceBaselineScale: Double get() = densityDpi.toDouble() / 160.0

    fun initialOutputScale(size: InterfaceSize): Double =
        deviceBaselineScale * size.deviceScaleMultiplier
}

private const val MIN_INSTALL_DENSITY_DPI = 72
// KScreen's persisted output scale is capped at 5.0. The selected Large size
// is 1.15x the device baseline, so 695dpi is the last integer baseline whose
// largest choice remains within that cap; never silently clamp the user's pick.
private const val MAX_INSTALL_DENSITY_DPI = 695
private const val MAX_INSTALL_DISPLAY_EXTENT_PX = 32_768

fun AppearanceMode.committedAppearance(systemIsDark: Boolean): CommittedAppearance = when (this) {
    AppearanceMode.System -> if (systemIsDark) CommittedAppearance.Dark else CommittedAppearance.Light
    AppearanceMode.Dark -> CommittedAppearance.Dark
    AppearanceMode.Light -> CommittedAppearance.Light
}

/**
 * Immutable, canonical first-run input. `fromSelections` rejects unknown app
 * IDs and normalizes ordering before crossing JNI, so presentation strings or
 * arbitrary package names can never become provisioning input.
 */
class InstallPlan private constructor(
    val version: Int,
    val appearance: AppearanceMode,
    /**
     * Selection-time target hint. When [appearance] is System, native reads
     * Android's current uiMode before applying Plasma preferences and durably
     * records that resolved target; this captured value is not authoritative.
     */
    val committedAppearance: CommittedAppearance,
    val interfaceSize: InterfaceSize,
    val displayMetrics: InstallDisplayMetrics,
    val selectedAppIds: List<String>,
) {
    val initialOutputScale: Double get() = displayMetrics.initialOutputScale(interfaceSize)

    /**
     * The values are all enums or allowlisted IDs, so this deliberately small
     * encoder needs no general-purpose JSON dependency in the UI process.
     */
    fun toNativeJson(): String = buildString {
        append("{\"version\":")
        append(version)
        append(",\"appearance\":\"")
        append(appearance.wireValue)
        append("\",\"committedAppearance\":\"")
        append(committedAppearance.wireValue)
        append("\",\"interfaceSize\":\"")
        append(interfaceSize.wireValue)
        append("\",\"densityDpi\":")
        append(displayMetrics.densityDpi)
        append(",\"logicalWidthPx\":")
        append(displayMetrics.logicalWidthPx)
        append(",\"logicalHeightPx\":")
        append(displayMetrics.logicalHeightPx)
        append(",\"selectedAppIds\":[")
        selectedAppIds.forEachIndexed { index, id ->
            if (index > 0) append(',')
            append('"')
            append(id)
            append('"')
        }
        append("]}")
    }

    companion object {
        fun fromSelections(
            appearance: AppearanceMode,
            systemIsDark: Boolean,
            interfaceSize: InterfaceSize,
            displayMetrics: InstallDisplayMetrics,
            selectedAppIds: Set<String>,
        ): InstallPlan {
            val catalog = OPTIONAL_APPS.associateBy { it.id }
            require(selectedAppIds.all { catalog[it]?.available == true }) {
                "Install plan contains an unknown or unavailable optional app"
            }
            return InstallPlan(
                version = INSTALL_PLAN_VERSION,
                appearance = appearance,
                committedAppearance = appearance.committedAppearance(systemIsDark),
                interfaceSize = interfaceSize,
                displayMetrics = displayMetrics,
                selectedAppIds = selectedAppIds.sorted(),
            )
        }
    }
}

// Estimates in decimal MB of installed footprint, not download size. Baseline
// apps are excluded because their rootfs footprint is already in minimal.
data class EssentialApp(
    val id: String,
    val name: String,
    val blurb: String,
    val installedMb: Int,
    val categoryId: String = "",
    val categoryLabel: String = "",
    /** Why this device cannot run the app; null when it can. */
    val unavailableReason: String? = null,
) {
    val available: Boolean get() = unavailableReason == null
}

/**
 * Parse the native catalog: one `id name blurb category-id category-label
 * installed-mb unavailable-reason` line per app, tab separated, in picker
 * order. Malformed lines are dropped rather than guessed at.
 */
fun parseOptionalAppCatalog(text: String): List<EssentialApp> =
    text.lineSequence()
        .filter { it.isNotBlank() }
        .mapNotNull { line ->
            val fields = line.split('	')
            if (fields.size != 7) return@mapNotNull null
            val size = fields[5].toIntOrNull() ?: return@mapNotNull null
            EssentialApp(
                id = fields[0],
                name = fields[1],
                blurb = fields[2],
                installedMb = size,
                categoryId = fields[3],
                categoryLabel = fields[4],
                unavailableReason = fields[6].ifBlank { null },
            )
        }
        .toList()

/**
 * The optional apps the pickers offer. Native code is the only source: the
 * Rust allowlist (`OptionalApp`) serves this catalog over JNI, so names,
 * sizes and availability can never drift from what native will install.
 */
object OptionalAppCatalog {
    @Volatile var loader: (() -> String?)? = null
    @Volatile private var cached: List<EssentialApp>? = null

    val apps: List<EssentialApp>
        get() = cached ?: loader?.invoke()
            ?.let(::parseOptionalAppCatalog)
            ?.takeIf { it.isNotEmpty() }
            ?.also { cached = it }
            ?: emptyList()

    /** Availability can change (graphics mode), so screens re-read it. */
    fun refresh() {
        cached = null
    }
}

val OPTIONAL_APPS: List<EssentialApp> get() = OptionalAppCatalog.apps
val OPTIONAL_APP_IDS: Set<String> get() = OPTIONAL_APPS.mapTo(linkedSetOf()) { it.id }
val DEFAULT_OPTIONAL_APP_IDS: Set<String> = emptySet()

/** Under the setup picker: the catalog is a head start, not the limit of what runs. */
const val OTHER_APPS_SETUP_NOTE =
    "Add more apps later in Workspace settings."

/** The same note at the foot of the Apps card, where the desktop is already running. */
const val OTHER_APPS_DESKTOP_NOTE =
    "Just a few picks. Any app or game built for ARM64 Linux works too, from Discover or apt."

const val MINIMAL_INSTALLED_MB = 5400L

/** Apps grouped for display, keeping catalog order within and between groups. */
fun groupedOptionalApps(apps: List<EssentialApp> = OPTIONAL_APPS): List<Pair<String, List<EssentialApp>>> =
    apps.groupBy { it.categoryLabel }.toList()

fun selectedApps(ids: Set<String>) = OPTIONAL_APPS.filter { it.id in ids }
fun projectedInstallBytes(ids: Set<String>): Long =
    (MINIMAL_INSTALLED_MB + selectedApps(ids).sumOf { it.installedMb }) * 1_000_000L

/** Omarchy's whole ARM64 system as its image installs it (no optional apps). */
const val OMARCHY_INSTALLED_MB = 8_400L

fun selectedAppsSummary(ids: Set<String>): String {
    val names = selectedApps(ids).map { it.name }
    return if (names.isEmpty()) "Optional desktop applications"
    else names.take(2).joinToString(", ") + if (names.size > 2) " +${names.size - 2}" else ""
}

/** Available means allocatable to the app, excluding filesystem reservations.
 * The neutral segment includes those reservations so all three parts sum to total.
 */
data class StorageCapacity(val totalBytes: Long, val availableBytes: Long) {
    init {
        require(totalBytes > 0 && availableBytes in 0..totalBytes)
    }
    val usedBytes: Long get() = totalBytes - availableBytes
    fun projection(installBytes: Long): StorageProjection {
        val allocated = installBytes.coerceIn(0L, availableBytes)
        return StorageProjection(usedBytes, allocated, availableBytes - allocated,
            (installBytes - allocated).coerceAtLeast(0L), totalBytes)
    }
}
data class StorageProjection(
    val usedBytes: Long, val portalBytes: Long, val freeAfterBytes: Long,
    val shortfallBytes: Long, val totalBytes: Long,
)

// Decimal MB, including the base and space for downloaded package archives.
/** Wayland compositor family offered for Arch Linux ARM workspaces. */
internal enum class ArchCompositor(val label: String) {
    KWin("KDE · KWin"),
    Hyprland("Hyprland"),
    Console("Terminal"),
}

// Stable on-disk flags shared with ARCH_APPS. A console always uses zero.
internal enum class ArchApp(val bit: Int, val title: String, val icon: String = "") {
    Firefox(1, "Firefox", "firefox"),
    Dolphin(2, "Dolphin", "dolphin"),
    Konsole(4, "Konsole", "konsole"),
    Kate(8, "Kate", "kate"),
    Ark(16, "Ark", "ark"),
    Spectacle(32, "Spectacle", "spectacle"),
    Flatpak(64, "Flatpak"),
    Cjk(128, "CJK fonts"),
}

/** Desktop shell offered during Arch Linux ARM setup and live veil switching. */
internal enum class ArchDesktopShell(
    val id: String,
    val label: String,
    val displayTitle: String,
    val summaryLabel: String?,
    val compositor: ArchCompositor,
    val description: String,
    val repoLabel: String,
    val repoUrl: String,
) {
    Plasma(
        id = "plasma",
        label = "Plasma",
        displayTitle = "KDE Plasma 6",
        summaryLabel = null,
        compositor = ArchCompositor.KWin,
        description = "Start menu, taskbar and desktop widgets.",
        repoLabel = "kde.org/plasma-desktop",
        repoUrl = "https://kde.org/plasma-desktop/",
    ),
    Caelestia(
        id = "caelestia",
        label = "Caelestia",
        displayTitle = "Caelestia Shell",
        summaryLabel = "Caelestia Shell",
        compositor = ArchCompositor.KWin,
        description = "A side panel and dashboard that match your wallpaper.",
        repoLabel = "github.com/caelestia-kde/caelestia",
        repoUrl = "https://github.com/caelestia-kde/caelestia",
    ),
    Noctalia(
        id = "noctalia",
        label = "Noctalia",
        displayTitle = "Noctalia Shell",
        summaryLabel = "Noctalia Shell",
        compositor = ArchCompositor.KWin,
        description = "A floating dock, widgets and quick settings.",
        repoLabel = "github.com/noctalia-dev/noctalia",
        repoUrl = "https://github.com/noctalia-dev/noctalia",
    ),
    NextKde(
        id = "nextkde",
        label = "NextKde",
        displayTitle = "NextKde (KOS)",
        summaryLabel = "NextKde Shell",
        compositor = ArchCompositor.KWin,
        description = "Glass panels, a centered dock and macOS-style controls.",
        repoLabel = "github.com/NextKde/NextKde",
        repoUrl = "https://github.com/NextKde/NextKde",
    ),
    Console(
        id = "console",
        label = "Terminal",
        displayTitle = "Arch terminal",
        summaryLabel = "Terminal only",
        compositor = ArchCompositor.Console,
        description = "Tap the terminal to show the on-screen keyboard.",
        repoLabel = "archlinuxarm.org",
        repoUrl = "https://archlinuxarm.org/",
    ),
    Vanilla(
        id = "vanilla",
        label = "Vanilla",
        displayTitle = "Vanilla Hyprland",
        summaryLabel = "Vanilla Hyprland",
        compositor = ArchCompositor.Hyprland,
        description = "Minimal Waybar. Tap Apps for a searchable launcher.",
        repoLabel = "hyprland.org",
        repoUrl = "https://hyprland.org/",
    ),
    CaelestiaHypr(
        id = "caelestia-hypr",
        label = "Caelestia",
        displayTitle = "Caelestia for Hyprland",
        summaryLabel = "Caelestia (Hyprland)",
        compositor = ArchCompositor.Hyprland,
        description = "Native Caelestia with a side panel and app drawer.",
        repoLabel = "github.com/caelestia-dots/shell",
        repoUrl = "https://github.com/caelestia-dots/shell",
    ),
    Dms(
        id = "dms",
        label = "DMS",
        displayTitle = "Dux Modular Shell",
        summaryLabel = "Dux Modular Shell",
        compositor = ArchCompositor.Hyprland,
        description = "A floating dock, app search and a quick settings dashboard.",
        repoLabel = "github.com/duxlabs-dev/dux-shell",
        repoUrl = "https://github.com/duxlabs-dev/dux-shell",
    ),
    IllogicalImpulse(
        id = "illogical-impulse",
        label = "Illogical",
        displayTitle = "Illogical Impulse",
        summaryLabel = "Illogical Impulse",
        compositor = ArchCompositor.Hyprland,
        description = "Colorful sidebars, a desktop clock and workspace overview.",
        repoLabel = "github.com/end-4/dots-hyprland",
        repoUrl = "https://github.com/end-4/dots-hyprland",
    ),
    Ambxst(
        id = "ambxst",
        label = "Ambxst",
        displayTitle = "Ambxst Shell",
        summaryLabel = "Ambxst",
        compositor = ArchCompositor.Hyprland,
        description = "Tap the top bar to open apps and controls.",
        repoLabel = "github.com/Axenide/Ambxst",
        repoUrl = "https://github.com/Axenide/Ambxst",
    ),
    NoctaliaHypr(
        id = "noctalia-hypr",
        label = "Noctalia",
        displayTitle = "Noctalia (Hyprland)",
        summaryLabel = "Noctalia (Hyprland)",
        compositor = ArchCompositor.Hyprland,
        description = "An app dock and quick settings above your tiles.",
        repoLabel = "github.com/noctalia-dev/noctalia",
        repoUrl = "https://github.com/noctalia-dev/noctalia",
    ),
    ;

    /** Console installs never inherit apps chosen while comparing desktops. */
    /** Spectacle captures only through KWin; the Hyprland desktops have their own. */
    fun offers(app: ArchApp): Boolean = when (compositor) {
        ArchCompositor.Console -> false
        ArchCompositor.Hyprland -> app != ArchApp.Spectacle
        ArchCompositor.KWin -> true
    }

    fun appMask(selection: Int): Int =
        ArchApp.entries.filter { offers(it) }.sumOf { it.bit } and selection

    companion object {
        fun fromId(id: String): ArchDesktopShell =
            entries.firstOrNull { it.id.equals(id.trim(), ignoreCase = true) } ?: Plasma

        fun forCompositor(compositor: ArchCompositor): List<ArchDesktopShell> =
            entries.filter { it.compositor == compositor }
    }
}

// Pacman shares dependencies, so the first extra Qt application on Hyprland
// costs more than subsequent ones. Terminal workspaces omit GUI selections.
internal fun archInstallEstimate(shell: ArchDesktopShell, apps: Int, aur: Boolean): Long {
    val mb = when (shell.compositor) {
        ArchCompositor.Console -> 900L
        ArchCompositor.KWin -> if (shell == ArchDesktopShell.Plasma) 4400L else 5400L
        ArchCompositor.Hyprland -> if (shell == ArchDesktopShell.Vanilla) 2600L else 3300L
    }
    val mask = shell.appMask(apps)
    val selected = ArchApp.entries.filter { it.bit and mask != 0 }
    val qt = setOf(ArchApp.Dolphin, ArchApp.Konsole, ArchApp.Kate, ArchApp.Ark, ArchApp.Spectacle)
    val libraries = if (shell.compositor == ArchCompositor.Hyprland && selected.any { it in qt }) 700L else 0L
    val extras = selected.sumOf {
        when (it) {
            ArchApp.Firefox -> 400L
            ArchApp.Flatpak -> 100L
            ArchApp.Cjk -> 120L
            else -> 55L
        }
    }
    return (mb + libraries + extras + (if (aur) 1000L else 0L)) * 1_000_000L
}
