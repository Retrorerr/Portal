package app.polarbear

import androidx.compose.animation.*
import androidx.compose.animation.core.*
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalViewConfiguration
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.components.PortalEmphasized
import app.polarbear.setup.components.PortalEmphasizedDecelerate
import app.polarbear.setup.components.PortalGlyph
import app.polarbear.setup.components.PortalIcon
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private enum class KeyboardPage { Letters, Symbols, Numpad }

private val KeyCapShape = RoundedCornerShape(10.dp)
private val KeyLockShape = RoundedCornerShape(2.dp)
private val NumpadTopRow = listOf(DesktopKey("Tab", 15), DesktopKey("Shift", 42), DesktopKey("⌫", 14))
private val NumbersWithBackspaceRow = DesktopKeyboardLayout.numbers + DesktopKey("⌫", 14, weight = 1.5f)
private val FunctionRowsSix = DesktopKeyboardLayout.functions.chunked(6)
private val FunctionRowsTwelve = DesktopKeyboardLayout.functions.chunked(12)

private val KeyboardShortcuts = listOf(
    "Copy" to intArrayOf(29, 46), "Paste" to intArrayOf(29, 47), "Cut" to intArrayOf(29, 45),
    "Undo" to intArrayOf(29, 44), "Redo" to intArrayOf(29, 42, 44), "Select all" to intArrayOf(29, 30),
    "Save" to intArrayOf(29, 31), "Find" to intArrayOf(29, 33), "Switch app" to intArrayOf(56, 15),
    "Terminal" to intArrayOf(29, 56, 20), "Copy in terminal" to intArrayOf(29, 42, 46),
    "Paste in terminal" to intArrayOf(29, 42, 47), "Close app" to intArrayOf(56, 62), "Desktop" to intArrayOf(125, 32),
)

/** Typing stays in place; the desktop keys unfold beneath it in their own tray. */
@Composable
internal fun UtilityKeyboard(
    palette: PortalPalette,
    width: Dp,
    height: Dp,
    onClose: () -> Unit,
    onMinimize: () -> Unit,
    grip: Modifier = Modifier,
) {
    // Keys read activeState in their handlers, so toggling active at the end
    // of a morph only updates the header & scroll flags instead of recomposing all 55+ keys.
    val activeState = LocalUtilityContentActiveState.current
    var expanded by remember { mutableStateOf(false) }
    var page by remember { mutableStateOf(KeyboardPage.Letters) }
    val keyboard = SessionControls.desktopKeyboard
    val shift = remember {
        derivedStateOf {
            SessionControls.desktopKeyboardRevision
            keyboard.level(42) > 0 || keyboard.level(54) > 0
        }
    }
    val caps = remember { derivedStateOf { SessionControls.desktopKeyboardRevision; keyboard.capsLock } }
    val fontScale = LocalDensity.current.fontScale.coerceAtLeast(1f)
    val keyHeight = minOf(48.dp * fontScale.coerceAtMost(1.4f), (height - 88.dp) / 5).coerceAtLeast(32.dp)
    val keyText = (if (width < 440.dp) 12f else 14f).sp
    val keyboardWidth = minOf(width, 760.dp)
    val keyPadding = 6.dp
    val rowWidth = (keyboardWidth - keyPadding * 2).coerceAtLeast(0.dp)
    // On landscape phones (height ~279dp), Extra tray and Numpad (7 rows) exceed one viewport.
    val shortWindow = height < 316.dp
    val outerScrolls = shortWindow || page == KeyboardPage.Numpad || expanded
    DisposableEffect(Unit) { onDispose { if (activeState.value) keyboard.reset() } }
    LaunchedEffect(activeState) { snapshotFlow { activeState.value }.collect { if (!it) keyboard.reset() } }
    fun select(next: KeyboardPage) { keyboard.reset(); page = if (page == next) KeyboardPage.Letters else next }

    Column(Modifier.width(keyboardWidth).heightIn(max = height)) {
        KeyboardHeader(
            palette = palette,
            compactTitle = width < 440.dp,
            page = page,
            expanded = expanded,
            activeState = activeState,
            onSelect = ::select,
            onToggleExpanded = { expanded = !expanded },
            onMinimize = onMinimize,
            onClose = onClose,
        )
        val outerScroll = rememberScrollState()
        Column(
            Modifier
                .weight(1f, fill = false)
                .verticalScroll(outerScroll, enabled = outerScrolls && activeState.value)
                .padding(horizontal = keyPadding),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            AnimatedContent(
                page,
                transitionSpec = {
                    (fadeIn(tween(240, delayMillis = 80, easing = PortalEmphasizedDecelerate)) +
                        scaleIn(tween(300, easing = PortalEmphasized), initialScale = 0.985f))
                        .togetherWith(fadeOut(tween(100)))
                        .using(SizeTransform { _, _ -> spring(dampingRatio = 1f, stiffness = 380f) })
                },
                label = "keyboard layout",
            ) { shown ->
                val acceptsKeys = { activeState.value && shown == page }
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    if (shown == KeyboardPage.Numpad) {
                        KeyboardRow(
                            NumpadTopRow,
                            palette, keyboard, shift, caps, acceptsKeys, rowWidth, keyHeight, keyText,
                            deferPress = outerScrolls,
                        )
                        DesktopKeyboardLayout.numpad.forEach { row ->
                            KeyboardRow(
                                row, palette, keyboard, shift, caps, acceptsKeys, rowWidth, keyHeight, keyText,
                                "Numpad ", deferPress = outerScrolls,
                            )
                        }
                    } else {
                        KeyboardRow(
                            NumbersWithBackspaceRow,
                            palette, keyboard, shift, caps, acceptsKeys, rowWidth, keyHeight, keyText,
                            deferPress = shortWindow,
                        )
                        val rows = if (shown == KeyboardPage.Symbols) DesktopKeyboardLayout.symbols else DesktopKeyboardLayout.letters
                        rows.forEach { row ->
                            KeyboardRow(
                                row, palette, keyboard, shift, caps, acceptsKeys, rowWidth, keyHeight, keyText,
                                deferPress = shortWindow,
                            )
                        }
                    }
                }
            }
            val typing = remember(activeState) { { activeState.value } }
            KeyboardRow(
                DesktopKeyboardLayout.bottom,
                palette, keyboard, shift, caps, typing, rowWidth, keyHeight, keyText,
                deferPress = shortWindow,
            )
            AnimatedVisibility(
                expanded,
                enter = expandVertically(spring(dampingRatio = 1f, stiffness = 380f), expandFrom = Alignment.Top) + fadeIn(tween(240, delayMillis = 80)),
                exit = shrinkVertically(spring(dampingRatio = 1f, stiffness = 380f), shrinkTowards = Alignment.Top) + fadeOut(tween(120)),
            ) {
                KeyboardExtraTray(
                    palette = palette,
                    keyboard = keyboard,
                    shift = shift,
                    caps = caps,
                    activeState = activeState,
                    expanded = expanded,
                    width = width,
                    height = height,
                    rowWidth = rowWidth,
                    keyHeight = keyHeight,
                    keyText = keyText,
                    nestedScroll = !shortWindow,
                )
            }
        }
        Box(grip.fillMaxWidth().height(24.dp).semantics { contentDescription = "Move keyboard" }, contentAlignment = Alignment.Center) {
            Box(Modifier.width(58.dp).height(4.dp).clip(KeyLockShape).background(palette.textMuted.copy(alpha = 0.5f)))
        }
    }
}

@Composable
private fun KeyboardHeader(
    palette: PortalPalette,
    compactTitle: Boolean,
    page: KeyboardPage,
    expanded: Boolean,
    activeState: State<Boolean>,
    onSelect: (KeyboardPage) -> Unit,
    onToggleExpanded: () -> Unit,
    onMinimize: () -> Unit,
    onClose: () -> Unit,
) {
    val active = activeState.value
    Row(
        Modifier.fillMaxWidth().heightIn(min = 44.dp).padding(horizontal = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Text(
            if (compactTitle) "Keyboard" else "Desktop keyboard",
            Modifier.weight(1f),
            color = palette.textPrimary,
            fontSize = 12.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        KeyboardAction(if (page == KeyboardPage.Symbols) "ABC" else "#+=", "Symbols", palette, active, page == KeyboardPage.Symbols) {
            onSelect(KeyboardPage.Symbols)
        }
        KeyboardAction("123", "Number pad", palette, active, page == KeyboardPage.Numpad) {
            onSelect(KeyboardPage.Numpad)
        }
        KeyboardAction(if (expanded) "−" else "+", "Extra desktop keys", palette, active, expanded, onClick = onToggleExpanded)
        KeyboardAction("", "Minimise keyboard", palette, active, onClick = onMinimize, glyph = {
            PortalIcon(PortalGlyph.Minimize, palette.textPrimary, size = 16.dp)
        })
        KeyboardAction("", "Close keyboard", palette, active, onClick = onClose, glyph = {
            PortalIcon(PortalGlyph.Close, palette.textPrimary, size = 16.dp)
        })
    }
}

@Composable
private fun KeyboardExtraTray(
    palette: PortalPalette,
    keyboard: DesktopKeyboardState,
    shift: State<Boolean>,
    caps: State<Boolean>,
    activeState: State<Boolean>,
    expanded: Boolean,
    width: Dp,
    height: Dp,
    rowWidth: Dp,
    keyHeight: Dp,
    keyText: TextUnit,
    nestedScroll: Boolean,
) {
    val active = activeState.value
    val trayKeys = remember(activeState, expanded) { { activeState.value && expanded } }
    val functionRows = if (width < 500.dp) FunctionRowsSix else FunctionRowsTwelve
    val trayModifier = if (nestedScroll) {
        Modifier
            .heightIn(max = (height - keyHeight * 5 - 92.dp).coerceAtLeast(110.dp))
            .verticalScroll(rememberScrollState(), enabled = active && expanded)
            .padding(top = 4.dp)
    } else {
        Modifier.padding(top = 4.dp)
    }
    Column(trayModifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Row(
            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState(), enabled = active && expanded),
            horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
            KeyboardShortcuts.forEach { (label, codes) ->
                KeyboardAction(label, label, palette, active && expanded) { keyboard.shortcut(*codes) }
            }
        }
        functionRows.forEach { row ->
            KeyboardRow(row, palette, keyboard, shift, caps, trayKeys, rowWidth, keyHeight, keyText, deferPress = true)
        }
        KeyboardRow(DesktopKeyboardLayout.navigation, palette, keyboard, shift, caps, trayKeys, rowWidth, keyHeight, keyText, deferPress = true)
        KeyboardRow(DesktopKeyboardLayout.system, palette, keyboard, shift, caps, trayKeys, rowWidth, keyHeight, keyText, deferPress = true)
        Text(
            "Modifiers: tap for the next key · tap twice to lock · tap again to release. Hold for chords. Layout follows desktop XKB.",
            Modifier.padding(horizontal = 5.dp, vertical = 4.dp),
            color = palette.textMuted,
            fontSize = 11.sp,
        )
    }
}

/** The minimised keyboard: out of the way until tapped, and movable like the keyboard itself. */
@Composable
internal fun UtilityKeyboardChip(palette: PortalPalette, grip: Modifier, onRestore: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val press = animateFloatAsState(if (pressed) 0.94f else 1f, spring(dampingRatio = 0.85f, stiffness = 650f), label = "keyboard chip press")
    Box(
        grip.size(56.dp)
            .graphicsLayer { scaleX = press.value; scaleY = press.value }
            .clickable(
                interactionSource = interaction,
                indication = null,
                enabled = LocalUtilityContentActive.current,
                role = Role.Button,
                onClickLabel = "Show keyboard",
                onClick = onRestore,
            )
            .semantics { contentDescription = "Show keyboard" },
        contentAlignment = Alignment.Center,
    ) {
        PortalIcon(PortalGlyph.Keyboard, palette.textPrimary, size = 22.dp)
    }
}

@Composable
private fun KeyboardRow(
    keys: List<DesktopKey>,
    palette: PortalPalette,
    state: DesktopKeyboardState,
    shift: State<Boolean>,
    caps: State<Boolean>,
    active: () -> Boolean,
    width: Dp,
    height: Dp,
    textSize: TextUnit,
    prefix: String = "",
    deferPress: Boolean = false,
) {
    val spacing = 3.dp
    // Fit labels using the keyboard's known width so layout can measure the
    // ordinary Row without composing keys on the first opening frame.
    val totalWeight = remember(keys) { keys.sumOf { it.weight.toDouble() }.toFloat() }
    val keySpace = (width - spacing * (keys.size - 1)).coerceAtLeast(0.dp)
    // Each row records its own display list: a keystroke redraws its row, and
    // the page's other changes never make every key redraw on the frame it reappears.
    Row(Modifier.fillMaxWidth().graphicsLayer(), horizontalArrangement = Arrangement.spacedBy(spacing)) {
        keys.forEach { key ->
            key(key.code) {
                DesktopKeyboardKey(
                    key, palette, state, shift, caps, active, Modifier.weight(key.weight).height(height),
                    keySpace * (key.weight / totalWeight), textSize, prefix, deferPress,
                )
            }
        }
    }
}

@Composable
private fun DesktopKeyboardKey(
    key: DesktopKey,
    palette: PortalPalette,
    state: DesktopKeyboardState,
    shift: State<Boolean>,
    caps: State<Boolean>,
    active: () -> Boolean,
    modifier: Modifier,
    keyWidth: Dp,
    textSize: TextUnit,
    prefix: String,
    deferPress: Boolean,
) {
    val modifierKey = key.code in DesktopKeyboardLayout.modifiers
    val canLock = modifierKey || key.code in DesktopKeyboardLayout.lockKeys
    val level = if (canLock) {
        remember(state, key.code) {
            derivedStateOf { SessionControls.desktopKeyboardRevision; state.level(key.code) }
        }.value
    } else 0
    val pressed by remember(state, key.code) { derivedStateOf { SessionControls.desktopKeyboardRevision; state.isPressed(key.code) } }
    // Observe Shift and Caps only on keys whose labels can change.
    val uppercase = when {
        key.shifted == key.label -> false
        key.label.length == 1 && key.label[0] in 'a'..'z' -> shift.value.xor(caps.value)
        else -> shift.value
    }
    val label = if (uppercase) key.shifted else key.label
    val description = prefix + when (key.code) {
        14 -> "Backspace"; 58 -> "Caps lock"; 105 -> "Left arrow"; 103 -> "Up arrow"; 108 -> "Down arrow"; 106 -> "Right arrow"
        // Spell out the cap abbreviations so TalkBack doesn't read them letter by letter.
        1 -> "Escape"; 29 -> "Control"; 69 -> "Num lock"; 70 -> "Scroll lock"; 99 -> "Print screen"
        104 -> "Page up"; 109 -> "Page down"; 110 -> "Insert"; 111 -> "Delete"; else -> label
    }
    val fittingSize = minOf(
        textSize.value,
        (keyWidth.value - 4f).coerceAtLeast(1f) /
            (label.length.coerceAtLeast(1) * 0.58f * LocalDensity.current.fontScale),
    ).coerceAtLeast(8.5f).sp
    KeyboardKey(
        label, description, palette, pressed, level, modifier, fittingSize, active,
        modifierKey, canLock, deferPress,
        { state.press(key.code) }, { state.release(key.code, it) }, { state.tap(key.code) },
    )
}

@Composable
private fun KeyboardKey(
    label: String,
    description: String,
    palette: PortalPalette,
    pressed: Boolean,
    level: Int,
    modifier: Modifier,
    textSize: TextUnit,
    active: () -> Boolean,
    modifierKey: Boolean,
    canLock: Boolean,
    deferPress: Boolean,
    onDown: () -> Unit,
    onUp: (Boolean) -> Unit,
    onTap: () -> Unit,
) {
    var touching by remember { mutableStateOf(false) }
    val depressed = pressed || touching
    val holdDelay = LocalViewConfiguration.current.longPressTimeoutMillis
    val travel = animateFloatAsState(if (depressed) 1f else 0f, spring(dampingRatio = 1f, stiffness = 900f), label = "key travel")
    val fill = animateColorAsState(
        if (depressed || level > 0) palette.pressedFill else palette.surfaceTop,
        tween(100, easing = PortalEmphasized), label = "key fill",
    )
    val latestDown by rememberUpdatedState(onDown)
    val latestUp by rememberUpdatedState(onUp)
    val accepts by rememberUpdatedState(active)
    Box(
        modifier
            .graphicsLayer {
                val t = travel.value
                scaleX = 1f - 0.045f * t
                scaleY = scaleX
                translationY = t * 1.dp.toPx()
            }
            .clip(KeyCapShape)
            .drawBehind { drawRect(fill.value) }
            .border(1.dp, if (level > 0) palette.accent else palette.surfaceBorder, KeyCapShape)
            .semantics {
                contentDescription = description; role = Role.Button
                // Published only while the page takes input (UtilitySurfaceContent).
                if (level > 0) stateDescription = if (level == 2) "Locked" else "Armed"
                onClick { val taken = accepts(); if (taken) onTap(); taken }
            }
            .pointerInput(modifierKey, deferPress, holdDelay) {
                detectTapGestures(onPress = {
                    // A key pressed while the page is still arriving or already
                    // leaving does nothing; the page's reset lets go of held keys.
                    if (accepts()) coroutineScope {
                        touching = true
                        var sent = false
                        var released = false
                        // Only the scrollable tray defers strokes. The typing rows
                        // send key-down immediately, so a quick chord keeps its modifier.
                        if (!deferPress || modifierKey) { latestDown(); sent = true }
                        val hold = if (!sent) launch { delay(holdDelay); latestDown(); sent = true } else null
                        try { released = tryAwaitRelease() } finally {
                            hold?.cancel()
                            if (released && !sent) { latestDown(); sent = true }
                            if (sent) latestUp(!released)
                            touching = false
                        }
                    }
                })
            },
        contentAlignment = Alignment.Center,
    ) {
        Text(
            label,
            color = palette.textPrimary,
            fontSize = textSize,
            fontWeight = FontWeight.Medium,
            textAlign = TextAlign.Center,
            maxLines = 1,
            softWrap = false,
        )
        // A lockable key keeps its marker through the unlock animation.
        if (canLock) {
            val marker = animateFloatAsState(if (level == 2) 1f else 0f, tween(140), label = "key lock")
            Box(
                Modifier
                    .align(Alignment.BottomCenter)
                    .padding(bottom = 4.dp)
                    .size(4.dp)
                    .graphicsLayer { alpha = marker.value }
                    .clip(KeyLockShape)
                    .background(palette.accent),
            )
        }
    }
}

@Composable
private fun KeyboardAction(
    label: String,
    description: String,
    palette: PortalPalette,
    enabled: Boolean,
    selected: Boolean = false,
    glyph: (@Composable () -> Unit)? = null,
    onClick: () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val fill = animateColorAsState(
        if (selected || pressed) palette.pressedFill else palette.surfaceBottom,
        tween(160, easing = PortalEmphasized),
        label = "keyboard action",
    )
    Box(
        Modifier
            .heightIn(min = 36.dp)
            .widthIn(min = 36.dp)
            .clip(KeyCapShape)
            .drawBehind { drawRect(fill.value) }
            .border(1.dp, if (selected) palette.accent else palette.surfaceBorder, KeyCapShape)
            .semantics { contentDescription = description; this.selected = selected }
            .clickable(interactionSource = interaction, indication = null, enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 9.dp, vertical = 6.dp),
        contentAlignment = Alignment.Center,
    ) {
        if (glyph != null) glyph()
        else AnimatedContent(
            label,
            transitionSpec = { fadeIn(tween(180)).togetherWith(fadeOut(tween(100))) },
            label = "keyboard action label",
        ) { text ->
            Text(text, color = palette.textPrimary, fontSize = 12.sp, maxLines = 1, softWrap = false)
        }
    }
}
