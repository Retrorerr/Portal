package app.polarbear.keyboard

import android.graphics.Paint
import android.graphics.Typeface
import android.os.Handler
import android.os.Looper
import android.view.accessibility.AccessibilityManager
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.changedToDownIgnoreConsumed
import androidx.compose.ui.input.pointer.changedToUpIgnoreConsumed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import app.polarbear.setup.PortalColors
import app.polarbear.setup.PortalPalette
import kotlinx.coroutines.flow.collectLatest

/** The colours of the keys, made once per palette. */
internal class KeyColors(palette: PortalPalette, borders: Boolean) {
    val dark = palette.isDark
    val key = if (!borders) Color.Transparent else if (dark) palette.textPrimary.copy(alpha = 0.115f) else Color(0xE6FFFFFF)
    val quiet = if (!borders) Color.Transparent else palette.textPrimary.copy(alpha = if (dark) 0.05f else 0.065f)
    val enter = palette.accent.copy(alpha = if (dark) 0.85f else 0.92f)
    val onEnter = PortalColors.Charcoal
    val latched = palette.accent.copy(alpha = 0.30f)
    val locked = palette.accent.copy(alpha = 0.85f)
    val text = palette.textPrimary
    val secondary = palette.textSecondary
    val hint = palette.textMuted
    val accent = palette.accent
    val accentText = palette.accentText
    val pressed = palette.textPrimary.copy(alpha = if (dark) 0.20f else 0.13f)
    val popup = palette.textPrimary.copy(alpha = if (dark) 0.14f else 0.02f).compositeOver(if (dark) palette.background else Color.White)
    val popupEdge = palette.textPrimary.copy(alpha = if (dark) 0.16f else 0.14f)
    val chosen = palette.accent
    /** A line of shade under each key on a light ground lifts it, as paper on a table. */
    val shade = if (borders && !dark) palette.textPrimary.copy(alpha = 0.13f) else Color.Transparent
}

private class KeyPaints {
    private fun paint(face: Typeface) = Paint(Paint.ANTI_ALIAS_FLAG or Paint.SUBPIXEL_TEXT_FLAG).apply { textAlign = Paint.Align.CENTER; typeface = face }
    val letter = paint(Typeface.create("sans-serif", Typeface.NORMAL))
    val label = paint(Typeface.create("sans-serif-medium", Typeface.NORMAL))
    val trail = Path()
}

private fun DrawScope.text(value: String, x: Float, y: Float, size: Float, color: Color, paint: Paint, widest: Float = Float.MAX_VALUE) {
    paint.textSize = size
    paint.color = color.toArgb()
    val width = paint.measureText(value)
    if (width > widest) paint.textSize = size * widest / width
    // Centred on the height of a capital, so every label shares one line.
    drawContext.canvas.nativeCanvas.drawText(value, x, y + paint.textSize * 0.36f, paint)
}

/**
 * All keys as one drawing. Two layers: the keys themselves, drawn again only when a label
 * changes, and above them what the fingers do. Nothing recomposes while typing.
 */
@OptIn(androidx.compose.ui.ExperimentalComposeUiApi::class) // Every point of a glide, not one per frame.
@Composable
internal fun KeyPlane(model: KeyboardModel, palette: PortalPalette, active: State<Boolean>, headroom: Float, modifier: Modifier = Modifier) {
    val plan = model.plan ?: return
    val density = LocalDensity.current
    val colors = remember(palette, model.settings.borders) { KeyColors(palette, model.settings.borders) }
    val paints = remember { KeyPaints() }
    val timer = remember { Handler(Looper.getMainLooper()) }
    SideEffect { model.touch.headroom = headroom }

    LaunchedEffect(model) {
        snapshotFlow { model.revision; model.fading.isNotEmpty() }.collectLatest { fading ->
            while (fading && model.fading.isNotEmpty()) withFrameMillis { model.faded(it) }
        }
    }
    LaunchedEffect(model) { snapshotFlow { active.value }.collectLatest { if (!it) model.touch.cancel() } }
    DisposableEffect(model) { onDispose { timer.removeCallbacksAndMessages(null); model.touch.cancel() } }

    val steering = remember { derivedStateOf { model.revision; model.touch.steering } }
    Box(
        modifier
            .size(with(density) { plan.spec.width.toDp() }, with(density) { plan.height.toDp() })
            .pointerInput(model) {
                val tick = object : Runnable {
                    override fun run() {
                        model.touch.tick(android.os.SystemClock.uptimeMillis())
                        arm(this)
                    }
                    fun arm(self: Runnable) {
                        timer.removeCallbacks(self)
                        val next = model.touch.deadline()
                        if (next != Long.MAX_VALUE) timer.postAtTime(self, next)
                    }
                }
                awaitPointerEventScope {
                    while (true) {
                        val event = awaitPointerEvent()
                        if (!active.value) { model.touch.cancel(); continue }
                        for (change in event.changes) {
                            val id = change.id.value
                            val at = change.position
                            when {
                                change.changedToDownIgnoreConsumed() -> model.touch.down(id, at.x, at.y, change.uptimeMillis)
                                change.changedToUpIgnoreConsumed() -> {
                                    // Something else took the touch over.
                                    if (change.isConsumed) model.touch.cancel() else model.touch.up(id, at.x, at.y, change.uptimeMillis)
                                }
                                change.pressed -> {
                                    for (past in change.historical) model.touch.move(id, past.position.x, past.position.y, past.uptimeMillis)
                                    model.touch.move(id, at.x, at.y, change.uptimeMillis)
                                }
                            }
                            change.consume()
                        }
                        tick.arm(tick)
                    }
                }
            },
    ) {
        Canvas(Modifier.matchParentSize().graphicsLayer { alpha = if (steering.value) 0.35f else 1f }) {
            drawKeys(model, model.plan ?: return@Canvas, colors, paints)
        }
        TouchExplorer(model)
        Canvas(Modifier.matchParentSize().graphicsLayer { clip = false }) {
            model.revision
            drawTouches(model, colors, paints)
        }
    }
}

private fun corner(plan: KeyboardPlan) = CornerRadius(minOf(plan.spec.rowHeight * 0.2f, plan.spec.gap * 1.7f))

private fun DrawScope.drawKeys(model: KeyboardModel, plan: KeyboardPlan, colors: KeyColors, paints: KeyPaints) {
    val shift = model.shift
    val face = TypingEngine.face
    val chording = model.chording
    val names = model.level(29) > 0 && model.level(56) == 0 && model.level(125) == 0
    val corner = corner(plan)
    val base = plan.spec.rowHeight
    val languages = plan.spec.languages
    for (key in plan.keys) {
        val level = when (key.role) {
            KeyRole.Shift -> shift
            KeyRole.Modifier -> model.level(key.code)
            KeyRole.Raw -> if (key.code == 58) model.level(58) else 0
            else -> 0
        }
        val automatic = key.role == KeyRole.Shift && level == 1
        val fill = when {
            key.role == KeyRole.Enter -> colors.enter
            level == 2 -> colors.locked
            level == 1 && !automatic -> colors.latched
            key.role == KeyRole.Letter || key.role == KeyRole.Text || key.role == KeyRole.Space -> colors.key
            else -> colors.quiet
        }
        val size = Size(key.width, key.height)
        if (colors.shade != Color.Transparent && fill == colors.key) drawRoundRect(colors.shade, Offset(key.x, key.y + 1.dp.toPx()), size, corner)
        if (fill != Color.Transparent) drawRoundRect(fill, Offset(key.x, key.y), size, corner)
        val ink = if (key.role == KeyRole.Enter || level == 2) colors.onEnter else if (level == 1) colors.accentText else colors.text
        val mark = key.mark
        val markSize = minOf(key.height * 0.52f, key.width * 0.7f, 23.dp.toPx())
        when {
            key.role == KeyRole.Shift -> drawMark(if (level == 2) Marks.ShiftLock else Marks.Shift, ink, key.centerX, key.centerY, markSize, filled = level > 0)
            mark != null -> drawMark(Marks.of(mark), if (key.role == KeyRole.Raw) colors.secondary else ink, key.centerX, key.centerY, if (key.role == KeyRole.Raw) markSize * 0.86f else markSize)
            key.role == KeyRole.Space -> {
                val label = when {
                    face.field == 's' -> "Terminal"
                    languages || !plan.spec.languages && face.text -> model.settings.layout.name
                    else -> ""
                }
                text(label, key.centerX, key.centerY, 11.5.dp.toPx(), colors.hint, paints.label, key.width * 0.9f)
            }
            key.role == KeyRole.Letter -> {
                val name = if (names) ShortcutNames.of(UsKeys.find(key.label[0])?.code ?: key.code, face.field == 's', shift > 0) else null
                val letter = model.labelOf(key)
                if (name != null) {
                    text(letter, key.centerX, key.y + key.height * 0.36f, base * 0.36f, colors.text, paints.letter)
                    text(name, key.centerX, key.y + key.height * 0.76f, 8.8.dp.toPx(), colors.accentText, paints.label, key.width * 0.94f)
                } else {
                    val ground = if (key.hint.isEmpty()) 0.5f else 0.55f
                    text(letter, key.centerX, key.y + key.height * ground, base * 0.46f, if (chording) colors.secondary else colors.text, paints.letter)
                    if (key.hint.isNotEmpty()) text(key.hint, key.x + key.width * 0.8f, key.y + key.height * 0.19f, base * 0.2f, colors.hint, paints.label)
                }
            }
            key.role == KeyRole.Text -> text(model.labelOf(key), key.centerX, key.centerY, minOf(base * 0.44f, key.height * 0.5f), colors.text, paints.letter, key.width * 0.8f)
            else -> text(key.label, key.centerX, key.centerY, minOf(13.dp.toPx(), key.height * 0.4f), if (level > 0) ink else colors.secondary, paints.label, key.width * 0.86f)
        }
        if (key.hintCode != 0) drawCircle(colors.hint.copy(alpha = 0.5f), 1.2.dp.toPx(), Offset(key.centerX, key.y + key.height - 4.dp.toPx()))
    }
}

private fun DrawScope.drawTouches(model: KeyboardModel, colors: KeyColors, paints: KeyPaints) {
    val plan = model.plan ?: return
    val touch = model.touch
    val corner = corner(plan)
    val now = android.os.SystemClock.uptimeMillis()
    for ((key, since) in model.fading) {
        val left = 1f - (now - since).toFloat() / KeyboardModel.FADE_TIME
        if (left > 0f) drawRoundRect(colors.pressed.copy(alpha = colors.pressed.alpha * left), Offset(key.x, key.y), Size(key.width, key.height), corner)
    }
    for (key in touch.pressed) drawRoundRect(colors.pressed, Offset(key.x, key.y), Size(key.width, key.height), corner)
    touch.trail()?.let { (points, count) -> drawTrail(points, count, colors.accent, plan.spec.rowHeight, paints.trail) }

    val popup = touch.popup
    if (popup == null) {
        if (model.settings.previews && TypingEngine.face.field != 'p') for (key in touch.previews) preview(key, model.labelOf(key), plan, colors, paints, touch.headroom)
        return
    }
    val rows = (popup.options.size + popup.columns - 1) / popup.columns
    val pad = 4.dp.toPx()
    val round = CornerRadius(14.dp.toPx())
    val origin = Offset(popup.left - pad, popup.top - pad)
    val size = Size(popup.columns * popup.cell + pad * 2, rows * popup.cellHeight + pad * 2)
    drawRoundRect(Color.Black.copy(alpha = 0.18f), origin + Offset(0f, 2.dp.toPx()), size, round)
    drawRoundRect(colors.popup, origin, size, round)
    drawRoundRect(colors.popupEdge, origin, size, round, style = Stroke(1.dp.toPx()))
    popup.options.forEachIndexed { index, option ->
        val x = popup.left + index % popup.columns * popup.cell
        val y = popup.top + (rows - 1 - index / popup.columns) * popup.cellHeight
        val chosen = index == popup.chosen
        if (chosen) drawRoundRect(colors.chosen, Offset(x, y), Size(popup.cell, popup.cellHeight), CornerRadius(11.dp.toPx()))
        text(option, x + popup.cell / 2, y + popup.cellHeight / 2, plan.spec.rowHeight * if (option.length > 2) 0.32f else 0.46f, if (chosen) colors.onEnter else colors.text, paints.letter, popup.cell * 0.88f)
    }
}

private fun DrawScope.preview(key: PlanKey, label: String, plan: KeyboardPlan, colors: KeyColors, paints: KeyPaints, headroom: Float) {
    val width = maxOf(key.width * 1.12f, plan.spec.rowHeight * 0.82f)
    val height = plan.spec.rowHeight * 1.02f
    val x = (key.centerX - width / 2).coerceIn(-plan.spec.gap, plan.spec.width - width + plan.spec.gap)
    val y = maxOf(-headroom, key.y - height - plan.spec.gap * 0.6f)
    val round = CornerRadius(12.dp.toPx())
    drawRoundRect(Color.Black.copy(alpha = 0.16f), Offset(x, y + 2.dp.toPx()), Size(width, height), round)
    drawRoundRect(colors.popup, Offset(x, y), Size(width, height), round)
    drawRoundRect(colors.popupEdge, Offset(x, y), Size(width, height), round, style = Stroke(1.dp.toPx()))
    text(label, x + width / 2, y + height / 2, plan.spec.rowHeight * 0.62f, colors.text, paints.letter, width * 0.9f)
}

/** The last part of the glide, thin where it is old: one outline, so that it nowhere covers itself. */
private fun DrawScope.drawTrail(points: FloatArray, count: Int, color: Color, size: Float, outline: Path) {
    if (count < 2) return
    val end = points[(count - 1) * 3 + 2]
    var first = count - 1
    while (first > 0 && end - points[(first - 1) * 3 + 2] < TRAIL_TIME) first--
    if (first == count - 1) return
    val x = { i: Int -> points[i * 3] }
    val y = { i: Int -> points[i * 3 + 1] }
    val radius = { i: Int -> size * 0.085f * (1f - (end - points[i * 3 + 2]) / TRAIL_TIME) }
    outline.rewind()
    // Up one side, then back down the other.
    for (step in 0 until 2 * (count - first)) {
        val back = step >= count - first
        val i = if (back) count - 1 - (step - (count - first)) else first + step
        val from = maxOf(i - 1, first); val to = minOf(i + 1, count - 1)
        val dx = x(to) - x(from); val dy = y(to) - y(from)
        val length = kotlin.math.hypot(dx, dy)
        if (length < 0.01f) continue
        val side = (if (back) -radius(i) else radius(i)) / length
        val px = x(i) - dy * side; val py = y(i) + dx * side
        if (outline.isEmpty) outline.moveTo(px, py) else outline.lineTo(px, py)
    }
    outline.close()
    val tip = radius(count - 1)
    outline.addOval(androidx.compose.ui.geometry.Rect(Offset(x(count - 1), y(count - 1)), tip))
    drawPath(outline, color.copy(alpha = 0.7f))
}

private const val TRAIL_TIME = 420f

/** For screen readers, a button per key; only while one explores by touch. */
@Composable
private fun TouchExplorer(model: KeyboardModel) {
    val context = LocalContext.current
    val manager = remember { context.getSystemService(AccessibilityManager::class.java) }
    var exploring by remember { mutableStateOf(manager?.isTouchExplorationEnabled == true) }
    DisposableEffect(manager) {
        val listener = AccessibilityManager.TouchExplorationStateChangeListener { exploring = it }
        manager?.addTouchExplorationStateChangeListener(listener)
        onDispose { manager?.removeTouchExplorationStateChangeListener(listener) }
    }
    if (!exploring) return
    val plan = model.plan ?: return
    Layout(content = {
        for (key in plan.keys) Box(Modifier.semantics {
            role = Role.Button
            contentDescription = model.labelOf(key).takeIf { it != key.label } ?: key.spoken
            onClick {
                val now = android.os.SystemClock.uptimeMillis()
                model.touch.down(SPOKEN_FINGER, key.centerX, key.centerY, now)
                model.touch.up(SPOKEN_FINGER, key.centerX, key.centerY, now + 50)
                true
            }
        })
    }) { boxes, _ ->
        val placed = boxes.mapIndexed { i, box -> box.measure(Constraints.fixed(plan.keys[i].width.toInt(), plan.keys[i].height.toInt())) }
        layout(plan.spec.width.toInt(), plan.height.toInt()) { placed.forEachIndexed { i, box -> box.place(plan.keys[i].x.toInt(), plan.keys[i].y.toInt()) } }
    }
}

private const val SPOKEN_FINGER = -7L
