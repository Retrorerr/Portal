package app.polarbear.setup

// Unified Workspace Settings surface on the Return and session veils.
// An unlabeled circular gear button sits to the right of Files and Workspaces
// and morphs into a single frosted card where every per-workspace setting
// lives:
//  - General: rename the Linux user account (login, display name and /home)
//    and, on Arch Linux ARM, set up AUR (base-devel, git, yay) on demand.
//  - Shell (Arch): preview and switch desktops.
//  - Backups: snapshots and backup files (ReturnBackupsTab.kt).
//  - Apps: open an app on its own, add it to the home screen, or install more.

import app.polarbear.setup.components.SPINNER_LOOP_FPS
import app.polarbear.setup.components.accentLight
import app.polarbear.setup.components.rememberAmbientLoop
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.ComposeOverlay
import app.polarbear.FileTransfers
import app.polarbear.Snapshots
import app.polarbear.Workspaces
import app.polarbear.setup.components.ArchShellSelector
import app.polarbear.setup.components.KeepDesktopScreenshots
import app.polarbear.setup.components.LocalPortalVeil
import app.polarbear.setup.components.InstallProgressTrack
import app.polarbear.setup.components.PortalEmphasized
import app.polarbear.setup.components.PortalEmphasizedAccelerate
import app.polarbear.setup.components.PortalEmphasizedDecelerate
import app.polarbear.setup.components.PortalGlyph
import app.polarbear.setup.components.PortalIcon
import app.polarbear.setup.components.SlidingSegmentedControl

internal const val WORKSPACE_SETTINGS_PANEL = "workspace-settings"
internal val WorkspaceSettingsCircleSize = 38.dp
internal val WorkspaceSettingsCircleCorner = 19.dp
private val WorkspaceSettingsCardWidth = 440.dp
private val WorkspaceSettingsCardMaxHeight = 640.dp
private val SectionCardShape = RoundedCornerShape(18.dp)
private val InputFieldShape = RoundedCornerShape(12.dp)

private enum class WorkspaceSettingsTab(val label: String) {
    General("General"),
    Shell("Shell"),
    Apps("Apps"),
    Backups("Backups"),
}

private val RESERVED_LINUX_USERS = setOf(
    "root", "daemon", "bin", "sys", "sync", "games", "man", "lp", "mail", "news",
    "uucp", "proxy", "www-data", "backup", "list", "irc", "gnats", "nobody",
    "nogroup", "_apt", "messagebus", "dbus", "polkitd", "systemd-network",
    "systemd-resolve", "systemd-timesync", "systemd-coredump", "systemd-oom",
    "systemd-journal-remote", "tss", "http", "ftp", "avahi", "sshd", "rtkit",
    "pipewire", "flatpak", "wheel", "sudo", "users", "video", "audio", "input",
    "render", "adm", "staff", "disk", "tty", "kmem", "dialout", "cdrom", "floppy",
    "tape", "plugdev", "netdev", "bluetooth", "scanner", "colord", "sddm", "gdm",
    "lightdm", "portal", "android",
)

private fun validateUsernameClient(raw: String): String? {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return "Enter a username."
    if (trimmed.length > 32) return "Keep the username to 32 characters or fewer."
    if (trimmed.any { it.code > 127 || it in ":,=\r\n" }) {
        return "Use ASCII letters, numbers, hyphens or underscores."
    }
    val login = trimmed.lowercase()
    if (login[0] !in 'a'..'z') return "Start the username with a letter."
    if (login.any { it !in 'a'..'z' && it !in '0'..'9' && it != '-' && it != '_' }) {
        return "Use only letters, numbers, hyphens (-) or underscores (_)."
    }
    if (login in RESERVED_LINUX_USERS) return "That username is reserved by Linux."
    return null
}

/**
 * Unlabeled circular Workspace Settings control sitting to the right of Files
 * and Workspaces on the veil pill row.
 */
@Composable
internal fun WorkspaceSettingsCircle(
    busy: Boolean,
    palette: PortalPalette,
    onClick: () -> Unit,
) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val pressScale = animateFloatAsState(
        if (pressed) 0.94f else 1f,
        tween(110),
        label = "workspace settings circle press",
    )
    val iconColor by animateColorAsState(
        if (busy) palette.accent else palette.textPrimary,
        tween(240),
        label = "workspace settings circle icon",
    )
    // The arc's angle is read only while drawing, so the spin never recomposes.
    val spinAngle = if (busy) {
        rememberAmbientLoop(2400, fps = SPINNER_LOOP_FPS)
    } else {
        null
    }

    Box(
        modifier = Modifier
            .size(WorkspaceSettingsCircleSize)
            .graphicsLayer {
                val s = pressScale.value
                scaleX = s
                scaleY = s
            }
            .semantics { contentDescription = "Workspace settings" }
            .clickable(
                interactionSource = tap,
                indication = null,
                role = Role.Button,
                onClickLabel = "Workspace settings",
                onClick = onClick,
            ),
        contentAlignment = Alignment.Center,
    ) {
        if (spinAngle != null) {
            Canvas(Modifier.size(WorkspaceSettingsCircleSize - 4.dp)) {
                val stroke = 1.6.dp.toPx()
                drawArc(
                    color = palette.accent.copy(alpha = 0.85f),
                    startAngle = 360f * spinAngle.value,
                    sweepAngle = 100f,
                    useCenter = false,
                    topLeft = Offset(stroke / 2f, stroke / 2f),
                    size = Size(size.width - stroke, size.height - stroke),
                    style = Stroke(stroke, cap = StrokeCap.Round),
                )
            }
        }
        PortalIcon(
            glyph = PortalGlyph.Settings,
            color = iconColor,
            size = 17.dp,
        )
    }
}

@Composable
internal fun ReturnWorkspaceSettingsPanel(
    workspaces: Workspaces.State,
    settings: ComposeOverlay.WorkspaceSettingsUiState,
    shellState: ComposeOverlay.ArchShellUiState,
    showShell: Boolean,
    catalog: List<EssentialApp>,
    appStates: Map<String, ComposeOverlay.OptionalAppUiState>,
    icons: Map<String, ImageBitmap>,
    palette: PortalPalette,
    onClose: () -> Unit,
) {
    val tabs = remember(showShell, catalog.isNotEmpty()) {
        buildList {
            add(WorkspaceSettingsTab.General)
            if (showShell) add(WorkspaceSettingsTab.Shell)
            if (catalog.isNotEmpty()) add(WorkspaceSettingsTab.Apps)
            add(WorkspaceSettingsTab.Backups)
        }
    }
    var activeTab by remember {
        mutableStateOf(
            when {
                Snapshots.pageWanted || Snapshots.transfer != null -> WorkspaceSettingsTab.Backups
                showShell && shellState.busy -> WorkspaceSettingsTab.Shell
                catalog.isNotEmpty() && appStates.values.any { it.busy } && !settings.anyBusy -> WorkspaceSettingsTab.Apps
                else -> WorkspaceSettingsTab.General
            },
        )
    }
    LaunchedEffect(Unit) { Snapshots.pageWanted = false }
    LaunchedEffect(tabs) {
        if (activeTab !in tabs) activeTab = WorkspaceSettingsTab.General
    }
    // Fold back to the veil once a shell switch or user rename begins restarting the desktop.
    LaunchedEffect(workspaces.switching) {
        if (workspaces.switching != null) onClose()
    }

    val veil = LocalPortalVeil.current
    val exclusionKey = remember { Any() }
    SideEffect { veil.panelLocked = settings.userRenaming }
    DisposableEffect(veil) {
        onDispose {
            veil.panelLocked = false
            veil.gestureExclusions.remove(exclusionKey)
            veil.removePanel(exclusionKey)
        }
    }

    val activeWorkspace = workspaces.activeWorkspace()
    val subtitle = remember(activeWorkspace, workspaces.activeDistro) {
        val name = activeWorkspace?.name ?: "Main"
        val distro = activeWorkspace?.distroLabel
            ?: when (workspaces.activeDistro) {
                Workspaces.DISTRO_ARCH -> "Arch Linux"
                Workspaces.DISTRO_OMARCHY -> "Omarchy"
                else -> "Debian"
            }
        "$name · $distro"
    }

    // The Shell tab opens on the current desktop, and tabs rebuild on return.
    if (WorkspaceSettingsTab.Shell in tabs) {
        KeepDesktopScreenshots(remember(shellState.active) { listOf(ArchDesktopShell.fromId(shellState.active).id) })
    }

    Column(
        modifier = Modifier
            .widthIn(max = WorkspaceSettingsCardWidth)
            .fillMaxWidth()
            .veilPanelHeight()
            .heightIn(max = veilPanelRoom(WorkspaceSettingsCardMaxHeight))
            .onGloballyPositioned {
                val bounds = it.boundsInRoot()
                veil.gestureExclusions[exclusionKey] = bounds
                if (ComposeOverlay.activePanel == WORKSPACE_SETTINGS_PANEL) {
                    veil.placePanel(exclusionKey, WORKSPACE_SETTINGS_PANEL, bounds)
                }
            }
            .padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 14.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f).padding(start = 4.dp, end = 8.dp)) {
                Text(
                    text = "Workspace settings",
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.textPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = subtitle,
                    fontSize = 11.sp,
                    lineHeight = 15.sp,
                    fontWeight = FontWeight.Medium,
                    color = palette.textMuted,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            PanelButton(
                text = "Done",
                primary = false,
                palette = palette,
                enabled = !settings.userRenaming,
                onClick = onClose,
            )
        }

        if (tabs.size > 1) {
            Spacer(Modifier.height(10.dp))
            SlidingSegmentedControl(
                options = tabs,
                selected = activeTab,
                onSelect = { activeTab = it },
                label = { it.label },
                palette = palette,
                height = 38.dp,
            )
        }

        Spacer(Modifier.height(12.dp))

        AnimatedContent(
            targetState = activeTab,
            modifier = Modifier.weight(1f, fill = false).fillMaxWidth(),
            transitionSpec = {
                fadeIn(tween(240, delayMillis = 40, easing = PortalEmphasizedDecelerate))
                    .togetherWith(fadeOut(tween(120, easing = PortalEmphasizedAccelerate)))
                    .using(SizeTransform(clip = false))
            },
            label = "workspace settings section",
        ) { tab ->
            when (tab) {
                WorkspaceSettingsTab.General -> WorkspaceGeneralTab(
                    settings = settings,
                    otherBusy = shellState.busy || appStates.values.any { it.busy },
                    palette = palette,
                )

                WorkspaceSettingsTab.Backups -> WorkspaceBackupsTab(
                    otherBusy = settings.anyBusy || shellState.busy || appStates.values.any { it.busy },
                    palette = palette,
                )

                WorkspaceSettingsTab.Shell -> WorkspaceShellTab(
                    state = shellState,
                    otherBusy = settings.anyBusy || appStates.values.any { it.busy },
                    palette = palette,
                )

                WorkspaceSettingsTab.Apps -> WorkspaceAppsTab(
                    catalog = catalog,
                    states = appStates,
                    icons = icons,
                    activeDistro = workspaces.activeDistro,
                    palette = palette,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }
    }
}

@Composable
private fun WorkspaceGeneralTab(
    settings: ComposeOverlay.WorkspaceSettingsUiState,
    otherBusy: Boolean,
    palette: PortalPalette,
) {
    val scrollState = rememberScrollState()
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .veilScrollRegion(scrollState)
            .verticalScroll(scrollState),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        LinuxUserSection(
            settings = settings,
            otherBusy = otherBusy || settings.aurBusy,
            palette = palette,
        )
        if (settings.aurAvailable) {
            ArchAurSection(
                settings = settings,
                otherBusy = otherBusy || settings.userRenaming,
                palette = palette,
            )
        }
    }
}

@Composable
private fun LinuxUserSection(
    settings: ComposeOverlay.WorkspaceSettingsUiState,
    otherBusy: Boolean,
    palette: PortalPalette,
) {
    val keyboard = LocalSoftwareKeyboardController.current
    var draft by remember(settings.username, settings.displayName) {
        mutableStateOf(settings.displayName)
    }
    var localError by remember { mutableStateOf<String?>(null) }
    val trimmed = draft.trim()
    val previewLogin = trimmed.lowercase()
    val changed = trimmed != settings.displayName || previewLogin != settings.username
    val validationError = if (changed) validateUsernameClient(draft) else null
    val transfersBlocking = FileTransfers.blocksWorkspaceSwitch
    val canApply = changed && validationError == null && !settings.userRenaming && !otherBusy && !transfersBlocking

    val submit = {
        if (canApply) {
            localError = null
            keyboard?.hide()
            if (!ComposeOverlay.renameDesktopUser(trimmed)) {
                localError = "Couldn't start renaming the user right now."
            }
        }
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(SectionCardShape)
            .background(palette.trackFill)
            .border(1.dp, palette.surfaceBorder, SectionCardShape)
            .padding(14.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = "Linux user",
                modifier = Modifier.weight(1f),
                fontSize = 14.sp,
                fontWeight = FontWeight.SemiBold,
                color = palette.textPrimary,
            )
            StatusBadge(
                text = settings.userHome,
                accent = false,
                monospace = true,
                palette = palette,
            )
        }
        Spacer(Modifier.height(4.dp))
        Text(
            text = "Rename the desktop user from ${settings.displayName}. Your home folder moves with it and the desktop restarts behind the veil.",
            fontSize = 11.sp,
            lineHeight = 15.sp,
            color = palette.textMuted,
        )
        Spacer(Modifier.height(10.dp))

        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Box(
                modifier = Modifier
                    .weight(1f)
                    .clip(InputFieldShape)
                    .background(palette.buttonInterior.copy(alpha = if (palette.isDark) 0.55f else 0.06f))
                    .border(
                        1.dp,
                        if (validationError != null || settings.userRenameError != null) {
                            palette.accent.copy(alpha = 0.7f)
                        } else {
                            palette.surfaceBorder
                        },
                        InputFieldShape,
                    )
                    .padding(horizontal = 12.dp, vertical = 10.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (draft.isEmpty()) {
                    Text(
                        text = "Username (e.g. Alex)",
                        fontSize = 13.sp,
                        color = palette.textMuted.copy(alpha = 0.65f),
                    )
                }
                BasicTextField(
                    value = draft,
                    onValueChange = { next ->
                        if (next.length <= 32 && !next.contains('\n') && !next.contains('\r')) {
                            draft = next
                            localError = null
                        }
                    },
                    enabled = !settings.userRenaming,
                    singleLine = true,
                    textStyle = TextStyle(
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                        color = palette.textPrimary,
                    ),
                    cursorBrush = SolidColor(palette.accent),
                    keyboardOptions = KeyboardOptions(
                        capitalization = KeyboardCapitalization.Words,
                        imeAction = ImeAction.Done,
                    ),
                    keyboardActions = KeyboardActions(onDone = { submit() }),
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            if (!settings.userRenaming) {
                PanelButton(
                    text = "Rename",
                    primary = canApply,
                    palette = palette,
                    enabled = canApply,
                    onClick = submit,
                )
            }
        }

        if (changed && validationError == null && !settings.userRenaming) {
            Spacer(Modifier.height(6.dp))
            Text(
                text = "Login: $previewLogin · Home: /home/$previewLogin",
                fontSize = 11.sp,
                fontFamily = FontFamily.Monospace,
                color = palette.textSecondary,
            )
        }

        val shownError = when {
            validationError != null -> validationError
            transfersBlocking && changed -> "Finish copying files before renaming the user."
            // Native's reason (a refusal or the last failure) beats the
            // generic note for a call that could not start.
            settings.userRenameError != null -> settings.userRenameError
            else -> localError
        }
        if (!settings.userRenaming && shownError != null) {
            Spacer(Modifier.height(6.dp))
            Text(
                text = shownError,
                fontSize = 11.sp,
                lineHeight = 15.sp,
                color = palette.accentText,
            )
        }

        AnimatedVisibility(
            visible = settings.userRenaming,
            enter = fadeIn(tween(220)) + expandVertically(tween(260, easing = PortalEmphasized)),
            exit = fadeOut(tween(160)) + shrinkVertically(tween(220, easing = PortalEmphasized)),
        ) {
            Column(Modifier.fillMaxWidth().padding(top = 10.dp)) {
                WorkspaceProgressBar(
                    message = settings.userRenameMessage.ifBlank { "Renaming Linux user…" },
                    progress = settings.userRenameProgress,
                    installing = false,
                    palette = palette,
                )
            }
        }
    }
}

@Composable
private fun ArchAurSection(
    settings: ComposeOverlay.WorkspaceSettingsUiState,
    otherBusy: Boolean,
    palette: PortalPalette,
) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(SectionCardShape)
            .background(palette.trackFill)
            .border(1.dp, palette.surfaceBorder, SectionCardShape)
            .padding(14.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Column(Modifier.weight(1f)) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        text = "AUR support",
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.textPrimary,
                    )
                    if (settings.aurInstalled) {
                        StatusBadge(text = "Configured", accent = true, monospace = false, palette = palette)
                    }
                }
                Spacer(Modifier.height(4.dp))
                Text(
                    text = if (settings.aurInstalled) {
                        "base-devel, git and yay are installed. Install any AUR package from Konsole with yay."
                    } else {
                        "Install base-devel, git and yay so you can install any AUR package. Your desktop keeps running."
                    },
                    fontSize = 11.sp,
                    lineHeight = 15.sp,
                    color = palette.textMuted,
                )
            }
            if (!settings.aurInstalled && !settings.aurBusy) {
                PanelButton(
                    text = if (settings.aurError != null) "Retry" else "Set up",
                    primary = true,
                    palette = palette,
                    enabled = !otherBusy,
                    onClick = { ComposeOverlay.setupArchAur() },
                )
            }
        }

        AnimatedVisibility(
            visible = settings.aurBusy,
            enter = fadeIn(tween(220)) + expandVertically(tween(260, easing = PortalEmphasized)),
            exit = fadeOut(tween(160)) + shrinkVertically(tween(220, easing = PortalEmphasized)),
        ) {
            Column(Modifier.fillMaxWidth().padding(top = 10.dp)) {
                WorkspaceProgressBar(
                    message = settings.aurMessage.ifBlank { "Setting up AUR…" },
                    progress = settings.aurProgress,
                    palette = palette,
                )
            }
        }

        if (!settings.aurBusy && settings.aurError != null) {
            Spacer(Modifier.height(8.dp))
            Text(
                text = settings.aurError,
                fontSize = 11.sp,
                lineHeight = 15.sp,
                color = palette.accentText,
            )
        }
    }
}

@Composable
private fun WorkspaceShellTab(
    state: ComposeOverlay.ArchShellUiState,
    otherBusy: Boolean,
    palette: PortalPalette,
) {
    val activeShell = remember(state.active) { ArchDesktopShell.fromId(state.active) }
    val switchingShell = remember(state.switching) { state.switching?.let(ArchDesktopShell::fromId) }
    var selected by remember { mutableStateOf(switchingShell ?: activeShell) }
    LaunchedEffect(switchingShell) {
        if (switchingShell != null) selected = switchingShell
    }
    LaunchedEffect(activeShell) {
        if (!state.busy) selected = activeShell
    }

    val isCurrent = selected == activeShell
    val isInstalled = selected.id in state.installed
    val scrollState = rememberScrollState()

    Column(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier
                .weight(1f, fill = false)
                .fillMaxWidth()
                .veilScrollRegion(scrollState)
                .verticalScroll(scrollState),
        ) {
            ArchShellSelector(
                selected = selected,
                onSelect = { if (!state.busy) selected = it },
                palette = palette,
            )
        }

        Spacer(Modifier.height(10.dp))

        AnimatedVisibility(
            visible = state.busy,
            enter = fadeIn(tween(220)) + expandVertically(tween(260, easing = PortalEmphasized)),
            exit = fadeOut(tween(160)) + shrinkVertically(tween(220, easing = PortalEmphasized)),
        ) {
            Box(Modifier.fillMaxWidth().padding(horizontal = 4.dp)) {
                WorkspaceProgressBar(
                    message = state.message.ifBlank { "Switching desktop shell…" },
                    progress = state.progress,
                    palette = palette,
                )
            }
        }

        if (!state.busy) {
            val statusHint = when {
                isCurrent -> "Currently running on this workspace."
                isInstalled -> "Installed · restarts the desktop session (~5 s)."
                selected == ArchDesktopShell.NextKde -> "Downloads & builds from source (~3 min), then restarts the desktop."
                selected.compositor == ArchCompositor.Hyprland -> "Installs ${selected.displayTitle} and restarts the desktop."
                else -> "Downloads & installs automatically, then restarts the desktop."
            }
            Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = statusHint,
                    modifier = Modifier.weight(1f),
                    fontSize = 11.sp,
                    lineHeight = 15.sp,
                    color = palette.textMuted,
                )
                val actionLabel = when {
                    isCurrent -> "Active"
                    isInstalled -> "Switch"
                    else -> "Install & switch"
                }
                PanelButton(
                    text = actionLabel,
                    primary = !isCurrent && !otherBusy,
                    palette = palette,
                    enabled = !isCurrent && !otherBusy,
                    onClick = { ComposeOverlay.switchArchShell(selected.id) },
                )
            }
        }

        state.error?.let { err ->
            Spacer(Modifier.height(8.dp))
            Text(
                text = err,
                modifier = Modifier.padding(horizontal = 4.dp),
                fontSize = 11.sp,
                lineHeight = 15.sp,
                color = palette.accentText,
            )
        }
    }
}

@Composable
internal fun WorkspaceProgressBar(
    message: String,
    progress: Int,
    palette: PortalPalette,
    installing: Boolean = true,
) {
    val animatedProgress = animateFloatAsState(
        targetValue = (progress / 100f).coerceIn(if (installing) 0f else 0.02f, 1f),
        animationSpec = tween(320, easing = PortalEmphasized),
        label = "workspace settings progress",
    )
    Column(Modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = message,
                modifier = Modifier.weight(1f),
                fontSize = 12.sp,
                fontWeight = FontWeight.Medium,
                color = palette.textPrimary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = "$progress%",
                fontSize = 11.sp,
                fontWeight = FontWeight.SemiBold,
                color = palette.accentText,
                modifier = Modifier.padding(start = 8.dp),
            )
        }
        Spacer(Modifier.height(8.dp))
        if (installing) {
            InstallProgressTrack(animatedProgress, palette, moving = progress < 100)
        } else {
            Canvas(Modifier.fillMaxWidth().height(5.dp)) {
                val radius = CornerRadius(size.height / 2f)
                drawRoundRect(palette.surfaceBorder, cornerRadius = radius)
                val fill = Size(size.width * animatedProgress.value, size.height)
                drawRoundRect(palette.accentFill, size = fill, cornerRadius = radius)
                accentLight(Offset.Zero, fill, radius)
            }
        }
    }
}

@Composable
private fun StatusBadge(
    text: String,
    accent: Boolean,
    monospace: Boolean,
    palette: PortalPalette,
) {
    val shape = remember { RoundedCornerShape(50) }
    val bg = if (accent) {
        palette.accent.copy(alpha = if (palette.isDark) 0.16f else 0.12f)
    } else {
        palette.buttonInterior.copy(alpha = if (palette.isDark) 0.55f else 0.06f)
    }
    val border = if (accent) palette.accent.copy(alpha = 0.28f) else palette.surfaceBorder
    Text(
        text = text,
        modifier = Modifier
            .clip(shape)
            .background(bg)
            .border(1.dp, border, shape)
            .padding(horizontal = 8.dp, vertical = 2.dp),
        fontSize = 10.sp,
        fontFamily = if (monospace) FontFamily.Monospace else FontFamily.Default,
        fontWeight = FontWeight.SemiBold,
        color = if (accent) palette.accentText else palette.textSecondary,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
    )
}
