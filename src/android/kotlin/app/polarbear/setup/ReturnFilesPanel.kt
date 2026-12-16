package app.polarbear.setup

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathMeasure
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import app.polarbear.FileTransfers
import app.polarbear.GuestFile
import app.polarbear.TransferKind
import app.polarbear.TransferPhase
import app.polarbear.setup.components.*
import java.util.Locale

private val ACTIVE_TRANSFER_PHASES = setOf(TransferPhase.Queued, TransferPhase.Running, TransferPhase.Canceling)
private val FAILED_TRANSFER_PHASES = setOf(TransferPhase.Failed, TransferPhase.Interrupted)
private val FolderGlyphPath = Path().apply {
    moveTo(1f, 4f); lineTo(7f, 4f); lineTo(9f, 6f); lineTo(17f, 6f); lineTo(17f, 15f); lineTo(1f, 15f); close()
}
private val DocumentGlyphPath = Path().apply {
    moveTo(4f, 1f); lineTo(11f, 1f); lineTo(15f, 5f); lineTo(15f, 17f); lineTo(4f, 17f); close()
}
private val FileGlyphStroke = Stroke(width = 1.3f, cap = StrokeCap.Round, join = StrokeJoin.Round)

@Composable
internal fun FilesCapsule(palette: PortalPalette, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale = animateFloatAsState(if (pressed) 0.975f else 1f, tween(110), label = "files capsule press")
    Row(Modifier.graphicsLayer { val s = scale.value; scaleX = s; scaleY = s }
        .clickable(interactionSource = interaction, indication = null, role = Role.Button,
            onClickLabel = "Transfer files", onClick = onClick)
        .padding(horizontal = 14.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        FileGlyph(palette.textPrimary, folder = true)
        Text("Files", color = palette.textPrimary,
            fontSize = 13.sp, fontWeight = FontWeight.Medium, maxLines = 1, softWrap = false)
        // What the panel would say first: a copy running, or one to retry.
        val active = FileTransfers.activeCount
        val failed = FileTransfers.failedCount
        val note = when {
            active > 0 -> "Copying"
            failed > 0 -> "$failed failed"
            else -> null
        }
        AnimatedVisibility(note != null, enter = fadeIn(tween(220)) + expandHorizontally(tween(260)),
            exit = fadeOut(tween(140)) + shrinkHorizontally(tween(260))) {
            Text(note.orEmpty(), color = palette.textMuted, fontSize = 12.sp, maxLines = 1, softWrap = false)
        }
        Text("›", color = palette.textMuted, fontSize = 16.sp)
    }
}

/** The tallest the Files card grows, on a screen with room to spare. */
private val FilesCardMaxHeight = 480.dp

@Composable
internal fun ReturnFilesPanel(palette: PortalPalette, onClose: () -> Unit) {
    val veil = LocalPortalVeil.current
    val key = remember { Any() }
    val dropFill = animateColorAsState(
        if (FileTransfers.dragInside && !FileTransfers.savingFiles) palette.accent.copy(alpha = 0.09f) else Color.Transparent,
        tween(220, easing = PortalEmphasized),
        label = "file drop highlight",
    )
    val choosing = FileTransfers.savingFiles
    val height = veilPanelRoom(FilesCardMaxHeight)
    val bodyScroll = rememberScrollState()
    DisposableEffect(veil) { onDispose {
        veil.gestureExclusions.remove(key)
        veil.removePanel(key)
        FileTransfers.dropBounds = android.graphics.RectF()
        FileTransfers.closeSave()
    } }
    LaunchedEffect(choosing) { if (choosing) FileTransfers.dropBounds = android.graphics.RectF() }
    Column(Modifier.widthIn(max = 360.dp).fillMaxWidth().heightIn(max = height)
        .onGloballyPositioned {
            val bounds = it.boundsInRoot()
            veil.gestureExclusions[key] = bounds
            if (app.polarbear.ComposeOverlay.activePanel == "files") veil.placePanel(key, "files", bounds)
            if (!FileTransfers.savingFiles) FileTransfers.dropBounds =
                android.graphics.RectF(bounds.left, bounds.top, bounds.right, bounds.bottom)
        }
        .drawBehind {
            val c = dropFill.value
            if (c.alpha > 0.001f) drawRect(c)
        }
        .padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f).padding(start = 4.dp)) {
                Text("Files", color = palette.textPrimary, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                AnimatedContent(if (FileTransfers.dragInside) "Release to add to ${FileTransfers.importLabel}" else "Between Android and your desktop",
                    transitionSpec = { fadeIn(tween(260, delayMillis = 70)).togetherWith(fadeOut(tween(120))) }, label = "files instruction") { label ->
                    Text(label, color = palette.textMuted, fontSize = 11.sp, fontWeight = FontWeight.Medium)
                }
            }
            PanelButton(if (choosing) "Cancel" else "Done", false, palette) {
                if (choosing) FileTransfers.closeSave() else onClose()
            }
        }
        Spacer(Modifier.height(8.dp))
        AnimatedContent(choosing,
            modifier = Modifier.weight(1f, fill = false),
            transitionSpec = {
                fadeIn(tween(300, delayMillis = 110, easing = PortalEmphasizedDecelerate))
                    .togetherWith(fadeOut(tween(140, easing = PortalEmphasizedAccelerate)))
                    .using(SizeTransform(clip = true) { _, _ -> spring(
                        dampingRatio = Spring.DampingRatioNoBouncy, stiffness = 380f) })
            }, label = "files chooser") { selection ->
            if (selection) SaveFileChooser(palette, (height - 90.dp).coerceAtLeast(120.dp))
            else Column(Modifier.fillMaxWidth().veilScrollRegion(bodyScroll).verticalScroll(bodyScroll)) {
                FileAction("Add files", "Copy from Android into ${FileTransfers.importLabel}", palette, PortalGlyph.Import,
                    enabled = FileTransfers.importDirectory.isNotEmpty(), onClick = FileTransfers::chooseFiles)
                FileAction("Save files", "Choose desktop files to save to Android", palette, PortalGlyph.Export,
                    enabled = FileTransfers.importDirectory.isNotEmpty(), onClick = FileTransfers::beginSave)
                AnimatedVisibility(FileTransfers.importDirectory.isEmpty() && FileTransfers.message == null,
                    enter = expandVertically(tween(420, easing = PortalEmphasized)) + fadeIn(tween(220)),
                    exit = shrinkVertically(tween(420, easing = PortalEmphasized)) + fadeOut(tween(140))) {
                    Text("Opening desktop files…", Modifier.padding(4.dp), color = palette.textMuted, fontSize = 11.sp)
                }
                AnimatedVisibility(FileTransfers.items.isNotEmpty(),
                    enter = expandVertically(tween(420, easing = PortalEmphasized)) + fadeIn(tween(300, delayMillis = 80)),
                    exit = shrinkVertically(tween(420, easing = PortalEmphasized)) + fadeOut(tween(140))) {
                    Column(Modifier.dissolveBlur(this, radius = 6.dp)) { TransferStatus(palette) }
                }
                AnimatedContent(FileTransfers.message,
                    transitionSpec = { fadeIn(tween(280, delayMillis = 80)).togetherWith(fadeOut(tween(140)))
                        .using(SizeTransform(clip = true) { _, _ -> spring(dampingRatio = 1f, stiffness = 380f) }) }, label = "file feedback") { message ->
                    Column {
                        if (message != null) {
                            Text(message, Modifier.padding(horizontal = 4.dp, vertical = 8.dp), color = palette.accentText, fontSize = 12.sp)
                            if (FileTransfers.importDirectory.isEmpty()) PanelButton("Retry", false, palette, onClick = FileTransfers::open)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun FileAction(title: String, subtitle: String, palette: PortalPalette, glyph: PortalGlyph, enabled: Boolean, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale = animateFloatAsState(if (enabled && pressed) 0.98f else 1f, tween(110), label = "file action press")
    val pressFill = animateFloatAsState(if (enabled && pressed) 1f else 0f, tween(110), label = "file action fill")
    val opacity = animateFloatAsState(if (enabled) 1f else 0.45f, tween(220, easing = PortalEmphasized), label = "file action enabled")
    val shape = remember { RoundedCornerShape(14.dp) }
    Row(Modifier.fillMaxWidth().heightIn(min = 60.dp)
        .graphicsLayer { val s = scale.value; scaleX = s; scaleY = s; alpha = opacity.value }
        .clip(shape)
        .drawBehind {
            val p = pressFill.value
            if (p > 0.001f) drawRect(palette.pressedFill.copy(alpha = palette.pressedFill.alpha * p))
        }
        .clickable(interactionSource = interaction, indication = null, enabled = enabled, role = Role.Button, onClick = onClick)
        .padding(horizontal = 8.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
        PortalIcon(glyph, palette.textMuted, size = 18.dp)
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(title, color = palette.textPrimary, fontSize = 14.sp, fontWeight = FontWeight.Medium)
            Text(subtitle, color = palette.textSecondary, fontSize = 11.sp)
        }
        Spacer(Modifier.width(12.dp))
        Text("›", color = palette.textMuted, fontSize = 18.sp)
    }
}

@Composable
private fun SaveFileChooser(palette: PortalPalette, maxHeight: androidx.compose.ui.unit.Dp) {
    val current = FileTransfers.folder
    var lastFolder by remember { mutableStateOf(current) }
    LaunchedEffect(current) { if (!current.loading) lastFolder = current }
    val folder = if (current.loading) lastFolder else current
    Column(Modifier.fillMaxWidth().heightIn(max = maxHeight), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            AnimatedVisibility(folder.name != "." && folder.parent.isNotEmpty(),
                enter = expandHorizontally(spring(dampingRatio = 1f, stiffness = 380f)) + fadeIn(tween(240)),
                exit = shrinkHorizontally(spring(dampingRatio = 1f, stiffness = 380f)) + fadeOut(tween(140))) {
                PanelButton("Parent", false, palette, enabled = !current.loading) { FileTransfers.browse(folder.parent) }
            }
            AnimatedContent(if (folder.name == ".") "Home" else folder.name,
                modifier = Modifier.weight(1f).padding(horizontal = 2.dp),
                transitionSpec = { fadeIn(tween(280, delayMillis = 80)).togetherWith(fadeOut(tween(140))) }, label = "folder path") { name ->
                Text(name, color = palette.textPrimary, fontSize = 13.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            AnimatedVisibility(folder.name != ".",
                enter = expandHorizontally(spring(dampingRatio = 1f, stiffness = 380f)) + fadeIn(tween(240)),
                exit = shrinkHorizontally(spring(dampingRatio = 1f, stiffness = 380f)) + fadeOut(tween(140))) {
                PanelButton("Home", false, palette, enabled = !current.loading, onClick = FileTransfers::home)
            }
        }
        AnimatedContent(current.error, transitionSpec = { fadeIn(tween(260, delayMillis = 70)).togetherWith(fadeOut(tween(120)))
            .using(SizeTransform(clip = true) { _, _ -> spring(dampingRatio = 1f, stiffness = 380f) }) }, label = "folder error") { error ->
            Column { if (error != null) {
                Text(error, color = palette.accentText, fontSize = 12.sp)
                Spacer(Modifier.height(4.dp))
                PanelButton("Retry", false, palette) { FileTransfers.browse(current.id) }
            } }
        }
        AnimatedContent(folder, contentKey = { it.id }, modifier = Modifier.weight(1f, fill = false),
            transitionSpec = { (fadeIn(tween(300, delayMillis = 90, easing = PortalEmphasizedDecelerate)) + slideInHorizontally(tween(420, easing = PortalEmphasized)) { it / 18 })
                .togetherWith(fadeOut(tween(140, easing = PortalEmphasizedAccelerate)) + slideOutHorizontally(tween(280, easing = PortalEmphasized)) { -it / 24 })
                .using(SizeTransform(clip = true) { _, _ -> spring(dampingRatio = 1f, stiffness = 380f) }) }, label = "folder contents") { shown ->
            if (shown.entries.isEmpty() && shown.error == null) Text(if (current.loading) "Opening folder…" else "This folder is empty", Modifier.padding(vertical = 20.dp), color = palette.textMuted, fontSize = 12.sp)
            else LazyColumn(Modifier.fillMaxWidth()) {
                items(shown.entries, key = { it.id }) { entry ->
                    Box(Modifier.animateItem(fadeInSpec = tween(260), placementSpec = spring(dampingRatio = 1f, stiffness = 380f), fadeOutSpec = tween(140))) {
                        GuestFileRow(entry, palette, enabled = !current.loading && current.id == shown.id)
                    }
                }
                if (shown.more) item { PanelButton("More files", false, palette, enabled = !current.loading) { FileTransfers.browse(shown.id, append = true) } }
            }
        }
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            AnimatedContent(if (FileTransfers.selected.isEmpty()) "Choose files to save" else "${FileTransfers.selected.size} selected",
                modifier = Modifier.weight(1f), transitionSpec = { fadeIn(tween(220)).togetherWith(fadeOut(tween(120))) }, label = "file selection count") { label ->
                Text(label, color = palette.textMuted, fontSize = 11.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            PanelButton("Save to Android", true, palette, enabled = FileTransfers.selected.isNotEmpty() && !current.loading, onClick = FileTransfers::saveSelection)
        }
    }
}

@Composable
private fun GuestFileRow(entry: GuestFile, palette: PortalPalette, enabled: Boolean) {
    val selected = entry.id in FileTransfers.selected
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val tint = animateColorAsState(if (selected) palette.accent else palette.textMuted, tween(200, easing = PortalEmphasized), label = "file selection ink")
    val fill = animateColorAsState(
        when {
            selected -> palette.accent.copy(alpha = if (palette.isDark) 0.12f else 0.10f)
            enabled && pressed -> palette.pressedFill
            else -> Color.Transparent
        },
        tween(180, easing = PortalEmphasized),
        label = "file selection fill",
    )
    val check = animateFloatAsState(
        if (selected) 1f else 0f,
        if (selected) tween(300, easing = PortalEmphasized) else tween(180, easing = PortalEmphasizedAccelerate),
        label = "file check",
    )
    val rowShape = remember { RoundedCornerShape(12.dp) }
    val tickPath = remember { Path() }
    val drawnPath = remember { Path() }
    val measure = remember { PathMeasure() }
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp)
        .clip(rowShape)
        .drawBehind {
            val c = fill.value
            if (c.alpha > 0.001f) drawRect(c)
        }
        .then(if (entry.directory) Modifier.clickable(interactionSource = interaction, indication = null, enabled = enabled, role = Role.Button) { FileTransfers.browse(entry.id) }
            else Modifier.toggleable(value = selected, interactionSource = interaction, indication = null, enabled = enabled, role = Role.Checkbox) { FileTransfers.toggle(entry) })
        .padding(horizontal = 8.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        FileGlyph(tint.value, entry.directory)
        Column(Modifier.weight(1f)) {
            Text(entry.name, color = palette.textPrimary, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (!entry.directory) Text(formatBytes(entry.size), color = palette.textMuted, fontSize = 10.sp)
        }
        if (entry.directory) Text("›", color = palette.textMuted, fontSize = 16.sp)
        else Canvas(Modifier.size(20.dp)) {
            val c = check.value
            val corner = CornerRadius(6.dp.toPx())
            drawRoundRect(palette.textSecondary.copy(alpha = 0.45f), cornerRadius = corner, style = Stroke(1.dp.toPx()))
            val boxFill = (c * 1.8f).coerceIn(0f, 1f)
            if (boxFill > 0.001f) drawRoundRect(palette.accent, cornerRadius = corner, alpha = boxFill)
            val tick = ((c - 0.2f) / 0.8f).coerceIn(0f, 1f)
            if (tick > 0f) {
                tickPath.rewind()
                tickPath.moveTo(size.width * 0.25f, size.height * 0.52f)
                tickPath.lineTo(size.width * 0.44f, size.height * 0.70f)
                tickPath.lineTo(size.width * 0.76f, size.height * 0.31f)
                measure.setPath(tickPath, false)
                drawnPath.rewind()
                measure.getSegment(0f, measure.length * tick, drawnPath, true)
                drawPath(drawnPath, PortalColors.Charcoal, style = Stroke(2.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round))
            }
        }
    }
}

@Composable
private fun TransferStatus(palette: PortalPalette) {
    // A successful retry replaces the old failure in this presentation. Keep
    // simultaneous active copies distinct, including intentional duplicates.
    val history = FileTransfers.items
    val latestAttempt = history.withIndex().filter { it.value.phase != TransferPhase.Canceled }
        .associate { (it.value.kind to it.value.source) to it.index }
    val items = history.filterIndexed { index, item ->
        item.phase !in FAILED_TRANSFER_PHASES || latestAttempt[item.kind to item.source] == index
    }
    if (items.isEmpty()) return
    var details by remember { mutableStateOf(false) }
    val active = items.filter { it.phase in ACTIVE_TRANSFER_PHASES }
    val failed = items.filter { it.phase in FAILED_TRANSFER_PHASES }
    val latest = items.last()
    val status = when {
        active.isNotEmpty() -> "Copying ${active.size} ${if (active.size == 1) "file" else "files"}…"
        failed.isNotEmpty() -> "${failed.size} ${if (failed.size == 1) "file needs" else "files need"} attention"
        latest.phase == TransferPhase.Done -> if (latest.kind == TransferKind.Import) "Added to Downloads" else "Saved to Android"
        else -> "Transfer canceled"
    }
    Row(Modifier.fillMaxWidth().padding(top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        AnimatedContent(status, modifier = Modifier.weight(1f), transitionSpec = { fadeIn(tween(260, delayMillis = 70)).togetherWith(fadeOut(tween(140))) }, label = "transfer summary") { label ->
            Text(label, color = palette.textMuted, fontSize = 11.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        PanelButton(if (details) "Hide" else "Details", false, palette) { details = !details }
    }
    AnimatedVisibility(active.isNotEmpty(), enter = expandVertically(tween(260)) + fadeIn(tween(220)), exit = shrinkVertically(tween(300)) + fadeOut(tween(140))) {
        val running = active.firstOrNull { it.phase == TransferPhase.Running }
        val determinate = running != null && running.total > 0
        val progress = animateFloatAsState(
            if (determinate) (running!!.bytes.toDouble() / running.total).toFloat().coerceIn(0f, 1f) else 0f,
            spring(dampingRatio = 1f, stiffness = 180f, visibilityThreshold = PortalProgressRest),
            label = "file copy progress",
        )
        val sweep = if (!determinate && active.isNotEmpty()) {
            rememberInfiniteTransition(label = "file copy indeterminate").animateFloat(
                initialValue = -0.35f,
                targetValue = 1.0f,
                animationSpec = infiniteRepeatable(tween(1150, easing = LinearEasing), RepeatMode.Restart),
                label = "file copy sweep",
            )
        } else null
        Canvas(Modifier.fillMaxWidth().padding(top = 6.dp).height(4.dp)) {
            val r = CornerRadius(size.height / 2f)
            drawRoundRect(palette.trackFill, cornerRadius = r)
            if (determinate) {
                val w = size.width * progress.value
                if (w > 0f) drawRoundRect(palette.accent, size = Size(w, size.height), cornerRadius = r)
            } else {
                val head = (sweep?.value ?: 0f)
                val barStart = (head * size.width).coerceIn(0f, size.width)
                val barEnd = ((head + 0.35f) * size.width).coerceIn(barStart, size.width)
                if (barEnd > barStart) {
                    drawRoundRect(
                        palette.accent,
                        topLeft = Offset(barStart, 0f),
                        size = Size(barEnd - barStart, size.height),
                        cornerRadius = r,
                    )
                }
            }
        }
    }
    AnimatedVisibility(details,
        enter = expandVertically(tween(420, easing = PortalEmphasized)) + fadeIn(tween(300, delayMillis = 110)),
        exit = shrinkVertically(tween(420, easing = PortalEmphasized)) + fadeOut(tween(140))) {
        LazyColumn(Modifier.dissolveBlur(this, radius = 8.dp).fillMaxWidth().heightIn(max = 180.dp)) {
            this.items((active + failed + items.takeLast(5)).distinctBy { it.id }, key = { it.id }) { item ->
                Column(Modifier.fillMaxWidth().padding(vertical = 6.dp)) {
                    Text(item.name, color = palette.textPrimary, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(when (item.phase) {
                            TransferPhase.Queued -> "Waiting…"
                            TransferPhase.Running -> if (item.total > 0) "${formatBytes(item.bytes)} / ${formatBytes(item.total)}" else formatBytes(item.bytes)
                            TransferPhase.Done -> if (item.kind == TransferKind.Import) "Added to Downloads" else "Saved to Android"
                            TransferPhase.Failed -> item.error ?: "Could not copy this file"
                            TransferPhase.Interrupted -> "Interrupted · retry to continue"
                            TransferPhase.Canceling -> "Canceling…"
                            else -> "Canceled"
                        }, Modifier.weight(1f), color = palette.textMuted, fontSize = 11.sp)
                        when (item.phase) {
                            TransferPhase.Queued, TransferPhase.Running -> PanelButton("Cancel", false, palette) { FileTransfers.cancel(item) }
                            TransferPhase.Failed, TransferPhase.Interrupted -> {
                                PanelButton("Dismiss", false, palette) { FileTransfers.dismiss(item) }
                                PanelButton("Retry", false, palette) { FileTransfers.retry(item) }
                            }
                            else -> Unit
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun FileGlyph(color: Color, folder: Boolean) {
    Canvas(Modifier.size(16.dp)) {
        scale(size.width / 18f, size.height / 18f, pivot = Offset.Zero) {
            drawPath(if (folder) FolderGlyphPath else DocumentGlyphPath, color = color, style = FileGlyphStroke)
        }
    }
}

private fun formatBytes(bytes: Long): String = when {
    bytes < 0 -> "Unknown size"
    bytes < 1024 -> "$bytes B"
    bytes < 1024 * 1024 -> String.format(Locale.ROOT, "%.1f KB", bytes / 1024.0)
    bytes < 1024 * 1024 * 1024 -> String.format(Locale.ROOT, "%.1f MB", bytes / (1024.0 * 1024))
    else -> String.format(Locale.ROOT, "%.1f GB", bytes / (1024.0 * 1024 * 1024))
}
