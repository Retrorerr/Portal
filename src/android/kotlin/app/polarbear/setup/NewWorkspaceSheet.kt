package app.polarbear.setup

// A new workspace, from the Workspaces card. The card turns to this page: what
// a workspace is, a name for it (typed, or one of a few ideas), and what
// making it takes. Create makes it and Portal restarts into its setup, the
// same steps as the first one; the page stays to say so.

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.setup.components.PortalEmphasized
import app.polarbear.setup.components.PortalEmphasizedAccelerate
import app.polarbear.setup.components.PortalEmphasizedDecelerate
import app.polarbear.setup.components.PortalPanelSizeSpring
import app.polarbear.setup.components.rememberStorageCapacity

/** Names a tap away; any already in use are left out. */
private val NAME_IDEAS = listOf("Gaming", "Work", "School", "Sandbox")
private val WHITESPACE = Regex("\\s+")

/** Below this much height the page tightens its spacing. */
private val CompactSheetHeight = 380.dp

/** Below this much height the buttons give way to Create beside the title. */
private val TightSheetHeight = 180.dp

/** The longest name the native side takes (workspaces.rs, MAX_NAME_CHARS). */
private const val MAX_NAME_CHARS = 40

/** What setting up a workspace downloads and keeps, in GB. */
private const val SETUP_GB = MINIMAL_INSTALLED_MB / 1000f

/**
 * The new-workspace page. [names] are the workspaces there are; [created]
 * is the name of the one just made, while Portal restarts into it.
 * [onCreate] makes the workspace for that name: null once Portal is
 * restarting, else why not.
 */
@Composable
internal fun NewWorkspaceSheet(
    names: List<String>,
    created: String?,
    palette: PortalPalette,
    onBack: () -> Unit,
    onCreate: (String) -> String?,
) {
    var value by remember { mutableStateOf(TextFieldValue()) }
    var refusal by remember { mutableStateOf<String?>(null) }
    // As the native side will store it: trimmed, inner spaces folded.
    val name = value.text.split(WHITESPACE).filter { it.isNotEmpty() }.joinToString(" ")
    val problem = when {
        name.length > MAX_NAME_CHARS -> "Keep the name to $MAX_NAME_CHARS characters."
        names.any { it.equals(name, ignoreCase = true) } -> "There’s already a workspace called “$name”."
        else -> null
    }
    val ready = name.isNotEmpty() && problem == null && created == null
    val create = { if (ready) refusal = onCreate(name) }
    val capacity = rememberStorageCapacity()
    val freeGb = capacity?.availableBytes?.let { it / 1_000_000_000f }

    // The header and the buttons stay put; on a short card (a phone on its
    // side, or with the keyboard up) what is between them scrolls.
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val compact = maxHeight < CompactSheetHeight
        // With the keyboard up on a phone on its side there is room for the
        // field and little else: Create moves up beside the title, and Back
        // stands in for Cancel.
        val tight = maxHeight < TightSheetHeight && created == null
        val gap = if (compact) 10.dp else 16.dp
        Column(Modifier.fillMaxWidth()) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                SheetBack(palette = palette, enabled = created == null, onClick = onBack)
                Text(
                    text = "New workspace",
                    modifier = Modifier.weight(1f).padding(start = 4.dp),
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.textPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                AnimatedVisibility(
                    visible = tight,
                    enter = fadeIn(tween(220, delayMillis = 60, easing = PortalEmphasizedDecelerate)),
                    exit = fadeOut(tween(120, easing = PortalEmphasizedAccelerate)),
                ) {
                    Box(Modifier.padding(end = 4.dp)) {
                        PanelButton(text = "Create", primary = true, palette = palette, enabled = ready, onClick = create)
                    }
                }
            }
            val scroll = rememberScrollState()
            Column(Modifier.weight(1f, fill = false).veilScrollRegion(scroll).verticalScroll(scroll)) {
                if (!tight) {
                    Text(
                        text = "Its own desktop, with its own apps, files and settings, kept apart from the rest.",
                        modifier = Modifier.padding(start = 4.dp, top = 4.dp, end = 4.dp),
                        fontSize = 12.sp,
                        lineHeight = 17.sp,
                        fontWeight = FontWeight.Medium,
                        color = palette.textMuted,
                    )
                    Spacer(Modifier.height(if (compact) 10.dp else 16.dp))
                } else {
                    Spacer(Modifier.height(6.dp))
                }
                // Settled once the workspace is made.
                val settled = animateFloatAsState(if (created == null) 1f else 0.5f, tween(320), label = "name settled")
                Column(Modifier.padding(horizontal = 4.dp).graphicsLayer { alpha = settled.value }) {
                    NameInput(
                        value = value,
                        onValueChange = {
                            if (it.text != value.text) refusal = null
                            value = it
                        },
                        enabled = created == null,
                        palette = palette,
                        onDone = create,
                    )
                    val ideas = NAME_IDEAS.filter { idea -> names.none { it.equals(idea, ignoreCase = true) } }
                    if (ideas.isNotEmpty()) {
                        Row(
                            modifier = Modifier
                                .padding(top = 10.dp)
                                .horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            ideas.forEach { idea ->
                                IdeaChip(
                                    label = idea,
                                    selected = name.equals(idea, ignoreCase = true),
                                    enabled = created == null,
                                    palette = palette,
                                ) {
                                    value = TextFieldValue(idea, selection = TextRange(idea.length))
                                    refusal = null
                                }
                            }
                        }
                    }
                }
                // What it takes, and whether there is room for it; it goes once the workspace is made.
                AnimatedVisibility(
                    visible = created == null,
                    enter = fadeIn(tween(240, delayMillis = 60)) + expandVertically(tween(320, easing = PortalEmphasized)),
                    exit = fadeOut(tween(140)) + shrinkVertically(tween(320, easing = PortalEmphasized)),
                ) {
                    Column(Modifier.fillMaxWidth().padding(top = gap)) {
                        val short = freeGb != null && freeGb < SETUP_GB
                        Text(
                            text = when {
                                short -> "It needs %.1f GB of space, and %.1f GB is free.".format(SETUP_GB, freeGb)
                                freeGb != null -> "Needs %.1f GB of space (%.0f GB free) and about a 1 GB download.".format(SETUP_GB, freeGb)
                                else -> "Needs %.1f GB of space and about a 1 GB download.".format(SETUP_GB)
                            },
                            modifier = Modifier.padding(start = 4.dp, end = 4.dp),
                            fontSize = 11.sp,
                            lineHeight = 15.sp,
                            fontWeight = FontWeight.Medium,
                            color = if (short) palette.accentText else palette.textSecondary,
                        )
                        Text(
                            text = "Portal restarts to set it up. Your other workspaces stay just as they are.",
                            modifier = Modifier.padding(start = 4.dp, top = 2.dp, end = 4.dp),
                            fontSize = 11.sp,
                            lineHeight = 15.sp,
                            color = palette.textMuted,
                        )
                        val message = problem ?: refusal
                        AnimatedVisibility(
                            visible = message != null,
                            enter = fadeIn(tween(240, delayMillis = 60)) + expandVertically(tween(320, easing = PortalEmphasized)),
                            exit = fadeOut(tween(140)) + shrinkVertically(tween(280, easing = PortalEmphasized)),
                        ) {
                            // Keeps its last words while it folds away.
                            var shown by remember { mutableStateOf("") }
                            LaunchedEffect(message) { if (message != null) shown = message }
                            Text(
                                text = shown,
                                modifier = Modifier.padding(start = 4.dp, top = 10.dp, end = 4.dp),
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                                color = palette.accentText,
                            )
                        }
                    }
                }
            }
            AnimatedVisibility(
                visible = !tight,
                enter = fadeIn(tween(220, delayMillis = 60, easing = PortalEmphasizedDecelerate)) +
                    expandVertically(tween(280, easing = PortalEmphasized)),
                exit = fadeOut(tween(120, easing = PortalEmphasizedAccelerate)) +
                    shrinkVertically(tween(280, easing = PortalEmphasized)),
            ) {
            AnimatedContent(
                targetState = created,
                transitionSpec = {
                    fadeIn(tween(320, delayMillis = 120, easing = PortalEmphasizedDecelerate))
                        .togetherWith(fadeOut(tween(160, easing = PortalEmphasizedAccelerate)))
                        .using(SizeTransform(clip = false) { _, _ -> PortalPanelSizeSpring })
                },
                label = "new workspace footer",
            ) { made ->
                if (made == null) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(top = gap, end = 4.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        PanelButton(text = "Cancel", primary = false, palette = palette, onClick = onBack)
                        PanelButton(text = "Create workspace", primary = true, palette = palette, enabled = ready, onClick = create)
                    }
                } else {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(start = 4.dp, top = gap, bottom = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        StackGlyph(palette, busy = true)
                        Column(Modifier.padding(start = 12.dp)) {
                            Text(
                                text = "Restarting Portal…",
                                fontSize = 13.sp,
                                fontWeight = FontWeight.SemiBold,
                                color = palette.textPrimary,
                            )
                            Text(
                                text = "“$made” opens in setup next: the same few steps as the first time.",
                                fontSize = 11.sp,
                                lineHeight = 15.sp,
                                color = palette.textMuted,
                            )
                        }
                    }
                }
            }
            }
        }
    }
}

/**
 * The name: one line, words capitalised, Enter makes the workspace. It asks
 * to stay in view while the keyboard opens.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun NameInput(
    value: TextFieldValue,
    onValueChange: (TextFieldValue) -> Unit,
    enabled: Boolean,
    palette: PortalPalette,
    onDone: () -> Unit,
) {
    var focused by remember { mutableStateOf(false) }
    val seen = remember { BringIntoViewRequester() }
    val ime = WindowInsets.ime
    val density = LocalDensity.current
    val keyboardVisible by remember(ime, density) { derivedStateOf { ime.getBottom(density) > 0 } }
    LaunchedEffect(keyboardVisible, focused) { if (keyboardVisible && focused) seen.bringIntoView() }
    val ring = animateColorAsState(
        if (focused) palette.accent.copy(alpha = 0.75f) else palette.surfaceBorder,
        tween(200),
        label = "name ring",
    )
    val shape = remember { RoundedCornerShape(12.dp) }
    val style = TextStyle(color = palette.textPrimary, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
    BasicTextField(
        value = value,
        onValueChange = onValueChange,
        enabled = enabled,
        modifier = Modifier
            .fillMaxWidth()
            .bringIntoViewRequester(seen)
            .onFocusChanged { focused = it.isFocused },
        singleLine = true,
        textStyle = style,
        cursorBrush = SolidColor(palette.accent),
        keyboardOptions = KeyboardOptions(
            capitalization = KeyboardCapitalization.Words,
            autoCorrectEnabled = false,
            imeAction = ImeAction.Done,
        ),
        keyboardActions = KeyboardActions(onDone = { onDone() }),
        decorationBox = { field ->
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(46.dp)
                    .clip(shape)
                    .drawBehind {
                        val r = 12.dp.toPx()
                        val strokePx = 1.dp.toPx()
                        drawRoundRect(palette.textPrimary.copy(alpha = 0.05f), cornerRadius = CornerRadius(r))
                        drawRoundRect(
                            color = ring.value,
                            topLeft = Offset(strokePx / 2f, strokePx / 2f),
                            size = Size(size.width - strokePx, size.height - strokePx),
                            cornerRadius = CornerRadius((r - strokePx / 2f).coerceAtLeast(0f)),
                            style = Stroke(strokePx),
                        )
                    }
                    .padding(horizontal = 14.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (value.text.isEmpty()) {
                    Text(
                        text = "Name it",
                        style = style.copy(color = palette.textMuted.copy(alpha = 0.7f), fontWeight = FontWeight.Medium),
                        maxLines = 1,
                    )
                }
                field()
            }
        },
    )
}

/** A name to use as it is, or as a start. */
@Composable
private fun IdeaChip(
    label: String,
    selected: Boolean,
    enabled: Boolean,
    palette: PortalPalette,
    onClick: () -> Unit,
) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val scale = animateFloatAsState(if (enabled && pressed) 0.96f else 1f, tween(110), label = "idea press")
    val fill = animateColorAsState(
        if (selected) palette.accent else if (enabled && pressed) palette.pressedFill else palette.accent.copy(alpha = 0f),
        tween(180),
        label = "idea fill",
    )
    val shape = remember { RoundedCornerShape(50) }
    Box(
        Modifier
            .graphicsLayer {
                val s = scale.value
                scaleX = s
                scaleY = s
            }
            .clip(shape)
            .drawBehind {
                val c = fill.value
                if (c.alpha > 0.001f) drawRect(c)
                if (!selected) {
                    val strokePx = 1.dp.toPx()
                    val r = size.height / 2f
                    drawRoundRect(
                        color = palette.surfaceBorder,
                        topLeft = Offset(strokePx / 2f, strokePx / 2f),
                        size = Size(size.width - strokePx, size.height - strokePx),
                        cornerRadius = CornerRadius(r, r),
                        style = Stroke(strokePx),
                    )
                }
            }
            .clickable(interactionSource = tap, indication = null, enabled = enabled, role = Role.Button, onClickLabel = "Name it $label", onClick = onClick)
            .semantics { this.selected = selected }
            .padding(horizontal = 12.dp, vertical = 6.dp),
    ) {
        Text(
            text = label,
            fontSize = 12.sp,
            fontWeight = FontWeight.SemiBold,
            color = if (selected) PortalColors.Charcoal else palette.textMuted,
            maxLines = 1,
        )
    }
}

/** The way back to the list, a chevron the size of a fingertip. */
@Composable
private fun SheetBack(palette: PortalPalette, enabled: Boolean, onClick: () -> Unit) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val press = animateFloatAsState(if (enabled && pressed) 1f else 0f, tween(110), label = "sheet back press")
    val shown = animateFloatAsState(if (enabled) 1f else 0.35f, tween(220), label = "sheet back enabled")
    Box(
        modifier = Modifier
            .size(38.dp)
            .clip(RoundedCornerShape(50))
            .drawBehind {
                val p = press.value
                if (p > 0.001f) drawRect(palette.pressedFill.copy(alpha = palette.pressedFill.alpha * p))
            }
            .semantics { contentDescription = "Back" }
            .clickable(
                interactionSource = tap,
                indication = null,
                enabled = enabled,
                role = Role.Button,
                onClickLabel = "Back to workspaces",
                onClick = onClick,
            )
            .graphicsLayer { alpha = shown.value },
        contentAlignment = Alignment.Center,
    ) {
        Canvas(Modifier.size(18.dp)) {
            val stroke = 1.8.dp.toPx()
            val ink = palette.textSecondary
            drawLine(ink, Offset(size.width * 0.62f, size.height * 0.2f), Offset(size.width * 0.32f, size.height * 0.5f), stroke, StrokeCap.Round)
            drawLine(ink, Offset(size.width * 0.32f, size.height * 0.5f), Offset(size.width * 0.62f, size.height * 0.8f), stroke, StrokeCap.Round)
        }
    }
}

/** "+ New" in the Workspaces card's header, beside Done. */
@Composable
internal fun NewWorkspaceButton(palette: PortalPalette, enabled: Boolean, onClick: () -> Unit) {
    val tap = remember { MutableInteractionSource() }
    val pressed by tap.collectIsPressedAsState()
    val pressScale = animateFloatAsState(if (enabled && pressed) 0.96f else 1f, tween(110), label = "new workspace press")
    val pressFill = animateFloatAsState(if (enabled && pressed) 1f else 0f, tween(110), label = "new workspace fill")
    val opacity = animateFloatAsState(if (enabled) 1f else 0.4f, tween(220, easing = PortalEmphasized), label = "new workspace enabled")
    val shape = remember { RoundedCornerShape(50) }
    Row(
        modifier = Modifier
            .graphicsLayer {
                val s = pressScale.value
                scaleX = s
                scaleY = s
                alpha = opacity.value
            }
            .clip(shape)
            .drawBehind {
                val p = pressFill.value
                if (p > 0.001f) drawRect(palette.pressedFill.copy(alpha = palette.pressedFill.alpha * p))
            }
            .border(1.dp, palette.surfaceBorder, shape)
            .clickable(
                interactionSource = tap,
                indication = null,
                enabled = enabled,
                role = Role.Button,
                onClickLabel = "Make a new workspace",
                onClick = onClick,
            )
            .padding(start = 12.dp, end = 14.dp, top = 9.dp, bottom = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Canvas(Modifier.size(12.dp)) {
            val stroke = 1.8.dp.toPx()
            val inset = stroke / 2
            drawLine(palette.accent, Offset(size.width / 2, inset), Offset(size.width / 2, size.height - inset), stroke, StrokeCap.Round)
            drawLine(palette.accent, Offset(inset, size.height / 2), Offset(size.width - inset, size.height / 2), stroke, StrokeCap.Round)
        }
        Spacer(Modifier.width(7.dp))
        Text(
            text = "New",
            fontSize = 13.sp,
            fontWeight = FontWeight.SemiBold,
            color = palette.textPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
