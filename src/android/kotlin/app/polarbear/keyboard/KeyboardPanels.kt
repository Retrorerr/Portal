package app.polarbear.keyboard

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.SettingsToggle
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.components.SlidingSegmentedControl
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

@Composable
internal fun KeyboardPanelContent(panel: KeyboardPanel, model: KeyboardModel, palette: PortalPalette, active: State<Boolean>) {
    when (panel) {
        KeyboardPanel.Keys -> {}
        KeyboardPanel.Emoji -> EmojiPanel(model, palette, active)
        KeyboardPanel.Clipboard -> ClipboardPanel(model, palette, active)
        KeyboardPanel.Editing -> EditingPanel(model, palette, active)
        KeyboardPanel.Snippets -> SnippetsPanel(model, palette, active)
        KeyboardPanel.Shape -> ShapePanel(model, palette)
    }
}

/** A key in a panel. One that repeats goes on while it is held. */
@Composable
private fun PanelKey(
    palette: PortalPalette, active: State<Boolean>, label: String, modifier: Modifier = Modifier, mark: MarkPath? = null, text: String? = null,
    on: Boolean = false, repeats: Boolean = false, onPress: () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val press by rememberUpdatedState(onPress)
    val colors = remember(palette) { KeyColors(palette, true) }
    Column(
        modifier.press(interaction, palette, rest = if (on) colors.latched else colors.key)
            .pointerInput(repeats) {
                coroutineScope {
                    awaitEachGesture {
                        val down = awaitFirstDown()
                        if (!active.value) return@awaitEachGesture
                        val held = androidx.compose.foundation.interaction.PressInteraction.Press(down.position)
                        interaction.tryEmit(held)
                        press()
                        val again = if (repeats) launch { delay(380); while (true) { press(); delay(45) } } else null
                        waitForUpOrCancellation()
                        again?.cancel()
                        interaction.tryEmit(androidx.compose.foundation.interaction.PressInteraction.Release(held))
                    }
                }
            }
            .semantics { contentDescription = label; role = Role.Button; this.onClickLabel(label) { press() } },
        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center,
    ) {
        if (mark != null) MarkIcon(mark, if (on) palette.accentText else palette.textPrimary, size = 20.dp)
        if (text != null) Text(text, Modifier.padding(top = if (mark != null) 3.dp else 0.dp), color = if (on) palette.accentText else palette.textSecondary, fontSize = 11.5.sp, fontWeight = FontWeight.Medium, maxLines = 1)
    }
}

private fun androidx.compose.ui.semantics.SemanticsPropertyReceiver.onClickLabel(label: String, action: () -> Unit) {
    this[androidx.compose.ui.semantics.SemanticsActions.OnClick] = androidx.compose.ui.semantics.AccessibilityAction(label) { action(); true }
}

/** Letters, and Backspace, under every panel that has no keys of its own. */
@Composable
private fun PanelFoot(model: KeyboardModel, palette: PortalPalette, active: State<Boolean>, content: @Composable RowScope.() -> Unit) {
    Row(Modifier.fillMaxWidth().height(42.dp).padding(top = 5.dp), horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        PanelKey(palette, active, "Letters", Modifier.width(54.dp).fillMaxHeight(), text = "ABC") { model.tick(); model.show(KeyboardPanel.Keys) }
        Row(Modifier.weight(1f).fillMaxHeight(), verticalAlignment = Alignment.CenterVertically, content = content)
        PanelKey(palette, active, "Backspace", Modifier.width(54.dp).fillMaxHeight(), mark = Marks.Backspace, repeats = true) { model.tick(); model.erase() }
    }
}

// --- Emoji -----------------------------------------------------------------

internal val EmojiSize = 25.sp
internal const val RECENT_EMOJI = 24
private val GroupFaces = listOf("🙂", "👋", "🐻", "🍔", "🚗", "⚽", "💡", "❤️", "🏁")

/** Every emoji in rows, under the names of their groups. One drawing, of which only the rows in sight are drawn. */
private class EmojiSheet(private val recent: List<Emoji>, val groups: List<EmojiGroup>) {
    class Row(val top: Float, val heading: String?, val faces: List<Emoji>)
    var rows = emptyList<Row>(); private set
    /** Where each of [groups] starts. */
    var starts = emptyList<Int>(); private set
    var height = 0; private set
    var rowHeight = 0f; private set
    private var width = 0
    private var columns = 1
    /** Rows to paint before they come into sight: as many on a wide screen as fit in memory. */
    val ahead get() = (120 / columns).coerceIn(2, 12)

    fun arrange(width: Int, density: Density) = with(density) {
        if (width == this@EmojiSheet.width) return@with
        this@EmojiSheet.width = width
        columns = (width / 42.dp.toPx()).toInt().coerceAtLeast(1)
        rowHeight = 43.dp.toPx()
        var top = 0f
        val lines = mutableListOf<Row>()
        fun group(name: String, faces: List<Emoji>) {
            lines += Row(top, name, emptyList()); top += 26.dp.toPx()
            for (some in faces.chunked(columns)) { lines += Row(top, null, some); top += rowHeight }
        }
        if (recent.isNotEmpty()) group("Recent", recent)
        starts = groups.map { group -> top.toInt().also { group(group.name, group.emoji) } }
        rows = lines
        height = top.toInt()
    }

    fun rowAt(y: Float): Int = rows.binarySearchBy(y) { it.top }.let { if (it >= 0) it else (-it - 2).coerceAtLeast(0) }
    /** The number of the emoji there, or -1. */
    fun at(point: Offset): Int {
        val row = rowAt(point.y)
        val column = (point.x * columns / width.coerceAtLeast(1)).toInt()
        return if (column in rows.getOrNull(row)?.faces.orEmpty().indices) row * columns + column else -1
    }
    fun emoji(number: Int): Emoji? = rows.getOrNull(number / columns)?.faces?.getOrNull(number % columns)
    fun number(row: Int, column: Int) = row * columns + column
    fun cell(row: Row, column: Int) = Rect(Offset(column * width.toFloat() / columns, row.top), Size(width.toFloat() / columns, rowHeight))
}

@Composable
private fun EmojiPanel(model: KeyboardModel, palette: PortalPalette, active: State<Boolean>) {
    val table = model.emojiTable
    val scroll = rememberScrollState()
    val scope = rememberCoroutineScope()
    // As it was when the panel opened, so nothing moves under the finger.
    val recent = remember { model.settings.recentEmoji.take(RECENT_EMOJI).map { Emoji(it, "", "", false) } }
    val sheet = remember(table) { EmojiSheet(recent, table?.groups.orEmpty()) }
    var toning by remember { mutableStateOf<Emoji?>(null) }
    val paints = remember { CellPaints() }
    val press = remember { CellPress() }
    val exploring = rememberExploring().value
    val pictures = model.pictures
    val face = with(LocalDensity.current) { EmojiSize.toPx() }
    remember(face, palette.textPrimary) { pictures.fit(face, palette.textPrimary.toArgb()); 0 }
    LaunchedEffect(sheet, face, palette.textPrimary) {
        var before = 0
        snapshotFlow { if (scroll.viewportSize == 0) IntRange.EMPTY else sheet.rowAt(scroll.value.toFloat())..sheet.rowAt((scroll.value + scroll.viewportSize).toFloat()) }
            .collectLatest { seen ->
                if (seen.isEmpty()) return@collectLatest
                val ahead = seen.last + 1..seen.last + sheet.ahead
                val behind = seen.first - 1 downTo seen.first - sheet.ahead
                val order = seen + if (seen.first >= before) ahead + behind else behind + ahead
                before = seen.first
                withContext(Dispatchers.Default) {
                    for (index in order) {
                        ensureActive()
                        sheet.rows.getOrNull(index)?.let { row -> pictures.make(row.faces.map(model::toned)) }
                    }
                }
            }
    }
    Column(Modifier.fillMaxSize()) {
        // While a scroll moves, Android's accessibility re-reads all there is to say with every
        // frame, for any service that is on. Only a screen reader has a use for the emoji.
        Box(Modifier.weight(1f).fillMaxWidth().then(if (exploring) Modifier else Modifier.clearAndSetSemantics {})) { Box(Modifier.fillMaxSize().verticalScroll(scroll)) {
            Canvas(
                Modifier.layout { measurable, constraints ->
                    sheet.arrange(constraints.maxWidth, this)
                    val drawing = measurable.measure(Constraints.fixed(constraints.maxWidth, sheet.height))
                    layout(drawing.width, drawing.height) { drawing.place(0, 0) }
                }.cells(
                    press, active,
                    at = sheet::at,
                    onHold = { sheet.emoji(it)?.takeIf(Emoji::tones)?.let { emoji -> model.tick(); toning = emoji } },
                    onTap = { sheet.emoji(it)?.let { emoji -> model.emoji(model.toned(emoji)) } },
                ),
            ) {
                val end = scroll.value + scroll.viewportSize
                val canvas = drawContext.canvas.nativeCanvas
                for (index in sheet.rowAt(scroll.value.toFloat())..sheet.rows.lastIndex) {
                    val row = sheet.rows[index]
                    if (row.top >= end) break
                    if (row.heading != null) {
                        val size = 11.5.sp.toPx()
                        paints.strong.textSize = size
                        val cell = Rect(Offset(6.dp.toPx(), row.top + 5.dp.toPx()), Size(paints.strong.measureText(row.heading) + 1f, 21.dp.toPx()))
                        drawLabel(row.heading, cell, size, palette.textMuted, paints.strong)
                    }
                    row.faces.forEachIndexed { column, emoji ->
                        val cell = sheet.cell(row, column)
                        if (press.index == sheet.number(index, column)) drawPress(press, cell, palette.textPrimary, 10.dp.toPx())
                        pictures.orLater(model.toned(emoji))?.let { picture ->
                            canvas.drawBitmap(picture, (cell.center.x - picture.width / 2f).roundToInt().toFloat(), (cell.center.y - picture.height / 2f).roundToInt().toFloat(), null)
                        }
                    }
                }
            }
            if (exploring) {
                val seen by remember(sheet) { derivedStateOf { sheet.rowAt(scroll.value.toFloat())..sheet.rowAt((scroll.value + scroll.viewportSize).toFloat()) } }
                SpokenCells(
                    sheet.rows.slice(seen.first..minOf(seen.last, sheet.rows.lastIndex)).flatMap { row ->
                        row.faces.mapIndexed { column, emoji -> SpokenCell(sheet.cell(row, column), emoji.name.ifEmpty { model.toned(emoji) }) { model.emoji(model.toned(emoji)) } }
                    },
                    Modifier.matchParentSize(),
                )
            }
        } }
        val tones = toning
        PanelFoot(model, palette, active) {
            if (tones != null) {
                for (tone in 0..5) {
                    val value = EmojiTable.toned(tones.text, tone)
                    Box(Modifier.weight(1f).fillMaxHeight(), contentAlignment = Alignment.Center) {
                        StripText(value, palette, active, size = 21) { model.settings.skinTone = tone; model.emoji(value); toning = null }
                    }
                }
            } else {
                StripButton(Marks.Search, "Search emoji", palette, active) { model.tick(); model.ask(Asking.Emoji) }
                EmojiGroups(sheet, scroll, palette, paints, active, exploring) { model.tick(); scope.launch { scroll.scrollTo(sheet.starts[it]) } }
            }
        }
    }
}

/** A face for each group; the one in sight is marked. */
@Composable
private fun RowScope.EmojiGroups(
    sheet: EmojiSheet, scroll: ScrollState, palette: PortalPalette, paints: CellPaints, active: State<Boolean>, exploring: Boolean, onTap: (Int) -> Unit,
) {
    val press = remember { CellPress() }
    var size by remember { mutableStateOf(IntSize.Zero) }
    val count = sheet.groups.size
    fun cell(index: Int) = Rect(Offset(index * size.width.toFloat() / count, 0f), Size(size.width.toFloat() / count, size.height.toFloat()))
    val current = remember(sheet) { derivedStateOf { sheet.starts.indexOfLast { it <= scroll.value + sheet.rowHeight } } }
    Box(Modifier.weight(1f).fillMaxHeight().onSizeChanged { size = it }) {
        Canvas(
            Modifier.fillMaxSize().cells(press, active, at = { (it.x * count / size.width.coerceAtLeast(1)).toInt().takeIf { index -> index in 0 until count } ?: -1 }, onTap = onTap),
        ) {
            for (index in 0 until count) {
                val radius = 10.dp.toPx()
                if (index == current.value) drawRoundRect(palette.textPrimary.copy(alpha = 0.1f), cell(index).topLeft, cell(index).size, CornerRadius(radius))
                if (index == press.index) drawPress(press, cell(index), palette.textPrimary, radius)
                drawLabel(GroupFaces.getOrElse(index) { "•" }, cell(index), 15.sp.toPx(), palette.textPrimary, paints.medium)
            }
        }
        if (exploring && size.width > 0) SpokenCells(sheet.groups.mapIndexed { index, group -> SpokenCell(cell(index), group.name) { onTap(index) } })
    }
}

// --- Clipboard and snippets ----------------------------------------------------

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun TextRow(text: String, palette: PortalPalette, active: State<Boolean>, onClick: () -> Unit, buttons: @Composable RowScope.() -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val colors = remember(palette) { KeyColors(palette, true) }
    Row(
        Modifier.fillMaxWidth().padding(bottom = 5.dp).heightIn(min = 44.dp).height(IntrinsicSize.Min).press(interaction, palette, rest = colors.key)
            .combinedClickable(interaction, indication = null, role = Role.Button) { if (active.value) onClick() },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text.trim(), Modifier.weight(1f).padding(horizontal = 12.dp, vertical = 9.dp),
            color = palette.textPrimary, fontSize = 13.5.sp, lineHeight = 18.sp, maxLines = 2, overflow = TextOverflow.Ellipsis,
        )
        buttons()
    }
}

@Composable
private fun Nothing(title: String, detail: String, palette: PortalPalette, modifier: Modifier = Modifier) {
    Column(modifier.fillMaxWidth().padding(horizontal = 24.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
        Text(title, color = palette.textPrimary, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center)
        Text(detail, Modifier.padding(top = 4.dp), color = palette.textSecondary, fontSize = 12.5.sp, lineHeight = 17.sp, textAlign = TextAlign.Center)
    }
}

@Composable
private fun ClipboardPanel(model: KeyboardModel, palette: PortalPalette, active: State<Boolean>) {
    val clips = model.clips
    Column(Modifier.fillMaxSize()) {
        if (clips.pinned.isEmpty() && clips.recent.isEmpty()) {
            if (model.settings.clipboardHistory) Nothing("Nothing copied yet", "Text you copy in Linux or Android shows here until Portal closes. Pin what you want to keep.", palette, Modifier.weight(1f))
            else Nothing("Clipboard history is off", "Turn it on in the keyboard's settings.", palette, Modifier.weight(1f))
        } else LazyColumn(Modifier.weight(1f).fillMaxWidth()) {
            items(clips.pinned, key = { "pinned $it" }) { text ->
                TextRow(text, palette, active, { model.tick(); model.put(text) }) { StripButton(Marks.Pin, "Unpin", palette, active, on = true) { model.tick(); clips.pin(text, false) } }
            }
            items(clips.recent, key = { "recent $it" }) { text ->
                TextRow(text, palette, active, { model.tick(); model.put(text) }) {
                    StripButton(Marks.Pin, "Pin", palette, active) { model.tick(); clips.pin(text, true) }
                    StripButton(Marks.Close, "Remove", palette, active) { model.tick(); clips.remove(text) }
                }
            }
        }
        PanelFoot(model, palette, active) {
            Spacer(Modifier.weight(1f))
            StripText("Paste", palette, active) { model.tick(); model.paste() }
            if (clips.recent.isNotEmpty()) StripText("Clear", palette, active) { model.tick(); clips.clear() }
            Spacer(Modifier.weight(1f))
        }
    }
}

@Composable
private fun SnippetsPanel(model: KeyboardModel, palette: PortalPalette, active: State<Boolean>) {
    val snippets = model.settings.snippets
    Column(Modifier.fillMaxSize()) {
        if (snippets.isEmpty()) Nothing("Text you type often", "An address, a greeting or a command, one tap away.", palette, Modifier.weight(1f))
        else LazyColumn(Modifier.weight(1f).fillMaxWidth()) {
            items(snippets, key = { it }) { text ->
                TextRow(text, palette, active, { model.tick(); model.put(text) }) {
                    StripButton(Marks.Bin, "Delete", palette, active) { model.tick(); model.settings.snippets = snippets - text }
                }
            }
        }
        PanelFoot(model, palette, active) {
            Spacer(Modifier.weight(1f))
            StripText("New snippet", palette, active, accent = true) { model.tick(); model.ask(Asking.Snippet) }
            val copied = model.clips.recent.firstOrNull()
            if (copied != null && copied !in snippets) StripText("Add copied text", palette, active) { model.tick(); model.settings.snippets = listOf(copied) + snippets }
            Spacer(Modifier.weight(1f))
        }
    }
}

// --- Cursor and editing ----------------------------------------------------------

@Composable
private fun EditingPanel(model: KeyboardModel, palette: PortalPalette, active: State<Boolean>) {
    var selecting by remember { mutableStateOf(false) }
    fun go(vararg codes: Int) { model.tick(); if (selecting) model.chord(42, *codes) else model.chord(*codes) }
    val fill = Modifier.fillMaxHeight()
    Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        Column(Modifier.weight(3f), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                PanelKey(palette, active, "Word left", fill.weight(1f), text = "Word ←", repeats = true) { go(29, 105) }
                PanelKey(palette, active, "Up", fill.weight(1f), mark = Marks.Up, repeats = true) { go(103) }
                PanelKey(palette, active, "Word right", fill.weight(1f), text = "Word →", repeats = true) { go(29, 106) }
            }
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                PanelKey(palette, active, "Left", fill.weight(1f), mark = Marks.Left, repeats = true) { go(105) }
                PanelKey(palette, active, "Select", fill.weight(1f), text = "Select", on = selecting) { model.tick(); selecting = !selecting }
                PanelKey(palette, active, "Right", fill.weight(1f), mark = Marks.Right, repeats = true) { go(106) }
            }
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                PanelKey(palette, active, "Home", fill.weight(1f), text = "Home") { go(102) }
                PanelKey(palette, active, "Down", fill.weight(1f), mark = Marks.Down, repeats = true) { go(108) }
                PanelKey(palette, active, "End", fill.weight(1f), text = "End") { go(107) }
            }
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                PanelKey(palette, active, "Letters", fill.weight(1f), text = "ABC") { model.tick(); model.show(KeyboardPanel.Keys) }
                PanelKey(palette, active, "Page up", fill.weight(1f), text = "PgUp", repeats = true) { go(104) }
                PanelKey(palette, active, "Page down", fill.weight(1f), text = "PgDn", repeats = true) { go(109) }
            }
        }
        Column(Modifier.weight(2f), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                PanelKey(palette, active, "Select all", fill.weight(1f), Marks.SelectAll, "All") { model.run(KeyboardTool.SelectAll) {}; selecting = false }
                PanelKey(palette, active, "Cut", fill.weight(1f), Marks.Cut, "Cut") { model.tick(); model.cut(); selecting = false }
            }
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                PanelKey(palette, active, "Copy", fill.weight(1f), Marks.Copy, "Copy") { model.tick(); model.copy(); selecting = false }
                PanelKey(palette, active, "Paste", fill.weight(1f), Marks.Paste, "Paste") { model.tick(); model.paste(); selecting = false }
            }
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                PanelKey(palette, active, "Undo", fill.weight(1f), Marks.Undo, "Undo", repeats = true) { model.run(KeyboardTool.Undo) {} }
                PanelKey(palette, active, "Redo", fill.weight(1f), Marks.Redo, "Redo", repeats = true) { model.run(KeyboardTool.Redo) {} }
            }
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                PanelKey(palette, active, "Delete", fill.weight(1f), text = "Del", repeats = true) { model.tick(); model.chord(111) }
                PanelKey(palette, active, "Backspace", fill.weight(1f), mark = Marks.Backspace, repeats = true) { model.tick(); model.chord(14) }
            }
        }
    }
}

// --- Shape and size -----------------------------------------------------------------

@Composable
private fun ShapePanel(model: KeyboardModel, palette: PortalPalette) {
    val settings = model.settings
    BoxWithConstraints(Modifier.fillMaxSize()) {
        // The panel is as wide as the keys, so it says which of the two sizes is in use.
        val tall = model.plan?.spec?.wide != true && androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp < 600
        Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 8.dp)) {
            if (tall) SlidingSegmentedControl(listOf(KeyboardShape.Left, KeyboardShape.Whole, KeyboardShape.Right), settings.shapeTall, { settings.shapeTall = it }, { it.label }, palette, height = 42.dp)
            else SlidingSegmentedControl(listOf(KeyboardShape.Left, KeyboardShape.Whole, KeyboardShape.Split, KeyboardShape.Right), settings.shapeWide, { settings.shapeWide = it }, { it.label }, palette, height = 42.dp)
            app.polarbear.setup.components.SliderRow(
                "Height", (if (tall) settings.heightTall else settings.heightWide).toFloat(), 75f..140f,
                "${if (tall) settings.heightTall else settings.heightWide}%", palette,
                { value -> val next = Math.round(value / 5f) * 5; if (tall) settings.heightTall = next else settings.heightWide = next }, {},
            )
            SettingsToggle("Number row", null, settings.numberRow, palette) { settings.numberRow = it }
            SettingsToggle("Key borders", null, settings.borders, palette) { settings.borders = it }
        }
    }
}
