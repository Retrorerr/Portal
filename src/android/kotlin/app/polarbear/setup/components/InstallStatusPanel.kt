package app.polarbear.setup.components

// What the setup card shows once Begin Install is tapped: the four steps, one
// honest progress bar, a plain sentence about what is happening, and, only
// when setup truly needs the user, why it stopped. Try again is the stage's
// primary button, in the place Begin Install was.
//
// Motion is reserved for meaning: the phrase changes only when Portal moves
// on to something else, and while it keeps doing the same thing only the
// digits that changed roll, like an odometer.

import android.os.SystemClock
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.setup.INSTALL_STEP_TITLES
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.SetupPhase
import app.polarbear.setup.installStep
import app.polarbear.setup.installedIn
import app.polarbear.setup.stoppedLabel
import kotlin.math.roundToInt

@Composable
internal fun InstallStatusPanel(
    phase: SetupPhase,
    /** Animated 0..1 overall progress. */
    progressState: State<Float>,
    nativeProgress: Int,
    message: String,
    errorMessage: String?,
    /** The choices being installed, when this process still knows them. */
    summary: String?,
    /** elapsedRealtime of Begin Install on this screen, or 0 if it began elsewhere. */
    startedAt: Long,
    desktopReady: Boolean,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
    /** Export diagnostics from a setup that stopped; null where nothing can be exported (previews). */
    onExportDiagnostics: (() -> Unit)? = null,
    /** The export's latest line, and whether it is still going. */
    exportStatus: String? = null,
    exportRunning: Boolean = false,
    /** Explicit distro label when previewing or installing a non-active workspace. */
    distroLabelOverride: String? = null,
) {
    val failed = phase == SetupPhase.Failed
    val ready = phase == SetupPhase.Ready
    val paused = phase == SetupPhase.Paused
    val distroLabel = distroLabelOverride ?: app.polarbear.Workspaces.state.value.activeWorkspace()?.distroLabel ?: "Debian"
    val step = installStep(if (ready) 100 else nativeProgress, message, distroLabel)
    val activeIndex = if (ready) INSTALL_STEP_TITLES.size else step.index

    // How long the install took, only when this screen saw all of it: a
    // relaunch mid-install or a pause in between would make it a lie.
    var finishedAt by rememberSaveable { mutableLongStateOf(0L) }
    var interrupted by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(phase) {
        when (phase) {
            SetupPhase.Failed, SetupPhase.Paused -> interrupted = true
            SetupPhase.Ready -> if (finishedAt == 0L) finishedAt = SystemClock.elapsedRealtime()
            else -> Unit
        }
    }
    val took = if (startedAt > 0L && finishedAt > startedAt && !interrupted) finishedAt - startedAt else null

    // The title already says "Portal is ready" or "Setup stopped"; this line
    // says what the title does not.
    val label: String?
    val figure: String?
    when {
        ready && !desktopReady -> { label = "Opening your desktop"; figure = null }
        ready -> { label = took?.let(::installedIn); figure = null }
        failed || paused && step.waiting -> { label = stoppedLabel(step.index); figure = null }
        else -> { label = step.label; figure = step.figure }
    }
    // Plain non-state map caches the last figure of outgoing phrases without mutating snapshot state during composition.
    val figures = remember { HashMap<String, String>(8) }
    if (label != null && figure != null) figures[label] = figure
    val working = !ready && !failed && !paused
    val labelColor = when {
        working && step.waiting -> palette.accentText
        else -> palette.textSecondary
    }

    // A narrow card (a phone held upright) puts the phrase under the
    // percentage instead of beside it.
    BoxWithConstraints(modifier.fillMaxWidth()) {
        val narrow = maxWidth < NarrowPanelWidth
        Column(Modifier.fillMaxWidth()) {
            InstallStepTrack(
                activeIndex = activeIndex,
                failed = failed,
                moving = working && !step.waiting,
                palette = palette,
            )
            Spacer(Modifier.height(20.dp))
            // Only recompose percentage readout when the rounded integer changes.
            val percent by remember(progressState) {
                derivedStateOf { (progressState.value.coerceIn(0f, 1f) * 100f).roundToInt() }
            }
            val percentText: @Composable () -> Unit = {
                RollingText(
                    text = "$percent%",
                    style = TextStyle(
                        fontSize = 34.sp,
                        lineHeight = 36.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.textPrimary,
                        fontFeatureSettings = "tnum",
                    ),
                    modifier = Modifier.clearAndSetSemantics { contentDescription = "$percent percent" },
                )
            }
            val phraseText: @Composable (Modifier) -> Unit = { phraseModifier ->
                // Keyed on the phrase alone: a new figure never replays this.
                AnimatedContent(
                    targetState = label,
                    transitionSpec = {
                        (fadeIn(tween(280, delayMillis = 80, easing = PortalEmphasizedDecelerate)) +
                            slideInVertically(tween(360, easing = PortalEmphasized)) { it / 2 })
                            .togetherWith(
                                fadeOut(tween(160, easing = PortalEmphasizedAccelerate)) +
                                    slideOutVertically(tween(220, easing = PortalEmphasizedAccelerate)) { -it / 2 },
                            )
                            .using(SizeTransform(clip = false))
                    },
                    contentAlignment = Alignment.BottomStart,
                    label = "install phrase",
                    modifier = phraseModifier,
                ) { phrase ->
                    if (phrase != null) {
                        DetailLine(
                            label = phrase,
                            figure = if (phrase == label) figure else figures[phrase],
                            // A phrase that is still going on trails off.
                            ellipsis = working || (ready && !desktopReady),
                            color = labelColor,
                        )
                    }
                }
            }
            val announce = Modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }
            if (narrow) {
                Column(announce) {
                    percentText()
                    phraseText(Modifier.padding(top = 4.dp))
                }
            } else {
                Row(verticalAlignment = Alignment.Bottom, modifier = announce) {
                    percentText()
                    Spacer(Modifier.width(14.dp))
                    phraseText(Modifier.padding(bottom = 5.dp))
                }
            }
            Spacer(Modifier.height(12.dp))
            InstallProgressTrack(
                progressState = progressState,
                moving = working && !step.waiting,
                failed = failed || paused,
                palette = palette,
            )
            // The footer brings its own top gap, so a finished card with nothing
            // under the bar keeps even margins.
            AnimatedContent(
                targetState = failed,
                transitionSpec = {
                    (fadeIn(tween(320, delayMillis = 140)) + expandVertically(tween(420, easing = PortalEmphasized), clip = false))
                        .togetherWith(fadeOut(tween(160)) + shrinkVertically(tween(320, easing = PortalEmphasized), clip = false))
                        .using(SizeTransform(clip = false))
                },
                label = "install footer",
            ) { showFailure ->
                if (showFailure) {
                    Box(Modifier.padding(top = 16.dp)) {
                        FailureFooter(
                            errorMessage = errorMessage,
                            palette = palette,
                            onExportDiagnostics = onExportDiagnostics,
                            exportStatus = exportStatus,
                            exportRunning = exportRunning,
                        )
                    }
                } else {
                    Column(Modifier.fillMaxWidth()) {
                        if (summary != null) {
                            FooterText(summary, palette.textMuted, Modifier.padding(top = 16.dp))
                        }
                    }
                }
            }
        }
    }
}

/** Below this the phrase goes under the percentage. */
private val NarrowPanelWidth = 400.dp

/** "Downloading Debian · 58 of 964 MB": the phrase holds still, the figure rolls. */
@Composable
private fun DetailLine(label: String, figure: String?, ellipsis: Boolean, color: Color) {
    val style = TextStyle(
        fontSize = 14.sp,
        lineHeight = 18.sp,
        fontWeight = FontWeight.Medium,
        color = color,
        fontFeatureSettings = "tnum",
    )
    Row(verticalAlignment = Alignment.Bottom) {
        // Too long for the room, the phrase gives way and the figure stays.
        Text(
            text = label,
            style = style,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
        )
        // The figure slides out of the phrase rather than popping in, and
        // the trailing dots step aside for it.
        AnimatedContent(
            targetState = figure != null,
            transitionSpec = {
                (fadeIn(tween(240, delayMillis = 60)) + expandHorizontally(tween(320, easing = PortalEmphasized), clip = false))
                    .togetherWith(fadeOut(tween(140)) + shrinkHorizontally(tween(260, easing = PortalEmphasized), clip = false))
                    .using(SizeTransform(clip = false))
            },
            contentAlignment = Alignment.BottomStart,
            label = "install figure",
        ) { hasFigure ->
            if (hasFigure && figure != null) {
                Row(verticalAlignment = Alignment.Bottom) {
                    Text(text = " · ", style = style, maxLines = 1)
                    RollingText(text = figure, style = style)
                }
            } else if (ellipsis) {
                Text(text = "…", style = style, maxLines = 1)
            }
        }
    }
}

/**
 * Text whose digits roll individually when they change; everything else
 * holds still. Slots are keyed from the right, so units stay units as a
 * number grows a digit.
 */
@Composable
private fun RollingText(text: String, style: TextStyle, modifier: Modifier = Modifier) {
    val runs = remember(text) { splitRuns(text) }
    Row(modifier = modifier, verticalAlignment = Alignment.Bottom) {
        var fromRight = text.length
        runs.forEach { run ->
            if (run.numeric) {
                run.text.forEach { char ->
                    key("c$fromRight") {
                        RollingChar(char, style)
                    }
                    fromRight--
                }
            } else {
                key("t$fromRight") {
                    Text(text = run.text, style = style, maxLines = 1)
                }
                fromRight -= run.text.length
            }
        }
    }
}

@Composable
private fun RollingChar(char: Char, style: TextStyle) {
    AnimatedContent(
        targetState = char,
        transitionSpec = {
            if (initialState.isDigit() && targetState.isDigit()) {
                // Counting up: the new digit rises into place.
                val rising = targetState > initialState || (initialState == '9' && targetState == '0')
                val direction = if (rising) 1 else -1
                (slideInVertically(tween(300, easing = PortalEmphasized)) { direction * it } +
                    fadeIn(tween(200, delayMillis = 40)))
                    .togetherWith(
                        slideOutVertically(tween(300, easing = PortalEmphasized)) { -direction * it } +
                            fadeOut(tween(160)),
                    )
                    .using(SizeTransform(clip = true))
            } else {
                fadeIn(tween(200)).togetherWith(fadeOut(tween(120))).using(SizeTransform(clip = false))
            }
        },
        contentAlignment = Alignment.BottomCenter,
        label = "rolling digit",
    ) { shown ->
        Text(text = shown.toString(), style = style, maxLines = 1)
    }
}

private data class TextRun(val text: String, val numeric: Boolean)

/** Digit groups (with their thousands separators) apart from the words around them. */
private fun splitRuns(text: String): List<TextRun> {
    val runs = mutableListOf<TextRun>()
    val current = StringBuilder()
    var numeric = false
    text.forEachIndexed { index, char ->
        val partOfNumber = char.isDigit() ||
            (char == ',' && numeric && text.getOrNull(index + 1)?.isDigit() == true)
        if (current.isNotEmpty() && partOfNumber != numeric) {
            runs += TextRun(current.toString(), numeric)
            current.clear()
        }
        numeric = partOfNumber
        current.append(char)
    }
    if (current.isNotEmpty()) runs += TextRun(current.toString(), numeric)
    return runs
}

@Composable
private fun FooterText(text: String, color: Color, modifier: Modifier = Modifier) {
    Text(
        text = text,
        modifier = modifier,
        fontSize = 12.sp,
        lineHeight = 16.sp,
        color = color,
    )
}

/**
 * Why setup stopped, that nothing is lost, and where to take it from here
 * when Try again doesn't help.
 */
@Composable
private fun FailureFooter(
    errorMessage: String?,
    palette: PortalPalette,
    onExportDiagnostics: (() -> Unit)?,
    exportStatus: String?,
    exportRunning: Boolean,
) {
    Column(Modifier.fillMaxWidth()) {
        Text(
            text = errorMessage ?: "Portal couldn’t finish setting up. Tap Try again.",
            fontSize = 14.sp,
            lineHeight = 19.sp,
            fontWeight = FontWeight.Medium,
            color = palette.textPrimary,
        )
        Spacer(Modifier.height(3.dp))
        FooterText("Your choices and everything already downloaded are kept.", palette.textMuted)
        if (onExportDiagnostics != null) {
            Spacer(Modifier.height(4.dp))
            // For a bug report: the same archive the recovery screen exports.
            FailureLink(
                text = "Export diagnostics →",
                enabled = !exportRunning,
                palette = palette,
                onClick = onExportDiagnostics,
            )
            if (exportStatus != null) {
                FooterText(exportStatus, palette.textMuted, Modifier.padding(top = 2.dp, bottom = 2.dp))
            }
            val context = androidx.compose.ui.platform.LocalContext.current
            FailureLink(
                text = "Report this on GitHub →",
                enabled = true,
                palette = palette,
                onClick = { app.polarbear.PortalReport.reportFailure(context, errorMessage) },
            )
        }
    }
}

private val FailureLinkShape = RoundedCornerShape(10.dp)

@Composable
private fun FailureLink(text: String, enabled: Boolean, palette: PortalPalette, onClick: () -> Unit) {
    val interactions = remember { MutableInteractionSource() }
    val pressed by interactions.collectIsPressedAsState()
    val scale = animateFloatAsState(if (pressed && enabled) 0.97f else 1f, tween(110), label = "failure link scale")
    Box(
        modifier = Modifier
            .heightIn(min = 42.dp)
            .graphicsLayer {
                scaleX = scale.value
                scaleY = scale.value
                alpha = if (!enabled) 0.45f else if (pressed) 0.7f else 0.92f
            }
            .clip(FailureLinkShape)
            .clickable(
                interactionSource = interactions,
                indication = null,
                enabled = enabled,
                role = Role.Button,
                onClick = onClick,
            )
            .padding(vertical = 8.dp, horizontal = 2.dp),
        contentAlignment = Alignment.CenterStart,
    ) {
        Text(
            text = text,
            fontSize = 13.sp,
            lineHeight = 18.sp,
            fontWeight = FontWeight.Medium,
            color = palette.textMuted,
        )
    }
}
