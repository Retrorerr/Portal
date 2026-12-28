package app.polarbear

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.polarbear.setup.PortalPalette
import app.polarbear.setup.components.PortalGlyph
import app.polarbear.setup.components.PortalIcon

/** The minimised keyboard: out of the way until tapped, and movable like the keyboard itself. */
@Composable
internal fun UtilityKeyboardChip(palette: PortalPalette, active: State<Boolean>, grip: Modifier, onRestore: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val press = animateFloatAsState(if (pressed) 0.94f else 1f, spring(dampingRatio = 0.85f, stiffness = 650f), label = "keyboard chip press")
    Box(
        grip.size(56.dp)
            .graphicsLayer { scaleX = press.value; scaleY = press.value }
            .clickable(
                interactionSource = interaction,
                indication = null,
                role = Role.Button,
                onClickLabel = "Show keyboard",
                onClick = { if (active.value) onRestore() },
            )
            .semantics { contentDescription = "Show keyboard" },
        contentAlignment = Alignment.Center,
    ) {
        PortalIcon(PortalGlyph.Keyboard, palette.textPrimary, size = 22.dp)
    }
}
