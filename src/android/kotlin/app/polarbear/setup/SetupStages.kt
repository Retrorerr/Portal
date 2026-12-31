package app.polarbear.setup

// The stages of first-run setup, laid out in the card SetupFrame.kt sizes.
// Every stage has the same parts: what it is about, its choices, and its
// action. A split card puts what it is about on the left and the action on
// the right, under whatever the action is about; a stacked card runs the
// stage down the card and keeps the action at the bottom, where a thumb
// finds it.
//
// Three things carry over from stage to stage instead of being replaced: the
// Portal mark, the primary button and the picture of the desktop. Each glides
// from where it was to where the next stage wants it.

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedContentTransitionScope
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.BoundsTransform
import androidx.compose.animation.ContentTransform
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.SharedTransitionScope
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.util.lerp
import app.polarbear.Snapshots
import app.polarbear.Workspaces
import app.polarbear.setup.components.ArchShellControls
import app.polarbear.setup.components.ArchShellDetails
import app.polarbear.setup.components.AppSelectionRow
import app.polarbear.setup.components.CategoryLabel
import app.polarbear.setup.components.DebianPreview
import app.polarbear.setup.components.DesktopScreenshot
import app.polarbear.setup.components.KeyServiceState
import app.polarbear.setup.components.PortalGlyph
import app.polarbear.setup.components.PortalIcon
import app.polarbear.setup.components.accentLight
import app.polarbear.setup.components.openAccessibilitySettings
import app.polarbear.setup.components.rememberKeyServiceState
import app.polarbear.setup.components.INCLUDED_APPS
import app.polarbear.setup.components.InstallControls
import app.polarbear.setup.components.InstallStatusPanel
import app.polarbear.setup.components.KeyboardTip
import app.polarbear.setup.components.LocalPortalVeil
import app.polarbear.setup.components.PortalEmphasized
import app.polarbear.setup.components.PortalEmphasizedAccelerate
import app.polarbear.setup.components.PortalEmphasizedDecelerate
import app.polarbear.setup.components.PortalPanelSizeSpring
import app.polarbear.setup.components.PrepareSkipWarning
import app.polarbear.setup.components.PrepareState
import app.polarbear.setup.components.PrepareSteps
import app.polarbear.setup.components.ProcessSnipe
import app.polarbear.setup.components.SetupChecklist
import app.polarbear.setup.components.SlidingSegmentedControl
import app.polarbear.setup.components.StorageCapacityBar
import app.polarbear.setup.components.dissolveBlur
import app.polarbear.setup.components.prepareBody
import app.polarbear.setup.components.prepareTitle
import kotlinx.coroutines.delay

/** What a stage is drawn with: the card's metrics, and the transition it is part of. */
@OptIn(ExperimentalSharedTransitionApi::class)
@Stable
internal class StageScope(
    val shared: SharedTransitionScope,
    val visibility: AnimatedVisibilityScope,
    val metrics: SetupMetrics,
    val palette: PortalPalette,
    val launchMarkModifier: Modifier,
)

private const val MARK = "portal-mark"
private const val PRIMARY = "primary-action"
private const val DESKTOP = "desktop-preview"

/** How the mark, the button and the desktop travel between stages. */
@OptIn(ExperimentalSharedTransitionApi::class)
private val StageBounds = BoundsTransform { _, _ -> tween(680, easing = PortalEmphasized) }

/** The fade at a scroller's edge while more waits beyond it. */
private val ScrollFade = 22.dp

/** The widest the desktop picture gets. */
private val PictureMaxWidth = 440.dp

// ---------------------------------------------------------------------------
// The stages.

private enum class WelcomeAction { Start, Leave, Restoring }

/**
 * Hello, and what this is. For a new workspace: its name, and what a
 * workspace is, with the way back to the one Portal came from.
 */
@Composable
internal fun StageScope.WelcomeStage(
    workspace: WorkspaceSetup?,
    previewDark: Boolean,
    interfaceSize: InterfaceSize,
    preview: Boolean,
    onContinue: () -> Unit,
) {
    var leaving by remember { mutableStateOf(false) }
    val backups = Snapshots.state
    val centered = !metrics.split
    StageLayout(
        centered = centered,
        fitChoices = true,
        about = {
            StageMark(hero = true)
            Spacer(Modifier.height(if (metrics.short) 14.dp else 22.dp))
            if (workspace != null) {
                WorkspaceChip(palette, workspace)
                Spacer(Modifier.height(12.dp))
            }
            StageTitle(
                title = workspace?.name ?: "Welcome to Portal",
                body = if (workspace != null) {
                    "Separate Linux files, apps and settings. Android permissions are shared across workspaces."
                } else {
                    "Set up a Linux desktop on this device."
                },
                palette = palette,
                metrics = metrics,
                centered = centered,
                hero = true,
            )
        },
        choices = {
            DebianPreview(
                dark = previewDark,
                interfaceSize = interfaceSize,
                palette = palette,
                modifier = Modifier.widthIn(max = PictureMaxWidth).then(sharedElement(DESKTOP)),
            )
        },
        actions = {
            AnimatedContent(
                targetState = when {
                    backups.job == Snapshots.Job.OpenBackup -> WelcomeAction.Restoring
                    leaving && workspace != null -> WelcomeAction.Leave
                    else -> WelcomeAction.Start
                },
                transitionSpec = { actionSwap() },
                contentAlignment = Alignment.BottomCenter,
                label = "welcome action",
            ) { action ->
                if (action == WelcomeAction.Restoring) {
                    SnapshotProgress(palette, Modifier.widthIn(max = PictureMaxWidth))
                } else if (action == WelcomeAction.Leave && workspace != null) {
                    LeaveSetup(workspace = workspace, preview = preview, onStay = { leaving = false })
                } else {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        PrimaryAction(label = "Get started", onClick = onContinue)
                        if (workspace != null) {
                            SetupLinkButton(
                                text = "Back to ${workspace.backName}",
                                palette = palette,
                                onClick = { leaving = true },
                                modifier = Modifier.padding(top = 6.dp),
                            )
                        } else {
                            QuietNote("You’ll see the space it needs before you install")
                        }
                        SetupLinkButton(
                            text = "Restore a backup",
                            palette = palette,
                            onClick = { if (!preview) Snapshots.chooseBackup() },
                        )
                        ErrorLine(backups.error)
                    }
                }
            }
        },
    )
}

/**
 * The Android setting the desktop depends on, asked for while it is off. The
 * launch gate shows this stage too ([returning]); [installing] when an
 * install is already under way behind it.
 */
@Composable
internal fun StageScope.PrepareStage(
    state: PrepareState,
    onContinue: () -> Unit,
    returning: Boolean = false,
    installing: Boolean = false,
) {
    var warning by rememberSaveable { mutableStateOf(false) }
    val unlock by animateFloatAsState(
        targetValue = if (state.done) 1f else 0f,
        animationSpec = tween(700, easing = PortalEmphasizedDecelerate),
        label = "continue unlock",
    )
    StageLayout(
        about = {
            StageMark()
            Spacer(Modifier.height(if (metrics.short) 12.dp else 18.dp))
            AnimatedContent(
                targetState = state.done,
                transitionSpec = { copySwap() },
                contentAlignment = Alignment.TopStart,
                label = "prepare copy",
            ) { done ->
                StageTitle(
                    title = prepareTitle(done),
                    body = prepareBody(done, returning = returning, installing = installing),
                    palette = palette,
                    metrics = metrics,
                    modifier = Modifier.dissolveBlur(this, radius = 8.dp),
                )
            }
        },
        choices = {
            // Android picking off the desktop's processes until the setting is
            // on, where it doesn't push the steps themselves out of view.
            if (metrics.roomForPicture(LocalDensity.current.fontScale)) {
                ProcessSnipe(
                    done = state.done,
                    palette = palette,
                    modifier = Modifier
                        .align(Alignment.CenterHorizontally)
                        .widthIn(max = 340.dp)
                        .fillMaxWidth()
                        .height(if (metrics.compact) 112.dp else 128.dp),
                )
                Spacer(Modifier.height(if (metrics.compact) 14.dp else 20.dp))
            }
            PrepareSteps(state = state, palette = palette, modifier = Modifier.fillMaxWidth())
        },
        actions = {
            AnimatedContent(
                targetState = warning && !state.done,
                transitionSpec = { actionSwap() },
                contentAlignment = Alignment.BottomCenter,
                label = "prepare action",
            ) { warn ->
                if (warn) {
                    PrepareSkipWarning(
                        palette = palette,
                        returning = returning,
                        modifier = Modifier.widthIn(max = PictureMaxWidth),
                        onBack = { warning = false },
                        onSkip = onContinue,
                    )
                } else {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        // The button waits, dimmed, until the setting is on; then it lights.
                        PrimaryAction(
                            label = "Continue",
                            onClick = onContinue,
                            enabled = state.done,
                            light = { lerp(0.36f, 1f, unlock) },
                        )
                        AnimatedVisibility(
                            visible = !state.done,
                            enter = fadeIn(tween(300)),
                            exit = fadeOut(tween(200)) + shrinkVertically(tween(320, easing = PortalEmphasized)),
                        ) {
                            SetupLinkButton(
                                text = "Skip for now",
                                palette = palette,
                                onClick = { warning = true },
                                modifier = Modifier.padding(top = 6.dp),
                            )
                        }
                    }
                }
            }
        },
    )
}

/** How the desktop looks, shown on the desktop itself as it changes. */
@Composable
internal fun StageScope.LookStage(
    appearance: AppearanceMode,
    onAppearance: (AppearanceMode) -> Unit,
    interfaceSize: InterfaceSize,
    onInterfaceSize: (InterfaceSize) -> Unit,
    previewDark: Boolean,
    onContinue: () -> Unit,
) {
    val controls: @Composable ColumnScope.() -> Unit = {
        val segment = if (metrics.short) 44.dp else 48.dp
        SetupSectionLabel(text = "Appearance", palette = palette)
        Spacer(Modifier.height(9.dp))
        SlidingSegmentedControl(
            options = AppearanceMode.entries,
            selected = appearance,
            onSelect = onAppearance,
            label = { it.name },
            palette = palette,
            height = segment,
        )
        Spacer(Modifier.height(if (metrics.short) 12.dp else 18.dp))
        SetupSectionLabel(text = "Interface size", palette = palette)
        Spacer(Modifier.height(9.dp))
        SlidingSegmentedControl(
            options = InterfaceSize.entries,
            selected = interfaceSize,
            onSelect = onInterfaceSize,
            label = { it.name },
            palette = palette,
            height = segment,
        )
    }
    val picture: @Composable ColumnScope.() -> Unit = {
        DebianPreview(
            dark = previewDark,
            interfaceSize = interfaceSize,
            palette = palette,
            modifier = Modifier
                .align(Alignment.CenterHorizontally)
                .widthIn(max = PictureMaxWidth)
                .then(sharedElement(DESKTOP)),
        )
    }
    StageLayout(
        // The desktop takes the room the card has to spare, over the button
        // where the welcome had it; the choices stay in reach under the
        // description, or over the button on a stacked card.
        fitChoices = true,
        about = {
            StageMark()
            Spacer(Modifier.height(if (metrics.short) 12.dp else 18.dp))
            StageTitle(
                title = "Make it yours",
                body = if (metrics.short) null else "Set the size and colors for your apps. Choose a desktop next.",
                palette = palette,
                metrics = metrics,
            )
        },
        choices = { picture() },
        summary = controls,
        actions = { PrimaryAction(label = "Continue", onClick = onContinue) },
    )
}

/** What comes with the desktop, what can be added, and the room it all takes. */
@Composable
internal fun StageScope.AppsStage(
    selectedDistro: String,
    previewDark: Boolean,
    interfaceSize: InterfaceSize,
    onSelectDistro: (String) -> Unit,
    setupArchAur: Boolean,
    onToggleArchAur: () -> Unit,
    setupArchApps: Int,
    onToggleArchApp: (ArchApp) -> Unit,
    setupArchShell: ArchDesktopShell,
    onSelectArchShell: (ArchDesktopShell) -> Unit,
    selectedIds: Set<String>,
    onToggle: (String) -> Unit,
    capacity: StorageCapacity?,
    icons: Map<String, ImageBitmap>,
    catalogVersion: Int = 0,
    error: String?,
    onInstall: () -> Unit,
) {
    val isArch = selectedDistro == Workspaces.DISTRO_ARCH
    var editingApps by rememberSaveable(selectedDistro, setupArchShell.compositor) { mutableStateOf(false) }
    val isOmarchy = selectedDistro == Workspaces.DISTRO_OMARCHY
    val installLabel = when {
        isOmarchy -> "Install Omarchy"
        isArch -> "Install Arch Linux"
        else -> "Install Debian"
    }
    // One preview for every system, so choosing another crossfades it.
    val screenshot: @Composable () -> Unit = {
        DesktopScreenshot(
            id = when {
                isOmarchy -> "omarchy"
                isArch -> setupArchShell.id
                else -> interfaceSize.debianPreviewId(previewDark)
            },
            title = when {
                isOmarchy -> "Omarchy"
                isArch -> setupArchShell.displayTitle
                else -> "Debian 13 with KDE Plasma"
            },
            palette = palette,
            // Debian is what the stage before shows, so it travels between them.
            modifier = if (isArch || isOmarchy) Modifier else sharedElement(DESKTOP),
        )
    }
    val preview: @Composable () -> Unit = {
        if (isArch && editingApps) {
            ArchAppPicker(setupArchShell, setupArchApps, onToggleArchApp, icons, palette) { editingApps = false }
        } else {
            screenshot()
            if (!isArch && !isOmarchy) {
                Spacer(Modifier.height(12.dp))
                IncludedApps(palette, icons)
            } else if (isArch && setupArchShell != ArchDesktopShell.Console) {
                Spacer(Modifier.height(12.dp))
                ArchAppSummary(setupArchShell.appMask(setupArchApps), icons, palette) { editingApps = true }
            }
        }
    }
    StageLayout(
        about = {
            StageMark()
            Spacer(Modifier.height(if (metrics.short) 12.dp else 18.dp))
            StageTitle(
                title = "Choose your desktop",
                body = null,
                palette = palette,
                metrics = metrics,
            )
            if (metrics.split) {
                Spacer(Modifier.height(if (metrics.short) 12.dp else 22.dp))
                preview()
            }
        },
        choices = {
            SetupSectionLabel(text = "System", palette = palette)
            Spacer(Modifier.height(9.dp))
            SetupDistroPicker(
                selectedDistro = selectedDistro,
                onSelectDistro = onSelectDistro,
                palette = palette,
            )
            Spacer(Modifier.height(16.dp))
            // The preview stays through a change of system: what belongs above
            // and below it swaps while it moves along and crossfades.
            val system = when {
                isOmarchy -> Workspaces.DISTRO_OMARCHY
                isArch -> Workspaces.DISTRO_ARCH
                else -> Workspaces.DISTRO_DEBIAN
            }
            AnimatedContent(
                targetState = system,
                transitionSpec = { copySwap() },
                label = "apps stage system requirements",
            ) { distroChoices ->
                Column(Modifier.fillMaxWidth()) {
                    if (distroChoices == Workspaces.DISTRO_OMARCHY) {
                        OmarchyRequirements(palette)
                        Spacer(Modifier.height(14.dp))
                    } else if (distroChoices == Workspaces.DISTRO_ARCH) {
                        SetupSectionLabel(text = "Desktop", palette = palette)
                        Spacer(Modifier.height(9.dp))
                        ArchShellControls(
                            selected = setupArchShell,
                            onSelect = onSelectArchShell,
                            palette = palette,
                        )
                    }
                }
            }
            if (!metrics.split) {
                // Held back so what can be added shows under it without scrolling.
                Box(
                    Modifier.fillMaxWidth().heightIn(max = metrics.cardHeight * if (metrics.compact) 0.2f else 0.3f),
                    contentAlignment = Alignment.Center,
                ) { screenshot() }
            }
            AnimatedContent(
                targetState = system,
                transitionSpec = { copySwap() },
                label = "apps stage distro choices",
            ) { distroChoices ->
                Column(Modifier.fillMaxWidth()) {
                    if (distroChoices == Workspaces.DISTRO_ARCH) {
                        if (!metrics.split) Spacer(Modifier.height(12.dp))
                        ArchShellDetails(setupArchShell, palette)
                        Spacer(Modifier.height(14.dp))
                        if (!metrics.split && setupArchShell != ArchDesktopShell.Console) {
                            if (editingApps) {
                                ArchAppPicker(setupArchShell, setupArchApps, onToggleArchApp, icons, palette) { editingApps = false }
                            } else {
                                ArchAppSummary(setupArchShell.appMask(setupArchApps), icons, palette) { editingApps = true }
                            }
                            Spacer(Modifier.height(14.dp))
                        }
                        ArchOptionCard(
                            title = "AUR tools",
                            subtitle = "Build community packages with yay.",
                            checked = setupArchAur,
                            onToggle = onToggleArchAur,
                            palette = palette,
                        )
                    } else if (distroChoices == Workspaces.DISTRO_DEBIAN) {
                        if (!metrics.split) {
                            Spacer(Modifier.height(12.dp))
                            IncludedApps(palette, icons)
                            Spacer(Modifier.height(16.dp))
                        }
                        SetupSectionLabel(text = "Optional apps", palette = palette)
                        Spacer(Modifier.height(9.dp))
                        OptionalApps(
                            selectedIds = selectedIds,
                            onToggle = onToggle,
                            icons = icons,
                            palette = palette,
                            catalogVersion = catalogVersion,
                        )
                        Spacer(Modifier.height(10.dp))
                        Text(
                            text = OTHER_APPS_SETUP_NOTE,
                            modifier = Modifier.padding(horizontal = 4.dp),
                            fontSize = 11.sp,
                            lineHeight = 15.sp,
                            color = palette.textMuted,
                        )
                    }
                }
            }
        },
        summary = {
            StorageCapacityBar(
                capacity = capacity,
                selectedIds = if (isArch || isOmarchy) emptySet() else selectedIds,
                palette = palette,
                installBytes = when {
                    isOmarchy -> OMARCHY_INSTALLED_MB * 1_000_000L
                    isArch -> archInstallEstimate(setupArchShell, setupArchApps, setupArchAur)
                    else -> null
                },
            )
        },
        actions = {
            PrimaryAction(label = installLabel, onClick = onInstall)
            ErrorLine(error)
        },
    )
}

/** The install: its steps and progress, and what to do if it stops. */
@Composable
internal fun StageScope.InstallStage(
    phase: SetupPhase,
    workspace: WorkspaceSetup?,
    touchPointer: Boolean,
    progressState: State<Float>,
    nativeProgress: Int,
    message: String,
    errorMessage: String?,
    summary: String?,
    startedAt: Long,
    desktopReady: Boolean,
    checklist: Boolean,
    snug: SnugStage,
    /** The user can pause and cancel now. */
    stoppable: Boolean,
    cancelling: Boolean,
    cancelRefusal: String?,
    onPause: () -> Unit,
    onResume: () -> Unit,
    onCancel: () -> Unit,
    preview: Boolean,
    retryAvailable: Boolean = true,
    onTryAgain: () -> Unit,
    onExportDiagnostics: (() -> Unit)?,
    exportStatus: String?,
    exportRunning: Boolean,
) {
    var leaving by remember { mutableStateOf(false) }
    var asking by remember { mutableStateOf(false) }
    val paused = phase == SetupPhase.Paused
    // A new workspace's failed setup has its own way back, under Try again.
    val controls = cancelling || stoppable && (phase != SetupPhase.Failed || workspace == null)
    LaunchedEffect(controls) { if (!controls) asking = false }
    val name = workspace?.name
    val title = when (phase) {
        SetupPhase.Failed -> "Setup stopped"
        SetupPhase.Paused -> "Setup paused"
        SetupPhase.Ready -> if (name != null) "$name is ready" else "Portal is ready"
        else -> if (name != null) "Setting up $name" else "Installing Portal"
    }
    val body = when {
        phase == SetupPhase.Installing ->
            "This takes a few minutes. You can use other apps meanwhile; setup keeps going in the background."
        paused -> "Everything downloaded so far is kept. You can close Portal and go on another time."
        phase == SetupPhase.Ready && touchPointer ->
            "Your screen works like a touchpad: drag to move the pointer, tap to click. You can change this in Portal settings."
        else -> null
    }
    StageLayout(
        snug = snug,
        about = {
            StageMark()
            Spacer(Modifier.height(if (metrics.short) 12.dp else 18.dp))
            AnimatedContent(
                targetState = title to body,
                transitionSpec = { copySwap() },
                contentAlignment = Alignment.TopStart,
                label = "install copy",
            ) { (heading, sentence) ->
                StageTitle(
                    title = heading,
                    body = sentence,
                    palette = palette,
                    metrics = metrics,
                    modifier = Modifier.dissolveBlur(this, radius = 8.dp),
                )
            }
        },
        choices = {
            InstallStatusPanel(
                phase = phase,
                progressState = progressState,
                nativeProgress = nativeProgress,
                message = message,
                errorMessage = errorMessage,
                summary = summary,
                startedAt = startedAt,
                desktopReady = desktopReady,
                palette = palette,
                onExportDiagnostics = onExportDiagnostics,
                exportStatus = exportStatus,
                exportRunning = exportRunning,
                distroLabelOverride = workspace?.distroLabel,
            )
            // The install takes minutes: offer the Android setting Portal
            // cannot change itself while the user waits.
            AnimatedVisibility(
                visible = checklist && (phase == SetupPhase.Installing || phase == SetupPhase.Failed || paused),
                enter = fadeIn(tween(420, delayMillis = 360, easing = PortalEmphasizedDecelerate)) +
                    expandVertically(tween(560, delayMillis = 300, easing = PortalEmphasized)),
                exit = fadeOut(tween(200, easing = PortalEmphasizedAccelerate)) +
                    shrinkVertically(tween(420, easing = PortalEmphasized)),
            ) {
                SetupChecklist(palette = palette, modifier = Modifier.padding(top = 22.dp).fillMaxWidth())
            }
            KeyboardTip(working = phase == SetupPhase.Installing, preview = preview, palette = palette)
        },
        actions = {
            val failed = phase == SetupPhase.Failed
            AnimatedContent(
                targetState = when {
                    !failed -> InstallAction.None
                    leaving && workspace != null -> InstallAction.Leave
                    else -> InstallAction.TryAgain
                },
                transitionSpec = { actionSwap() },
                contentAlignment = Alignment.BottomCenter,
                label = "install action",
            ) { action ->
                when (action) {
                    InstallAction.None -> Spacer(Modifier.fillMaxWidth())
                    InstallAction.TryAgain -> Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        PrimaryAction(
                            label = if (retryAvailable) "Try again" else "Retry unavailable",
                            onClick = onTryAgain,
                            enabled = retryAvailable,
                            light = if (retryAvailable) ({ 1f }) else ({ 0.36f }),
                        )
                        if (!retryAvailable) {
                            Text(
                                text = if (workspace != null) {
                                    "Export diagnostics above, or return to ${workspace.backName}."
                                } else {
                                    "Export diagnostics above for recovery."
                                },
                                fontSize = 12.sp,
                                lineHeight = 16.sp,
                                color = palette.textMuted,
                                textAlign = TextAlign.Center,
                                modifier = Modifier.padding(top = 8.dp),
                            )
                        }
                        if (workspace != null) {
                            SetupLinkButton(
                                text = "Back to ${workspace.backName}",
                                palette = palette,
                                onClick = { leaving = true },
                                modifier = Modifier.padding(top = 6.dp),
                            )
                        }
                    }
                    InstallAction.Leave -> if (workspace != null) {
                        LeaveSetup(workspace = workspace, preview = preview, onStay = { leaving = false })
                    }
                }
            }
            AnimatedVisibility(
                visible = controls,
                enter = fadeIn(tween(320, delayMillis = 120, easing = PortalEmphasizedDecelerate)) +
                    expandVertically(tween(460, easing = PortalEmphasized), clip = false),
                exit = fadeOut(tween(200, easing = PortalEmphasizedAccelerate)) +
                    shrinkVertically(tween(420, easing = PortalEmphasized), clip = false),
            ) {
                InstallControls(
                    paused = paused,
                    pausable = !failed,
                    asking = asking || cancelling,
                    cancelling = cancelling,
                    refusal = cancelRefusal,
                    backName = workspace?.backName,
                    palette = palette,
                    onPause = onPause,
                    onResume = onResume,
                    onAsk = { asking = it },
                    onConfirm = onCancel,
                    modifier = if (failed) Modifier.padding(top = 12.dp) else Modifier,
                )
            }
        },
    )
}

private enum class InstallAction { None, TryAgain, Leave }

// ---------------------------------------------------------------------------
// The layout every stage shares.

/**
 * [about], [choices] and [actions] arranged for the card. [summary] stays
 * in view beside the action on a stacked card and goes under the description
 * on a split one. [fitChoices]: the choices size themselves to the room they
 * get (a picture) instead of scrolling, on a split card. [snug] is told
 * what the stage takes up.
 */
@Composable
private fun StageScope.StageLayout(
    about: @Composable ColumnScope.() -> Unit,
    actions: @Composable ColumnScope.() -> Unit,
    choices: (@Composable ColumnScope.() -> Unit)? = null,
    summary: (@Composable ColumnScope.() -> Unit)? = null,
    centered: Boolean = false,
    fitChoices: Boolean = false,
    snug: SnugStage? = null,
) {
    val entering = Modifier.stageDissolve(visibility)
    if (metrics.split) {
        // Each side centres in the card's full height: the description on
        // the left, and on the right the choices with the action under them.
        // Choices too tall for the room scroll, and the action stays put.
        Row(Modifier.fillMaxSize()) {
            Column(
                modifier = Modifier.weight(SetupDimens.SplitStart).fillMaxHeight(),
                verticalArrangement = Arrangement.Center,
            ) {
                StageScroll(Modifier.weight(1f, fill = false).then(entering), onHeight = snug?.let { { height -> it.about = height } }) {
                    about()
                    if (summary != null) {
                        Spacer(Modifier.height(if (metrics.short) 14.dp else metrics.sectionGap))
                        summary()
                    }
                }
            }
            Spacer(Modifier.width(metrics.paneGap))
            Column(
                modifier = Modifier.weight(1f - SetupDimens.SplitStart).fillMaxHeight(),
                verticalArrangement = Arrangement.Center,
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                if (choices != null) {
                    if (fitChoices) {
                        Column(
                            modifier = Modifier.weight(1f, fill = false).then(entering),
                            verticalArrangement = Arrangement.Center,
                            horizontalAlignment = Alignment.CenterHorizontally,
                            content = choices,
                        )
                    } else {
                        StageScroll(
                            Modifier.weight(1f, fill = false).then(entering),
                            onHeight = snug?.let { { height -> it.choices = height } },
                            content = choices,
                        )
                    }
                }
                StageActions(snug, actions)
            }
        }
    } else {
        Column(Modifier.fillMaxSize(), verticalArrangement = if (snug != null) Arrangement.Center else Arrangement.Top) {
            if (fitChoices && choices != null) {
                FitScroll(
                    modifier = Modifier.weight(1f).then(entering),
                    centered = centered,
                    gap = metrics.sectionGap,
                    top = about,
                    flex = choices,
                )
            } else {
                StageScroll(
                    // A snug card is as tall as this asks, so it must not fill it.
                    Modifier.weight(1f, fill = snug == null).then(entering),
                    center = true,
                    centered = centered,
                    onHeight = snug?.let { { height -> it.about = height } },
                ) {
                    about()
                    if (choices != null) {
                        Spacer(Modifier.height(metrics.sectionGap))
                        choices()
                    }
                }
            }
            if (summary != null) {
                // Under a scroller its fading edge already sets the summary
                // apart; under a picture it needs the full gap.
                val gap = if (fitChoices) metrics.sectionGap else 10.dp
                Column(Modifier.fillMaxWidth().padding(top = gap).then(entering)) { summary() }
            }
            StageActions(snug, actions)
        }
    }
}

/**
 * A stage's scrolling column. With [center] its content sits in the middle
 * while it fits; [centered] centres each line too.
 */
@Composable
private fun StageScroll(
    modifier: Modifier,
    center: Boolean = false,
    centered: Boolean = false,
    onHeight: ((Int) -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val state = rememberScrollState()
    Column(
        modifier = modifier
            .fillMaxWidth()
            .setupScrollRegion(state)
            .verticalScroll(state)
            .then(if (onHeight != null) Modifier.onSizeChanged { onHeight(it.height) } else Modifier),
        verticalArrangement = if (center) Arrangement.Center else Arrangement.Top,
        horizontalAlignment = if (centered) Alignment.CenterHorizontally else Alignment.Start,
        content = content,
    )
}

/**
 * [top], then [flex] (a picture) given whatever height is left in view, the
 * two centred together. Where not even [MinPicture] of picture would fit it is
 * left out, and only [top] scrolls if it has to.
 */
@Composable
private fun FitScroll(
    modifier: Modifier,
    centered: Boolean,
    gap: Dp,
    top: @Composable ColumnScope.() -> Unit,
    flex: @Composable ColumnScope.() -> Unit,
) {
    val state = rememberScrollState()
    BoxWithConstraints(modifier.fillMaxWidth()) {
        val viewport = constraints.maxHeight
        Layout(
            content = {
                Column(
                    horizontalAlignment = if (centered) Alignment.CenterHorizontally else Alignment.Start,
                    content = top,
                )
                Column(horizontalAlignment = Alignment.CenterHorizontally, content = flex)
            },
            modifier = Modifier
                .fillMaxWidth()
                .setupScrollRegion(state)
                .verticalScroll(state),
        ) { measurables, outer ->
            val width = outer.maxWidth
            val loose = Constraints(maxWidth = width)
            val head = measurables[0].measure(loose)
            val gapPx = gap.roundToPx()
            // A gap's worth of air stays around the pair, split above and below.
            val room = viewport - head.height - gapPx * 2
            val picture = if (room >= MinPicture.roundToPx()) {
                measurables[1].measure(loose.copy(maxHeight = room))
            } else {
                null
            }
            val total = head.height + if (picture != null) gapPx + picture.height else 0
            val height = maxOf(total, viewport)
            layout(width, height) {
                val y = (height - total) / 2
                head.place(if (centered) (width - head.width) / 2 else 0, y)
                picture?.place((width - picture.width) / 2, y + head.height + gapPx)
            }
        }
    }
}

/** The least a fitted picture shrinks to before its stage goes without it. */
private val MinPicture = 96.dp

/**
 * Edges fade where more waits, and while it can scroll the region keeps
 * upward swipes, which would otherwise lift the veil once the desktop is ready.
 */
@Composable
private fun Modifier.setupScrollRegion(state: ScrollState): Modifier {
    val veil = LocalPortalVeil.current
    val key = remember { Any() }
    // Derived: the limit moves every frame while the card resizes.
    val scrollable by remember(state) { derivedStateOf { state.maxValue in 1 until Int.MAX_VALUE } }
    DisposableEffect(veil) { onDispose { veil.gestureExclusions.remove(key) } }
    LaunchedEffect(scrollable) { if (!scrollable) veil.gestureExclusions.remove(key) }
    return this
        // Reaches past its content on both sides, so that fading the edges
        // doesn't cut off what draws outside its own bounds, like a step's ring.
        .layout { measurable, constraints ->
            val bleed = ScrollBleed.roundToPx()
            val region = measurable.measure(
                constraints.copy(
                    minWidth = constraints.minWidth + bleed * 2,
                    maxWidth = constraints.maxWidth + bleed * 2,
                ),
            )
            layout(region.width - bleed * 2, region.height) { region.place(-bleed, 0) }
        }
        .onGloballyPositioned { if (scrollable) veil.gestureExclusions[key] = it.boundsInRoot() }
        .graphicsLayer {
            compositingStrategy = if (scrollable) CompositingStrategy.Offscreen else CompositingStrategy.Auto
        }
        .drawWithContent {
            drawContent()
            if (!scrollable) return@drawWithContent
            val edge = minOf(ScrollFade.toPx(), size.height * 0.35f)
            if (edge <= 1f || size.height <= edge * 2.1f) return@drawWithContent
            val top = (state.value / edge).coerceIn(0f, 1f)
            val bottom = ((state.maxValue - state.value) / edge).coerceIn(0f, 1f)
            if (top <= 0.001f && bottom <= 0.001f) return@drawWithContent
            val stop = (edge / size.height).coerceIn(0.001f, 0.49f)
            drawRect(
                brush = Brush.verticalGradient(
                    0f to Color.Black.copy(alpha = 1f - top),
                    stop to Color.Black,
                    1f - stop to Color.Black,
                    1f to Color.Black.copy(alpha = 1f - bottom),
                ),
                blendMode = BlendMode.DstIn,
            )
        }
        .padding(horizontal = ScrollBleed)
}

private val ScrollBleed = 10.dp

@Composable
private fun StageScope.StageActions(snug: SnugStage?, content: @Composable ColumnScope.() -> Unit) {
    Column(
        modifier = Modifier
            .then(if (snug != null) Modifier.onSizeChanged { snug.actions = it.height } else Modifier)
            .fillMaxWidth()
            // Air above and below for the button's glow, which fades out inside the card.
            .padding(
                top = if (metrics.short) 16.dp else 22.dp,
                bottom = if (metrics.short) 8.dp else if (metrics.compact) 14.dp else 6.dp,
            ),
        horizontalAlignment = Alignment.CenterHorizontally,
        content = content,
    )
}

// ---------------------------------------------------------------------------
// What carries across stages.

@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
private fun StageScope.sharedElement(key: String): Modifier = with(shared) {
    Modifier.sharedElement(rememberSharedContentState(key), visibility, boundsTransform = StageBounds)
}

/** The Portal mark: large on the welcome, small above every other stage's title. */
@Composable
private fun StageScope.StageMark(hero: Boolean = false) {
    val height = when {
        hero && metrics.short -> 54.dp
        hero && metrics.compact -> 76.dp
        hero -> 96.dp
        metrics.short -> 28.dp
        metrics.compact -> 34.dp
        else -> 40.dp
    }
    PortalMark(palette = palette, height = height, modifier = sharedElement(MARK).then(launchMarkModifier))
}

/**
 * The glowing primary button. Its glow spills past the 52dp it keeps in the
 * layout, and from stage to stage one button turns into the next.
 */
@OptIn(ExperimentalSharedTransitionApi::class)
@Composable
private fun StageScope.PrimaryAction(
    label: String,
    onClick: () -> Unit,
    enabled: Boolean = true,
    // Below 1 while the action waits on something.
    light: () -> Float = { 1f },
) {
    val width = metrics.actionWidth.coerceAtMost(PortalDimens.BeginMaxWidth)
    val travel = with(shared) {
        Modifier.sharedBounds(
            sharedContentState = rememberSharedContentState(PRIMARY),
            animatedVisibilityScope = visibility,
            // The outgoing button stays solid under the incoming one until it
            // has mostly arrived, so the button never dips.
            enter = fadeIn(tween(420, delayMillis = 120)),
            exit = fadeOut(tween(320, delayMillis = 280)),
            boundsTransform = StageBounds,
            resizeMode = SharedTransitionScope.ResizeMode.ScaleToBounds(ContentScale.FillWidth, Alignment.Center),
            zIndexInOverlay = 1f,
            clipInOverlayDuringTransition = UnclippedOverlay,
        )
    }
    Box(
        modifier = Modifier
            .size(width, PortalDimens.BeginHeight)
            .wrapContentSize(unbounded = true),
        contentAlignment = Alignment.Center,
    ) {
        BeginInstallButton(
            palette = palette,
            centered = false,
            onBeginInstall = onClick,
            enabled = enabled,
            label = label,
            glowBoundsModifier = travel.graphicsLayer { alpha = light() },
            modifier = Modifier.width(width),
        )
    }
}

// ---------------------------------------------------------------------------
// Pieces.

/** "New workspace", over a workspace's name. */
@Composable
private fun WorkspaceChip(palette: PortalPalette, workspace: WorkspaceSetup) {
    val shape = RoundedCornerShape(50)
    Row(
        modifier = Modifier
            .clip(shape)
            .background(palette.accent.copy(alpha = 0.10f))
            .border(1.dp, palette.accent.copy(alpha = 0.32f), shape)
            .padding(start = 9.dp, end = 11.dp, top = 5.dp, bottom = 5.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        StackGlyph(palette = palette, busy = false)
        Spacer(Modifier.width(7.dp))
        Text(
            text = if (workspace.experimental) {
                "New workspace · ${workspace.distroLabel} · Experimental"
            } else {
                "New workspace"
            },
            fontSize = 12.sp,
            fontWeight = FontWeight.SemiBold,
            color = palette.textPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/**
 * Giving up a new workspace's setup for the workspace Portal came from. Its
 * files go with it, so it asks first.
 */
@Composable
private fun StageScope.LeaveSetup(workspace: WorkspaceSetup, preview: Boolean, onStay: () -> Unit) {
    val context = LocalContext.current
    var going by remember { mutableStateOf(false) }
    var refusal by remember { mutableStateOf<String?>(null) }
    val shape = RoundedCornerShape(20.dp)
    Column(
        modifier = Modifier
            .widthIn(max = PictureMaxWidth)
            .fillMaxWidth()
            .clip(shape)
            .background(palette.trackFill)
            .border(1.dp, palette.surfaceBorder, shape)
            .padding(horizontal = 18.dp, vertical = 16.dp),
    ) {
        Text(
            text = if (going) "Going back to ${workspace.backName}…" else "Go back to ${workspace.backName}?",
            fontSize = 15.sp,
            fontWeight = FontWeight.SemiBold,
            color = palette.textPrimary,
        )
        Spacer(Modifier.height(4.dp))
        Text(
            text = refusal ?: "“${workspace.name}” isn’t set up yet, so it will be deleted.",
            fontSize = 13.sp,
            lineHeight = 18.sp,
            color = if (refusal != null) palette.accentText else palette.textMuted,
        )
        if (!going) {
            Spacer(Modifier.height(14.dp))
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
            ) {
                PanelButton(text = "Stay", primary = false, palette = palette, onClick = onStay)
                PanelButton(text = "Delete and go back", primary = true, palette = palette) {
                    if (preview) {
                        onStay()
                    } else {
                        going = true
                        refusal = null
                        Workspaces.abandonSetup(context) {
                            refusal = it
                            going = false
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ArchAppSummary(
    selected: Int,
    icons: Map<String, ImageBitmap>,
    palette: PortalPalette,
    edit: () -> Unit,
) {
    val choices = ArchApp.entries.filter { it.bit and selected != 0 }
    SetupSectionLabel(text = "Optional apps & fonts · ${choices.size}", palette = palette)
    Spacer(Modifier.height(7.dp))
    Row(
        Modifier.fillMaxWidth().height(48.dp).clip(RoundedCornerShape(16.dp))
            .background(palette.trackFill).clickable(onClick = edit).padding(horizontal = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            val withIcons = choices.mapNotNull { app -> icons[app.icon]?.let { app to it } }
            withIcons.forEach { (app, icon) -> Image(icon, app.title, Modifier.size(23.dp)) }
            if (withIcons.isEmpty()) {
                Text(if (choices.isEmpty()) "None" else choices.joinToString { it.title },
                    color = palette.textSecondary, fontSize = 13.sp, maxLines = 1)
            } else if (withIcons.size < choices.size) {
                Text("+${choices.size - withIcons.size}", color = palette.textSecondary, fontSize = 13.sp)
            }
        }
        Text("Edit", color = palette.accentText, fontWeight = FontWeight.Medium, fontSize = 14.sp)
    }
}

@Composable
private fun ArchAppPicker(
    shell: ArchDesktopShell,
    selected: Int,
    toggle: (ArchApp) -> Unit,
    icons: Map<String, ImageBitmap>,
    palette: PortalPalette,
    done: () -> Unit,
) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        SetupSectionLabel(text = "Optional apps & fonts", palette = palette, modifier = Modifier.weight(1f))
        Text("Done", color = palette.accentText, fontSize = 14.sp, fontWeight = FontWeight.Medium,
            modifier = Modifier.clickable(onClick = done).padding(12.dp))
    }
    Spacer(Modifier.height(8.dp))
    Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
        ArchApp.entries.filter { shell.offers(it) }.chunked(2).forEach { row ->
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                row.forEach { app ->
                    val active = selected and app.bit != 0
                    Row(
                        Modifier.weight(1f).height(44.dp)
                            .clip(RoundedCornerShape(12.dp))
                            .background(if (active) palette.accent.copy(alpha = 0.12f) else palette.trackFill)
                            .border(1.dp, if (active) palette.accent else palette.surfaceBorder, RoundedCornerShape(12.dp))
                            .toggleable(value = active, onValueChange = { toggle(app) })
                            .padding(horizontal = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        icons[app.icon]?.let { Image(it, null, Modifier.size(20.dp)) }
                        Text(app.title, Modifier.weight(1f), fontSize = 13.sp, color = palette.textPrimary)
                        Text(if (active) "✓" else "+", fontSize = 15.sp, color = palette.textPrimary)
                    }
                }
                if (row.size == 1) Spacer(Modifier.weight(1f))
            }
        }
    }
}

/**
 * What every install already has, as the icons you will meet in Plasma.
 * Touching an icon names it in the label for a moment.
 */
@Composable
private fun IncludedApps(
    palette: PortalPalette,
    icons: Map<String, ImageBitmap>,
) {
    val included = INCLUDED_APPS
    var named by remember { mutableStateOf<String?>(null) }
    var touches by remember { mutableIntStateOf(0) }
    LaunchedEffect(touches) {
        if (named != null) {
            delay(2200)
            named = null
        }
    }
    AnimatedContent(
        targetState = named,
        transitionSpec = {
            (fadeIn(tween(260, delayMillis = 40, easing = PortalEmphasizedDecelerate)) +
                slideInVertically(tween(360, easing = PortalEmphasized)) { it / 2 })
                .togetherWith(
                    fadeOut(tween(160, easing = PortalEmphasizedAccelerate)) +
                        slideOutVertically(tween(220, easing = PortalEmphasizedAccelerate)) { -it / 2 },
                )
                .using(SizeTransform(clip = false))
        },
        contentAlignment = Alignment.CenterStart,
        label = "included label",
    ) { name ->
        SetupSectionLabel(
            text = if (name == null) "Included" else "Included · $name",
            palette = palette,
            modifier = Modifier.dissolveBlur(this, radius = 4.dp),
        )
    }
    Spacer(Modifier.height(9.dp))
    val shape = RoundedCornerShape(24.dp)
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .height(48.dp)
            .clip(shape)
            .background(palette.trackFill)
            .border(1.dp, palette.surfaceBorder, shape)
            .padding(horizontal = 10.dp),
        horizontalArrangement = Arrangement.SpaceEvenly,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        included.forEachIndexed { index, app ->
            val icon = icons[app.id]
            // Icons settle in one after another once decoded.
            val shown by animateFloatAsState(
                targetValue = if (icon != null) 1f else 0f,
                animationSpec = tween(480, delayMillis = 60 + index * 45, easing = PortalEmphasizedDecelerate),
                label = "included icon",
            )
            val lifted by animateFloatAsState(
                targetValue = if (named == app.name) 1f else 0f,
                animationSpec = tween(320, easing = PortalEmphasized),
                label = "included focus",
            )
            // Slots share the row so all of them fit on a phone; full row height for comfortable touch.
            Box(
                modifier = Modifier
                    .weight(1f, fill = false)
                    .widthIn(max = 40.dp)
                    .fillMaxWidth()
                    .fillMaxHeight()
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        onClickLabel = app.name,
                        onClick = {
                            named = app.name
                            touches++
                        },
                    ),
                contentAlignment = Alignment.Center,
            ) {
                if (icon != null) {
                    Image(
                        bitmap = icon,
                        contentDescription = app.name,
                        contentScale = ContentScale.Fit,
                        modifier = Modifier
                            .size(26.dp)
                            .graphicsLayer {
                                alpha = shown
                                val s = (0.86f + 0.14f * shown) * (1f + 0.14f * lifted)
                                scaleX = s
                                scaleY = s
                                translationY = (1f - shown) * 6.dp.toPx() - lifted * 2.dp.toPx()
                            },
                    )
                }
            }
        }
    }
}

@Composable
private fun OmarchyRequirements(palette: PortalPalette) {
    val context = LocalContext.current
    val shortcuts = rememberKeyServiceState()
    Text(
        "Hyprland with built-in apps and themes. Super + Space opens the menu.",
        color = palette.textSecondary, fontSize = 14.sp, lineHeight = 20.sp,
        modifier = Modifier.padding(horizontal = 4.dp),
    )
    Spacer(Modifier.height(16.dp))
    val shape = RoundedCornerShape(18.dp)
    Row(
        Modifier.fillMaxWidth().clip(shape).background(palette.trackFill)
            .border(1.dp, palette.surfaceBorder, shape)
            .clickable(role = Role.Button, onClickLabel = "Open Accessibility") {
                openAccessibilitySettings(context)
            }
            .padding(16.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        PortalIcon(PortalGlyph.Keyboard, palette.accentText, size = 24.dp)
        Column(Modifier.weight(1f)) {
            Text("External keyboard recommended", fontWeight = FontWeight.SemiBold,
                color = palette.textPrimary, fontSize = 15.sp)
            Spacer(Modifier.height(4.dp))
            Text(
                text = when (shortcuts) {
                    KeyServiceState.On -> "Portal shortcuts are enabled in Android Accessibility."
                    KeyServiceState.Off -> "Enable Portal in Android Accessibility for shortcuts."
                    KeyServiceState.NotRunning -> "Turn Portal off and on in Android Accessibility to restore shortcuts."
                },
                color = palette.textSecondary, fontSize = 13.sp, lineHeight = 18.sp,
            )
            if (shortcuts != KeyServiceState.On) {
                Spacer(Modifier.height(10.dp))
                Text("Open Accessibility ↗", color = palette.accentText, fontSize = 13.sp,
                    fontWeight = FontWeight.Medium)
            }
        }
    }
}

/** Linux distribution selector inside the Apps setup stage. */
@Composable
private fun SetupDistroPicker(
    selectedDistro: String,
    onSelectDistro: (String) -> Unit,
    palette: PortalPalette,
) {
    // Arch's KWin and Omarchy's Hyprland need Anland, so a device without an
    // Adreno GPU can't run them.
    val archUnavailable = Workspaces.state.value.unavailableDistros[Workspaces.DISTRO_ARCH]
    val omarchyUnavailable = Workspaces.state.value.unavailableDistros[Workspaces.DISTRO_OMARCHY]
    val options: @Composable (Boolean, Modifier) -> Unit = { wide, option ->
        SetupDistroOption(
            title = "Debian 13",
            subtitle = "KDE Plasma",
            badge = "Stable",
            wide = wide,
            selected = selectedDistro != Workspaces.DISTRO_ARCH && selectedDistro != Workspaces.DISTRO_OMARCHY,
            palette = palette,
            modifier = option,
            onClick = { onSelectDistro(Workspaces.DISTRO_DEBIAN) },
        )
        SetupDistroOption(
            title = "Arch Linux",
            subtitle = if (archUnavailable != null) "Needs Adreno" else "Customizable",
            badge = "Experimental",
            wide = wide,
            selected = selectedDistro == Workspaces.DISTRO_ARCH,
            palette = palette,
            modifier = option,
            enabled = archUnavailable == null,
            onClick = { onSelectDistro(Workspaces.DISTRO_ARCH) },
        )
        SetupDistroOption(
            title = "Omarchy",
            subtitle = when {
                omarchyUnavailable == null -> "Hyprland"
                omarchyUnavailable.contains("Snapdragon") -> "Needs Adreno"
                else -> "Not available yet"
            },
            badge = "Experimental",
            wide = wide,
            selected = selectedDistro == Workspaces.DISTRO_OMARCHY,
            palette = palette,
            modifier = option,
            enabled = omarchyUnavailable == null,
            onClick = { onSelectDistro(Workspaces.DISTRO_OMARCHY) },
        )
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        // Side by side while the longest word fits, else one under another.
        if (maxWidth >= 270.dp * LocalDensity.current.fontScale) {
            Row(
                modifier = Modifier.fillMaxWidth().height(IntrinsicSize.Max).selectableGroup(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) { options(false, Modifier.weight(1f).fillMaxHeight()) }
        } else {
            Column(
                modifier = Modifier.fillMaxWidth().selectableGroup(),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) { options(true, Modifier.fillMaxWidth()) }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun SetupDistroOption(
    title: String,
    subtitle: String,
    badge: String?,
    /** The badge sits beside the title rather than under it. */
    wide: Boolean,
    selected: Boolean,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val pressScale = animateFloatAsState(if (enabled && pressed) 0.98f else 1f, tween(110), label = "setup distro press")
    val fill = animateColorAsState(
        if (selected) {
            palette.accent.copy(alpha = if (palette.isDark) 0.14f else 0.11f)
        } else {
            palette.trackFill
        },
        tween(220),
        label = "setup distro fill",
    )
    val ring = animateColorAsState(
        if (selected) palette.accent else palette.surfaceBorder,
        tween(220),
        label = "setup distro ring",
    )
    val shape = remember { RoundedCornerShape(18.dp) }
    Column(
        modifier = modifier
            .graphicsLayer {
                alpha = if (enabled) 1f else 0.5f
                val s = pressScale.value
                scaleX = s
                scaleY = s
            }
            .clip(shape)
            .drawBehind {
                val r = 18.dp.toPx()
                val strokePx = 1.dp.toPx()
                drawRoundRect(fill.value, cornerRadius = CornerRadius(r))
                drawRoundRect(
                    color = ring.value,
                    topLeft = Offset(strokePx / 2f, strokePx / 2f),
                    size = Size(size.width - strokePx, size.height - strokePx),
                    cornerRadius = CornerRadius((r - strokePx / 2f).coerceAtLeast(0f)),
                    style = Stroke(strokePx),
                )
            }
            .clickable(
                enabled = enabled,
                interactionSource = tap,
                indication = null,
                role = Role.RadioButton,
                onClickLabel = title,
                onClick = onClick,
            )
            .semantics { this.selected = selected }
            .padding(horizontal = if (wide) 14.dp else 8.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.Center,
    ) {
        FlowRow(
            maxItemsInEachRow = if (wide) 2 else 1,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(
                text = title,
                modifier = Modifier.align(Alignment.CenterVertically),
                fontSize = 14.sp,
                fontWeight = FontWeight.SemiBold,
                color = palette.textPrimary,
                lineHeight = 18.sp,
            )
            if (badge != null) {
                Text(
                    text = badge,
                    modifier = Modifier.align(Alignment.CenterVertically),
                    fontSize = 10.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = if (selected) palette.accentText else palette.textMuted,
                    lineHeight = 14.sp,
                )
            }
        }
        Spacer(Modifier.height(3.dp))
        Text(
            text = subtitle,
            fontSize = 11.sp,
            color = palette.textMuted,
            lineHeight = 15.sp,
        )
    }
}

/** Opt-in Arch workspace setup card (e.g. Caelestia Shell or AUR tooling). */
@Composable
private fun ArchOptionCard(
    title: String,
    subtitle: String,
    checked: Boolean,
    onToggle: () -> Unit,
    palette: PortalPalette,
) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val pressScale = animateFloatAsState(if (pressed) 0.985f else 1f, tween(110), label = "arch option press")
    val fill = animateColorAsState(
        if (checked) {
            palette.accent.copy(alpha = if (palette.isDark) 0.12f else 0.10f)
        } else {
            palette.trackFill
        },
        tween(220),
        label = "arch option fill",
    )
    val ring = animateColorAsState(
        if (checked) palette.accent else palette.surfaceBorder,
        tween(220),
        label = "arch option ring",
    )
    val shape = remember { RoundedCornerShape(20.dp) }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .graphicsLayer {
                val s = pressScale.value
                scaleX = s
                scaleY = s
            }
            .clip(shape)
            .drawBehind {
                val r = 20.dp.toPx()
                val strokePx = 1.dp.toPx()
                drawRoundRect(fill.value, cornerRadius = CornerRadius(r))
                drawRoundRect(
                    color = ring.value,
                    topLeft = Offset(strokePx / 2f, strokePx / 2f),
                    size = Size(size.width - strokePx, size.height - strokePx),
                    cornerRadius = CornerRadius((r - strokePx / 2f).coerceAtLeast(0f)),
                    style = Stroke(strokePx),
                )
            }
            .toggleable(
                value = checked,
                interactionSource = tap,
                indication = null,
                role = Role.Checkbox,
                onValueChange = { onToggle() },
            )
            .padding(horizontal = 16.dp, vertical = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = title,
                fontSize = 14.sp,
                fontWeight = FontWeight.SemiBold,
                color = palette.textPrimary,
            )
            Spacer(Modifier.height(3.dp))
            Text(
                text = subtitle,
                fontSize = 12.sp,
                lineHeight = 16.sp,
                color = palette.textMuted,
            )
        }
        Spacer(Modifier.width(12.dp))
        Box(
            modifier = Modifier
                .size(22.dp)
                .clip(RoundedCornerShape(7.dp))
                .background(if (checked) palette.accentFill else Color.Transparent)
                .drawBehind { if (checked) accentLight() }
                .border(1.5.dp, if (checked) Color.Transparent else palette.surfaceBorder, RoundedCornerShape(7.dp)),
            contentAlignment = Alignment.Center,
        ) {
            if (checked) {
                Canvas(Modifier.size(12.dp)) {
                    val stroke = 2.dp.toPx()
                    val ink = palette.onAccent
                    drawLine(
                        ink,
                        Offset(size.width * 0.16f, size.height * 0.54f),
                        Offset(size.width * 0.42f, size.height * 0.80f),
                        stroke,
                        StrokeCap.Round,
                    )
                    drawLine(
                        ink,
                        Offset(size.width * 0.42f, size.height * 0.80f),
                        Offset(size.width * 0.86f, size.height * 0.24f),
                        stroke,
                        StrokeCap.Round,
                    )
                }
            }
        }
    }
}

/** Every optional app by category, each with its checkbox. */
@Composable
private fun OptionalApps(
    selectedIds: Set<String>,
    onToggle: (String) -> Unit,
    icons: Map<String, ImageBitmap>,
    palette: PortalPalette,
    catalogVersion: Int = 0,
) {
    val shape = remember { RoundedCornerShape(22.dp) }
    val groups = remember(catalogVersion) { groupedOptionalApps() }
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(shape)
            .background(palette.trackFill)
            .border(1.dp, palette.surfaceBorder, shape)
            .padding(horizontal = 4.dp, vertical = 6.dp),
    ) {
        groups.forEach { (category, apps) ->
            CategoryLabel(category, palette)
            apps.forEach { app ->
                AppSelectionRow(
                    app = app,
                    icon = icons[app.id],
                    checked = app.id in selectedIds,
                    onToggle = { onToggle(app.id) },
                    palette = palette,
                    enabled = app.available,
                )
            }
        }
    }
}

@Composable
private fun StageScope.QuietNote(text: String) {
    Text(
        text = text,
        modifier = Modifier.padding(top = 12.dp, start = 8.dp, end = 8.dp),
        fontSize = 12.sp,
        lineHeight = 16.sp,
        color = palette.textMuted,
        textAlign = TextAlign.Center,
        style = LocalTextStyle.current.copy(lineBreak = LineBreak.Heading),
    )
}

/** Why the install button didn't take, under it. */
@Composable
private fun StageScope.ErrorLine(error: String?) {
    // The last error stays as the line folds away, rather than blanking first.
    val last = remember { arrayOfNulls<String>(1) }
    if (error != null) last[0] = error
    AnimatedVisibility(
        visible = error != null,
        enter = fadeIn(tween(160)) + expandVertically(tween(220)),
        exit = fadeOut(tween(120)) + shrinkVertically(tween(220)),
    ) {
        Text(
            text = error ?: last[0].orEmpty(),
            modifier = Modifier.padding(top = 10.dp, start = 8.dp, end = 8.dp),
            fontSize = 12.sp,
            lineHeight = 16.sp,
            color = palette.accentText,
            textAlign = TextAlign.Center,
            maxLines = 3,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/** A title and its sentence changing in place. */
private fun AnimatedContentTransitionScope<*>.copySwap(): ContentTransform =
    (
        fadeIn(tween(380, delayMillis = 90, easing = PortalEmphasizedDecelerate)) +
            slideInVertically(tween(480, easing = PortalEmphasized)) { it / 4 }
        ).togetherWith(
        fadeOut(tween(160, easing = PortalEmphasizedAccelerate)) +
            slideOutVertically(tween(220, easing = PortalEmphasizedAccelerate)) { -it / 5 },
    ).using(SizeTransform(clip = false))

/** An action giving way to a question about it, and back. */
private fun AnimatedContentTransitionScope<*>.actionSwap(): ContentTransform =
    (
        fadeIn(tween(300, delayMillis = 90, easing = PortalEmphasizedDecelerate)) +
            scaleIn(tween(420, easing = PortalEmphasized), initialScale = 0.97f)
        ).togetherWith(fadeOut(tween(140, easing = PortalEmphasizedAccelerate)))
        .using(SizeTransform(clip = false) { _, _ -> PortalPanelSizeSpring })
