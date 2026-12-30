package app.polarbear.setup

// Snapshots and backup files, in Workspace settings. The recovery screen shows
// the same list of snapshots, and the veil says when Portal went back to one
// by itself.

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandIn
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.DesktopMemory
import app.polarbear.SettingsDivider
import app.polarbear.Snapshots
import app.polarbear.Snapshots.Job
import app.polarbear.WithInfo
import app.polarbear.setup.components.ChecklistButton
import app.polarbear.setup.components.ChecklistCardExit
import app.polarbear.setup.components.PortalEmphasized
import app.polarbear.setup.components.PortalPanelSizeSpring
import app.polarbear.setup.components.PortalSwitch

/** What is going on, for the veil and the recovery screen. Null when it is nothing they tell. */
@Composable
internal fun snapshotActivity(): String? {
    val context = LocalContext.current
    val state = Snapshots.state
    return when (state.job) {
        Job.Check -> "Finding out what stopped your desktop…"
        Job.GoBack -> "Going back to ${state.toUnix?.let { Snapshots.time(context, it) } ?: "a snapshot"}…"
        Job.PutBack -> "Putting everything back…"
        Job.Wait -> "Waiting for apps to finish installing…"
        else -> null
    }
}

@Composable
internal fun WorkspaceBackupsTab(otherBusy: Boolean, palette: PortalPalette) {
    val scroll = rememberScrollState()
    val state = Snapshots.state
    val free = !otherBusy && state.job == null
    LaunchedEffect(Unit) { Snapshots.refresh() }
    DisposableEffect(Unit) { onDispose(Snapshots::forgetError) }
    Column(Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier
                .weight(1f, fill = false)
                .fillMaxWidth()
                .veilScrollRegion(scroll)
                .verticalScroll(scroll),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            SettingsCard(palette) {
                SwitchRow(
                    title = "Automatic snapshots",
                    note = "Saves your apps and system every day and before updates. If the desktop stops starting, Portal goes back by itself.",
                    checked = state.automatic,
                    palette = palette,
                    onChange = Snapshots::setAutomatic,
                )
            }
            SettingsCard(palette) {
                WithInfo("snapshots", SNAPSHOTS_INFO, palette) { button ->
                    Row(Modifier.padding(bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                CardTitle("Snapshots", palette)
                                button()
                            }
                            CardNote(if (state.snapshots.isEmpty()) "None yet" else "${DesktopMemory.gigabytes(state.storageBytes)} of storage", palette)
                        }
                        PanelButton("Take one now", primary = false, palette = palette, enabled = free, onClick = Snapshots::take)
                    }
                }
                if (state.snapshots.isNotEmpty()) {
                    Spacer(Modifier.height(8.dp))
                    SettingsDivider(palette)
                    SnapshotList(enabled = free, palette = palette)
                }
            }
            SettingsCard(palette) {
                CardTitle("Backup file", palette)
                Spacer(Modifier.height(4.dp))
                CardNote(
                    "Everything in this workspace, with your files, in one file. Keep it somewhere safe or restore it on another device.",
                    palette,
                )
                Spacer(Modifier.height(10.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                ) {
                    PanelButton("Restore", primary = false, palette = palette, enabled = free, onClick = Snapshots::chooseBackup)
                    PanelButton("Back up", primary = free, palette = palette, enabled = free, onClick = Snapshots::chooseBackupPlace)
                }
            }
        }
        // Below what scrolls: always in sight.
        SnapshotProgress(palette, Modifier.padding(start = 4.dp, end = 4.dp, top = 12.dp))
        state.error?.let { error ->
            Text(
                text = error,
                modifier = Modifier.padding(start = 4.dp, end = 4.dp, top = 12.dp),
                fontSize = 12.sp,
                lineHeight = 16.sp,
                color = palette.accentText,
            )
        }
    }
}

private const val SNAPSHOTS_INFO =
    "A snapshot keeps this workspace’s system, apps and settings as they are now. If something breaks later, tap one to " +
        "go back to it. Your own files are left alone. Each takes up only what changed since the last, and old ones are " +
        "deleted by themselves."

/** The list starts with this many. */
private const val NEWEST = 3

/** The snapshots there are, in a card. One that is tapped offers to go back to it. */
@Composable
internal fun ColumnScope.SnapshotList(enabled: Boolean, palette: PortalPalette) {
    var opened by remember { mutableStateOf<Long?>(null) }
    var all by remember { mutableStateOf(false) }
    val snapshots = Snapshots.state.snapshots
    // One more is no longer than the button for it.
    val shown = if (all || snapshots.size <= NEWEST + 1) snapshots else snapshots.take(NEWEST)
    shown.forEachIndexed { index, snapshot ->
        key(snapshot.id) {
            if (index > 0) SettingsDivider(palette)
            SnapshotRow(snapshot, opened == snapshot.id, enabled, palette) { opened = snapshot.id.takeIf { it != opened } }
        }
    }
    if (shown.size < snapshots.size) {
        SettingsDivider(palette)
        Row(Modifier.fillMaxWidth().padding(top = 4.dp), horizontalArrangement = Arrangement.Center) {
            PanelButton("Show ${snapshots.size - shown.size} older", primary = false, palette = palette) { all = true }
        }
    }
}

@Composable
private fun SnapshotRow(snapshot: Snapshots.Snapshot, open: Boolean, enabled: Boolean, palette: PortalPalette, onTap: () -> Unit) {
    val context = LocalContext.current
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val fade = animateFloatAsState(if (pressed) 0.6f else 1f, tween(110), label = "snapshot press")
    val turn = animateFloatAsState(if (open) 1f else 0f, tween(260, easing = PortalEmphasized), label = "snapshot chevron")
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 40.dp)
            .graphicsLayer { alpha = fade.value }
            .clickable(interactionSource = tap, indication = null, enabled = enabled, role = Role.Button, onClick = onTap),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(
            text = Snapshots.time(context, snapshot.createdUnix).replaceFirstChar(Char::uppercase),
            modifier = Modifier.weight(1f),
            fontSize = 13.sp,
            fontWeight = FontWeight.Medium,
            color = palette.textPrimary,
        )
        CardNote(reason(snapshot.reason), palette)
        Chevron({ turn.value }, palette)
    }
    AnimatedVisibility(
        visible = open,
        enter = fadeIn(tween(220)) + expandVertically(tween(260, easing = PortalEmphasized)),
        exit = fadeOut(tween(160)) + shrinkVertically(tween(220, easing = PortalEmphasized)),
    ) {
        // Asked anew each time the row opens.
        var settings by remember { mutableStateOf(false) }
        Column(Modifier.padding(bottom = 8.dp)) {
            CardNote(
                "Your apps and system become what they were then, so apps you added since are gone. Your files stay as they are now.",
                palette,
            )
            SwitchRow(
                title = "Settings too",
                note = null,
                checked = settings,
                palette = palette,
                modifier = Modifier.padding(vertical = 10.dp),
                onChange = { settings = it },
            )
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
            ) {
                PanelButton("Delete", primary = false, palette = palette, enabled = enabled) {
                    onTap()
                    Snapshots.delete(snapshot.id)
                }
                PanelButton("Go back", primary = enabled, palette = palette, enabled = enabled) {
                    onTap()
                    Snapshots.goBack(snapshot.id, settings)
                }
            }
        }
    }
}

/** Points down, and up once [open]. */
@Composable
private fun Chevron(open: () -> Float, palette: PortalPalette) {
    Canvas(Modifier.size(12.dp).graphicsLayer { rotationZ = 180f * open() }) {
        val stroke = 1.5.dp.toPx()
        val tip = Offset(size.width * 0.5f, size.height * 0.66f)
        drawLine(palette.textMuted, Offset(size.width * 0.18f, size.height * 0.34f), tip, stroke, StrokeCap.Round)
        drawLine(palette.textMuted, tip, Offset(size.width * 0.82f, size.height * 0.34f), stroke, StrokeCap.Round)
    }
}

private fun reason(wire: String) = when (wire) {
    "before-update" -> "Before an update"
    "before-restore" -> "Before going back"
    "manual" -> "Taken by you"
    else -> "Automatic"
}

/** Portal went back to a snapshot by itself. */
@Composable
internal fun WentBackCard(visible: Boolean, palette: PortalPalette, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    // The card keeps its words while it folds away.
    val last = remember { arrayOf(0L) }
    Snapshots.state.wentBackToUnix?.let { last[0] = it }
    val shape = remember { RoundedCornerShape(24.dp) }
    AnimatedVisibility(
        visible = visible && Snapshots.state.wentBackToUnix != null,
        enter = expandIn(PortalPanelSizeSpring, expandFrom = Alignment.Center) + fadeIn(tween(300)),
        exit = ChecklistCardExit,
        label = "went back card",
    ) {
        Column(
            modifier = modifier
                .clip(shape)
                .background(palette.trackFill)
                .border(1.dp, palette.surfaceBorder, shape)
                .padding(horizontal = 24.dp, vertical = 20.dp),
        ) {
            Text(
                text = "Portal repaired your desktop",
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
                color = palette.textPrimary,
            )
            Spacer(Modifier.height(4.dp))
            Text(
                text = "It no longer started, so Portal went back to how it was ${Snapshots.time(context, last[0])}. " +
                    "Your files are untouched.",
                fontSize = 13.sp,
                lineHeight = 18.sp,
                color = palette.textSecondary,
            )
            Spacer(Modifier.height(14.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                ChecklistButton("OK", emphasized = true, palette = palette, onClick = Snapshots::forgetRecovery)
                if (Snapshots.state.canUndo) {
                    ChecklistButton("Undo", emphasized = false, palette = palette, onClick = Snapshots::undoRecovery)
                }
            }
        }
    }
}

/** How far what the user asked for is. */
@Composable
internal fun SnapshotProgress(palette: PortalPalette, modifier: Modifier = Modifier) {
    val state = Snapshots.state
    val message = when (state.job) {
        Job.Snapshot -> "Taking a snapshot…"
        Job.Delete -> "Deleting the snapshot…"
        Job.BackUp -> "Backing up…"
        Job.OpenBackup -> "Restoring the backup…"
        // The veil tells about the others.
        else -> null
    }
    // The bar keeps its words while it folds away.
    val last = remember { arrayOf("") }
    if (message != null) last[0] = message
    AnimatedVisibility(
        visible = message != null,
        enter = fadeIn(tween(220)) + expandVertically(tween(260, easing = PortalEmphasized)),
        exit = fadeOut(tween(160)) + shrinkVertically(tween(220, easing = PortalEmphasized)),
    ) {
        Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                WorkspaceProgressBar(message = last[0], progress = state.progress, palette = palette)
            }
            if (state.job != Job.Delete) {
                PanelButton("Cancel", primary = false, palette = palette, onClick = Snapshots::cancel)
            }
        }
    }
}

/** One matter of Workspace settings. */
@Composable
internal fun SettingsCard(palette: PortalPalette, modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) {
    val shape = remember { RoundedCornerShape(18.dp) }
    Column(
        modifier = modifier
            .fillMaxWidth()
            .clip(shape)
            .background(palette.trackFill)
            .border(1.dp, palette.surfaceBorder, shape)
            .padding(14.dp),
        content = content,
    )
}

@Composable
private fun SwitchRow(
    title: String,
    note: String?,
    checked: Boolean,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
    onChange: (Boolean) -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .toggleable(
                value = checked,
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                role = Role.Switch,
                onValueChange = onChange,
            )
            .then(modifier),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            CardTitle(title, palette)
            if (note != null) CardNote(note, palette)
        }
        PortalSwitch(checked, palette)
    }
}

@Composable
internal fun CardTitle(text: String, palette: PortalPalette) {
    Text(text = text, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = palette.textPrimary)
}

@Composable
internal fun CardNote(text: String, palette: PortalPalette, modifier: Modifier = Modifier, color: Color = palette.textMuted) {
    Text(text = text, modifier = modifier, fontSize = 11.sp, lineHeight = 15.sp, color = color)
}
