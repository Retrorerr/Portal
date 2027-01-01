package app.polarbear

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.layout
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.gaming.NavRow
import app.polarbear.setup.AppActionPill
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.components.PortalGlyph
import app.polarbear.setup.components.PortalIcon
import app.polarbear.setup.components.PortalSwitch
import app.polarbear.setup.components.SlidingSegmentedControl
import app.polarbear.setup.components.accentLight
import app.polarbear.setup.components.accentShadow
import app.polarbear.setup.veilScrollRegion

internal val UtilitySettingsWidth = 440.dp
private val SettingsGroupShape = RoundedCornerShape(16.dp)
private val QuietButtonShape = RoundedCornerShape(50)

/**
 * The key held for F1–F12 on the number row (function_keys.rs): Right Ctrl,
 * which shortcuts never tell from Left Ctrl, or an Alt key, which every
 * keyboard has. An earlier Search or Caps Lock choice reads as Off.
 */
internal enum class FunctionKeyModifier(val label: String, val evdevCode: Int) {
    Off("Off", 0),
    RightCtrl("Right Ctrl", 97),
    RightAlt("Right Alt", 100),
    LeftAlt("Left Alt", 56),
}

@Composable
internal fun PortalSettingsContent(
    host: PortalActivity,
    palette: PortalPalette,
    width: Dp,
    maxHeight: Dp,
    settingsOpen: Boolean,
    onBack: () -> Unit,
    onDisplayMove: () -> Unit,
    onTyping: () -> Unit,
) {
    UtilitySettingsCard(palette, width, maxHeight, onBack, header = {
        Text("Portal settings", fontSize = 19.sp, fontWeight = FontWeight.SemiBold, color = palette.textPrimary)
    }) {
        MemorySettings(palette, settingsOpen)
        SettingsSectionHeading("Desktop", palette)
        SettingsGroup(palette) {
            SettingsToggle(
                title = "Touch pointer",
                subtitle = if (host.touchPointer) "Your finger moves the mouse pointer" else "Touches act where your finger is",
                info = "The screen works like a touchpad. Drag to move the pointer, tap to click and tap twice to " +
                    "double-click. Two fingers scroll, or tap with both to right-click. To move a window or select " +
                    "text, tap, then touch again and drag.",
                checked = host.touchPointer,
                palette = palette,
                onChange = host::setTouchPointerEnabled,
            )
            SettingsDivider(palette)
            SettingsToggle(
                title = "Hide cursor",
                subtitle = if (host.androidCursorHidden) "Only the Linux cursor shows" else "Android's cursor shows as well",
                checked = host.androidCursorHidden,
                palette = palette,
                onChange = host::setHideAndroidCursor,
            )
            SettingsDivider(palette)
            SettingsToggle(
                title = "Android screen timeout",
                subtitle = if (host.useAndroidScreenTimeout) "Turns off as set in Android" else "Stays on while Portal is open",
                checked = host.useAndroidScreenTimeout,
                palette = palette,
                accessory = { SettingsCoffeeCup(visible = settingsOpen && !host.useAndroidScreenTimeout, palette = palette) },
                onChange = host::setAndroidScreenTimeoutEnabled,
            )
            SettingsDivider(palette)
            SettingsToggle(
                title = "Use as Home app",
                subtitle = if (HomeApp.switchedOn) {
                    "The Home button opens your desktop. If something goes wrong, report it on GitHub."
                } else {
                    "The Home button opens Android's launcher"
                },
                info = "Your desktop also opens after a restart, and your Android apps are in its app menu. " +
                    "This is new and may not work well on every device. If you have a problem, turn it off and " +
                    "report it on GitHub with Report in Portal's menu.",
                checked = HomeApp.switchedOn,
                palette = palette,
                accessory = { SettingsBadge("Experimental", palette) },
                onChange = { HomeApp.set(host, it) },
            )
            val restart = HomeApp.needsRestart
            // It still shows its words while it folds away.
            var shown by remember { mutableStateOf(restart) }
            if (restart != null) shown = restart
            Folding(restart != null) {
                Column {
                    SettingsDivider(palette)
                    Row(Modifier.fillMaxWidth().padding(vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                        SettingsRowText(
                            when (shown) {
                                HomeApp.Restart.APART -> "Restart to finish"
                                HomeApp.Restart.LEFT_BEHIND -> "Restart the desktop"
                                else -> "Restart to turn it off"
                            },
                            when (shown) {
                                HomeApp.Restart.APART -> "Until then Portal stays in the recent apps. "
                                HomeApp.Restart.LEFT_BEHIND -> "Until then Portal opens and closes like a Home screen. "
                                else -> ""
                            } + "Your Linux apps will close.",
                            palette,
                            Modifier.weight(1f).padding(end = 12.dp),
                        )
                        AppActionPill(if (HomeApp.restarting) "Restarting" else "Restart", primary = !HomeApp.restarting, palette = palette) {
                            HomeApp.restartDesktop(host)
                        }
                    }
                }
            }
            Folding(HomeApp.on) {
                val canPutBack = remember(HomeWallpaper.on) { HomeWallpaper.canPutBack(host) }
                Column {
                    SettingsDivider(palette)
                    SettingsToggle(
                        title = "Match wallpaper",
                        subtitle = when {
                            HomeWallpaper.on -> "Android's home screen has your desktop's wallpaper"
                            canPutBack -> "Use your desktop's wallpaper in Android too"
                            else -> "Portal can't put your current Android wallpaper back afterwards"
                        },
                        info = "It shows behind an Android app as it closes. " + if (canPutBack) {
                            "Your Android wallpaper comes back when you turn this off."
                        } else {
                            "To have your Android wallpaper back, choose it again in Android's settings."
                        },
                        checked = HomeWallpaper.on,
                        palette = palette,
                        onChange = { HomeWallpaper.set(host, it) },
                    )
                }
            }
            SettingsDivider(palette)
            SettingsToggle(
                title = "Low-latency audio",
                subtitle = if (host.lowLatencyAudio) "Less delay, no Dolby or EQ effects" else "Dolby and EQ work, with more delay",
                checked = host.lowLatencyAudio,
                palette = palette,
                onChange = host::setLowLatencyAudioEnabled,
            )
        }
        SettingsSectionHeading("Keyboard", palette)
        SettingsGroup(palette) {
            SettingsToggle(
                title = "Use Portal keyboard",
                subtitle = if (host.usePortalKeyboard) "Text fields open Portal's keyboard" else "Text fields open Android's keyboard",
                checked = host.usePortalKeyboard,
                palette = palette,
                onChange = host::setPortalKeyboardEnabled,
            )
            SettingsDivider(palette)
            NavRow("Portal keyboard settings", "Languages, correction, keys and size", palette, onTyping)
            SettingsDivider(palette)
            val modifier = host.functionKeyModifier
            WithInfo(
                "Physical function keys",
                "For keyboards without F keys. While you hold the key you pick here, 1 to 0, minus and equals " +
                    "act as F1 to F12, and a strip on the screen shows them.",
                palette,
            ) { button ->
                SettingsRowText(
                    title = "Physical function keys",
                    subtitle = if (modifier == FunctionKeyModifier.Off) {
                        "Pick a key to hold for F1–F12"
                    } else {
                        "Hold ${modifier.label} and press a number"
                    },
                    palette = palette,
                    modifier = Modifier.padding(top = 10.dp, bottom = 8.dp),
                    badge = button,
                )
            }
            SlidingSegmentedControl(
                options = FunctionKeyModifier.entries,
                selected = host.functionKeyModifier,
                onSelect = host::selectFunctionKeyModifier,
                label = { it.label },
                palette = palette,
                modifier = Modifier.padding(bottom = 10.dp),
                height = 42.dp,
                enabled = LocalUtilityContentActive.current,
            )
        }
        Workspaces.state.value.activeWorkspace()?.let { workspace ->
            val owner = "${workspace.id}/${workspace.createdUnix}"
            SettingsSectionHeading("Clipboard in ${workspace.name}", palette)
            SettingsGroup(palette) {
                for (outgoing in listOf(false, true)) {
                    val enabled = remember(owner, outgoing) {
                        mutableStateOf(ClipboardWatch.enabled(host, owner, outgoing))
                    }
                    if (outgoing) SettingsDivider(palette)
                    SettingsToggle(
                        title = if (outgoing) "Copy to Android" else "Copy from Android",
                        subtitle = when {
                            outgoing && enabled.value -> "Copy in Linux, paste in Android"
                            outgoing -> "What you copy in Linux stays there"
                            enabled.value -> "Copy in Android, paste in Linux"
                            else -> "What you copy in Android stays there"
                        },
                        checked = enabled.value,
                        palette = palette,
                        onChange = {
                            ClipboardWatch.set(host, owner, outgoing, it)
                            enabled.value = it
                        },
                    )
                }
            }
        }
        ExternalDisplaySettings(host.portalDisplays, palette, settingsOpen, onDisplayMove)
    }
}

@Composable
internal fun UtilitySettingsCard(
    palette: PortalPalette,
    width: Dp,
    maxHeight: Dp,
    onBack: () -> Unit,
    header: @Composable ColumnScope.() -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    val scroll = rememberScrollState()
    Column(
        Modifier
            .widthIn(max = UtilitySettingsWidth)
            .width(width.coerceAtMost(UtilitySettingsWidth))
            .heightIn(max = maxHeight)
            // Taps on the card's own blank space must not reach the scrim.
            .pointerInput(Unit) { detectTapGestures { } }
            .padding(top = 18.dp),
    ) {
        Row(Modifier.padding(horizontal = 20.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f), content = header)
            Spacer(Modifier.width(12.dp))
            QuietButton("Back", palette, onClick = onBack)
        }

        Column(
            Modifier
                .weight(1f, fill = false)
                .veilScrollRegion(scroll)
                .verticalScroll(scroll, enabled = LocalUtilityContentActive.current)
                .padding(start = 20.dp, end = 20.dp, bottom = 18.dp),
            content = content,
        )
    }
}

/** Unified section heading shared across Portal settings, External display, and Game settings. */
@Composable
internal fun SettingsSectionHeading(title: String, palette: PortalPalette, modifier: Modifier = Modifier) {
    Text(
        text = title.uppercase(),
        modifier = modifier.padding(start = 4.dp, top = 16.dp, bottom = 6.dp),
        fontSize = 10.5.sp,
        fontWeight = FontWeight.SemiBold,
        letterSpacing = 1.1.sp,
        color = palette.textMuted,
    )
}

/** Grouped rows: one soft inset surface per section, like a settings list. */
@Composable
internal fun SettingsGroup(palette: PortalPalette, content: @Composable () -> Unit) {
    Column(
        Modifier
            .fillMaxWidth()
            .animateContentSize(spring(dampingRatio = 1f, stiffness = 380f))
            .clip(SettingsGroupShape)
            .background(palette.textPrimary.copy(alpha = 0.035f))
            .border(1.dp, palette.surfaceBorder, SettingsGroupShape)
            .padding(horizontal = 14.dp, vertical = 4.dp),
    ) { content() }
}

@Composable
internal fun SettingsDivider(palette: PortalPalette) {
    Box(Modifier.fillMaxWidth().padding(vertical = 2.dp).height(1.dp).background(palette.surfaceBorder))
}

@Composable
internal fun SettingsRowText(
    title: String,
    subtitle: String?,
    palette: PortalPalette,
    modifier: Modifier,
    badge: @Composable () -> Unit = {},
) {
    Column(modifier) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(title, Modifier.weight(1f, fill = false), fontSize = 14.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
            badge()
        }
        AnimatedContent(subtitle, transitionSpec = { fadeIn(tween(200)).togetherWith(fadeOut(tween(100))) }, label = "setting detail") { text ->
            if (text != null) Text(text, Modifier.padding(top = 1.dp), fontSize = 12.sp, fontWeight = FontWeight.Normal, color = palette.textSecondary, lineHeight = 16.sp)
        }
    }
}

/** A short word about a setting, beside its switch. */
@Composable
private fun SettingsBadge(text: String, palette: PortalPalette) {
    Text(
        text,
        Modifier.padding(end = 10.dp).border(1.dp, palette.accentText.copy(alpha = 0.5f), CircleShape)
            .padding(horizontal = 8.dp, vertical = 2.dp),
        fontSize = 11.sp,
        fontWeight = FontWeight.Medium,
        color = palette.accentText,
        maxLines = 1,
    )
}

/** A row whose [info], if any, folds out below it. [row] places the button for that after its title. */
@Composable
internal fun WithInfo(
    title: String,
    info: String?,
    palette: PortalPalette,
    row: @Composable (button: @Composable () -> Unit) -> Unit,
) {
    if (info == null) return row {}
    var open by remember { mutableStateOf(false) }
    Column {
        row { InfoButton("More about $title", open, palette) { open = !open } }
        Folding(open) {
            Text(
                info,
                Modifier.fillMaxWidth().padding(top = 2.dp, bottom = 12.dp),
                fontSize = 12.sp,
                lineHeight = 17.sp,
                color = palette.textSecondary,
            )
        }
    }
}

/** Part of a group that folds in and out. */
@Composable
internal fun Folding(open: Boolean, content: @Composable () -> Unit) {
    AnimatedVisibility(
        open,
        enter = fadeIn(tween(200, delayMillis = 60)) + expandVertically(spring(dampingRatio = 1f, stiffness = 380f)),
        exit = fadeOut(tween(120)) + shrinkVertically(spring(dampingRatio = 1f, stiffness = 380f)),
        label = "part of a settings group",
    ) { content() }
}

@Composable
private fun InfoButton(description: String, open: Boolean, palette: PortalPalette, onClick: () -> Unit) {
    val color = animateColorAsState(if (open) palette.accentText else palette.textMuted, tween(180), label = "info")
    Box(
        Modifier
            // Room for a finger, without taking it from the row.
            .layout { measurable, _ ->
                val target = 40.dp.roundToPx()
                val placeable = measurable.measure(Constraints.fixed(target, target))
                val width = 26.dp.roundToPx()
                val height = 16.dp.roundToPx()
                layout(width, height) { placeable.place((width - target) / 2, (height - target) / 2) }
            }
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                enabled = LocalUtilityContentActive.current,
                role = Role.Button,
                onClick = onClick,
            )
            .semantics { contentDescription = description },
        contentAlignment = Alignment.Center,
    ) {
        PortalIcon(PortalGlyph.Info, color.value, size = 15.dp)
    }
}

/**
 * A small, quiet pill for secondary actions (Done, Reset, Hide). [animateLabel]
 * off swaps a new label at once: in a window sized to its content, an animated
 * width resizes the window every frame.
 */
@Composable
internal fun QuietButton(
    text: String,
    palette: PortalPalette,
    accent: Boolean = false,
    animateLabel: Boolean = true,
    onClick: () -> Unit,
) {
    val active = LocalUtilityContentActive.current
    val interactions = remember { MutableInteractionSource() }
    val pressed by interactions.collectIsPressedAsState()
    val scale = animateFloatAsState(if (pressed && active) 0.96f else 1f, tween(110), label = "quiet button scale")
    val fill = animateColorAsState(
        when {
            accent -> palette.accentFill
            pressed -> palette.pressedFill
            else -> palette.surfaceTop
        },
        tween(150),
        label = "button fill",
    )
    Box(
        Modifier
            .graphicsLayer {
                scaleX = scale.value
                scaleY = scale.value
            }
            .accentShadow(QuietButtonShape, palette, lifted = accent)
            .clip(QuietButtonShape)
            .drawBehind {
                drawRect(fill.value)
                if (accent) accentLight(fill.value.alpha / palette.accentFill.alpha)
            }
            .then(
                if (accent) Modifier
                else Modifier.border(1.dp, palette.surfaceBorder, QuietButtonShape)
            )
            .heightIn(min = 40.dp)
            .clickable(
                interactionSource = interactions,
                indication = null,
                enabled = active,
                role = Role.Button,
                onClick = onClick,
            )
            .padding(horizontal = 16.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center,
    ) {
        val color = if (accent) palette.onAccent else palette.textPrimary
        if (animateLabel) {
            AnimatedContent(text, transitionSpec = { fadeIn(tween(180)).togetherWith(fadeOut(tween(100))) }, label = "button label") { label ->
                Text(label, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, color = color, maxLines = 1, softWrap = false, overflow = TextOverflow.Ellipsis)
            }
        } else {
            Text(text, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, color = color, maxLines = 1, softWrap = false, overflow = TextOverflow.Ellipsis)
        }
    }
}

/** Space a row's leading glyph takes, so rows beneath it can line up with its text. */
internal val SettingsGlyphInset = 34.dp

/** A row's leading glyph, showing what the row is about. */
@Composable
internal fun SettingsGlyph(glyph: PortalGlyph, palette: PortalPalette) {
    PortalIcon(glyph, palette.textSecondary, Modifier.padding(end = 14.dp), size = 20.dp)
}

@Composable
internal fun SettingsToggle(
    title: String,
    subtitle: String?,
    checked: Boolean,
    palette: PortalPalette,
    accessory: @Composable () -> Unit = {},
    icon: PortalGlyph? = null,
    info: String? = null,
    onChange: (Boolean) -> Unit,
) = WithInfo(title, info, palette) { button ->
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .toggleable(
                value = checked,
                enabled = LocalUtilityContentActive.current,
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                role = Role.Switch,
                onValueChange = onChange,
            )
            .padding(vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) SettingsGlyph(icon, palette)
        SettingsRowText(title, subtitle, palette, Modifier.weight(1f).padding(end = 12.dp), button)
        accessory()
        PortalSwitch(checked, palette)
    }
}
