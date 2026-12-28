package app.polarbear.setup.components

// Sliding segmented control with ONE inset selection surface
// that glides between options. The pill moves like a drop of liquid: its
// leading edge springs ahead and the trailing edge follows, so it stretches
// toward the new option and settles back to size. Both edges are critically
// damped (no bounce). Text colour cross-fades with the movement without
// recomposing on animation frames.

import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.layout.layout
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.setup.PortalPalette
import kotlin.math.roundToInt

private val TrackShape = RoundedCornerShape(24.dp)
private val PillShape = RoundedCornerShape(20.dp)
private val LeadingSpring = spring<Dp>(dampingRatio = 1f, stiffness = 1_100f)
private val TrailingSpring = spring<Dp>(dampingRatio = 1f, stiffness = 300f)
private val LabelPadding = 6.dp
// The smallest are for Android's largest text, which doubles them.
private val LabelSizes = listOf(14.sp, 13.sp, 12.sp, 11.sp, 10.sp, 9.sp, 8.sp)

@Composable
fun <T> SlidingSegmentedControl(
    options: List<T>,
    selected: T,
    onSelect: (T) -> Unit,
    label: (T) -> String,
    palette: PortalPalette,
    modifier: Modifier = Modifier,
    height: Dp = 48.dp,
    enabled: Boolean = true,
) {
    if (options.isEmpty()) return
    val inset = 4.dp
    val sheen = remember(palette.selectionHighlight) {
        Brush.verticalGradient(listOf(palette.selectionHighlight, Color.Transparent))
    }
    BoxWithConstraints(
        modifier = modifier
            .fillMaxWidth()
            .height(height)
            .graphicsLayer { alpha = if (enabled) 1f else 0.55f }
            .clip(TrackShape)
            .background(palette.trackFill)
            .border(1.dp, palette.surfaceBorder, TrackShape),
    ) {
        val trackInner = (maxWidth - inset * 2).coerceAtLeast(1.dp)
        val segmentWidth = trackInner / options.size
        // One size for every label, the largest at which all of them fit their
        // segment, so a long name ("Caelestia") shrinks the row evenly instead
        // of being cut to an ellipsis.
        val measurer = rememberTextMeasurer()
        val density = LocalDensity.current
        val labels = options.map(label)
        val fontSize = remember(labels, segmentWidth, density) {
            val room = with(density) { (segmentWidth - LabelPadding * 2).roundToPx() }
            LabelSizes.firstOrNull { size ->
                labels.all { text ->
                    measurer.measure(
                        text,
                        TextStyle(fontSize = size, fontWeight = FontWeight.SemiBold),
                        maxLines = 1,
                        softWrap = false,
                    ).size.width <= room
                }
            } ?: LabelSizes.last()
        }
        val selectedIndex = options.indexOf(selected).coerceAtLeast(0)
        val previousIndex = remember { intArrayOf(selectedIndex) }
        val movingRight = remember(selectedIndex) {
            (selectedIndex >= previousIndex[0]).also { previousIndex[0] = selectedIndex }
        }
        val targetLeft = inset + segmentWidth * selectedIndex
        val pillLeftState = animateDpAsState(
            targetValue = targetLeft,
            animationSpec = if (movingRight) TrailingSpring else LeadingSpring,
            label = "segment left edge",
        )
        val pillRightState = animateDpAsState(
            targetValue = targetLeft + segmentWidth,
            animationSpec = if (movingRight) LeadingSpring else TrailingSpring,
            label = "segment right edge",
        )
        // Animated bounds are read in layout/graphicsLayer only: zero recompositions during slide.
        Box(
            modifier = Modifier
                .layout { measurable, constraints ->
                    val leftPx = pillLeftState.value.toPx()
                    val rightPx = pillRightState.value.toPx()
                    val widthPx = (rightPx - leftPx).roundToInt().coerceAtLeast(0)
                    val placeable = measurable.measure(
                        Constraints.fixed(widthPx, constraints.maxHeight.coerceAtLeast(0)),
                    )
                    layout(constraints.maxWidth, constraints.maxHeight) {
                        placeable.placeRelative(leftPx.roundToInt(), 0)
                    }
                }
                .graphicsLayer {
                    val segPx = segmentWidth.toPx().coerceAtLeast(1f)
                    val pillW = (pillRightState.value - pillLeftState.value).toPx().coerceAtLeast(0f)
                    val stretch = ((pillW - segPx) / segPx).coerceIn(0f, 1f)
                    scaleY = 1f - 0.1f * stretch
                }
                .padding(vertical = inset)
                .fillMaxHeight()
                .shadow(6.dp, PillShape, ambientColor = palette.pillShadow, spotColor = palette.pillShadow)
                .clip(PillShape)
                .background(palette.selectionPill)
                .drawBehind { drawRect(sheen) },
        )
        Row(modifier = Modifier.fillMaxSize().selectableGroup()) {
            options.forEachIndexed { index, option ->
                val interaction = remember { MutableInteractionSource() }
                val isSelected = option == selected
                val segmentLeft = inset + segmentWidth * index
                val segmentRight = segmentLeft + segmentWidth
                val textStyle = remember(isSelected, fontSize) {
                    TextStyle(
                        fontSize = fontSize,
                        fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Medium,
                    )
                }
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxHeight()
                        .clip(TrackShape)
                        .selectable(
                            selected = isSelected,
                            enabled = enabled,
                            interactionSource = interaction,
                            indication = null,
                            role = Role.RadioButton,
                            onClick = { onSelect(option) },
                        )
                        .padding(horizontal = LabelPadding),
                    contentAlignment = Alignment.Center,
                ) {
                    // Each label lights exactly as much as the pill covers it, read in draw phase.
                    BasicText(
                        text = label(option),
                        style = textStyle,
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                        color = {
                            val left = pillLeftState.value
                            val right = pillRightState.value
                            val overlap = (minOf(right, segmentRight) - maxOf(left, segmentLeft)).value
                            val covered = (overlap / segmentWidth.value.coerceAtLeast(1e-3f)).coerceIn(0f, 1f)
                            lerp(palette.optionText, palette.selectionText, covered)
                        },
                    )
                }
            }
        }
    }
}
