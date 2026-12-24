package app.polarbear.setup.components

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandIn
import androidx.compose.animation.fadeIn
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.BackgroundAccess
import app.polarbear.SessionEnd
import app.polarbear.SessionEnds
import app.polarbear.deviceNoun
import app.polarbear.setup.PortalPalette

/** Why the last desktop is gone, and what keeps the next one open. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SessionEndCard(end: SessionEnd?, palette: PortalPalette, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    // The card keeps its words while it folds away.
    val last = remember { arrayOf(SessionEnd.BackgroundLimit) }
    if (end != null) last[0] = end
    // The other limits hold for apps that may run in the background too.
    val mayRun = remember { BackgroundAccess.allowed(context) }
    val offerAccess = last[0] == SessionEnd.BackgroundLimit && !mayRun
    val shape = RoundedCornerShape(24.dp)
    AnimatedVisibility(
        visible = end != null,
        enter = expandIn(PortalPanelSizeSpring, expandFrom = Alignment.Center) + fadeIn(tween(300)),
        exit = ChecklistCardExit,
        label = "session end card",
    ) {
        Column(
            modifier = modifier
                .clip(shape)
                .background(palette.trackFill)
                .border(1.dp, palette.surfaceBorder, shape)
                .padding(horizontal = 24.dp, vertical = 20.dp),
        ) {
            Text(
                text = "Android closed your desktop",
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
                color = palette.textPrimary,
            )
            Spacer(Modifier.height(4.dp))
            Text(
                text = explanation(last[0], deviceNoun(context)) +
                    if (offerAccess) " Letting Portal run in the background helps. ${BackgroundAccess.instruction}" else "",
                fontSize = 13.sp,
                lineHeight = 18.sp,
                color = palette.textSecondary,
            )
            Spacer(Modifier.height(14.dp))
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                val lost = SessionEnds.lost
                if (lost.isNotEmpty()) {
                    ChecklistButton(reopenLabel(lost), emphasized = true, palette = palette, onClick = SessionEnds::reopen)
                }
                if (offerAccess) {
                    ChecklistButton(BackgroundAccess.actionLabel, emphasized = lost.isEmpty(), palette = palette, onClick = {
                        BackgroundAccess.open(context)
                    })
                }
                ChecklistButton("OK", emphasized = !offerAccess && lost.isEmpty(), palette = palette, onClick = SessionEnds::dismiss)
            }
        }
    }
}

private fun reopenLabel(apps: List<SessionEnds.OpenApp>): String = when (apps.size) {
    1 -> "Reopen ${apps[0].name}"
    2 -> "Reopen ${apps[0].name} and ${apps[1].name}"
    else -> "Reopen ${apps.size} apps"
}

private fun explanation(end: SessionEnd, device: String): String = when (end) {
    SessionEnd.MemoryUse ->
        "Its apps used more memory in the background than this $device allows one app. " +
            "Closing large Linux apps before you leave Portal helps."
    SessionEnd.DeviceMemory ->
        "This $device ran low on memory. Closing large apps you don’t need helps."
    SessionEnd.PowerSaving ->
        "Power saving mode closes background apps when the battery is low. " +
            "Locking Portal on the recent apps screen keeps it open."
    SessionEnd.ClearAll ->
        "Clear all on the recent apps screen closes Portal too. Locking Portal there keeps it open."
    SessionEnd.BackgroundLimit -> "It was closed while Portal was in the background."
}
