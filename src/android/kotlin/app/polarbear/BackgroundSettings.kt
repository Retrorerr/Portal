package app.polarbear

import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import app.polarbear.setup.PortalPalette

/** What the desktop may do while Portal is out of sight. */
@Composable
internal fun BackgroundSettings(palette: PortalPalette, settingsOpen: Boolean) {
    val context = LocalContext.current
    var allowed by remember(settingsOpen) { mutableStateOf(BackgroundAccess.allowed(context)) }
    var whileLocked by remember(settingsOpen) { mutableStateOf(DesktopWake.whileLocked(context)) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) allowed = BackgroundAccess.allowed(context)
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }
    SettingsSectionHeading("In the background", palette)
    SettingsGroup(palette) {
        if (!allowed) {
            Row(Modifier.fillMaxWidth().padding(vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                SettingsRowText(
                    title = "Android may close the desktop",
                    subtitle = BackgroundAccess.instruction,
                    palette = palette,
                    modifier = Modifier.weight(1f).padding(end = 12.dp),
                )
                QuietButton(BackgroundAccess.actionLabel, palette) { BackgroundAccess.open(context) }
            }
            SettingsDivider(palette)
        }
        SettingsToggle(
            title = "Keep working while locked",
            subtitle = "Downloads and builds go on with the screen off, using more battery",
            checked = whileLocked,
            palette = palette,
            onChange = {
                DesktopWake.setWhileLocked(context, it)
                whileLocked = it
            },
        )
    }
}
