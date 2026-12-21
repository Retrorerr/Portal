package app.polarbear.setup.components

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.util.Log
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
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
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.coerceAtLeast
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.setup.ArchCompositor
import app.polarbear.setup.ArchDesktopShell
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.veilPanelRoom

private const val TAG = "PortalShellSelector"

/**
 * Choose a compositor and shell, preview the desktop, or open its upstream repository.
 */
@Composable
internal fun ArchShellSelector(
    selected: ArchDesktopShell,
    onSelect: (ArchDesktopShell) -> Unit,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
) {
    Column(modifier.fillMaxWidth()) {
        ArchShellControls(selected, onSelect, palette)
        ArchShellPreview(selected, palette)
        Spacer(Modifier.height(12.dp))
        ArchShellDetails(selected, palette)
    }
}

/** The compositor and its shells; everything above the preview. */
@Composable
internal fun ArchShellControls(
    selected: ArchDesktopShell,
    onSelect: (ArchDesktopShell) -> Unit,
    palette: PortalPalette,
) {
    val activeCompositor = selected.compositor
    val shellsForCompositor = remember(activeCompositor) {
        ArchDesktopShell.forCompositor(activeCompositor)
    }
    // Remember each desktop while comparing compositors, including across rotation.
    var kwin by rememberSaveable { mutableStateOf(ArchDesktopShell.Plasma) }
    var hyprland by rememberSaveable { mutableStateOf(ArchDesktopShell.Vanilla) }
    // A compositor with more shells, or none to choose, moves the preview along
    // instead of jumping it.
    Column(Modifier.fillMaxWidth().animateContentSize(tween(340, easing = PortalEmphasized))) {
        SlidingSegmentedControl(
            options = ArchCompositor.entries,
            selected = activeCompositor,
            onSelect = { next ->
                if (next != activeCompositor) {
                    if (activeCompositor == ArchCompositor.KWin) kwin = selected
                    if (activeCompositor == ArchCompositor.Hyprland) hyprland = selected
                    onSelect(when (next) {
                        ArchCompositor.KWin -> kwin
                        ArchCompositor.Hyprland -> hyprland
                        ArchCompositor.Console -> ArchDesktopShell.Console
                    })
                }
            },
            label = { it.label },
            palette = palette,
            height = 48.dp,
        )
        Text(
            text = when (activeCompositor) {
                ArchCompositor.Console -> "Start with Bash and pacman. Add a desktop later."
                ArchCompositor.KWin -> "Move and resize windows freely."
                ArchCompositor.Hyprland -> "Windows tile automatically."
            },
            color = palette.textMuted,
            fontSize = 12.sp,
            lineHeight = 16.sp,
            modifier = Modifier.padding(horizontal = 4.dp, vertical = 8.dp),
        )
        if (shellsForCompositor.size > 1) {
            ShellTabs(shellsForCompositor, selected, onSelect, palette)
            Spacer(Modifier.height(10.dp))
        }
    }
}

/** What the chosen shell is and where it comes from. */
@Composable
internal fun ArchShellDetails(selected: ArchDesktopShell, palette: PortalPalette) {
    val context = LocalContext.current
    AnimatedContent(
        targetState = selected,
        transitionSpec = {
            (fadeIn(tween(280, delayMillis = 60, easing = PortalEmphasizedDecelerate)) +
                slideInVertically(tween(340, easing = PortalEmphasized)) { it / 5 })
                .togetherWith(
                    fadeOut(tween(120, easing = PortalEmphasizedAccelerate)) +
                        slideOutVertically(tween(160, easing = PortalEmphasizedAccelerate)) { -it / 6 },
                )
                .using(SizeTransform(clip = false))
        },
        label = "arch shell metadata",
    ) { shell ->
        Column(Modifier.fillMaxWidth().padding(horizontal = 2.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    text = shell.displayTitle,
                    fontSize = 16.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.textPrimary,
                    modifier = Modifier.weight(1f),
                )
                RepoLinkPill(
                    label = if (shell.repoLabel.startsWith("github.com")) "GitHub" else "Website",
                    url = shell.repoUrl,
                    palette = palette,
                    onClick = { openExternalUrl(context, shell.repoUrl) },
                )
            }
            Spacer(Modifier.height(4.dp))
            Text(
                text = shell.description,
                fontSize = 13.sp,
                lineHeight = 18.sp,
                color = palette.textMuted,
            )
        }
    }
}

private val PreviewMaxHeight = 640.dp
private val PreviewMinHeight = 140.dp

@Composable
internal fun ArchShellPreview(
    selected: ArchDesktopShell,
    palette: PortalPalette,
) {
    // Whole and in view with something beside it, even in a phone's card on its side.
    val most = (veilPanelRoom(PreviewMaxHeight) * 0.65f).coerceAtLeast(PreviewMinHeight)
    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
        DesktopScreenshot(selected.id, selected.displayTitle, palette, Modifier.heightIn(max = most))
    }
}

/** Wrap on phones and at larger text sizes instead of shrinking the labels. */
@Composable
private fun ShellTabs(
    shells: List<ArchDesktopShell>,
    selected: ArchDesktopShell,
    onSelect: (ArchDesktopShell) -> Unit,
    palette: PortalPalette,
) {
    BoxWithConstraints(Modifier.fillMaxWidth().selectableGroup()) {
        val minWidth = 76.dp * LocalDensity.current.fontScale
        val capacity = (maxWidth / minWidth).toInt().coerceAtLeast(1)
        val columns = if (capacity >= shells.size) shells.size else minOf(capacity, (shells.size + 1) / 2)
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            shells.chunked(columns).forEach { row ->
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    row.forEach { shell ->
                        val active = shell == selected
                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .clip(RoundedCornerShape(14.dp))
                                .background(if (active) palette.selectionPill else palette.trackFill)
                                .selectable(active, role = Role.RadioButton) { onSelect(shell) }
                                .padding(vertical = 13.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = shell.label,
                                color = if (active) palette.selectionText else palette.optionText,
                                fontSize = 13.sp,
                                lineHeight = 18.sp,
                                fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun RepoLinkPill(
    label: String,
    url: String,
    palette: PortalPalette,
    onClick: () -> Unit,
) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val scale = animateFloatAsState(if (pressed) 0.97f else 1f, tween(100), label = "repo link press")
    val shape = remember { RoundedCornerShape(50) }
    val bg = if (palette.isDark) Color.White.copy(alpha = 0.06f) else Color.Black.copy(alpha = 0.045f)
    Row(
        modifier = Modifier
            .graphicsLayer {
                scaleX = scale.value
                scaleY = scale.value
            }
            .clip(shape)
            .background(bg)
            .border(1.dp, palette.surfaceBorder, shape)
            .clickable(
                interactionSource = tap,
                indication = null,
                role = Role.Button,
                onClickLabel = "Open $url",
                onClick = onClick,
            )
            .padding(horizontal = 10.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        // Git branch / repository mark
        Canvas(Modifier.size(12.dp)) {
            val stroke = 1.4.dp.toPx()
            val color = palette.accentText
            drawCircle(color, 1.9.dp.toPx(), Offset(size.width * 0.26f, size.height * 0.24f), style = Stroke(stroke))
            drawCircle(color, 1.9.dp.toPx(), Offset(size.width * 0.26f, size.height * 0.78f), style = Stroke(stroke))
            drawCircle(color, 1.9.dp.toPx(), Offset(size.width * 0.76f, size.height * 0.34f), style = Stroke(stroke))
            drawLine(color, Offset(size.width * 0.26f, size.height * 0.40f), Offset(size.width * 0.26f, size.height * 0.62f), stroke, StrokeCap.Round)
            val branch = Path().apply {
                moveTo(size.width * 0.76f, size.height * 0.50f)
                cubicTo(
                    size.width * 0.76f, size.height * 0.72f,
                    size.width * 0.36f, size.height * 0.62f,
                    size.width * 0.26f, size.height * 0.68f,
                )
            }
            drawPath(branch, color, style = Stroke(stroke, cap = StrokeCap.Round))
        }
        Spacer(Modifier.width(6.dp))
        Text(
            text = label,
            fontSize = 11.sp,
            fontWeight = FontWeight.Medium,
            color = palette.textPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
        )
        Spacer(Modifier.width(5.dp))
        // External arrow (↗)
        Canvas(Modifier.size(10.dp)) {
            val stroke = 1.4.dp.toPx()
            val color = palette.textMuted
            drawLine(color, Offset(size.width * 0.22f, size.height * 0.78f), Offset(size.width * 0.80f, size.height * 0.20f), stroke, StrokeCap.Round)
            val head = Path().apply {
                moveTo(size.width * 0.38f, size.height * 0.20f)
                lineTo(size.width * 0.80f, size.height * 0.20f)
                lineTo(size.width * 0.80f, size.height * 0.62f)
            }
            drawPath(head, color, style = Stroke(stroke, cap = StrokeCap.Round, join = StrokeJoin.Round))
        }
    }
}

private fun openExternalUrl(context: Context, url: String) {
    val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url))
        .addCategory(Intent.CATEGORY_BROWSABLE)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    runCatching { context.startActivity(intent) }
        .onFailure { Log.w(TAG, "could not open shell repo URL $url", it) }
}
