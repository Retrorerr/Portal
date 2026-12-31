package app.polarbear

import androidx.compose.animation.*
import androidx.compose.animation.core.*
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Outline
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import app.polarbear.setup.*
import app.polarbear.setup.components.*
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

@Immutable
private data class UtilityAction(
    val id: String,
    val title: String,
    val glyph: PortalGlyph,
    val detail: String = "",
    val available: Boolean = true,
)

@Composable
internal fun UtilityRoundtable(
    host: PortalActivity,
    ready: Boolean,
    page: UtilityPage,
    presentationId: Int,
    anchor: () -> Offset,
    area: UtilityMenuGeometry.Area,
    // Motion arrives as lambdas read only in layout, draw and effects: a drag
    // starting, ending or settling used to rebuild the whole roundtable,
    // stalling the UI thread for a frame or two each time.
    dockRight: Boolean,
    dragging: () -> Boolean,
    directPosition: () -> Boolean = dragging,
    // A finger is down on the tab, which may be about to open the menu.
    pressed: () -> Boolean = { false },
    // The phone's touchpad page opens these pages from its own buttons: no tab
    // shows. While [standingIn], the capsule is the button a page came from,
    // wearing [padFace]: it grows out of that button and closes back into it,
    // and the button itself shows again only once the capsule has gone.
    dockHidden: Boolean = false,
    padFace: PadFace? = null,
    standingIn: () -> Boolean = { false },
    onHub: () -> Unit,
    onAction: (String) -> Unit,
    onBack: () -> Unit,
    onOutside: () -> Unit,
    onHubBounds: (android.graphics.RectF) -> Unit,
    onActionBounds: (String, android.graphics.RectF) -> Unit = { _, _ -> },
    onAnimating: (Boolean) -> Unit = {},
    onSettled: (UtilityPage, Int) -> Unit,
    onKeyboardBounds: (android.graphics.RectF) -> Unit = {},
    onEditController: () -> Unit = {},
    /** Opens the keyboard's own settings. */
    onTyping: () -> Unit = {},
    keyboardMinimized: Boolean = false,
    onKeyboardMinimized: (Boolean) -> Unit = {},
    onClose: () -> Unit = onBack,
) {
    if (!ready) return
    val palette = LocalPortalPalette.current
    val density = LocalDensity.current
    val active = FileTransfers.activeCount
    // Read only where the edge tab shows it: every text field that gets or loses focus changes it.
    val suggestionState = remember {
        derivedStateOf {
            UtilitySuggestion.forContext(
                SessionControls.textInputFocused.value,
                TouchControls.steamRunning.value || TouchControls.gameRunning.value,
                FileTransfers.activeCount > 0,
            )
        }
    }
    val controllerVisible = TouchControls.controllerVisible
    val gameRunning = TouchControls.gameRunning.value
    val actions = remember(active, controllerVisible, gameRunning) {
        listOf(
            UtilityAction("report", "Report", PortalGlyph.Report),
            // One way into the veil; Apps, Files and Workspaces are chosen there.
            // A failed copy is shown on the Files pill, where it can be retried.
            UtilityAction("veil", "Veil", PortalGlyph.Veil, if (active > 0) "Copying $active ${if (active == 1) "file" else "files"}" else ""),
            UtilityAction("keyboard", "Keyboard", PortalGlyph.Keyboard),
            UtilityAction("game", "Game settings", PortalGlyph.Options),
            UtilityAction("settings", "Portal settings", PortalGlyph.Settings),
            UtilityAction("controller", if (controllerVisible) "Hide controls" else "Show controls", PortalGlyph.Controller, available = gameRunning),
        )
    }
    val available = remember(actions) { actions.filter { it.available } }
    val geometryAnchor = remember(page, area, dockRight, density.density, density.fontScale) { anchor() }
    val geometry = remember(area, geometryAnchor, available.size, density.density, density.fontScale) {
        UtilityMenuGeometry.menu(area, UtilityMenuGeometry.Point(geometryAnchor.x, geometryAnchor.y), available.size, density.density, density.fontScale)
    }
    val surfaceMaxWidth = (area.width - 24 * density.density).toInt().coerceAtLeast(1)
    // Every millimetre helps the thumbs on a phone.
    val keyboardMaxWidth = (area.width - 2 * KeyboardMargin * density.density).toInt().coerceAtLeast(1)
    val radialTarget = if (geometry.compact) 0f else 1f
    val radial = animateFloatAsState(
        radialTarget,
        spring(dampingRatio = 1f, stiffness = 380f, visibilityThreshold = PortalProgressRest),
        label = "responsive roundtable",
    )
    var surfaceResizing by remember { mutableStateOf(false) }
    val keyboardScope = rememberCoroutineScope()
    val keyboardMotion = remember { UtilityKeyboardMotion(keyboardScope) }
    SideEffect {
        keyboardMotion.updateArea(area, density.density)
        keyboardMotion.onFlickDown = if (page == UtilityPage.Keyboard && !keyboardMinimized) ({ onKeyboardMinimized(true) }) else null
    }
    LaunchedEffect(page) { keyboardMotion.stop() }
    LaunchedEffect(keyboardMotion) { snapshotFlow { ShellPanel.openedAt }.collect(keyboardMotion::keepClearOf) }
    val keyboard = remember { app.polarbear.keyboard.KeyboardModel.of(host) }
    val typing = page == UtilityPage.Keyboard && !keyboardMinimized
    val typingNow = rememberUpdatedState(typing)
    LaunchedEffect(typing) { keyboard.shown(typing) }
    // Windows end above the keyboard while it rests at the bottom of their screen.
    val rootView = androidx.compose.ui.platform.LocalView.current.rootView
    // They end there once the keyboard all but covers the place: sooner, the gap they leave shows
    // the desktop's background and whatever lies under them for a moment.
    var covers by remember { mutableStateOf(false) }
    LaunchedEffect(typing) { if (typing) delay(COVER_MS); covers = typing }
    val roomArea = rememberUpdatedState(area.takeIf { typing && covers && !dockHidden })
    val resumed = rememberIsResumed()
    LaunchedEffect(keyboard, resumed.value) {
        val since = android.os.SystemClock.uptimeMillis()
        snapshotFlow {
            val within = roomArea.value
            val screen = rootView.height.toFloat()
            val docked = keyboardMotion.docked
            if (within == null || docked <= 0f || screen <= 0f || !keyboard.settings.makeRoom) 0
            else ((docked + screen - within.bottom) * 1000f / screen).roundToInt()
        }.distinctUntilChanged().collectLatest { room ->
            // Leaving Portal puts the keyboard away and coming back brings it out again. The
            // windows stay as they are through both, unless it does not come.
            if (room == 0) {
                if (!resumed.value) return@collectLatest
                delay(since + RETURN_MS - android.os.SystemClock.uptimeMillis())
            }
            app.polarbear.keyboard.TypingEngine.room(room)
        }
    }
    val travel = remember { UtilityTravel(page) }
    val pageNow = rememberUpdatedState(page)
    LaunchedEffect(page) { travel.travelTo(page) }
    val dockCaptureBounds = remember { android.graphics.RectF() }
    val keyboardCaptureBounds = remember { android.graphics.RectF() }
    val moving = { dragging() || directPosition() || travel.running || surfaceResizing || keyboardMotion.isMoving }
    var resting by remember { mutableStateOf(false) }
    // Out of sight on the touchpad page it never parks, or a page would grow
    // out of a button at half strength.
    val chip = page == UtilityPage.Keyboard && keyboardMinimized
    val parked = { resting && (page == UtilityPage.Dock && !dockHidden || chip) }
    // Nothing of the desktop shows behind the touchpad page to frost.
    val frost = rememberUtilityFrost(
        ready && !dockHidden,
        crop = {
            if (page == UtilityPage.Keyboard && !moving() && !keyboardCaptureBounds.isEmpty) {
                androidx.compose.ui.geometry.Rect(keyboardCaptureBounds.left, keyboardCaptureBounds.top, keyboardCaptureBounds.right, keyboardCaptureBounds.bottom)
            } else if (page != UtilityPage.Dock || moving() || dockCaptureBounds.isEmpty) {
                null
            } else {
                androidx.compose.ui.geometry.Rect(dockCaptureBounds.left, dockCaptureBounds.top, dockCaptureBounds.right, dockCaptureBounds.bottom)
            }
        },
        moving = moving,
        carried = { dragging() || keyboardMotion.dragging },
        busy = { typing && keyboard.glassRests },
        parked = parked,
    )
    // The glass comes a few frames into a move that wakes the surface, so what it changes is
    // followed in an effect: it must not rebuild the roundtable in the middle of the move.
    val paletteNow = rememberUpdatedState(palette)
    val tint = remember { androidx.compose.animation.Animatable(palette.background.copy(alpha = 0.96f)) }
    LaunchedEffect(frost) {
        snapshotFlow {
            val colors = paletteNow.value
            colors.background.copy(
                alpha = when {
                    frost.current == null || frost.parkedOut -> 0.96f
                    pageNow.value.isSettings -> PortalFrostStyle.readingTint(colors.isDark)
                    else -> PortalFrostStyle.tint(colors.isDark)
                },
            )
        }.collectLatest { tint.animateTo(it, tween(320, easing = PortalEmphasized)) }
    }
    val surfaceBase = tint.asState()
    val centeringState = travel.centering.asState()
    val keyboardTravelState = travel.keyboard.asState()
    val settingsTravelState = travel.settings.asState()
    val menuRevealState = travel.menu.asState()
    val targetCenter = Offset(geometry.center.x, geometry.center.y)
    val menuCenterState = animateOffsetAsState(targetCenter, spring(dampingRatio = 0.88f, stiffness = 230f), label = "utility viewport")
    // Read motion in placement/layer blocks. Rebuilding the controls on every
    // animation frame needlessly competes with the running desktop for UI time.
    val center = {
        val position = anchor()
        val settingsCenter = Offset((area.left + area.right) / 2, (area.top + area.bottom) / 2)
        val centering = centeringState.value
        val keyboardTravel = keyboardTravelState.value
        val settingsTravel = settingsTravelState.value
        if (directPosition()) position
        else position * (1f - centering) +
            menuCenterState.value * (centering - keyboardTravel - settingsTravel) +
            keyboardMotion.center() * keyboardTravel + settingsCenter * settingsTravel
    }
    val arrival = remember { Animatable(0f) }
    LaunchedEffect(Unit) { arrival.animateTo(1f, tween(520, easing = PortalEmphasizedDecelerate)) }
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    val focused by interaction.collectIsFocusedAsState()
    val draggingNow by rememberUpdatedState(dragging)
    val directNow by rememberUpdatedState(directPosition)
    LaunchedEffect(page, chip, hovered, focused) {
        snapshotFlow { draggingNow() || keyboardMotion.dragging }.collectLatest { held ->
            resting = false
            if ((page == UtilityPage.Dock || chip) && !held && !hovered && !focused) { delay(2200); resting = true }
        }
    }
    // Parking and lift animate from effects, never from composition: reading
    // them there rebuilt the roundtable as the tab parked or a drag began.
    val parkedNow by rememberUpdatedState(parked)
    val opacity = remember { Animatable(1f) }
    LaunchedEffect(opacity) {
        snapshotFlow { parkedNow() }.collectLatest { opacity.animateTo(if (it) 0.48f else 1f, tween(if (it) 620 else 220, easing = PortalEmphasized)) }
    }
    val lift = remember { Animatable(1f) }
    LaunchedEffect(lift) {
        snapshotFlow { if (draggingNow()) 1.045f else if (keyboardMotion.dragging) 1.006f else 1f }
            .collectLatest { lift.animateTo(it, spring(dampingRatio = 0.86f, stiffness = 400f)) }
    }
    // Whether anything moves, and when it has settled, are read only in these
    // effects. Read in composition, the end of every morph rebuilt the whole
    // roundtable on its last frames, which then missed their deadline.
    val currentAnimating by rememberUpdatedState(onAnimating)
    LaunchedEffect(travel, radialTarget) {
        snapshotFlow {
            // A settings page scrolls and folds, and asking only then would start each scroll at 60 Hz.
            // So would each key after a pause in typing.
            pageNow.value.isSettings || typingNow.value && keyboard.inUse || travel.running || arrival.isRunning || opacity.isRunning || radial.value != radialTarget ||
                draggingNow() || directNow() || surfaceResizing || keyboardMotion.isMoving
        }.distinctUntilChanged().collect { currentAnimating(it) }
    }
    val currentSettled by rememberUpdatedState(onSettled)
    LaunchedEffect(presentationId) {
        snapshotFlow {
            val still = !travel.running && travel.current == pageNow.value &&
                !arrival.isRunning && arrival.value == 1f && !surfaceResizing
            travel.current.takeIf { still && !draggingNow() && !directNow() }
        }.distinctUntilChanged().collect { settled -> if (settled != null) currentSettled(settled, presentationId) }
    }
    // Building them takes several frames' time, so they are ready before the menu
    // moves: from the press on, and behind a settings page, which goes back to it.
    val pressedNow by rememberUpdatedState(pressed)
    val showRadialBubbles by remember(page, geometry.compact) {
        derivedStateOf {
            !geometry.compact && (page == UtilityPage.Menu || page.isSettings || pressedNow() || menuRevealState.value > 0.001f)
        }
    }

    Box(
        Modifier
            .fillMaxSize()
            .recordUtilityFrost(frost)
            .pointerInput(page) {
                detectTapGestures {
                    if (page == UtilityPage.Menu) onOutside()
                    else if (page.isSettings) onBack()
                }
            },
    ) {
        Box(
            Modifier
                .fillMaxSize()
                .graphicsLayer { alpha = settingsTravelState.value.coerceIn(0f, 1f) }
                .background(androidx.compose.ui.graphics.Color.Black.copy(alpha = 0.18f)),
        )
        // None on an idle desktop.
        if (showRadialBubbles) {
            actions.forEach { action ->
                key(action.id) {
                    val index = available.indexOfFirst { it.id == action.id }
                    val target = geometry.offsets.getOrNull(index)?.let { Offset(it.x, it.y) } ?: Offset.Zero
                    val orbit = animateOffsetAsState(target, spring(dampingRatio = 0.88f, stiffness = 300f), label = "${action.id} orbit")
                    val present = animateFloatAsState(
                        if (action.available) 1f else 0f,
                        spring(dampingRatio = 1f, stiffness = 380f, visibilityThreshold = PortalProgressRest),
                        label = "${action.id} availability",
                    )
                    UtilityBubble(
                        action = action,
                        palette = palette,
                        frost = frost,
                        surfaceBase = surfaceBase,
                        enabled = page == UtilityPage.Menu && action.available && !geometry.compact,
                        modifier = Modifier
                            .offset {
                                val reveal = menuRevealState.value * radial.value
                                if (reveal == 0f) return@offset IntOffset.Zero
                                val tileCenter = center() + orbit.value * reveal
                                IntOffset(
                                    (tileCenter.x - geometry.tileWidth / 2).roundToInt(),
                                    (tileCenter.y - geometry.tileHeight / 2).roundToInt(),
                                )
                            }
                            .width(with(density) { geometry.tileWidth.toDp() })
                            .height(with(density) { geometry.tileHeight.toDp() })
                            .graphicsLayer {
                                val m = menuRevealState.value.coerceIn(0f, 1f) * present.value * radial.value
                                alpha = m * arrival.value
                                val scale = 0.35f + 0.65f * m
                                scaleX = scale; scaleY = scale
                            }
                            .then(if (page != UtilityPage.Menu || !action.available || geometry.compact) Modifier.clearAndSetSemantics {} else Modifier)
                            .onGloballyPositioned {
                                if (page == UtilityPage.Menu && action.available && !geometry.compact) {
                                    onActionBounds(action.id, it.unclippedRect())
                                }
                            },
                        onClick = { onAction(action.id) },
                    )
                }
            }
        }
        // Standing in for a touchpad button, the docked capsule takes its round
        // shape, shadow and flat fill, so the hand-over shows no change.
        val face = padFace?.takeIf { dockHidden }
        val corner = animateDpAsState(
            when (page) {
                UtilityPage.Dock -> face?.let { it.size / 2 } ?: (24 + 8 * (density.fontScale - 1f).coerceAtLeast(0f)).dp
                UtilityPage.Menu -> if (geometry.compact) 26.dp else (32 + 6 * (density.fontScale - 1f).coerceAtLeast(0f)).dp
                UtilityPage.Keyboard -> if (keyboardMinimized) 28.dp else 16.dp
                UtilityPage.Gaming, UtilityPage.Settings, UtilityPage.Typing -> 24.dp
            },
            tween(420, easing = PortalEmphasized),
            label = "utility surface corner",
        )
        val elevation = animateDpAsState(
            if (page != UtilityPage.Dock) 12.dp else if (face != null) PadButtonElevation else 3.dp,
            tween(420, easing = PortalEmphasized),
            label = "utility lift",
        )
        val floor = animateColorAsState(
            if (page == UtilityPage.Dock && face != null) palette.surfaceTop else palette.surfaceBottom,
            tween(420, easing = PortalEmphasized),
            label = "utility surface floor",
        )
        val tabHidden = page == UtilityPage.Dock && dockHidden
        val presence = animateFloatAsState(
            if (tabHidden) 0f else 1f,
            if (tabHidden) tween(200, delayMillis = 140, easing = PortalEmphasizedAccelerate)
            else tween(120, easing = PortalEmphasizedDecelerate),
            label = "utility tab presence",
        )
        val shape = remember {
            object : Shape {
                override fun createOutline(size: Size, layoutDirection: LayoutDirection, density: Density): Outline =
                    RoundedCornerShape(corner.value).createOutline(size, layoutDirection, density)
            }
        }
        val tabShift = remember { Animatable(0f) }
        val dockWidth = (72 + 36 * (density.fontScale - 1f).coerceAtLeast(0f)).dp
        val hiddenEdgePx = with(density) { (dockWidth / 2 - 20.dp).toPx() }
        LaunchedEffect(page, dockRight, hiddenEdgePx) {
            snapshotFlow { draggingNow() }.collectLatest { held ->
                val targetShift = if (page != UtilityPage.Dock || held) 0f else if (dockRight) -hiddenEdgePx / 2f else hiddenEdgePx / 2f
                tabShift.animateTo(targetShift, spring(dampingRatio = 0.9f, stiffness = 420f))
            }
        }

        Layout(
            content = {
                UtilitySurfaceContent(
                    page to (page == UtilityPage.Menu && geometry.compact || page == UtilityPage.Keyboard && keyboardMinimized),
                    // A new page is asked for a frame before its travel starts running.
                    // Preparing the keys in that gap blocks the first menu animation.
                    prepareKeyboard = {
                        pageNow.value == UtilityPage.Menu && travel.current == UtilityPage.Menu &&
                            !travel.running && !surfaceResizing
                    },
                    onResizing = { surfaceResizing = it },
                    // Read inside the surface, so the roundtable never recomposes for it.
                    settled = { !travel.running && travel.current == pageNow.value && !keyboardMotion.isMoving },
                    onTargetSize = { shown, size -> if (shown == UtilityPage.Keyboard) keyboardMotion.resize(size, keyboardMinimized) },
                    modifier = Modifier
                        .graphicsLayer {
                            // Read in draw, as the touchpad reads it, so the button and
                            // the capsule standing in for it swap in the same frame.
                            alpha = arrival.value * opacity.value * (if (standingIn()) 1f else presence.value)
                            scaleX = lift.value; scaleY = lift.value
                            shadowElevation = elevation.value.toPx()
                            this.shape = shape; clip = true
                            ambientShadowColor = palette.pillShadow; spotShadowColor = palette.pillShadow
                        }
                        .utilityFrost(frost)
                        .drawWithCache {
                            val fill = Brush.verticalGradient(listOf(palette.surfaceTop, floor.value))
                            onDrawBehind {
                                drawRect(surfaceBase.value)
                                drawRect(fill)
                            }
                        }
                        .border(1.dp, palette.surfaceBorder, shape)
                        .onGloballyPositioned {
                            val bounds = it.unclippedRect()
                            if (page == UtilityPage.Keyboard) { keyboardCaptureBounds.set(bounds); onKeyboardBounds(bounds) }
                            if (page == UtilityPage.Dock) dockCaptureBounds.set(bounds)
                            if (page == UtilityPage.Dock || page == UtilityPage.Menu && !geometry.compact) onHubBounds(bounds)
                        },
                ) { (shown, compact) ->
                    // This reads the page only through pageNow, and only where it matters: what it
                    // captures decides which of the pages are built again when the page changes.
                    val contentActive = LocalUtilityContentActiveState.current
                    when {
                        shown == UtilityPage.Keyboard && compact -> UtilityKeyboardChip(
                            palette,
                            contentActive,
                            remember(contentActive) { keyboardMotion.grip(chip = true) { contentActive.value && pageNow.value == UtilityPage.Keyboard } },
                        ) { onKeyboardMinimized(false) }
                        shown == UtilityPage.Keyboard -> app.polarbear.keyboard.PortalKeyboard(
                            palette,
                            with(density) { keyboardMaxWidth.toDp() },
                            with(density) { area.height.toDp() },
                            onClose = onClose,
                            onLean = remember { keyboardMotion::leanTo },
                            onSettings = onTyping,
                            grip = remember(contentActive) { keyboardMotion.grip { contentActive.value && pageNow.value == UtilityPage.Keyboard } },
                        )
                        shown == UtilityPage.Gaming -> app.polarbear.gaming.GameSettingsContent(
                            palette,
                            with(density) { (area.width - 24 * density.density).coerceAtLeast(1f).toDp() },
                            with(density) { (area.height - 24 * density.density).coerceAtLeast(1f).toDp() },
                            onBack = onBack,
                            onEditController = onEditController,
                        )
                        shown == UtilityPage.Settings -> PortalSettingsContent(
                            host,
                            palette,
                            with(density) { (area.width - 24 * density.density).coerceAtLeast(1f).toDp() },
                            with(density) { (area.height - 24 * density.density).coerceAtLeast(1f).toDp() },
                            settingsOpen = pageNow.value == UtilityPage.Settings,
                            onBack = onBack,
                            onDisplayMove = onClose,
                            onTyping = onTyping,
                        )
                        shown == UtilityPage.Typing -> app.polarbear.keyboard.KeyboardSettingsContent(
                            palette,
                            with(density) { (area.width - 24 * density.density).coerceAtLeast(1f).toDp() },
                            with(density) { (area.height - 24 * density.density).coerceAtLeast(1f).toDp() },
                            open = pageNow.value == UtilityPage.Typing,
                            onBack = onBack,
                        )
                        shown == UtilityPage.Menu && compact -> CompactRoundtable(
                            actions,
                            palette,
                            frost,
                            surfaceBase,
                            with(density) { (area.width - 24 * density.density).coerceAtLeast(120 * density.density).toDp() },
                            with(density) { (area.height - 24 * density.density).coerceAtLeast(120 * density.density).toDp() },
                            onHub,
                            onAction,
                            onHubBounds,
                            onActionBounds,
                        )
                        else -> {
                            val docked = shown == UtilityPage.Dock
                            val suggestion = suggestionState.value
                            val suggestedGlyph = when (suggestion) {
                                UtilitySuggestion.Keyboard -> PortalGlyph.Keyboard
                                UtilitySuggestion.Gaming -> PortalGlyph.Options
                                UtilitySuggestion.Files -> PortalGlyph.Files
                                UtilitySuggestion.Veil -> PortalGlyph.Veil
                            }
                            val pressed by interaction.collectIsPressedAsState()
                            val press = animateFloatAsState(
                                if (pressed) 0.94f else 1f,
                                spring(dampingRatio = 0.85f, stiffness = 650f),
                                label = "utility hub press",
                            )
                            val dockHeight = (48 + 16 * (density.fontScale - 1f).coerceAtLeast(0f)).dp
                            val hub = (64 + 12 * (density.fontScale - 1f).coerceAtLeast(0f)).dp
                            if (docked && face != null) {
                                PadButtonFace(face.glyph, face.label, palette.textPrimary, Modifier.size(face.size))
                            } else {
                                Box(
                                    Modifier
                                        .size(width = if (docked) dockWidth else hub, height = if (docked) dockHeight else hub)
                                        .graphicsLayer { scaleX = press.value; scaleY = press.value }
                                        .hoverable(interaction)
                                        .clickable(
                                            interactionSource = interaction,
                                            indication = null,
                                            enabled = pageNow.value == shown && LocalUtilityContentActive.current && !(docked && dockHidden),
                                            role = Role.Button,
                                            onClickLabel = if (docked) "Open Portal menu" else "Close Portal menu",
                                            onClick = onHub,
                                        )
                                        .semantics {
                                            contentDescription = if (docked) "Open Portal menu" else "Close Portal menu"
                                            if (docked) stateDescription = when (suggestion) {
                                                UtilitySuggestion.Keyboard -> "Keyboard suggested"
                                                UtilitySuggestion.Gaming -> "Game options suggested"
                                                UtilitySuggestion.Files -> "Files suggested"
                                                UtilitySuggestion.Veil -> "No suggestion"
                                            }
                                        },
                                    contentAlignment = Alignment.Center,
                                ) {
                                    if (docked) AnimatedContent(
                                        suggestedGlyph,
                                        modifier = Modifier.graphicsLayer { translationX = tabShift.value },
                                        transitionSpec = {
                                            (fadeIn(tween(260, delayMillis = 60, easing = PortalEmphasizedDecelerate)) +
                                                scaleIn(tween(320, easing = PortalEmphasized), initialScale = 0.92f))
                                                .togetherWith(fadeOut(tween(140, easing = PortalEmphasizedAccelerate)))
                                        },
                                        label = "suggested utility",
                                    ) { glyph ->
                                        PortalIcon(glyph, palette.textPrimary, size = 20.dp)
                                    } else {
                                        PortalIcon(PortalGlyph.Close, palette.textPrimary, size = 20.dp)
                                    }
                                }
                            }
                        }
                    }
                }
            },
            modifier = Modifier.fillMaxSize(),
        ) { children, constraints ->
            val child = children.single().measure(
                Constraints(
                    maxWidth = keyboardMaxWidth,
                    maxHeight = (area.height - 24 * density.density).toInt().coerceAtLeast(1),
                ),
            )
            layout(constraints.maxWidth, constraints.maxHeight) {
                val arrivalShift = (1f - arrival.value) * 18 * density.density * (if (dockRight) 1 else -1)
                val position = center()
                child.place((position.x - child.width / 2 + arrivalShift).roundToInt(), (position.y - child.height / 2).roundToInt())
            }
        }
    }
}

/** The keyboard is most of the way there by then. */
private const val COVER_MS = 240L
/** Back in Portal, a keyboard that was out is out again by then. */
private const val RETURN_MS = 900L

/**
 * The travel's springs. Their values are fractions of moves that can cross the
 * whole screen, so they rest at [PortalProgressRest]: the default (0.01) ended
 * each one by jumping its last 1%, up to a dozen pixels on the final frame.
 */
private val TravelSpring = spring(dampingRatio = 1f, stiffness = 230f, visibilityThreshold = PortalProgressRest)
private val OrbitSpring = spring(dampingRatio = 0.88f, stiffness = 300f, visibilityThreshold = PortalProgressRest)

/**
 * The roundtable's travel between pages. It runs on Animatables, never on
 * updateTransition: a Transition's state is read in composition, so coming to
 * rest rebuilt the whole roundtable on the last frame of every morph.
 * Read [running] and [current] only in effects, layout, drawing and handlers.
 */
@Stable
private class UtilityTravel(page: UtilityPage) {
    val centering = Animatable(if (page == UtilityPage.Dock) 0f else 1f)
    val keyboard = Animatable(if (page == UtilityPage.Keyboard) 1f else 0f)
    val settings = Animatable(if (page.isSettings) 1f else 0f)
    val menu = Animatable(if (page == UtilityPage.Menu) 1f else 0f)
    /** The page the travel last came to rest on. */
    var current by mutableStateOf(page)
    var running by mutableStateOf(false)

    suspend fun travelTo(page: UtilityPage) {
        if (page == current && !running) return
        // A page asked for mid-travel picks up from where, and how fast, the last one was going.
        running = true
        coroutineScope {
            launch { centering.animateTo(if (page == UtilityPage.Dock) 0f else 1f, TravelSpring) }
            launch { keyboard.animateTo(if (page == UtilityPage.Keyboard) 1f else 0f, TravelSpring) }
            launch { settings.animateTo(if (page.isSettings) 1f else 0f, TravelSpring) }
            launch { menu.animateTo(if (page == UtilityPage.Menu) 1f else 0f, OrbitSpring) }
        }
        current = page
        running = false
    }
}

private fun androidx.compose.ui.layout.LayoutCoordinates.unclippedRect(): android.graphics.RectF {
    val a = localToRoot(Offset.Zero)
    val b = localToRoot(Offset(size.width.toFloat(), size.height.toFloat()))
    return android.graphics.RectF(minOf(a.x, b.x), minOf(a.y, b.y), maxOf(a.x, b.x), maxOf(a.y, b.y))
}

@Composable
private fun UtilityBubble(
    action: UtilityAction,
    palette: PortalPalette,
    frost: UtilityFrost,
    surfaceBase: State<androidx.compose.ui.graphics.Color>,
    enabled: Boolean,
    modifier: Modifier = Modifier,
    nestedInCard: Boolean = false,
    onClick: () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale = animateFloatAsState(if (pressed) 0.91f else 1f, spring(dampingRatio = 0.82f, stiffness = 650f), label = "bubble press")
    val fill = animateColorAsState(
        if (pressed) palette.pressedFill else palette.surfaceTop,
        tween(180, easing = PortalEmphasized),
        label = "bubble fill",
    )
    BoxWithConstraints(
        modifier
            .graphicsLayer { scaleX = scale.value; scaleY = scale.value }
            .semantics(mergeDescendants = true) {
                contentDescription = action.title + if (action.detail.isNotEmpty()) ", ${action.detail}" else ""
            },
        contentAlignment = Alignment.Center,
    ) {
        val diameter = minOf(maxWidth, (88 + 48 * (LocalDensity.current.fontScale - 1f).coerceAtLeast(0f)).dp)
        val surfaceModifier = if (nestedInCard) {
            Modifier
                .size(diameter)
                .clip(CircleShape)
                .drawBehind { drawRect(fill.value) }
                .border(1.dp, palette.surfaceBorder, CircleShape)
        } else {
            Modifier
                .size(diameter)
                .shadow(6.dp, CircleShape, ambientColor = palette.pillShadow, spotColor = palette.pillShadow)
                .clip(CircleShape)
                .utilityFrost(frost)
                .drawBehind {
                    drawRect(surfaceBase.value)
                    drawRect(fill.value)
                }
                .border(1.dp, palette.surfaceBorder, CircleShape)
        }
        Column(
            surfaceModifier
                .clickable(interactionSource = interaction, indication = null, enabled = enabled, role = Role.Button, onClick = onClick)
                .padding(8.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterVertically),
        ) {
            PortalIcon(action.glyph, palette.textPrimary, size = 20.dp)
            AnimatedContent(
                action.title,
                transitionSpec = { fadeIn(tween(240, delayMillis = 70)).togetherWith(fadeOut(tween(120))) },
                label = "bubble label",
            ) { label ->
                Text(
                    label,
                    color = palette.textPrimary,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Medium,
                    textAlign = TextAlign.Center,
                    lineHeight = 14.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            AnimatedVisibility(
                action.detail.isNotEmpty(),
                enter = expandVertically(spring(dampingRatio = 1f, stiffness = 380f)) + fadeIn(tween(220)),
                exit = shrinkVertically(spring(dampingRatio = 1f, stiffness = 380f)) + fadeOut(tween(120)),
            ) {
                AnimatedContent(
                    action.detail,
                    transitionSpec = { fadeIn(tween(220)).togetherWith(fadeOut(tween(120))) },
                    label = "bubble detail",
                ) { detail ->
                    Text(
                        detail,
                        color = palette.textMuted,
                        fontSize = 9.sp,
                        textAlign = TextAlign.Center,
                        lineHeight = 12.sp,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@Composable
private fun CompactRoundtable(
    actions: List<UtilityAction>,
    palette: PortalPalette,
    frost: UtilityFrost,
    surfaceBase: State<androidx.compose.ui.graphics.Color>,
    width: Dp,
    height: Dp,
    onClose: () -> Unit,
    onAction: (String) -> Unit,
    onHubBounds: (android.graphics.RectF) -> Unit,
    onBounds: (String, android.graphics.RectF) -> Unit,
) {
    val tile = (88 + 48 * (LocalDensity.current.fontScale - 1f).coerceAtLeast(0f)).dp
    val effectiveWidth = minOf(width, 360.dp)
    val columns = if (effectiveWidth < tile * 2 + 48.dp) 1 else 2
    val scroll = rememberScrollState()
    Column(
        Modifier
            .width(effectiveWidth)
            .heightIn(max = height)
            .padding(16.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Portal controls", Modifier.weight(1f), color = palette.textPrimary, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
            Spacer(Modifier.width(12.dp))
            Box(Modifier.onGloballyPositioned { onHubBounds(it.unclippedRect()) }) {
                QuietButton("Done", palette, onClick = onClose)
            }
        }
        Column(
            Modifier
                .weight(1f, fill = false)
                .veilScrollRegion(scroll)
                .verticalScroll(scroll, enabled = LocalUtilityContentActive.current),
        ) {
            AnimatedContent(
                actions.filter { it.available }.map { it.id },
                transitionSpec = {
                    fadeIn(tween(300, delayMillis = 100, easing = PortalEmphasizedDecelerate))
                        .togetherWith(fadeOut(tween(140, easing = PortalEmphasizedAccelerate)))
                        .using(SizeTransform(clip = true) { _, _ -> spring(dampingRatio = 1f, stiffness = 380f) })
                },
                label = "compact controls",
            ) { ids ->
                Column(Modifier.padding(top = 10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    ids.chunked(columns).forEach { row ->
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
                            row.forEach { id ->
                                val action = actions.first { it.id == id }
                                UtilityBubble(
                                    action = action,
                                    palette = palette,
                                    frost = frost,
                                    surfaceBase = surfaceBase,
                                    enabled = action.available && LocalUtilityContentActive.current,
                                    nestedInCard = true,
                                    modifier = Modifier
                                        .weight(1f)
                                        .heightIn(min = tile + 12.dp)
                                        .onGloballyPositioned { if (action.available) onBounds(id, it.unclippedRect()) },
                                ) { onAction(id) }
                            }
                        }
                    }
                }
            }
        }
    }
}
