package app.polarbear.gaming

// The quick game panel and the controller edit bar: small Compose cards
// over a running game, in the setup screens' visual language (charcoal
// glass, ivory type, one orange accent), with rows grouped like a
// settings list and Portal's own slim switches and sliders. Controller state lives in
// TouchControls; game settings live in the files GameSettings writes.

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.expandVertically
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitHorizontalTouchSlopOrCancellation
import androidx.compose.foundation.gestures.horizontalDrag
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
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
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.LocalUtilityContentActive
import app.polarbear.QuietButton
import app.polarbear.SettingsDivider
import app.polarbear.SettingsGroup
import app.polarbear.SettingsRowText
import app.polarbear.SettingsSectionHeading
import app.polarbear.SettingsToggle
import app.polarbear.UtilitySettingsCard
import app.polarbear.UtilitySettingsWidth
import app.polarbear.TouchControls
import app.polarbear.deviceNoun
import app.polarbear.setup.PortalColors
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.components.PortalEmphasized
import app.polarbear.setup.components.PortalEmphasizedAccelerate
import app.polarbear.setup.components.PortalEmphasizedDecelerate
import app.polarbear.setup.components.SlidingSegmentedControl
import kotlinx.coroutines.delay
import kotlin.math.min
import kotlin.math.roundToInt

private val EditBarWidth = 540.dp
private val CardCorner = 24.dp

/** Over a game, always the dark reading of Portal's palette. */
private val GamePalette: PortalPalette = PortalColors.dark()

/** Charcoal glass that stays legible over any game frame. */
private fun Modifier.gameCard(palette: PortalPalette, shape: RoundedCornerShape): Modifier = this
    .shadow(18.dp, shape, ambientColor = Color(0x99000000), spotColor = Color(0x99000000))
    .clip(shape)
    .background(Color(0xF0191B1C))
    .background(Brush.verticalGradient(listOf(palette.surfaceTop, palette.surfaceBottom)))
    .border(1.dp, palette.surfaceBorder, shape)

@Composable
fun GamePanel(onClosed: () -> Unit) {
    val palette = GamePalette
    val closing by TouchControls.panelClosing
    val visible = remember { MutableTransitionState(false) }
    visible.targetState = !closing
    LaunchedEffect(visible.currentState, visible.isIdle, closing) {
        if (closing && visible.isIdle && !visible.currentState) onClosed()
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val cardWidth = minOf((maxWidth - 32.dp).coerceAtLeast(1.dp), UtilitySettingsWidth)
        val maxCardHeight = (maxHeight - 24.dp).coerceAtLeast(1.dp)
        AnimatedVisibility(
            visibleState = visible,
            enter = fadeIn(tween(220)),
            exit = fadeOut(tween(200)),
        ) {
            Box(
                Modifier
                    .fillMaxSize()
                    .background(Color(0x59000000))
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        onClickLabel = "Close",
                        onClick = { TouchControls.closePanel() },
                    ),
            )
        }
        AnimatedVisibility(
            visibleState = visible,
            modifier = Modifier
                .align(Alignment.TopCenter)
                .windowInsetsPadding(WindowInsets.systemBars.union(WindowInsets.displayCutout)),
            enter = slideInVertically(tween(420, easing = PortalEmphasized)) { -it / 5 } +
                fadeIn(tween(260, easing = PortalEmphasizedDecelerate)) +
                scaleIn(tween(420, easing = PortalEmphasized), initialScale = 0.96f),
            exit = slideOutVertically(tween(220, easing = PortalEmphasizedAccelerate)) { -it / 6 } +
                fadeOut(tween(180, easing = PortalEmphasizedAccelerate)) +
                scaleOut(tween(220, easing = PortalEmphasizedAccelerate), targetScale = 0.97f),
        ) {
            val shape = remember { RoundedCornerShape(CardCorner) }
            Box(
                Modifier
                    .padding(top = 12.dp, start = 16.dp, end = 16.dp, bottom = 12.dp)
                    .widthIn(max = UtilitySettingsWidth)
                    .fillMaxWidth()
                    .heightIn(max = maxCardHeight)
                    .gameCard(palette, shape),
            ) {
                GameSettingsContent(
                    palette,
                    cardWidth,
                    maxCardHeight,
                    onBack = { TouchControls.closePanel() },
                    onEditController = { TouchControls.startEditing() },
                )
            }
        }
    }
}

@Composable
internal fun GameSettingsContent(palette: PortalPalette, width: Dp, maxHeight: Dp, onBack: () -> Unit, onEditController: () -> Unit) {
    val context = LocalContext.current
    val appId by TouchControls.appId
    val gameName by TouchControls.gameName
    val gameRunning by TouchControls.gameRunning
    val layout by TouchControls.layout
    val physicalPad by TouchControls.physicalPad
    // Read so the switch follows changes made from the handle.
    TouchControls.controllerOn.value
    TouchControls.showWithPad.value
    val haptics by TouchControls.haptics
    val rumble by TouchControls.rumble
    val analog by TouchControls.analog
    val visible = TouchControls.controllerVisible
    // With the desktop on a monitor, the whole screen is the controller.
    val presenting by TouchControls.presenting
    val screenScale by TouchControls.screenScale
    val noun = deviceNoun(context)

    var ownSettings by remember(appId) { mutableStateOf(GameSettings.hasAppConfig(context, appId)) }
    var config by remember(appId, ownSettings) { mutableStateOf(GameSettings.load(context, appId)) }
    fun update(next: GameConfig) {
        config = next
        GameSettings.save(context, appId, next)
    }

    UtilitySettingsCard(palette, width, maxHeight, onBack, header = {
        AnimatedContent(gameName ?: if (gameRunning) "Game settings" else "Gaming",
            transitionSpec = { fadeIn(tween(220, delayMillis = 60)).togetherWith(fadeOut(tween(120))) }, label = "current game") { name -> Text(
            text = name,
            fontSize = 19.sp,
            fontWeight = FontWeight.SemiBold,
            color = palette.textPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        ) }
        AnimatedContent(when {
                appId != null -> "Running · Steam app $appId"
                gameRunning -> "Running"
                else -> "No game running · settings apply to the next one"
            }, transitionSpec = { fadeIn(tween(220)).togetherWith(fadeOut(tween(120))) }, label = "game status") { status -> Text(
            text = status,
            fontSize = 12.sp,
            lineHeight = 16.sp,
            fontWeight = FontWeight.Medium,
            color = palette.textMuted,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        ) }
    }) {
        SettingsSectionHeading("On-screen controller", palette)
        SettingsGroup(palette) {
            SettingsToggle(
                title = "Show controller",
                subtitle = when {
                    presenting -> if (visible) null else "Turns this $noun into a game controller"
                    physicalPad && !visible -> "Hidden while a controller is connected"
                    physicalPad -> "Shown alongside your controller"
                    !gameRunning -> "Appears when a game starts"
                    else -> null
                },
                checked = visible,
                palette = palette,
                onChange = { TouchControls.toggleController() },
            )
            SettingsDivider(palette)
            if (presenting) {
                val room = rememberSizeRoom(wholeScreen = true)
                val size = min(screenScale, room)
                SliderRow(
                    title = "Size",
                    value = size,
                    range = PadLayout.MIN_USER_SCALE..min(PadLayout.MAX_USER_SCALE, room),
                    valueText = "${(size * 100).roundToInt()}%",
                    palette = palette,
                    onChange = { TouchControls.setScreenScale(it, persist = false) },
                    onFinished = { TouchControls.setScreenScale(TouchControls.screenScale.value, persist = true) },
                )
            } else {
                SliderRow(
                    title = "Opacity",
                    value = layout.opacity,
                    range = ControllerLayout.MIN_OPACITY..1f,
                    valueText = "${(layout.opacity * 100).roundToInt()}%",
                    palette = palette,
                    onChange = { TouchControls.updateLayout(layout.copy(opacity = it), persist = false) },
                    onFinished = { TouchControls.updateLayout(TouchControls.layout.value, persist = true) },
                )
                FloatingSizeRow("Size", layout, palette)
                SettingsDivider(palette)
                NavRow(
                    title = "Edit layout",
                    subtitle = if (TouchControls.appLayout.value) "Using this game's own layout" else "Move, resize and hide controls",
                    palette = palette,
                ) { onEditController() }
            }
        }

        SettingsSectionHeading("Feel", palette)
        SettingsGroup(palette) {
            SettingsToggle("Button vibration", "A tap you can feel on every press", haptics, palette) {
                TouchControls.setHaptics(it)
            }
            SettingsDivider(palette)
            SettingsToggle("Rumble", "The $noun vibrates when a game rumbles", rumble, palette) {
                TouchControls.setRumble(it)
            }
            SettingsDivider(palette)
            SettingsToggle("Analog triggers", "Press LT and RT lower down to press harder", analog, palette) {
                TouchControls.setAnalogTriggers(it)
            }
        }

        SettingsSectionHeading("Game settings", palette)
        SettingsGroup(palette) {
            val id = appId
            AnimatedVisibility(
                id != null,
                enter = fadeIn(tween(200, delayMillis = 60)) + expandVertically(spring(dampingRatio = 1f, stiffness = 380f)),
                exit = fadeOut(tween(120)) + shrinkVertically(spring(dampingRatio = 1f, stiffness = 380f)),
            ) {
                Column {
                    SettingsToggle(
                        title = "Only for this game",
                        subtitle = if (ownSettings) "${gameName ?: "This game"} keeps its own settings" else "Off: every game shares these settings",
                        checked = ownSettings,
                        palette = palette,
                    ) { own ->
                        if (id != null) GameSettings.setAppConfig(context, id, own)
                        ownSettings = own
                    }
                    SettingsDivider(palette)
                }
            }
            val vramOptions = remember { listOf(2048, 3072, 4096, 6144, 8192) }
            OptionRow(
                title = "Video memory",
                subtitle = "What Windows games are told the GPU has",
                options = vramOptions,
                selected = config.vramMb,
                label = { "${(it / 102.4f).roundToInt() / 10f}".removeSuffix(".0") + " GB" },
                palette = palette,
            ) { update(config.copy(vramMb = it)) }
            SettingsDivider(palette)
            val fpsOptions = remember { listOf(0, 30, 45, 60, 90, 120) }
            OptionRow(
                title = "Frame-rate cap",
                subtitle = "Steadier pacing and less heat (DirectX games)",
                options = fpsOptions,
                selected = config.fpsLimit,
                label = { if (it == 0) "Off" else "$it" },
                palette = palette,
            ) { update(config.copy(fpsLimit = it)) }
            SettingsDivider(palette)
            SettingsToggle("Frame-rate counter", "DXVK's FPS readout in the corner", config.hud, palette) {
                update(config.copy(hud = it))
            }
        }

        SettingsSectionHeading("Compatibility", palette)
        SettingsGroup(palette) {
            val protonOptions = remember { listOf("", "stable", "experimental") }
            OptionRow(
                title = "Proton",
                subtitle = "Which installed Proton for ARM64 runs Windows games",
                options = protonOptions,
                selected = config.proton,
                label = {
                    when (it) {
                        "stable" -> "Stable"
                        "experimental" -> "Experimental"
                        "" -> "Newest"
                        else -> it
                    }
                },
                palette = palette,
            ) { update(config.copy(proton = it)) }
            SettingsDivider(palette)
            val wow64Options = remember { listOf("", "box64") }
            OptionRow(
                title = "32-bit Windows code",
                subtitle = "Translator for 32-bit games and launchers",
                options = wow64Options,
                selected = config.wow64,
                label = { if (it == "box64") "Box64" else "FEX" },
                palette = palette,
            ) { update(config.copy(wow64 = it)) }
            SettingsDivider(palette)
            SettingsToggle("FEX code cache", "Keep translated x86 code between runs for faster starts", config.fexCache, palette) {
                update(config.copy(fexCache = it))
            }
        }
        Text(
            text = "Game settings apply the next time a game starts. A game's Steam launch options override them.",
            modifier = Modifier.padding(start = 4.dp, end = 4.dp, top = 10.dp),
            fontSize = 11.sp,
            fontWeight = FontWeight.Medium,
            color = palette.textMuted,
            lineHeight = 15.sp,
        )
    }
}

/** Floating bar shown while the controller layout is being edited. */
@Composable
fun EditBar() {
    val palette = GamePalette
    val shape = remember { RoundedCornerShape(CardCorner) }
    val layout by TouchControls.layout
    val selected by TouchControls.selectedState
    val appId by TouchControls.appId
    val gameName by TouchControls.gameName
    val appLayout by TouchControls.appLayout
    val configuration = LocalConfiguration.current
    val compactWidth = configuration.screenWidthDp < 420
    val maxBarHeight = (configuration.screenHeightDp.dp * 0.56f).coerceIn(148.dp, 360.dp)
    var confirmReset by remember { mutableStateOf(false) }
    LaunchedEffect(confirmReset) {
        if (confirmReset) {
            delay(3500)
            confirmReset = false
        }
    }
    Column(
        modifier = Modifier
            .windowInsetsPadding(WindowInsets.systemBars.union(WindowInsets.displayCutout))
            .padding(top = 12.dp, start = 16.dp, end = 16.dp)
            .widthIn(max = EditBarWidth)
            .heightIn(max = maxBarHeight)
            .gameCard(palette, shape)
            .padding(start = 18.dp, end = 14.dp, top = 12.dp, bottom = 10.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f).padding(end = 8.dp)) {
                Text("Edit controller", fontSize = 15.sp, fontWeight = FontWeight.SemiBold, color = palette.textPrimary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(
                    text = "Drag to move. Tap a control to resize or hide.",
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Medium,
                    color = palette.textMuted,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            QuietButton(
                text = if (confirmReset) (if (compactWidth) "Confirm" else "Tap to reset") else "Reset",
                palette = palette,
                animateLabel = false,
            ) {
                if (confirmReset) {
                    confirmReset = false
                    TouchControls.resetLayout()
                } else {
                    confirmReset = true
                }
            }
            Spacer(Modifier.width(8.dp))
            QuietButton("Done", palette, accent = true) { TouchControls.stopEditing() }
        }
        Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState())) {
            val control = selected
            AnimatedContent(control, transitionSpec = { fadeIn(tween(220, delayMillis = 60)).togetherWith(fadeOut(tween(120))) }, label = "selected control") { item ->
                if (item != null) {
                    Column {
                        val state = layout.element(item)
                        Spacer(Modifier.height(6.dp))
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                text = item.title,
                                modifier = Modifier.weight(1f),
                                fontSize = 13.sp,
                                fontWeight = FontWeight.SemiBold,
                                color = palette.accent,
                            )
                            QuietButton(if (state.visible) "Hide" else "Show", palette) {
                                TouchControls.setElementVisible(item, !state.visible)
                            }
                        }
                        SliderRow(
                            title = "${item.title} size",
                            value = state.scale,
                            range = ControllerLayout.MIN_ELEMENT_SCALE..ControllerLayout.MAX_ELEMENT_SCALE,
                            valueText = "${(state.scale * 100).roundToInt()}%",
                            palette = palette,
                            onChange = { TouchControls.setElementScale(item, it, persist = false) },
                            onFinished = { TouchControls.updateLayout(TouchControls.layout.value, persist = true) },
                        )
                    }
                }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                Box(Modifier.weight(1f)) {
                    SliderRow(
                        title = "Opacity",
                        value = layout.opacity,
                        range = ControllerLayout.MIN_OPACITY..1f,
                        valueText = "${(layout.opacity * 100).roundToInt()}%",
                        palette = palette,
                        onChange = { TouchControls.updateLayout(layout.copy(opacity = it), persist = false) },
                        onFinished = { TouchControls.updateLayout(TouchControls.layout.value, persist = true) },
                    )
                }
                Box(Modifier.weight(1f)) {
                    FloatingSizeRow("Overall size", layout, palette)
                }
            }
            AnimatedVisibility(
                appId != null,
                enter = fadeIn(tween(200, delayMillis = 60)) + expandVertically(spring(dampingRatio = 1f, stiffness = 380f)),
                exit = fadeOut(tween(120)) + shrinkVertically(spring(dampingRatio = 1f, stiffness = 380f)),
            ) {
                SettingsToggle(
                    title = "Layout only for ${gameName ?: "this game"}",
                    subtitle = if (appLayout) "Other games keep the shared layout" else "Off: every game shares this layout",
                    checked = appLayout,
                    palette = palette,
                ) { TouchControls.setAppLayout(it) }
            }
        }
    }
}

/**
 * How far Size can grow the controller on this screen ([TouchControls.sizeRoom]):
 * a phone's fills it at 100%, a tablet's has room.
 */
@Composable
private fun rememberSizeRoom(wholeScreen: Boolean): Float {
    val context = LocalContext.current
    val configuration = LocalConfiguration.current
    return remember(wholeScreen, configuration.screenWidthDp, configuration.screenHeightDp) {
        TouchControls.sizeRoom(context, wholeScreen)
    }
}

/** The floating controller's Size, up to what this screen holds. */
@Composable
private fun FloatingSizeRow(title: String, layout: ControllerLayout, palette: PortalPalette) {
    val room = rememberSizeRoom(wholeScreen = false)
    val size = min(layout.scale, room)
    SliderRow(
        title = title,
        value = size,
        range = ControllerLayout.MIN_SCALE..min(ControllerLayout.MAX_SCALE, room),
        valueText = "${(size * 100).roundToInt()}%",
        palette = palette,
        onChange = { TouchControls.updateLayout(layout.copy(scale = it), persist = false) },
        onFinished = { TouchControls.updateLayout(TouchControls.layout.value, persist = true) },
    )
}

@Composable
private fun NavRow(title: String, subtitle: String?, palette: PortalPalette, onClick: () -> Unit) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(enabled = LocalUtilityContentActive.current, role = Role.Button, onClick = onClick)
            .padding(vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        SettingsRowText(title, subtitle, palette, Modifier.weight(1f).padding(end = 12.dp))
        Canvas(Modifier.size(width = 8.dp, height = 14.dp)) {
            val stroke = 1.8.dp.toPx()
            val mid = Offset(size.width - stroke, size.height / 2f)
            drawLine(palette.textMuted, Offset(stroke, stroke), mid, stroke, StrokeCap.Round)
            drawLine(palette.textMuted, mid, Offset(stroke, size.height - stroke), stroke, StrokeCap.Round)
        }
    }
}

@Composable
private fun SliderRow(
    title: String,
    value: Float,
    range: ClosedFloatingPointRange<Float>,
    valueText: String,
    palette: PortalPalette,
    onChange: (Float) -> Unit,
    onFinished: () -> Unit,
) {
    Column(Modifier.fillMaxWidth().padding(top = 10.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(title, modifier = Modifier.weight(1f), fontSize = 14.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
            Text(valueText, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, color = palette.textMuted)
        }
        PortalSlider(title, valueText, value, range, palette, onChange, onFinished)
    }
}

/** A slim slider: thin track, ivory knob; drag or tap anywhere along it. */
@Composable
private fun PortalSlider(
    title: String,
    valueText: String,
    value: Float,
    range: ClosedFloatingPointRange<Float>,
    palette: PortalPalette,
    onChange: (Float) -> Unit,
    onFinished: () -> Unit,
) {
    val change by rememberUpdatedState(onChange)
    val finished by rememberUpdatedState(onFinished)
    val enabled = LocalUtilityContentActive.current
    val span = (range.endInclusive - range.start).coerceAtLeast(1e-6f)
    val fraction = ((value - range.start) / span).coerceIn(0f, 1f)
    val knob = 9.dp
    Canvas(
        Modifier
            .fillMaxWidth()
            .height(48.dp)
            .semantics {
                contentDescription = title
                stateDescription = valueText
                progressBarRangeInfo = ProgressBarRangeInfo(value.coerceIn(range), range)
                if (!enabled) disabled()
                setProgress { next ->
                    if (enabled) { change(next.coerceIn(range)); finished() }
                    enabled
                }
            }
            .pointerInput(range, enabled) {
                if (!enabled) return@pointerInput
                val radius = knob.toPx()
                fun at(x: Float): Float {
                    val usable = (size.width - radius * 2f).coerceAtLeast(1f)
                    return range.start + ((x - radius) / usable).coerceIn(0f, 1f) * span
                }
                awaitEachGesture {
                    val down = awaitFirstDown()
                    // A vertical gesture belongs to the settings list. Only
                    // claim the slider once the finger deliberately moves sideways.
                    var started = false
                    try {
                        val drag = awaitHorizontalTouchSlopOrCancellation(down.id) { pointer, _ ->
                            pointer.consume()
                            started = true
                            change(at(pointer.position.x))
                        }
                        if (drag != null) horizontalDrag(drag.id) { pointer ->
                            pointer.consume(); change(at(pointer.position.x))
                        } else {
                            val up = currentEvent.changes.firstOrNull { it.id == down.id }
                            if (up != null && !up.pressed && !up.isConsumed) {
                                up.consume(); started = true; change(at(up.position.x))
                            }
                        }
                    } finally {
                        if (started) finished()
                    }
                }
            },
    ) {
        val radius = knob.toPx()
        val thickness = 4.dp.toPx()
        val cy = size.height / 2f
        val start = radius
        val end = size.width - radius
        val x = start + (end - start) * fraction
        val corner = CornerRadius(thickness / 2f)
        drawRoundRect(palette.textMuted.copy(alpha = 0.2f), Offset(start, cy - thickness / 2f), Size(end - start, thickness), corner)
        drawRoundRect(palette.accent, Offset(start, cy - thickness / 2f), Size(x - start, thickness), corner)
        drawCircle(palette.pillShadow, radius + 1.5.dp.toPx(), Offset(x, cy + 1.dp.toPx()))
        drawCircle(palette.textPrimary, radius, Offset(x, cy))
    }
}

@Composable
private fun <T> OptionRow(
    title: String,
    subtitle: String,
    options: List<T>,
    selected: T,
    label: (T) -> String,
    palette: PortalPalette,
    onSelect: (T) -> Unit,
) {
    Column(Modifier.fillMaxWidth().padding(vertical = 10.dp)) {
        SettingsRowText(title, subtitle, palette, Modifier)
        Spacer(Modifier.height(8.dp))
        // Preserve custom values instead of displaying a different setting as selected.
        val choices = if (selected in options) options else options + selected
        val enabled = LocalUtilityContentActive.current
        val fontScale = LocalDensity.current.fontScale
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val longest = choices.maxOf { label(it).length }
            val minSegment = (longest * 6.4f * fontScale + 18f).dp
            val controlWidth = maxOf(maxWidth, minSegment * choices.size)
            val scrollState = rememberScrollState()
            Box(Modifier.fillMaxWidth().horizontalScroll(scrollState, enabled = enabled)) {
                SlidingSegmentedControl(
                    modifier = Modifier.width(controlWidth),
                    options = choices,
                    selected = selected,
                    onSelect = { if (enabled) onSelect(it) },
                    label = label,
                    palette = palette,
                    height = 42.dp,
                    enabled = enabled,
                )
            }
        }
    }
}
