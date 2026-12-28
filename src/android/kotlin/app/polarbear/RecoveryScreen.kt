package app.polarbear

// Recovery screen for a Plasma failure after installation, or a device or Android profile that
// cannot run the guest. Like the setup overlay, it is a ComposeView in a sibling FrameLayout of
// GameActivity's root, above the native SurfaceView in the same window, but it has its own
// frame and none of the veil's state machine: native code shows it, updates it in place, and
// hides it. Its buttons call native code directly (nativeRetryPlasma, nativeExportDiagnostics).
//
// It must never be a dead end: a desktop that can't start leaves every other workspace one tap
// away, and a new one can always be made beside it.

import android.app.Activity
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.ViewGroup
import android.widget.FrameLayout
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.setup.BeginInstallButton
import app.polarbear.setup.LocalPortalPalette
import app.polarbear.setup.PortalAmbientBackground
import app.polarbear.setup.PortalColors
import app.polarbear.setup.PortalDimens
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.PortalTheme
import app.polarbear.setup.SettingsCard
import app.polarbear.setup.SnapshotList
import app.polarbear.setup.components.PortalEmphasized
import app.polarbear.setup.components.PortalEmphasizedAccelerate
import app.polarbear.setup.components.PortalEmphasizedDecelerate
import app.polarbear.setup.components.PortalUiDensity
import app.polarbear.setup.components.dissolveBlur
import app.polarbear.setup.components.sideScroll
import app.polarbear.setup.portalMarkPainter
import app.polarbear.setup.rememberSurfaceBrush
import kotlinx.coroutines.launch

object RecoveryScreen {
    private const val TAG = "PortalRecovery"

    /** Plasma failed after installation: Retry Plasma and Export diagnostics. */
    const val KIND_RUNTIME = 0

    init {
        try {
            System.loadLibrary("localdesktop")
        } catch (_: UnsatisfiedLinkError) {
            // Already loaded by GameActivity; harmless.
        }
    }

    @JvmStatic external fun nativeRetryPlasma()
    @JvmStatic external fun nativeExportDiagnostics()

    internal data class UiState(
        val kind: Int,
        val reason: String,
        /** Retry Plasma was tapped; native code replaces or hides the screen next. */
        val retrying: Boolean = false,
        /** Export progress or result, shown under the actions. */
        val exportStatus: String? = null,
        val exporting: Boolean = false,
        /** Times in a row this workspace's desktop has failed to start. */
        val attempts: Int = 1,
    )

    private val mainHandler = Handler(Looper.getMainLooper())
    private val state = mutableStateOf(UiState(KIND_RUNTIME, ""))
    private var container: FrameLayout? = null
    /** The workspace that last failed to start, and how often in a row. */
    private var failed: Pair<String, Int>? = null
    @Volatile private var composeView: ComposeView? = null

    fun isShowing(): Boolean = container != null

    /** Show the screen, or update it in place when it is already up. Any thread. */
    @JvmStatic fun show(activity: Activity, kind: Int, reason: String) {
        activity.runOnUiThread {
            if (activity.isFinishing || activity.isDestroyed) return@runOnUiThread
            Workspaces.onDesktopFailed(activity)
            val workspace = Workspaces.state.value.active
            val told = container != null && !state.value.retrying && state.value.reason == reason
            val attempts = when {
                !failedToStart(reason) -> 0
                // The desktop moved to another window, which shows the same failure.
                told -> state.value.attempts
                failed?.first == workspace -> (failed?.second ?: 0) + 1
                else -> 1
            }
            failed = if (attempts > 0) workspace to attempts else null
            // A new failure (a retry that failed again included) resets the actions.
            state.value = UiState(kind = kind, reason = reason, attempts = attempts)
            if (container != null) return@runOnUiThread
            val portal = activity as? PortalActivity
            val host = portal?.overlayHost()
            if (host == null) {
                Log.e(TAG, "recovery screen unavailable: host Activity is not a PortalActivity")
                return@runOnUiThread
            }
            val frame = FrameLayout(activity).apply {
                setBackgroundColor(PortalColors.windowBackgroundArgb(activity))
                // Owns all input while visible, so nothing reaches the desktop surface below.
                isClickable = true
                isFocusable = true
                isFocusableInTouchMode = true
            }
            val view = ComposeView(activity).apply {
                setContent {
                    PortalTheme {
                        PortalUiDensity {
                            PortalRecoveryScreen(
                                state = state.value,
                                onRetry = ::retryPlasma,
                                onExport = ::exportDiagnostics,
                            )
                        }
                    }
                }
            }
            frame.addView(
                view,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                ),
            )
            // Added last, so it sits above the SurfaceView and any setup veil.
            host.addView(
                frame,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                ),
            )
            view.requestFocus()
            container = frame
            composeView = view
            portal.setOverlayHighRefresh(true)
            portal.applyScreenTimeout()
            val rate = portal.highRefreshTargetMillihz() / 1000f
            if (rate > 0f) frame.post { ComposeOverlay.requestFrameRate(frame, rate) }
            // A launch can fail before the launch overlay draws its first frame;
            // without this the system splash would stay over this screen.
            ComposeOverlay.releaseSystemSplash()
            Log.i(TAG, "recovery screen shown kind=$kind")
            AppWindows.overlayChanged()
        }
    }

    /** Remove the screen. Safe when it is not showing. Any thread. */
    @JvmStatic fun hide(activity: Activity) {
        activity.runOnUiThread {
            val frame = container ?: return@runOnUiThread
            (frame.parent as? ViewGroup)?.removeView(frame)
            try {
                composeView?.disposeComposition()
            } catch (_: Exception) {
            }
            container = null
            composeView = null
            (activity as? PortalActivity)?.run {
                setOverlayHighRefresh(ComposeOverlay.isShowing() || PortalPreview.isShowing())
                applyScreenTimeout()
            }
            Log.i(TAG, "recovery screen removed")
            AppWindows.desktopStarts()
        }
    }

    /** Whether [reason], native's failure text, is a desktop that never came up. */
    internal fun failedToStart(reason: String) = STARTUP_REASONS.any { "reason=$it" in reason }

    /** What happened, without the terms the details keep. */
    internal fun summary(state: UiState): String {
        val what = when {
            " is missing" in state.reason ->
                "Part of its Linux system is missing, often because an update was cut off."
            state.attempts > 1 -> "It has failed to start ${state.attempts} times in a row."
            "reason=startup-timeout" in state.reason -> "It took too long to start."
            failedToStart(state.reason) -> "It closed while it was starting."
            "reason=session-exit" in state.reason -> "The desktop closed unexpectedly."
            else -> null
        }
        return listOfNotNull(what, "Your Linux files are safe.").joinToString(" ")
    }

    private val STARTUP_REASONS = listOf("startup-", "omarchy-check", "hyprland-check", "kwin-crash")

    /** Native: the diagnostics export finished (share sheet opened, or failed). */
    @JvmStatic fun onExportResult(ok: Boolean, message: String) {
        mainHandler.post {
            state.value = state.value.copy(exporting = false, exportStatus = message)
            if (!ok) Log.w(TAG, "diagnostics export failed: $message")
        }
    }

    private fun retryPlasma() {
        if (state.value.retrying) return
        state.value = state.value.copy(retrying = true, exportStatus = null)
        try {
            nativeRetryPlasma()
        } catch (e: UnsatisfiedLinkError) {
            Log.e(TAG, "nativeRetryPlasma unavailable", e)
            state.value = state.value.copy(retrying = false)
        }
    }

    private fun exportDiagnostics() {
        if (state.value.exporting) return
        state.value = state.value.copy(exporting = true, exportStatus = "Preparing diagnostics…")
        try {
            nativeExportDiagnostics()
        } catch (e: UnsatisfiedLinkError) {
            Log.e(TAG, "nativeExportDiagnostics unavailable", e)
            state.value = state.value.copy(exporting = false, exportStatus = "Export is unavailable right now")
        }
    }
}

@Composable
private fun PortalRecoveryScreen(
    state: RecoveryScreen.UiState,
    onRetry: () -> Unit,
    onExport: () -> Unit,
) {
    val palette = LocalPortalPalette.current
    val runtime = state.kind == RecoveryScreen.KIND_RUNTIME
    val desktop = if (runtime) app.polarbear.setup.returnDesktopName() else ""
    BoxWithConstraints(modifier = Modifier.fillMaxSize()) {
        val compact = maxWidth < PortalDimens.CompactBreakpoint
        val short = maxHeight < 480.dp
        PortalAmbientBackground(
            palette = palette,
            cardBounds = { Rect.Zero },
            readyPrelude = false,
        )
        Column(
            modifier = Modifier
                .fillMaxSize()
                .windowInsetsPadding(WindowInsets.systemBars.union(WindowInsets.displayCutout))
                .verticalScroll(rememberScrollState())
                .padding(
                    horizontal = if (compact) PortalDimens.CompactSurfacePaddingH else 32.dp,
                    vertical = if (short) 20.dp else 40.dp,
                ),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Image(
                painter = portalMarkPainter(main = palette.logoMain, threshold = palette.logoThreshold),
                contentDescription = "Portal logo",
                modifier = Modifier.size(if (compact || short) PortalDimens.CompactLogoSize else PortalDimens.LogoSize),
            )
            Spacer(modifier = Modifier.height(if (short) 12.dp else 20.dp))
            Text(
                text = when {
                    !runtime -> "Portal can't run here"
                    RecoveryScreen.failedToStart(state.reason) -> "$desktop couldn't start"
                    else -> "$desktop stopped"
                },
                fontSize = if (compact || short) PortalDimens.CompactTitleSize else PortalDimens.TitleSize,
                fontWeight = FontWeight.SemiBold,
                color = palette.textPrimary,
                textAlign = TextAlign.Center,
            )
            Spacer(modifier = Modifier.height(8.dp))
            Text(
                text = if (runtime) RecoveryScreen.summary(state) else state.reason,
                modifier = Modifier.widthIn(max = 460.dp),
                fontSize = 14.sp,
                lineHeight = 20.sp,
                fontWeight = FontWeight.Medium,
                color = palette.textMuted,
                textAlign = TextAlign.Center,
            )
            Spacer(modifier = Modifier.height(if (short) 18.dp else 28.dp))
            val buttonModifier = Modifier.fillMaxWidth().widthIn(max = PortalDimens.BeginMaxWidth)
            var leaving by remember(state.reason, state.attempts) { mutableStateOf<String?>(null) }
            val snapshots = Snapshots.state
            val repairing = app.polarbear.setup.snapshotActivity()
            val busy = state.retrying || leaving != null || snapshots.job != null
            if (runtime) {
                BeginInstallButton(
                    palette = palette,
                    centered = false,
                    onBeginInstall = onRetry,
                    enabled = !busy,
                    label = repairing ?: if (state.retrying) "Starting $desktop…" else "Try again",
                    modifier = buttonModifier,
                )
                if (snapshots.snapshots.isNotEmpty()) {
                    var choosing by remember { mutableStateOf(false) }
                    Spacer(modifier = Modifier.height(if (short) 6.dp else 10.dp))
                    QuietAction(
                        text = "Go back to a snapshot",
                        enabled = !busy,
                        palette = palette,
                        onClick = { choosing = !choosing },
                    )
                    AnimatedVisibility(
                        visible = choosing && !busy,
                        enter = fadeIn(tween(220)) + expandVertically(tween(260, easing = PortalEmphasized)),
                        exit = fadeOut(tween(160)) + shrinkVertically(tween(220, easing = PortalEmphasized)),
                    ) {
                        SettingsCard(palette, Modifier.padding(top = 6.dp).widthIn(max = 440.dp)) {
                            SnapshotList(enabled = true, palette = palette)
                        }
                    }
                }
                snapshots.error?.let { error ->
                    Text(
                        text = error,
                        modifier = Modifier.padding(top = 10.dp).widthIn(max = 460.dp),
                        fontSize = 12.sp,
                        lineHeight = 16.sp,
                        color = palette.accentText,
                        textAlign = TextAlign.Center,
                    )
                }
                Spacer(modifier = Modifier.height(if (short) 18.dp else 28.dp))
                RecoveryWorkspaces(
                    palette = palette,
                    compact = compact || short,
                    enabled = !busy,
                    leaving = leaving,
                    onLeaving = { leaving = it },
                )
            } else {
                BeginInstallButton(
                    palette = palette,
                    centered = false,
                    onBeginInstall = onExport,
                    enabled = !state.exporting,
                    label = "Export diagnostics",
                    modifier = buttonModifier,
                )
            }
            val context = LocalContext.current
            Spacer(modifier = Modifier.height(if (short) 8.dp else 14.dp))
            var details by remember { mutableStateOf(false) }
            @OptIn(ExperimentalLayoutApi::class)
            FlowRow(horizontalArrangement = Arrangement.Center) {
                if (runtime) {
                    QuietAction(
                        text = "Export diagnostics",
                        enabled = !state.exporting && !busy,
                        palette = palette,
                        onClick = onExport,
                    )
                }
                QuietAction(
                    text = "Report on GitHub",
                    enabled = !busy,
                    palette = palette,
                    onClick = { PortalReport.reportFailure(context, state.reason) },
                )
                if (runtime && state.reason.isNotBlank()) {
                    QuietAction(
                        text = if (details) "Hide details" else "Show details",
                        enabled = true,
                        palette = palette,
                        onClick = { details = !details },
                    )
                }
            }
            RecoveryDetails(visible = runtime && details, reason = state.reason, palette = palette, short = short)
            AnimatedContent(
                targetState = state.exportStatus,
                transitionSpec = {
                    (fadeIn(tween(320, delayMillis = 60, easing = PortalEmphasizedDecelerate)) +
                        slideInVertically(tween(420, easing = PortalEmphasized)) { it / 2 })
                        .togetherWith(
                            fadeOut(tween(160, easing = PortalEmphasizedAccelerate)) +
                                slideOutVertically(tween(200, easing = PortalEmphasizedAccelerate)) { -it / 3 },
                        )
                        .using(SizeTransform(clip = false))
                },
                contentAlignment = Alignment.Center,
                label = "export status",
            ) { status ->
                if (status == null) {
                    Spacer(modifier = Modifier.height(0.dp))
                } else {
                    Text(
                        text = status,
                        modifier = Modifier
                            .dissolveBlur(this, radius = 6.dp)
                            .padding(top = 12.dp)
                            .widthIn(max = 460.dp),
                        fontSize = 12.sp,
                        lineHeight = 16.sp,
                        color = palette.textMuted,
                        textAlign = TextAlign.Center,
                    )
                }
            }
        }
    }
}

/**
 * Every other workspace as it was left, one tap from opening, and a new one. [leaving] is the one
 * on its way, or "" for a new one.
 */
@Composable
private fun RecoveryWorkspaces(
    palette: PortalPalette,
    compact: Boolean,
    enabled: Boolean,
    leaving: String?,
    onLeaving: (String?) -> Unit,
) {
    val context = LocalContext.current
    val state by Workspaces.state
    val scope = rememberCoroutineScope()
    val others = state.workspaces.filter { it.id != state.active }.sortedByDescending { it.lastUsedUnix }
    // Native code gave up on the switch, for the reason shown below.
    LaunchedEffect(state.error, state.switching) {
        if (state.error != null && state.switching == null) onLeaving(null)
    }
    Text(
        text = if (others.isEmpty()) "Or start over beside it" else "Or open another workspace",
        fontSize = 13.sp,
        fontWeight = FontWeight.Medium,
        color = palette.textSecondary,
        textAlign = TextAlign.Center,
    )
    Spacer(modifier = Modifier.height(12.dp))
    val tileWidth = if (compact) 132.dp else 176.dp
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        Row(
            // At least the screen's width, so a few sit centred and more than fit scroll.
            modifier = Modifier.sideScroll(rememberScrollState(), band = 34.dp, blur = 14.dp).widthIn(min = maxWidth),
            horizontalArrangement = Arrangement.spacedBy(14.dp, Alignment.CenterHorizontally),
        ) {
            others.forEach { workspace ->
                key(workspace.id) {
                    RecoveryTile(
                        title = workspace.name,
                        note = when {
                            leaving == workspace.id -> "Opening…"
                            workspace.needsSetup -> "Finish setting up"
                            else -> workspace.distroLabel
                        },
                        preview = Workspaces.previews[workspace.id],
                        mark = workspace.name.take(1).uppercase(),
                        width = tileWidth,
                        chosen = leaving == workspace.id,
                        enabled = enabled,
                        palette = palette,
                    ) {
                        onLeaving(workspace.id)
                        if (workspace.needsSetup) {
                            // Portal restarts into its installer.
                            if (Workspaces.setUp(context, workspace.id, null) != null) onLeaving(null)
                        } else {
                            scope.launch {
                                // No surface: the saved frame is the last one there was.
                                if (!Workspaces.switchTo(workspace.id, null)) onLeaving(null)
                            }
                        }
                    }
                }
            }
            RecoveryTile(
                title = "New workspace",
                note = if (leaving == "") "Restarting Portal…" else "Keeps this one",
                preview = null,
                mark = "+",
                width = tileWidth,
                chosen = leaving == "",
                enabled = enabled,
                palette = palette,
            ) {
                onLeaving("")
                // Portal restarts into its setup, where the system is chosen and Back returns here.
                if (Workspaces.createUnnamed(context) != null) onLeaving(null)
            }
        }
    }
    state.error?.let { error ->
        Text(
            text = error,
            modifier = Modifier.padding(top = 10.dp).widthIn(max = 460.dp),
            fontSize = 12.sp,
            lineHeight = 16.sp,
            fontWeight = FontWeight.Medium,
            color = palette.accentText,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun RecoveryTile(
    title: String,
    note: String,
    preview: ImageBitmap?,
    /** Stands in for a missing [preview]. */
    mark: String,
    width: Dp,
    chosen: Boolean,
    enabled: Boolean,
    palette: PortalPalette,
    onClick: () -> Unit,
) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val scale = animateFloatAsState(
        if (chosen) 1.03f else if (pressed && enabled) 0.97f else 1f,
        tween(if (chosen) 260 else 110, easing = PortalEmphasized),
        label = "recovery tile press",
    )
    val emphasis = animateFloatAsState(if (enabled || chosen) 1f else 0.5f, tween(260), label = "recovery tile emphasis")
    Column(
        modifier = Modifier
            .width(width)
            .padding(vertical = 4.dp)
            .graphicsLayer {
                scaleX = scale.value
                scaleY = scale.value
                alpha = emphasis.value
            }
            .clickable(
                interactionSource = tap,
                indication = null,
                enabled = enabled,
                role = Role.Button,
                onClick = onClick,
            ),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .aspectRatio(16f / 10f)
                .clip(RecoveryTileShape)
                .background(palette.rememberSurfaceBrush())
                .border(if (chosen) 2.dp else 1.dp, if (chosen) palette.accent else palette.surfaceBorder, RecoveryTileShape),
            contentAlignment = Alignment.Center,
        ) {
            if (preview != null) {
                Image(
                    bitmap = preview,
                    contentDescription = null,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.fillMaxSize(),
                )
            } else {
                Text(
                    text = mark,
                    fontSize = 30.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.textMuted.copy(alpha = 0.6f),
                )
            }
        }
        Spacer(modifier = Modifier.height(8.dp))
        Text(
            text = title,
            fontSize = 13.sp,
            fontWeight = FontWeight.SemiBold,
            color = palette.textPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Text(
            text = note,
            fontSize = 11.sp,
            color = if (chosen) palette.accentText else palette.textSecondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

private val RecoveryTileShape = RoundedCornerShape(14.dp)
private val RecoveryDetailsShape = RoundedCornerShape(18.dp)
private val QuietActionShape = RoundedCornerShape(12.dp)

/** The raw failure, folded away by default: useful for support, noise for everyone else. */
@Composable
private fun RecoveryDetails(visible: Boolean, reason: String, palette: PortalPalette, short: Boolean) {
    AnimatedVisibility(
        visible = visible,
        enter = fadeIn(tween(260, easing = PortalEmphasizedDecelerate)) +
            expandVertically(tween(360, easing = PortalEmphasized)),
        exit = fadeOut(tween(160, easing = PortalEmphasizedAccelerate)) +
            shrinkVertically(tween(260, easing = PortalEmphasizedAccelerate)),
    ) {
        SelectionContainer {
            Text(
                text = reason,
                modifier = Modifier
                    .padding(top = 10.dp)
                    .widthIn(max = 560.dp)
                    .fillMaxWidth()
                    .then(if (short) Modifier else Modifier.heightIn(max = 180.dp))
                    .clip(RecoveryDetailsShape)
                    .background(palette.trackFill)
                    .border(1.dp, palette.surfaceBorder, RecoveryDetailsShape)
                    .then(if (short) Modifier else Modifier.verticalScroll(rememberScrollState()))
                    .padding(horizontal = 16.dp, vertical = 12.dp),
                fontFamily = FontFamily.Monospace,
                fontSize = 11.sp,
                lineHeight = 16.sp,
                color = palette.textSecondary,
            )
        }
    }
}

@Composable
private fun QuietAction(
    text: String,
    enabled: Boolean,
    palette: PortalPalette,
    onClick: () -> Unit,
) {
    val interactions = remember { MutableInteractionSource() }
    val pressed by interactions.collectIsPressedAsState()
    val scale = animateFloatAsState(if (pressed && enabled) 0.97f else 1f, tween(110), label = "quiet action scale")
    Box(
        modifier = Modifier
            .heightIn(min = 44.dp)
            .graphicsLayer {
                scaleX = scale.value
                scaleY = scale.value
                alpha = if (!enabled) 0.45f else if (pressed) 0.72f else 0.92f
            }
            .clip(QuietActionShape)
            .clickable(
                interactionSource = interactions,
                indication = null,
                enabled = enabled,
                role = Role.Button,
                onClick = onClick,
            )
            .padding(horizontal = 14.dp, vertical = 10.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = text,
            fontSize = 13.sp,
            fontWeight = FontWeight.Medium,
            color = palette.textMuted,
            textAlign = TextAlign.Center,
        )
    }
}
