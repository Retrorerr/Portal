package app.polarbear

import android.os.Build
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.setup.PortalColors
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.components.PortalGlyph
import app.polarbear.setup.components.PortalIcon
import app.polarbear.setup.components.PortalSwitch
import app.polarbear.setup.components.SlidingSegmentedControl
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
) {
    UtilitySettingsCard(palette, width, maxHeight, onBack, header = {
        Text("Portal settings", fontSize = 19.sp, fontWeight = FontWeight.SemiBold, color = palette.textPrimary)
    }) {
        Spacer(Modifier.height(14.dp))
        SettingsGroup(palette) {
            SettingsToggle(
                title = "Hide cursor",
                subtitle = "Show only the Plasma cursor on the desktop",
                checked = host.androidCursorHidden,
                palette = palette,
                onChange = host::setHideAndroidCursor,
            )
            SettingsDivider(palette)
            SettingsToggle(
                title = "Use Android screen timeout",
                subtitle = "Apps can still keep the screen awake",
                checked = host.useAndroidScreenTimeout,
                palette = palette,
                accessory = { SettingsCoffeeCup(visible = settingsOpen && !host.useAndroidScreenTimeout, palette = palette) },
                onChange = host::setAndroidScreenTimeoutEnabled,
            )
            SettingsDivider(palette)
            SettingsToggle(
                title = "Use Portal keyboard",
                subtitle = "Replaces Android's keyboard for text fields",
                checked = host.usePortalKeyboard,
                palette = palette,
                onChange = host::setPortalKeyboardEnabled,
            )
            SettingsDivider(palette)
            val modifier = host.functionKeyModifier
            SettingsRowText(
                title = "Physical function keys",
                subtitle = if (modifier == FunctionKeyModifier.Off) {
                    "Hold Right Ctrl or an Alt key with 1–0, minus or equals for F1–F12."
                } else {
                    "Hold ${modifier.label} with 1–0, minus or equals for F1–F12. A strip shows the F keys while you hold it."
                },
                palette = palette,
                modifier = Modifier.padding(top = 10.dp, bottom = 8.dp),
            )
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
            SettingsDivider(palette)
            SettingsToggle(
                title = "Low-latency audio",
                subtitle = "Skips Android's sound effects",
                checked = host.lowLatencyAudio,
                palette = palette,
                onChange = host::setLowLatencyAudioEnabled,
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
                        subtitle = if (outgoing) "Share plain text copied in Linux" else "Skip sensitive clips, files and images",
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
        SettingsSectionHeading("Portal interface", palette)
        SettingsGroup(palette) {
            SettingsToggle(
                title = "Hide the Portal screen",
                subtitle = "Portal opens straight to Linux. The Portal app there has updates, workspaces and settings",
                checked = host.openStraightToDesktop,
                palette = palette,
                onChange = host::setOpenStraightToDesktop,
            )
            SettingsDivider(palette)
            SettingsToggle(
                title = "Hide the capsule",
                subtitle = "Open the keyboard and controls from the Portal app in Linux",
                checked = host.capsuleHidden,
                palette = palette,
                onChange = host::setCapsuleHidden,
            )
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
            QuietButton("Done", palette, onClick = onBack)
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
internal fun SettingsRowText(title: String, subtitle: String?, palette: PortalPalette, modifier: Modifier) {
    Column(modifier) {
        Text(title, fontSize = 14.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
        AnimatedContent(subtitle, transitionSpec = { fadeIn(tween(200)).togetherWith(fadeOut(tween(100))) }, label = "setting detail") { text ->
            if (text != null) Text(text, fontSize = 11.5.sp, fontWeight = FontWeight.Normal, color = palette.textMuted, lineHeight = 15.sp)
        }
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
            accent -> palette.accent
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
            .clip(QuietButtonShape)
            .drawBehind { drawRect(fill.value) }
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
        val color = if (accent) PortalColors.Charcoal else palette.textPrimary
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
    onChange: (Boolean) -> Unit,
) {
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
        SettingsRowText(title, subtitle, palette, Modifier.weight(1f).padding(end = 12.dp))
        accessory()
        PortalSwitch(checked, palette)
    }
}
