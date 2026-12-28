package app.polarbear.keyboard

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.LocalUtilityContentActiveState
import app.polarbear.setup.PortalPalette

private val HandleHeight = 15.dp
private val Side = 5.dp
/** Narrower than this it is a phone's keyboard; from here on a laptop's. */
private val WideFrom = 560.dp

/** The size of everything, from the room there is. */
private class KeyboardSize(val width: Dp, val strip: Dp, val spec: PlanSpec, val lean: Int)

@Composable
private fun rememberSize(settings: KeyboardSettings, room: Dp, height: Dp): KeyboardSize {
    val density = LocalDensity.current
    val face = TypingEngine.face
    val tall = room < WideFrom
    val shape = if (tall) settings.shapeTall else settings.shapeWide
    val hand = shape == KeyboardShape.Left || shape == KeyboardShape.Right
    val wide = !tall && !hand
    val width = when {
        tall && hand -> room * 0.86f
        hand -> minOf(room, 400.dp)
        else -> minOf(room, 1180.dp)
    }
    val desktopRow = settings.desktopKeys == DesktopKeys.Always || settings.desktopKeys == DesktopKeys.Terminal && face.field == 's'
    val scale = (if (tall) settings.heightTall else settings.heightWide) / 100f
    val short = height < 480.dp
    val strip = if (short) 36.dp else 42.dp
    val gap = if (wide && !short) 6.dp else 5.5.dp
    // Never more of a low screen than leaves the desktop in sight.
    val rows = if (wide) 4f + (if (settings.numberRow) 0.86f else 0f)
        else 4f + (if (desktopRow) 0.78f else 0f) + (if (settings.numberRow) 0.78f else 0f)
    val most = (height * (if (short) 0.66f else 0.6f) - strip - HandleHeight - gap * 5) / rows
    val row = minOf((if (wide) 52.dp else 46.dp) * scale, most).coerceAtLeast(27.dp)
    val several = settings.layouts.size > 1
    val spec = with(density) {
        PlanSpec(
            page = KeyPage.Letters, layout = settings.layout.id, width = (width - Side * 2).toPx(), rowHeight = row.toPx(), gap = gap.toPx(),
            wide = wide, split = if (wide && shape == KeyboardShape.Split) (width * 0.24f).toPx() else 0f,
            numberRow = settings.numberRow, desktopRow = desktopRow, languages = several, hints = settings.hints, field = face.field,
        )
    }
    return KeyboardSize(width, strip, spec, if (shape == KeyboardShape.Left) -1 else if (shape == KeyboardShape.Right) 1 else 0)
}

/** Portal's keyboard: a strip of suggestions and buttons, and the keys or a panel in their place. */
@Composable
internal fun PortalKeyboard(
    palette: PortalPalette,
    room: Dp,
    height: Dp,
    onClose: () -> Unit,
    onSettings: () -> Unit,
    /** Which hand it is for: -1 left, 1 right, 0 both. */
    onLean: (Int) -> Unit,
    grip: Modifier = Modifier,
) {
    val context = LocalContext.current
    val model = remember { KeyboardModel.of(context) }
    val active = LocalUtilityContentActiveState.current
    val size = rememberSize(model.settings, room, height)
    // Before the keys are drawn, so the first frame already has the right ones.
    remember(size.spec, model.settings.holdDelay) { model.fit(size.spec); 0 }
    LaunchedEffect(size.lean) { onLean(size.lean) }
    val emojiSize = with(LocalDensity.current) { EmojiSize.toPx() }
    LaunchedEffect(Unit) { model.readEmoji(emojiSize, palette.textPrimary.toArgb()) }
    val headroom = with(LocalDensity.current) { (size.strip + HandleHeight - 3.dp).toPx() }

    Column(Modifier.width(size.width).inUse(model).padding(horizontal = Side).padding(bottom = Side)) {
        Box(Modifier.fillMaxWidth().height(HandleHeight).then(grip).semantics { contentDescription = "Move keyboard" }) {
            Box(Modifier.align(Alignment.Center).size(34.dp, 4.dp).clip(RoundedCornerShape(2.dp)).background(palette.textPrimary.copy(alpha = 0.2f)))
        }
        KeyboardStrip(model, palette, size.strip, active, onClose, onSettings)
        if (model.panel == KeyboardPanel.Keys) KeyPlane(model, palette, active, headroom)
        else {
            val keys = with(LocalDensity.current) { (model.plan?.height ?: 0f).toDp() }
            Box(Modifier.fillMaxWidth().height(keys)) { KeyboardPanelContent(model, palette, active) }
        }
    }
}

/** Sees every touch first, and takes none. */
private fun Modifier.inUse(model: KeyboardModel) = pointerInput(model) {
    awaitPointerEventScope { while (true) { awaitPointerEvent(PointerEventPass.Initial); model.touched() } }
}

// --- The strip ---------------------------------------------------------------

@Composable
private fun KeyboardStrip(
    model: KeyboardModel, palette: PortalPalette, height: Dp, active: State<Boolean>, onClose: () -> Unit, onSettings: () -> Unit,
) {
    val asking = model.asking
    // Only whether there are any: the words themselves are read where they are drawn.
    val offering by remember { derivedStateOf { TypingEngine.face.suggestions.isNotEmpty() } }
    val tools = model.panel != KeyboardPanel.Keys || model.toolsPinned || !offering
    // What is about to be forgotten, asked once more in place of the suggestions.
    var forgetting by remember { mutableStateOf<TypedSuggestion?>(null) }
    LaunchedEffect(Unit) { snapshotFlow { TypingEngine.face.suggestions }.collect { forgetting = null } }
    Row(Modifier.fillMaxWidth().height(height).padding(bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        when {
            asking != null -> {
                StripButton(Marks.Back, "Back", palette, active) { model.tick(); model.endAsking() }
                Answer(model, asking, palette, active, Modifier.weight(1f))
            }
            model.panel != KeyboardPanel.Keys -> StripButton(Marks.Back, "Letters", palette, active) { model.tick(); model.show(KeyboardPanel.Keys) }
            offering -> StripButton(if (tools) Marks.Back else Marks.Tools, if (tools) "Suggestions" else "Tools", palette, active) {
                model.tick(); model.toolsPinned = !model.toolsPinned
            }
        }
        val word = forgetting
        when {
            asking != null -> {}
            word != null -> {
                Text("Forget “${word.text}”?", Modifier.weight(1f).padding(horizontal = 10.dp), color = palette.textPrimary, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                StripText("Keep", palette, active) { forgetting = null }
                StripText("Forget", palette, active, accent = true) { model.tick(); TypingEngine.pick(TypingEngine.face.suggestions.indexOf(word), forget = true); forgetting = null }
            }
            tools -> Row(
                Modifier.weight(1f).fillMaxHeight().horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.SpaceEvenly, verticalAlignment = Alignment.CenterVertically,
            ) {
                for (tool in model.settings.tools) StripButton(Marks.of(tool), tool.label, palette, active, on = lit(model, tool)) { model.run(tool, onSettings) }
            }
            else -> Suggestions(model, palette, active, Modifier.weight(1f)) { forgetting = it }
        }
        StripButton(Marks.Close, "Close keyboard", palette, active) { model.tick(); onClose() }
    }
}

private fun lit(model: KeyboardModel, tool: KeyboardTool) = when (tool) {
    KeyboardTool.Clipboard -> model.panel == KeyboardPanel.Clipboard
    KeyboardTool.Emoji -> model.panel == KeyboardPanel.Emoji
    KeyboardTool.Editing -> model.panel == KeyboardPanel.Editing
    KeyboardTool.Snippets -> model.panel == KeyboardPanel.Snippets
    KeyboardTool.Shape -> model.panel == KeyboardPanel.Shape
    KeyboardTool.Numbers -> model.panel == KeyboardPanel.Keys && model.page == KeyPage.Numbers
    KeyboardTool.FunctionKeys -> model.panel == KeyboardPanel.Keys && model.page == KeyPage.Desktop
    else -> false
}

/** What there is to pick, drawn: it changes with every letter. */
@Composable
private fun Suggestions(model: KeyboardModel, palette: PortalPalette, active: State<Boolean>, modifier: Modifier, onForget: (TypedSuggestion) -> Unit) {
    val density = LocalDensity.current
    val face = TypingEngine.face
    val press = remember { CellPress() }
    val paints = remember { CellPaints() }
    var size by remember { mutableStateOf(IntSize.Zero) }
    fun label(offer: TypedSuggestion) = if (offer.kind == TypedSuggestion.TYPED && face.composing) "“${offer.text}”" else offer.text
    fun textSize(offer: TypedSuggestion) = with(density) { (if (offer.kind == TypedSuggestion.EMOJI) 20.sp else 15.5.sp).toPx() }
    fun paint(offer: TypedSuggestion) = if (offer.applied) paints.strong else paints.medium
    val padding = with(density) { 6.dp.toPx() }
    // An emoji needs less room than a word. The words have the same, unless one needs more: then
    // the short ones make way for it, and all are a little smaller if that is what it takes.
    var scale = 1f
    fun slots(offers: List<TypedSuggestion>): List<Rect> {
        val shown = offers.take((size.width / with(density) { 96.dp.toPx() }).toInt().coerceIn(3, 7))
        val unit = size.width / shown.sumOf { if (it.kind == TypedSuggestion.EMOJI) 0.5 else 1.0 }.toFloat().coerceAtLeast(1f)
        val widths = shown.map { if (it.kind == TypedSuggestion.EMOJI) unit / 2 else unit }.toFloatArray()
        val needs = shown.map { offer -> paint(offer).apply { this.textSize = textSize(offer) }.measureText(label(offer)) + padding * 2 + 1f }.toFloatArray()
        scale = 1f
        if (needs.indices.any { needs[it] > widths[it] }) {
            var room = size.width.toFloat()
            val edges = needs.size * padding * 2
            scale = ((room - edges) / (needs.sum() - edges)).coerceIn(0.8f, 1f)
            for (at in needs.indices) needs[at] = (needs[at] - padding * 2) * scale + padding * 2 + 1f
            needs.indices.sortedBy { needs[it] }.forEachIndexed { placed, at ->
                widths[at] = minOf(needs[at], room / (needs.size - placed))
                room -= widths[at]
            }
            for (at in widths.indices) widths[at] += room / widths.size
        }
        var x = 0f
        return widths.map { width -> Rect(x, 0f, x + width, size.height.toFloat()).also { x = it.right } }
    }
    fun pick(index: Int) { model.tick(); TypingEngine.pick(index) }
    Box(modifier.fillMaxHeight().onSizeChanged { size = it }) {
        Canvas(
            Modifier.fillMaxSize().cells(
                press, active,
                at = { point -> slots(face.suggestions).indexOfFirst { point.x < it.right } },
                onHold = { index -> face.suggestions.getOrNull(index)?.takeIf { it.kind != TypedSuggestion.EMOJI }?.let { model.tick(); onForget(it) } },
                onTap = ::pick,
            ),
        ) {
            val offers = face.suggestions
            slots(offers).forEachIndexed { index, slot ->
                val offer = offers[index]
                if (index == press.index) drawPress(press, slot, palette.textPrimary, 10.dp.toPx())
                if (index > 0) drawRect(palette.textPrimary.copy(alpha = 0.12f), Offset(slot.left, slot.center.y - 9.dp.toPx()), Size(1.dp.toPx(), 18.dp.toPx()))
                drawLabel(
                    label(offer), slot, textSize(offer) * scale,
                    if (offer.applied) palette.accentText else palette.textPrimary, paint(offer), padding,
                )
            }
        }
        if (rememberExploring().value && size.width > 0) {
            val offers = face.suggestions
            SpokenCells(slots(offers).mapIndexed { index, slot -> SpokenCell(slot, offers[index].text) { pick(index) } })
        }
    }
}

/** What is being typed into the keyboard itself, with the emoji it finds. */
@Composable
private fun Answer(model: KeyboardModel, asking: Asking, palette: PortalPalette, active: State<Boolean>, modifier: Modifier) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically) {
        val text = model.answer
        Text(
            text.ifEmpty { asking.prompt } + if (text.isEmpty()) "" else "▏",
            Modifier.padding(horizontal = 8.dp).then(if (asking == Asking.Emoji && text.isNotEmpty()) Modifier.widthIn(max = 120.dp) else Modifier.weight(1f)),
            color = if (text.isEmpty()) palette.textMuted else palette.textPrimary, fontSize = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        if (asking == Asking.Emoji && text.isNotEmpty()) {
            val found = remember(text, model.emojiTable) { model.emojiTable?.find(text, 40).orEmpty() }
            LazyRow(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                items(found, key = { it.text }) { emoji ->
                    val value = if (emoji.tones) EmojiTable.toned(emoji.text, model.settings.skinTone) else emoji.text
                    StripText(value, palette, active, size = 22) { model.emoji(value) }
                }
            }
        }
    }
}

/** Dims in under a finger, as the keys do. */
@Composable
internal fun Modifier.press(interaction: MutableInteractionSource, palette: PortalPalette, radius: Dp = 10.dp, rest: Color = Color.Transparent): Modifier {
    val pressed by interaction.collectIsPressedAsState()
    val alpha = animateFloatAsState(if (pressed) 1f else 0f, tween(if (pressed) 40 else 160), label = "press")
    return drawBehind {
        val round = CornerRadius(radius.toPx())
        if (rest != Color.Transparent) drawRoundRect(rest, Offset.Zero, Size(size.width, size.height), round)
        if (alpha.value > 0f) drawRoundRect(palette.textPrimary.copy(alpha = 0.12f * alpha.value), Offset.Zero, Size(size.width, size.height), round)
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun StripButton(mark: MarkPath, label: String, palette: PortalPalette, active: State<Boolean>, on: Boolean = false, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    Box(
        Modifier.width(38.dp).fillMaxHeight().press(interaction, palette, rest = if (on) palette.accent.copy(alpha = 0.22f) else Color.Transparent)
            .combinedClickable(interaction, indication = null, role = Role.Button) { if (active.value) onClick() }
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) { MarkIcon(mark, if (on) palette.accentText else palette.textSecondary, size = 20.dp) }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun StripText(text: String, palette: PortalPalette, active: State<Boolean>, accent: Boolean = false, size: Int = 14, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    Box(
        Modifier.fillMaxHeight().press(interaction, palette)
            .combinedClickable(interaction, indication = null, role = Role.Button) { if (active.value) onClick() }
            .padding(horizontal = 9.dp),
        contentAlignment = Alignment.Center,
    ) { Text(text, color = if (accent) palette.accentText else palette.textPrimary, fontSize = size.sp, fontWeight = FontWeight.SemiBold, maxLines = 1) }
}
