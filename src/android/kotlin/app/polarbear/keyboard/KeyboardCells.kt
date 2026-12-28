package app.polarbear.keyboard

import android.graphics.Paint
import android.graphics.Typeface
import android.os.Build
import android.text.TextPaint
import android.text.TextUtils
import android.view.accessibility.AccessibilityManager
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

// Rows of small buttons as one drawing each. Suggestions change with every letter and a page of
// emoji has fifty: as a view each, building them took longer than a frame lasts.

/** The cell under a finger, and how lit it is. */
@Stable
internal class CellPress {
    var index by mutableIntStateOf(-1)
    val light = Animatable(0f)
}

/** Taps on the cells of a drawing. [at] says which one is where, or -1. */
internal fun Modifier.cells(press: CellPress, active: State<Boolean>, at: (Offset) -> Int, onHold: (Int) -> Unit = {}, onTap: (Int) -> Unit): Modifier = composed {
    val atNow by rememberUpdatedState(at)
    val holdNow by rememberUpdatedState(onHold)
    val tapNow by rememberUpdatedState(onTap)
    pointerInput(press) {
        coroutineScope {
            awaitEachGesture {
                val down = awaitFirstDown()
                val index = if (active.value) atNow(down.position) else -1
                if (index < 0) return@awaitEachGesture
                press.index = index
                launch { press.light.animateTo(1f, tween(40)) }
                var lifted = false
                val ended = withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
                    lifted = waitForUpOrCancellation()?.also { it.consume() } != null
                    true
                }
                if (ended == null) {
                    holdNow(index)
                    waitForUpOrCancellation()?.consume()
                } else if (lifted) tapNow(index)
                launch { press.light.animateTo(0f, tween(160)) }
            }
        }
    }
}

internal fun DrawScope.drawPress(press: CellPress, cell: Rect, color: Color, radius: Float) {
    val light = press.light.value
    if (light > 0f) drawRoundRect(color.copy(alpha = 0.12f * light), cell.topLeft, cell.size, CornerRadius(radius))
}

internal class CellPaints {
    private fun paint(face: Typeface) = TextPaint(Paint.ANTI_ALIAS_FLAG or Paint.SUBPIXEL_TEXT_FLAG).apply { textAlign = Paint.Align.CENTER; typeface = face }
    val medium = paint(Typeface.create("sans-serif-medium", Typeface.NORMAL))
    val strong = paint(
        if (Build.VERSION.SDK_INT >= 28) Typeface.create(Typeface.create("sans-serif", Typeface.NORMAL), 600, false)
        else Typeface.create("sans-serif-medium", Typeface.BOLD),
    )
}

/** One line in the middle of a cell, with an ellipsis when it is too long. */
internal fun DrawScope.drawLabel(text: String, cell: Rect, size: Float, color: Color, paint: TextPaint, padding: Float = 0f) {
    paint.textSize = size
    paint.color = color.toArgb()
    val room = cell.width - padding * 2
    val shown = if (paint.measureText(text) <= room) text else TextUtils.ellipsize(text, paint, room, TextUtils.TruncateAt.MIDDLE).toString()
    val metrics = paint.fontMetrics
    drawContext.canvas.nativeCanvas.drawText(shown, cell.center.x, cell.center.y - (metrics.ascent + metrics.descent) / 2, paint)
}

/** Whether a screen reader explores by touch, and so needs the drawn buttons one by one. */
@Composable
internal fun rememberExploring(): State<Boolean> {
    val context = LocalContext.current
    val manager = remember { context.getSystemService(AccessibilityManager::class.java) }
    val exploring = remember { mutableStateOf(manager?.isTouchExplorationEnabled == true) }
    DisposableEffect(manager) {
        val listener = AccessibilityManager.TouchExplorationStateChangeListener { exploring.value = it }
        manager?.addTouchExplorationStateChangeListener(listener)
        onDispose { manager?.removeTouchExplorationStateChangeListener(listener) }
    }
    return exploring
}

internal class SpokenCell(val at: Rect, val name: String, val press: () -> Unit)

/** What [cells] or the keys draw, as buttons for a screen reader. */
@Composable
internal fun SpokenCells(cells: List<SpokenCell>, modifier: Modifier = Modifier) {
    Layout(content = {
        for (cell in cells) Box(Modifier.semantics {
            role = Role.Button
            contentDescription = cell.name
            onClick { cell.press(); true }
        })
    }, modifier) { boxes, constraints ->
        val placed = boxes.mapIndexed { i, box -> box.measure(Constraints.fixed(cells[i].at.width.toInt(), cells[i].at.height.toInt())) }
        layout(constraints.maxWidth, constraints.maxHeight) {
            placed.forEachIndexed { i, box -> box.place(cells[i].at.left.toInt(), cells[i].at.top.toInt()) }
        }
    }
}
