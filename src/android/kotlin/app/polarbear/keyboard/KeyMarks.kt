package app.polarbear.keyboard

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/** Line icons on Portal's 24-unit grid: one stroke, round ends. */
internal class MarkPath(data: String) {
    val path: Path by lazy(LazyThreadSafetyMode.NONE) { PathParser().parsePathString(data).toPath() }
}

private val MarkLine = Stroke(1.6f, cap = StrokeCap.Round, join = StrokeJoin.Round)

internal object Marks {
    val Shift = MarkPath("M12 4 L20 12.5 H15.5 V19.5 H8.5 V12.5 H4 Z")
    val ShiftLock = MarkPath("M12 3 L20 11.5 H15.5 V16.5 H8.5 V11.5 H4 Z M8.5 20.5 H15.5")
    val Backspace = MarkPath("M8.5 5 H20 A2 2 0 0 1 22 7 V17 A2 2 0 0 1 20 19 H8.5 L2 12 Z M12 9 L18 15 M18 9 L12 15")
    val Enter = MarkPath("M20 5 V11 A2 2 0 0 1 18 13 H4 M8.5 8.5 L4 13 L8.5 17.5")
    val Emoji = MarkPath("M12 2.5 A9.5 9.5 0 1 1 11.99 2.5 Z M8.7 9 V10 M15.3 9 V10 M7.8 14 C9 16.8 15 16.8 16.2 14")
    val Globe = MarkPath("M12 2.5 A9.5 9.5 0 1 1 11.99 2.5 Z M2.5 12 H21.5 M12 2.5 C6.5 8 6.5 16 12 21.5 M12 2.5 C17.5 8 17.5 16 12 21.5")
    val Left = MarkPath("M19 12 H5 M10.5 6.5 L5 12 L10.5 17.5")
    val Right = MarkPath("M5 12 H19 M13.5 6.5 L19 12 L13.5 17.5")
    val Up = MarkPath("M12 19 V5 M6.5 10.5 L12 5 L17.5 10.5")
    val Down = MarkPath("M12 5 V19 M6.5 13.5 L12 19 L17.5 13.5")
    val Tab = MarkPath("M3 12 H17 M12 7 L17 12 L12 17 M21 6 V18")
    val Clipboard = MarkPath("M9 4.5 H6 A2 2 0 0 0 4 6.5 V19.5 A2 2 0 0 0 6 21.5 H18 A2 2 0 0 0 20 19.5 V6.5 A2 2 0 0 0 18 4.5 H15 M9 2.5 H15 V6.5 H9 Z M8 11.5 H16 M8 15.5 H13")
    val Editing = MarkPath("M12 3 V21 M9 3 H15 M9 21 H15 M5.5 8.5 L2 12 L5.5 15.5 M18.5 8.5 L22 12 L18.5 15.5")
    val Snippets = MarkPath("M4 5 H20 M4 10 H20 M4 15 H11 M17.5 13 L14.5 17.5 H18.5 L15.5 22")
    val Undo = MarkPath("M8 4.5 L3.5 9 L8 13.5 M3.5 9 H14.5 A5.5 5.5 0 0 1 14.5 20 H9")
    val Redo = MarkPath("M16 4.5 L20.5 9 L16 13.5 M20.5 9 H9.5 A5.5 5.5 0 0 0 9.5 20 H15")
    val Copy = MarkPath("M9 8 H19 A1.5 1.5 0 0 1 20.5 9.5 V20 A1.5 1.5 0 0 1 19 21.5 H9 A1.5 1.5 0 0 1 7.5 20 V9.5 A1.5 1.5 0 0 1 9 8 Z M16.5 8 V4 A1.5 1.5 0 0 0 15 2.5 H5 A1.5 1.5 0 0 0 3.5 4 V14.5 A1.5 1.5 0 0 0 5 16 H7.5")
    val Cut = MarkPath("M6 15 A3 3 0 1 1 5.99 15 Z M18 15 A3 3 0 1 1 17.99 15 Z M8 15.6 L17 3 M16 15.6 L7 3")
    val Paste = MarkPath("M9 4.5 H6 A2 2 0 0 0 4 6.5 V19.5 A2 2 0 0 0 6 21.5 H18 A2 2 0 0 0 20 19.5 V6.5 A2 2 0 0 0 18 4.5 H15 M9 2.5 H15 V6.5 H9 Z M12 10 V17.5 M8.8 14.3 L12 17.5 L15.2 14.3")
    val SelectAll = MarkPath("M3 7 V5 A2 2 0 0 1 5 3 H7 M17 3 H19 A2 2 0 0 1 21 5 V7 M21 17 V19 A2 2 0 0 1 19 21 H17 M7 21 H5 A2 2 0 0 1 3 19 V17 M7.5 9 H16.5 M7.5 12.5 H16.5 M7.5 16 H12.5")
    val Shape = MarkPath("M4 5 H20 A2 2 0 0 1 22 7 V17 A2 2 0 0 1 20 19 H4 A2 2 0 0 1 2 17 V7 A2 2 0 0 1 4 5 Z M9.5 9.5 L6.5 12 L9.5 14.5 M14.5 9.5 L17.5 12 L14.5 14.5")
    val Numbers = MarkPath("M5 4.5 V5.5 M12 4.5 V5.5 M19 4.5 V5.5 M5 11.5 V12.5 M12 11.5 V12.5 M19 11.5 V12.5 M5 18.5 V19.5 M12 18.5 V19.5 M19 18.5 V19.5")
    val FunctionKeys = MarkPath("M4 5 H20 A2 2 0 0 1 22 7 V17 A2 2 0 0 1 20 19 H4 A2 2 0 0 1 2 17 V7 A2 2 0 0 1 4 5 Z M7 15.5 V8.5 H11 M7 12 H10 M13.5 15.5 V11 M13.5 12.5 C14 10.8 17 10.8 17 13 V15.5")
    val Settings = MarkPath("M3 6 H13 M19 6 H21 M16 3.5 A2.5 2.5 0 1 1 15.99 3.5 Z M3 12 H5 M11 12 H21 M8 9.5 A2.5 2.5 0 1 1 7.99 9.5 Z M3 18 H12 M18 18 H21 M15 15.5 A2.5 2.5 0 1 1 14.99 15.5 Z")
    val Tools = MarkPath("M5 11.5 A0.7 0.7 0 1 1 4.99 11.5 Z M12 11.5 A0.7 0.7 0 1 1 11.99 11.5 Z M19 11.5 A0.7 0.7 0 1 1 18.99 11.5 Z")
    val Back = MarkPath("M14.5 5.5 L8 12 L14.5 18.5")
    val Hide = MarkPath("M6 9 L12 15 L18 9")
    val Close = MarkPath("M6 6 L18 18 M18 6 L6 18")
    val Pin = MarkPath("M9 3 H15 L14 10 L17.5 13.5 H6.5 L10 10 Z M12 13.5 V21")
    val Search = MarkPath("M10.5 4 A6.5 6.5 0 1 1 10.49 4 Z M15.3 15.3 L20.5 20.5")
    val Plus = MarkPath("M12 5 V19 M5 12 H19")
    val Bin = MarkPath("M4 6.5 H20 M9 6.5 V4 H15 V6.5 M6 6.5 L7 20.5 H17 L18 6.5 M10 10.5 V16.5 M14 10.5 V16.5")

    fun of(mark: KeyMark): MarkPath = when (mark) {
        KeyMark.Shift -> Shift
        KeyMark.Backspace -> Backspace
        KeyMark.Enter -> Enter
        KeyMark.Emoji -> Emoji
        KeyMark.Globe -> Globe
        KeyMark.Left -> Left
        KeyMark.Right -> Right
        KeyMark.Up -> Up
        KeyMark.Down -> Down
        KeyMark.Tab -> Tab
    }

    fun of(tool: KeyboardTool): MarkPath = when (tool) {
        KeyboardTool.Clipboard -> Clipboard
        KeyboardTool.Emoji -> Emoji
        KeyboardTool.Editing -> Editing
        KeyboardTool.Snippets -> Snippets
        KeyboardTool.Undo -> Undo
        KeyboardTool.Redo -> Redo
        KeyboardTool.Copy -> Copy
        KeyboardTool.Paste -> Paste
        KeyboardTool.SelectAll -> SelectAll
        KeyboardTool.Shape -> Shape
        KeyboardTool.Numbers -> Numbers
        KeyboardTool.FunctionKeys -> FunctionKeys
        KeyboardTool.Settings -> Settings
    }
}

internal fun DrawScope.drawMark(mark: MarkPath, color: Color, centerX: Float, centerY: Float, size: Float, filled: Boolean = false) {
    val scale = size / 24f
    withTransform({
        translate(centerX - size / 2, centerY - size / 2)
        scale(scale, scale, Offset.Zero)
    }) {
        if (filled) drawPath(mark.path, color)
        drawPath(mark.path, color, style = MarkLine)
    }
}

@Composable
internal fun MarkIcon(mark: MarkPath, color: Color, modifier: Modifier = Modifier, size: Dp = 21.dp) {
    Canvas(modifier.size(size)) { drawMark(mark, color, this.size.width / 2, this.size.height / 2, this.size.width) }
}
