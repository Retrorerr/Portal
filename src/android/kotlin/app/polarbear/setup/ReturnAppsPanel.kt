package app.polarbear.setup

// Veil action pill row (Files, Workspaces, and the unlabeled Workspace Settings
// circle on the right) plus the featured optional-apps catalog body used inside
// Workspace Settings. Native state (ComposeOverlay.optionalAppsState) is the
// only source of truth for app installs; installs run beside the live desktop.

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandIn
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.shrinkOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.constrainWidth
import androidx.compose.ui.unit.constrainHeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.coerceIn
import androidx.compose.ui.unit.sp
import app.polarbear.ComposeOverlay
import app.polarbear.setup.components.CategoryLabel
import app.polarbear.setup.components.InstallProgressTrack
import app.polarbear.setup.components.PortalEmphasized
import app.polarbear.setup.components.PortalEmphasizedAccelerate
import app.polarbear.setup.components.PortalEmphasizedDecelerate
import app.polarbear.setup.components.PortalPanelSizeSpring
import app.polarbear.setup.components.PortalPanelStiffness
import app.polarbear.setup.components.PortalProgressRest
import app.polarbear.setup.components.QuietSemanticsWhile
import app.polarbear.setup.components.accentLight
import app.polarbear.setup.components.accentShadow
import app.polarbear.setup.components.dissolveBlur
import app.polarbear.setup.components.formatInstalledSize
import app.polarbear.setup.components.rememberAppIcons
import kotlinx.coroutines.delay
import kotlin.math.roundToInt

/** After the update capsule, so the two never arrive in the same frame. */
private const val APPS_ENTRANCE_DELAY_MS = 800L
/** A pending removal reverts to "Remove" if not confirmed in time. */
private const val CONFIRM_WINDOW_MS = 3500L
/** A capsule's glyph, gaps, chevron and padding around its label. */
private val CapsuleChrome = 14.dp + 16.dp + 8.dp + 8.dp + 8.dp + 14.dp
private val CapsuleGap = 10.dp
private val AppsCapsuleCorner = 18.dp
private val AppsCardCorner = 24.dp

@Composable
internal fun ReturnAppsPanel(
    palette: PortalPalette,
    suppressed: Boolean,
    immediate: Boolean = false,
) {
    // Workspaces sits in this row once there is a second one to switch to.
    LaunchedEffect(Unit) { app.polarbear.Workspaces.refresh() }
    val workspaces by app.polarbear.Workspaces.state
    val activeDistro = workspaces.activeDistro
    LaunchedEffect(workspaces.active, workspaces.switching) {
        ComposeOverlay.refreshArchShellState()
        ComposeOverlay.refreshWorkspaceSettingsState()
    }
    val shellState by ComposeOverlay.archShellState()
    val settingsState by ComposeOverlay.workspaceSettingsState()
    val showShell = activeDistro == app.polarbear.Workspaces.DISTRO_ARCH && shellState.available
    val catalog = remember(activeDistro) { OptionalAppCatalog.refresh(); OPTIONAL_APPS }
    val states by ComposeOverlay.optionalAppsState()
    val iconIds = remember(catalog, showShell) {
        if (showShell) (catalog.map { it.id } + APP_ICON_IDS).distinct()
        else catalog.map { it.id }
    }
    val icons by rememberAppIcons(iconIds)
    var entered by remember { mutableStateOf(immediate) }
    LaunchedEffect(Unit) { if (!immediate) delay(APPS_ENTRANCE_DELAY_MS); entered = true }
    LaunchedEffect(app.polarbear.FileTransfers.filesRequested) {
        if (app.polarbear.FileTransfers.filesRequested) {
            ComposeOverlay.activePanel = "files"
            app.polarbear.FileTransfers.filesRequested = false
        }
    }
    val panel = ComposeOverlay.activePanel
    LaunchedEffect(panel) {
        when (panel) {
            "files" -> app.polarbear.FileTransfers.open()
            WORKSPACE_SETTINGS_PANEL -> {
                ComposeOverlay.refreshArchShellState()
                ComposeOverlay.refreshWorkspaceSettingsState()
            }
        }
    }
    val openingId by app.polarbear.Workspaces.opening
    // While a workspace opens it owns the runtime: only its pill stays.
    val switching = openingId != null || workspaces.switching != null
    val settingsBusy = settingsState.anyBusy || (showShell && shellState.busy) || states.values.any { it.busy }
    AnimatedVisibility(
        visible = !suppressed && entered,
        enter = expandVertically(tween(420, easing = FastOutSlowInEasing), expandFrom = Alignment.Top) +
            fadeIn(tween(420, delayMillis = 60, easing = PortalEmphasizedDecelerate)) +
            slideInVertically(tween(560, easing = PortalEmphasized)) { it / 3 } +
            scaleIn(tween(560, easing = PortalEmphasized), initialScale = 0.96f),
        exit = fadeOut(tween(220, easing = PortalEmphasizedAccelerate)) +
            shrinkVertically(tween(420, easing = FastOutSlowInEasing), shrinkTowards = Alignment.Top),
    ) {
        BoxWithConstraints(Modifier.dissolveBlur(this, radius = 10.dp).widthIn(max = WorkspacesCardWidth).padding(top = 14.dp)) {
            // The workspace pill's name ends early rather than push the row past
            // the screen. Worked out from the labels, never from the other pills'
            // animated widths, which would restart its size spring every frame.
            val labels = rememberTextMeasurer()
            val labelStyle = LocalTextStyle.current.merge(TextStyle(fontSize = 13.sp, fontWeight = FontWeight.Medium))
            val noteStyle = LocalTextStyle.current.merge(TextStyle(fontSize = 12.sp))
            val density = LocalDensity.current
            val activeTransfers = app.polarbear.FileTransfers.activeCount
            val failedTransfers = app.polarbear.FileTransfers.failedCount
            val filesNote = when {
                activeTransfers > 0 -> "Copying"
                failedTransfers > 0 -> "$failedTransfers failed"
                else -> null
            }
            val filesWidth = remember(switching, filesNote, labelStyle, noteStyle, density) {
                if (switching) 0.dp
                else with(density) {
                    val labelW = labels.measure("Files", labelStyle).size.width.toDp()
                    val noteW = if (filesNote != null) {
                        labels.measure(filesNote, noteStyle).size.width.toDp() + 8.dp
                    } else {
                        0.dp
                    }
                    labelW + noteW + CapsuleChrome + CapsuleGap
                }
            }
            val settingsWidth = if (!switching) WorkspaceSettingsCircleSize + CapsuleGap else 0.dp
            val workspaceName = (maxWidth - filesWidth - settingsWidth - CapsuleChrome)
                .coerceIn(36.dp, WorkspacesCapsuleNameMaxWidth)
            // The gap between pills closes while one of them is open as a card.
            val gap by animateDpAsState(if (panel == null) 10.dp else 0.dp,
                spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = PortalPanelStiffness), label = "controls capsule spacing")
            // The report card takes the capsules' place, and the stack's height
            // has to travel with it or the logo snaps when either one settles.
            val capsuleRow by animateFloatAsState(if (panel == "report") 0f else 1f,
                spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = PortalPanelStiffness,
                    visibilityThreshold = PortalProgressRest), label = "controls capsule row")
            androidx.compose.ui.layout.Layout(content = {
                SessionActionSlot(visible = (panel == null || panel == "files") && !switching) {
                    SessionActionSurface(panel == "files", palette, "files surface") { expanded ->
                        if (expanded) ReturnFilesPanel(palette) { ComposeOverlay.activePanel = null }
                        else FilesCapsule(palette) { if (ComposeOverlay.activePanel == null) ComposeOverlay.activePanel = "files" }
                    }
                }
                // Always offered once the list is read: the card is where a
                // second workspace is made.
                SessionActionSlot(visible = (panel == null || panel == "workspaces") && workspaces.workspaces.isNotEmpty()) {
                    WorkspacesSurface(palette, workspaceName)
                }
                // Unified Workspace Settings circle on the right of the other pills.
                SessionActionSlot(visible = (panel == null || panel == WORKSPACE_SETTINGS_PANEL) && !switching) {
                    SessionActionSurface(
                        expanded = panel == WORKSPACE_SETTINGS_PANEL,
                        palette = palette,
                        label = "workspace settings surface",
                        collapsedCorner = WorkspaceSettingsCircleCorner,
                    ) { expanded ->
                        if (expanded) {
                            ReturnWorkspaceSettingsPanel(
                                workspaces = workspaces,
                                settings = settingsState,
                                shellState = shellState,
                                showShell = showShell,
                                catalog = catalog,
                                appStates = states,
                                icons = icons,
                                palette = palette,
                            ) { ComposeOverlay.activePanel = null }
                        } else {
                            WorkspaceSettingsCircle(busy = settingsBusy, palette = palette) {
                                if (ComposeOverlay.activePanel == null) {
                                    ComposeOverlay.activePanel = WORKSPACE_SETTINGS_PANEL
                                }
                            }
                        }
                    }
                }
                // Opened only from the pill's menu, so it never competes with the pills.
                SessionActionSlot(visible = panel == "report", fromEdge = false) {
                    SessionActionSurface(true, palette, "report surface") { _ ->
                        ReturnReportPanel(palette) { ComposeOverlay.activePanel = null }
                    }
                }
            }) { children, constraints ->
                // Every pill and card sees the same, final available width
                // throughout a morph. Re-constraining against a retreating
                // peer restarts its size spring every frame and feels sticky.
                val relaxed = constraints.copy(minWidth = 0, minHeight = 0)
                val row = Array(3) { children[it].measure(relaxed) }
                val report = children[3].measure(relaxed)
                val shown = row.count { it.width > 0 }
                val spacing = gap.roundToPx()
                val rowWidth = row.sumOf { it.width } + spacing * (shown - 1).coerceAtLeast(0)
                val maxPillHeight = row.maxOf { it.height }
                val rowHeight = (maxPillHeight * capsuleRow).roundToInt()
                val width = constraints.constrainWidth(maxOf(rowWidth, report.width))
                layout(width, constraints.constrainHeight(rowHeight + report.height)) {
                    var x = (width - rowWidth) / 2
                    for (pill in row) {
                        val y = if (panel == null) (maxPillHeight - pill.height) / 2 else 0
                        pill.placeRelative(x, y)
                        if (pill.width > 0) x += pill.width + spacing
                    }
                    report.placeRelative((width - report.width) / 2, rowHeight)
                }
            }
        }
    }
}

@Composable
private fun SessionActionSlot(visible: Boolean, fromEdge: Boolean = true, content: @Composable () -> Unit) {
    // Keep one measurable per slot after AnimatedVisibility removes its content.
    Box {
        AnimatedVisibility(visible,
            // A capsule only needs its width animated, its row's height is shared.
            // A slot with no capsule to morph from also owns its height.
            enter = (if (fromEdge) androidx.compose.animation.expandHorizontally(PortalPanelSizeSpring)
                else expandIn(PortalPanelSizeSpring, expandFrom = Alignment.TopCenter)) +
                fadeIn(tween(300, delayMillis = 110, easing = PortalEmphasizedDecelerate)),
            exit = (if (fromEdge) androidx.compose.animation.shrinkHorizontally(PortalPanelSizeSpring)
                else shrinkOut(PortalPanelSizeSpring, shrinkTowards = Alignment.TopCenter)) +
                fadeOut(tween(140, easing = PortalEmphasizedAccelerate))) {
            // Hidden from accessibility while it slides, like SessionActionSurface:
            // a moving pill otherwise sends bounds updates on every pass.
            val sliding = transition.isRunning
            QuietSemanticsWhile(sliding)
            Box(Modifier.dissolveBlur(this, radius = 8.dp)
                .then(if (sliding) Modifier.clearAndSetSemantics {} else Modifier)) {
                SessionActionSlotContent(content)
            }
        }
    }
}

/** Skips when only the slot's semantics wrapper changes at either end of a slide. */
@Composable
private fun SessionActionSlotContent(content: @Composable () -> Unit) {
    content()
}

/** The original Apps capsule-to-card transition, shared by Files, Workspaces and Workspace Settings. */
@Composable
internal fun SessionActionSurface(
    expanded: Boolean,
    palette: PortalPalette,
    label: String,
    collapsedCorner: Dp = AppsCapsuleCorner,
    content: @Composable androidx.compose.animation.AnimatedContentScope.(Boolean) -> Unit,
) {
    // The corner is read only in the layer and draw lambdas: reading it in
    // composition recomposed the whole surface on every frame of the morph.
    val corner = animateDpAsState(if (expanded) AppsCardCorner else collapsedCorner,
        tween(420, easing = PortalEmphasized), label = "$label corner")
    val fill = palette.rememberSurfaceBrush()
    val edge = palette.surfaceBorder
    AnimatedContent(targetState = expanded,
        modifier = Modifier
            .graphicsLayer {
                shape = RoundedCornerShape(corner.value)
                clip = true
            }
            .drawWithContent {
                val radius = corner.value.toPx()
                drawRoundRect(fill, cornerRadius = CornerRadius(radius))
                drawContent()
                // Same as Modifier.border: over the content, inset by half its width.
                val stroke = 1.dp.toPx()
                val half = stroke / 2f
                drawRoundRect(
                    color = edge,
                    topLeft = Offset(half, half),
                    size = Size(size.width - stroke, size.height - stroke),
                    cornerRadius = CornerRadius((radius - half).coerceAtLeast(0f)),
                    style = Stroke(stroke),
                )
            },
        transitionSpec = {
            (fadeIn(tween(300, delayMillis = 110, easing = PortalEmphasizedDecelerate)) +
                scaleIn(tween(420, easing = PortalEmphasized), initialScale = 0.985f))
                .togetherWith(fadeOut(tween(140, easing = PortalEmphasizedAccelerate)))
                .using(SizeTransform(clip = true) { _, _ -> PortalPanelSizeSpring })
        }, contentAlignment = Alignment.TopCenter, label = label) { target ->
        // Kept from accessibility services until the morph settles. While any
        // service is connected (Portal's own keyboard service included) Compose
        // walks the whole tree on layout changes, and a card's worth of moving
        // rows cost the main thread the morph's last frames.
        // The flip of isRunning at each end of the morph changes only this
        // wrapper; SessionActionContent skips, so a card holding a video does
        // not recompose in the morph's first frame.
        QuietSemanticsWhile(transition.isRunning)
        Box(if (transition.isRunning) Modifier.clearAndSetSemantics {} else Modifier) {
            SessionActionContent(this@AnimatedContent, target, content)
        }
    }
}

@Composable
private fun SessionActionContent(
    scope: androidx.compose.animation.AnimatedContentScope,
    target: Boolean,
    content: @Composable androidx.compose.animation.AnimatedContentScope.(Boolean) -> Unit,
) {
    scope.content(target)
}

/** Featured optional apps catalog body, embedded in Workspace Settings (WorkspaceAppsTab.kt). */
@Composable
internal fun AppsCatalogBody(
    catalog: List<EssentialApp>,
    states: Map<String, ComposeOverlay.OptionalAppUiState>,
    icons: Map<String, ImageBitmap>,
    activeDistro: String,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
) {
    var confirming by remember { mutableStateOf<String?>(null) }
    var requestNote by remember { mutableStateOf<String?>(null) }
    // Track whether the last request per app was install (true) or remove (false)
    // so Retry after a failed removal actually retries removal instead of installing.
    val lastRequestedInstall = remember { mutableStateMapOf<String, Boolean>() }
    val grouped = remember(catalog) { groupedOptionalApps(catalog) }
    LaunchedEffect(confirming) {
        if (confirming != null) {
            delay(CONFIRM_WINDOW_MS)
            confirming = null
        }
    }
    Column(modifier = modifier) {
        Text(
            "Add or remove featured apps any time; the desktop keeps running.",
            modifier = Modifier.padding(start = 4.dp, end = 4.dp, bottom = 4.dp),
            fontSize = 11.sp,
            lineHeight = 15.sp,
            fontWeight = FontWeight.Medium,
            color = palette.textMuted,
        )
        requestNote?.let { note ->
            Text(
                text = note,
                modifier = Modifier.padding(start = 4.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
                fontSize = 11.sp,
                fontWeight = FontWeight.Medium,
                color = palette.accentText,
            )
        }
        val listState = rememberLazyListState()
        LazyColumn(
            state = listState,
            modifier = Modifier
                .weight(1f, fill = false)
                .fillMaxWidth()
                .veilLazyScrollRegion(listState),
        ) {
            grouped.forEach { (label, apps) ->
                item(key = "cat-$label", contentType = "category") {
                    CategoryLabel(label, palette)
                }
                items(apps, key = { it.id }, contentType = { "app" }) { app ->
                    val retryInstall = lastRequestedInstall[app.id] ?: !(states[app.id]?.installed == true)
                    ManagedAppRow(
                        app = app,
                        state = states[app.id],
                        icon = icons[app.id],
                        confirming = confirming == app.id,
                        retryInstall = retryInstall,
                        palette = palette,
                        onInstall = {
                            confirming = null
                            requestNote = null
                            lastRequestedInstall[app.id] = true
                            if (!ComposeOverlay.requestOptionalApp(app.id, install = true)) {
                                requestNote = "Portal couldn’t start installing ${app.name}. Try again in a moment."
                            }
                        },
                        onRemove = {
                            if (confirming == app.id || states[app.id]?.failed == true) {
                                confirming = null
                                requestNote = null
                                lastRequestedInstall[app.id] = false
                                if (!ComposeOverlay.requestOptionalApp(app.id, install = false)) {
                                    requestNote = "Portal couldn’t start removing ${app.name}. Try again in a moment."
                                }
                            } else {
                                confirming = app.id
                            }
                        },
                    )
                }
            }
            item(key = "apps-footer", contentType = "note") {
                Text(
                    text = when (activeDistro) {
                        app.polarbear.Workspaces.DISTRO_ARCH ->
                            "Just a few picks. Any app or game built for ARM64 Linux works too, from pacman or the AUR."
                        else -> OTHER_APPS_DESKTOP_NOTE
                    },
                    modifier = Modifier.padding(start = 10.dp, end = 10.dp, top = 12.dp, bottom = 4.dp),
                    fontSize = 11.sp,
                    lineHeight = 15.sp,
                    color = palette.textMuted,
                )
            }
        }
    }
}

/**
 * [app] on its own: installs, shows how that goes, and removes. Several at
 * once are [AppsCatalogBody]'s.
 */
@Composable
internal fun ManagedApp(app: EssentialApp, state: ComposeOverlay.OptionalAppUiState?, icon: ImageBitmap?, title: String, palette: PortalPalette) {
    var confirming by remember { mutableStateOf(false) }
    var refused by remember { mutableStateOf<String?>(null) }
    // What Retry after a failure repeats.
    var installing by remember { mutableStateOf(state?.installed != true) }
    LaunchedEffect(confirming) {
        if (confirming) {
            delay(CONFIRM_WINDOW_MS)
            confirming = false
        }
    }
    val request = { install: Boolean ->
        confirming = false
        installing = install
        val doing = if (install) "installing" else "removing"
        refused = if (ComposeOverlay.requestOptionalApp(app.id, install)) null
        else "Portal couldn’t start $doing ${app.name}. Try again in a moment."
    }
    Column {
        ManagedAppRow(
            app = app,
            state = state,
            icon = icon,
            confirming = confirming,
            retryInstall = installing,
            palette = palette,
            title = title,
            inCard = true,
            onInstall = { request(true) },
            onRemove = { if (confirming || state?.failed == true) request(false) else confirming = true },
        )
        refused?.let { CardNote(it, palette, Modifier.padding(start = 42.dp, top = 4.dp), palette.accentText) }
    }
}

@Composable
private fun ManagedAppRow(
    app: EssentialApp,
    state: ComposeOverlay.OptionalAppUiState?,
    icon: ImageBitmap?,
    confirming: Boolean,
    retryInstall: Boolean,
    palette: PortalPalette,
    title: String = app.name,
    /** A row of a settings card, whose edges and buttons it shares. */
    inCard: Boolean = false,
    onInstall: () -> Unit,
    onRemove: () -> Unit,
) {
    val installed = state?.installed == true
    val busy = state?.busy == true
    val failed = state?.failed == true
    val subtitle = when {
        state == null -> app.blurb
        busy && state.state == ComposeOverlay.APP_QUEUED -> "Waiting…"
        busy -> state.message.ifBlank { "Working…" }
        failed -> state.message.ifBlank { "Something went wrong" }
        confirming && app.id == "steam" -> "Removes Steam; your installed games are kept"
        confirming -> "Tap again to remove"
        installed -> "Installed · ${app.blurb}"
        !app.available -> app.unavailableReason ?: "Unavailable"
        else -> "${app.blurb} · ${formatInstalledSize(app.installedMb)}"
    }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .graphicsLayer { if (!app.available && !installed) alpha = 0.55f }
            .semantics { stateDescription = subtitle }
            .then(if (inCard) Modifier else Modifier.padding(6.dp)),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(30.dp), contentAlignment = Alignment.Center) {
            if (icon != null) {
                Image(
                    bitmap = icon,
                    contentDescription = null,
                    contentScale = ContentScale.Fit,
                    modifier = Modifier.size(30.dp),
                )
            }
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(title, Modifier.weight(1f), color = palette.textPrimary, fontSize = 14.sp, fontWeight = FontWeight.Medium)
                if (busy) {
                    Text(
                        text = "${state.progress.coerceIn(0, 100)}%",
                        modifier = Modifier.padding(start = 8.dp),
                        fontSize = 11.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.accentText,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
            Text(
                subtitle,
                color = if (failed) palette.accentText else palette.textSecondary,
                fontSize = 11.sp,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (busy) {
                val progress = state.progress.coerceIn(0, 100)
                val shown = animateFloatAsState(progress / 100f, tween(300, easing = PortalEmphasized), label = "app progress")
                InstallProgressTrack(
                    shown,
                    palette,
                    moving = state.state != ComposeOverlay.APP_QUEUED && progress < 100,
                    modifier = Modifier.padding(top = 6.dp),
                )
            }
        }
        if (!busy) {
            Spacer(Modifier.width(8.dp))
            val action: @Composable (String, Boolean, () -> Unit) -> Unit = { text, primary, onClick ->
                if (inCard) PanelButton(text, primary = primary, palette = palette, onClick = onClick)
                else AppActionPill(text, primary = primary, palette = palette, onClick = onClick)
            }
            when {
                failed -> action("Retry", true, if (retryInstall) onInstall else onRemove)
                installed -> action(if (confirming) "Remove?" else "Remove", confirming, onRemove)
                app.available -> action(if (inCard) "Set up" else "Get", true, onInstall)
                else -> Spacer(Modifier.width(1.dp))
            }
        }
    }
}

@Composable
internal fun AppActionPill(text: String, primary: Boolean, palette: PortalPalette, onClick: () -> Unit) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val scale = animateFloatAsState(if (pressed) 0.95f else 1f, tween(110), label = "app action press")
    val fill = animateColorAsState(
        if (primary) palette.accentFill else if (pressed) palette.pressedFill else palette.accentFill.copy(alpha = 0f),
        tween(180),
        label = "app action fill",
    )
    val shape = remember { RoundedCornerShape(50) }
    Box(
        modifier = Modifier
            .graphicsLayer {
                val s = scale.value
                scaleX = s
                scaleY = s
            }
            .accentShadow(shape, palette, lifted = primary)
            .clip(shape)
            .drawBehind {
                val c = fill.value
                drawRect(c)
                if (primary) accentLight(c.alpha / palette.accentFill.alpha)
                if (!primary) {
                    val strokePx = 1.dp.toPx()
                    val r = size.height / 2f
                    drawRoundRect(
                        color = palette.surfaceBorder,
                        topLeft = Offset(strokePx / 2f, strokePx / 2f),
                        size = Size(size.width - strokePx, size.height - strokePx),
                        cornerRadius = CornerRadius(r, r),
                        style = Stroke(strokePx),
                    )
                }
            }
            .clickable(interactionSource = tap, indication = null, role = Role.Button, onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 7.dp),
        contentAlignment = Alignment.Center,
    ) {
        AnimatedContent(text, transitionSpec = {
            fadeIn(tween(260, delayMillis = 70, easing = PortalEmphasizedDecelerate))
                .togetherWith(fadeOut(tween(120, easing = PortalEmphasizedAccelerate)))
                .using(SizeTransform(clip = false) { _, _ -> spring(dampingRatio = 1f, stiffness = 380f) })
        }, label = "app action label") { label ->
            Text(
                label,
                fontSize = 12.sp,
                fontWeight = FontWeight.SemiBold,
                color = if (primary) palette.onAccent else palette.textMuted,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}
