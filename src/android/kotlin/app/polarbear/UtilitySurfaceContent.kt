package app.polarbear

import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.*
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.IntSize
import app.polarbear.setup.components.*
import kotlinx.coroutines.flow.first

internal val LocalUtilityContentActive = compositionLocalOf { true }

/**
 * [LocalUtilityContentActive] as a state that keeps its identity: read it in
 * event handlers, and a page with many controls (the keyboard's keys) is not
 * recomposed as it turns on and off at the end of every morph.
 */
internal val LocalUtilityContentActiveState = staticCompositionLocalOf<State<Boolean>> { mutableStateOf(true) }

private class SurfaceSizeTracker(
    var wanted: IntSize = IntSize.Zero,
    var measured: IntSize = IntSize.Zero,
    var lastReportedTarget: Pair<UtilityPage, IntSize>? = null,
)

private val UtilityStates = listOf(
    UtilityPage.Dock to false,
    UtilityPage.Menu to false,
    UtilityPage.Menu to true,
    UtilityPage.Keyboard to false,
    UtilityPage.Keyboard to true,
    UtilityPage.Gaming to false,
    UtilityPage.Settings to false,
    UtilityPage.Typing to false,
)
private const val PREPARE_KEYS_MS = 4_000L
/** How fast the surface changes its size. */
internal const val SurfaceStiffness = 380f
private val KeyboardStateIndex = UtilityStates.indexOf(UtilityPage.Keyboard to false)

/** Retain the measured keyboard so repeated openings never rebuild its keys. */
@Composable
internal fun UtilitySurfaceContent(
    target: Pair<UtilityPage, Boolean>,
    /** Build the keys ahead of time; read in an effect, so its changes never recompose. */
    prepareKeyboard: () -> Boolean,
    modifier: Modifier = Modifier,
    onResizing: (Boolean) -> Unit = {},
    onTargetSize: (UtilityPage, IntSize) -> Unit = { _, _ -> },
    /** Nothing around the surface moves any more: its travel and the keyboard's own motion have stopped. */
    settled: () -> Boolean = { true },
    content: @Composable (Pair<UtilityPage, Boolean>) -> Unit,
) {
    var compactMenuCreated by remember { mutableStateOf(false) }
    var keyboardCreated by remember { mutableStateOf(false) }
    var gamingCreated by remember { mutableStateOf(false) }
    var settingsCreated by remember { mutableStateOf(false) }
    var typingCreated by remember { mutableStateOf(false) }
    LaunchedEffect(target) {
        if (target == (UtilityPage.Menu to true)) compactMenuCreated = true
        if (target.first == UtilityPage.Keyboard) keyboardCreated = true
        if (target.first == UtilityPage.Gaming) gamingCreated = true
        if (target.first == UtilityPage.Settings) settingsCreated = true
        if (target.first == UtilityPage.Typing) typingCreated = true
    }
    val prepareNow = rememberUpdatedState(prepareKeyboard)
    LaunchedEffect(Unit) {
        // A text field opens them straight from the edge tab too, so they are built within some
        // seconds anyway, on a frame where nothing moves. Unplaced they cost nothing.
        kotlinx.coroutines.withTimeoutOrNull(PREPARE_KEYS_MS) { snapshotFlow { prepareNow.value() }.first { it } }
        keyboardCreated = true
    }
    val tracker = remember { SurfaceSizeTracker() }
    val resizingState = remember { mutableStateOf(false) }
    // The surface as it is now, on its way from one page's size to another's.
    val surface = remember { mutableStateOf(IntSize.Zero) }
    val onResizingNow = rememberUpdatedState(onResizing)
    val onTargetSizeNow = rememberUpdatedState(onTargetSize)
    val settledNow = rememberUpdatedState(settled)
    // Laid out unseen beneath the menu and the pages it opens, the keyboard
    // opens without dropping frames. That takes two frames' time itself, so it
    // waits until the menu rests. An idle dock has no hidden keys behind it.
    var keyboardWarm by remember { mutableStateOf(false) }
    LaunchedEffect(target.first == UtilityPage.Dock, keyboardCreated) {
        keyboardWarm = false
        if (target.first == UtilityPage.Dock || !keyboardCreated) return@LaunchedEffect
        snapshotFlow { settledNow.value() }.first { it }
        keyboardWarm = true
    }
    // Whether each page is to be seen at all, not how much: measuring follows only the former.
    val visible = remember { arrayOfNulls<State<Boolean>>(UtilityStates.size) }
    fun isVisible(index: Int) = visible[index]?.value == true

    fun syncResizing() {
        val nowResizing = tracker.wanted != tracker.measured
        if (resizingState.value != nowResizing) {
            resizingState.value = nowResizing
            onResizingNow.value(nowResizing)
        }
    }

    Layout(
        content = {
            UtilityStates.forEachIndexed { index, state ->
                key(state) {
                    val created = when {
                        state == (UtilityPage.Menu to true) -> compactMenuCreated
                        state.first == UtilityPage.Keyboard -> keyboardCreated
                        state.first == UtilityPage.Gaming -> gamingCreated
                        state.first == UtilityPage.Settings -> settingsCreated
                        state.first == UtilityPage.Typing -> typingCreated
                        else -> true
                    }
                    UtilityPageLayer(state, state == target, created, surface, resizingState, settledNow, { visible[index] = it }, content)
                }
            }
        },
        modifier = modifier
            .onSizeChanged {
                tracker.measured = it
                surface.value = it
                syncResizing()
            }
            .animateContentSize(
                spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = SurfaceStiffness),
                alignment = Alignment.Center,
            ),
    ) { children, constraints ->
        val loose = constraints.copy(minWidth = 0, minHeight = 0)
        val targetIndex = UtilityStates.indexOf(target).coerceAtLeast(0)
        val warmKeyboard = keyboardWarm && target.first != UtilityPage.Dock
        val placeables = arrayOfNulls<androidx.compose.ui.layout.Placeable>(children.size)
        for (index in children.indices) {
            if (index == targetIndex || isVisible(index) || (index == KeyboardStateIndex && warmKeyboard)) {
                placeables[index] = children[index].measure(loose)
            }
        }
        val selected = placeables[targetIndex]!!
        val targetSize = IntSize(selected.width, selected.height)
        tracker.wanted = targetSize
        val report = target.first to targetSize
        if (tracker.lastReportedTarget != report) {
            tracker.lastReportedTarget = report
            onTargetSizeNow.value(target.first, targetSize)
        }
        layout(selected.width, selected.height) {
            fun place(item: androidx.compose.ui.layout.Placeable) =
                item.placeRelative((selected.width - item.width) / 2, (selected.height - item.height) / 2)
            // The page asked for is there from the first frame, still unseen: drawing it for the
            // first time belongs before the move, not in the middle of it.
            if (!isVisible(targetIndex)) place(selected)
            val keyboard = placeables[KeyboardStateIndex]
            if (warmKeyboard && targetIndex != KeyboardStateIndex && keyboard != null && !isVisible(KeyboardStateIndex)) {
                place(keyboard)
            }
            for (index in placeables.indices) {
                val item = placeables[index] ?: continue
                if (isVisible(index)) place(item)
            }
        }
    }
}

/** One page of the surface. Apart from the others, so that what changes with one rebuilds no other. */
@Composable
private fun UtilityPageLayer(
    state: Pair<UtilityPage, Boolean>,
    selected: Boolean,
    created: Boolean,
    surface: State<IntSize>,
    resizing: State<Boolean>,
    settled: State<() -> Boolean>,
    onVisible: (State<Boolean>) -> Unit,
    content: @Composable (Pair<UtilityPage, Boolean>) -> Unit,
) {
    // The keys grow out of the edge tab, and go back into it, with the surface that carries them:
    // at full size they slid past its edge like a page behind a hole.
    val grows = state == (UtilityPage.Keyboard to false)
    val alpha = animateFloatAsState(
        if (selected) 1f else 0f,
        if (selected && grows) tween(220, delayMillis = 30, easing = PortalEmphasizedDecelerate)
        else if (selected) tween(300, delayMillis = 100, easing = PortalEmphasizedDecelerate)
        else tween(140, easing = PortalEmphasizedAccelerate),
        label = "utility ${state.first} content",
    )
    onVisible(remember(alpha) { derivedStateOf { alpha.value > 0.001f } })
    val scale = animateFloatAsState(
        if (selected) 1f else 0.985f,
        tween(420, easing = PortalEmphasized),
        label = "utility content settle",
    )
    val selectedNow = rememberUpdatedState(selected)
    // Takes input as soon as it has faded in and stopped resizing.
    val interactive = remember {
        derivedStateOf { selectedNow.value && !resizing.value && alpha.value > 0.98f }
    }
    // Its controls are published to accessibility services only once
    // everything has come to rest.
    val published = remember { derivedStateOf { interactive.value && settled.value() } }
    Box(
        Modifier.graphicsLayer {
            this.alpha = alpha.value
            val s = if (grows) fitting(surface.value, size) else scale.value
            scaleX = s
            scaleY = s
        },
    ) {
        if (selected || created) UtilityPagePublished(published) {
            CompositionLocalProvider(
                LocalUtilityContentActive provides interactive.value,
                LocalUtilityContentActiveState provides interactive,
            ) { content(state) }
        }
    }
}

/** How much of a page's own size it has while the surface is smaller than the page. */
private fun fitting(surface: IntSize, page: androidx.compose.ui.geometry.Size): Float =
    if (surface == IntSize.Zero || page.width < 1f || page.height < 1f) 1f
    else maxOf(surface.width / page.width, surface.height / page.height).coerceAtMost(1f)

@Composable
private fun UtilityPagePublished(published: State<Boolean>, content: @Composable () -> Unit) {
    Box(if (!published.value) Modifier.clearAndSetSemantics {} else Modifier) { content() }
}
