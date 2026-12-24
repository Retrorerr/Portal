package app.polarbear

import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import app.polarbear.setup.PortalPalette
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

/** What the desktop may do while Portal is out of sight. */
@Composable
internal fun BackgroundSettings(palette: PortalPalette, settingsOpen: Boolean) {
    val context = LocalContext.current
    var allowed by remember(settingsOpen) { mutableStateOf(BackgroundAccess.allowed(context)) }
    var whileLocked by remember(settingsOpen) { mutableStateOf(DesktopWake.whileLocked(context)) }
    var hibernation by remember(settingsOpen) { mutableStateOf(Hibernation.load(context.filesDir)) }
    var memory by remember(settingsOpen) { mutableStateOf<DesktopMemory?>(null) }
    LaunchedEffect(settingsOpen) {
        while (settingsOpen && SessionService.isActive()) {
            memory = withContext(Dispatchers.IO) { DesktopSleep.memory(look = true) }
            delay(3_000)
        }
    }
    fun choose(choice: Hibernation) {
        runCatching { choice.save(context.filesDir) }
        hibernation = Hibernation.load(context.filesDir)
    }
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
        memory?.let {
            Row(Modifier.fillMaxWidth().padding(vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                SettingsRowText("Memory in use", "The desktop and its apps", palette, Modifier.weight(1f).padding(end = 12.dp))
                Text(
                    text = "${DesktopMemory.gigabytes(it.used)} of ${DesktopMemory.gigabytes(it.device)}",
                    fontSize = 13.sp,
                    color = palette.textMuted,
                )
            }
            SettingsDivider(palette)
        }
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
        SettingsDivider(palette)
        SettingsToggle(
            title = "Hibernate idle apps",
            subtitle = "Makes room for your other apps. Without it, Android may close the desktop",
            checked = hibernation != Hibernation.Off,
            palette = palette,
            onChange = { choose(if (it) Hibernation.On else Hibernation.Off) },
        )
        if (hibernation != Hibernation.Off) {
            SettingsDivider(palette)
            val written = memory?.let {
                ". Wrote ${DesktopMemory.gigabytes(it.written)} today, ${DesktopMemory.gigabytes(it.writable)} at most"
            }
            SettingsToggle(
                title = "Move hibernated apps to storage",
                subtitle = "After 10 minutes, or when memory is short${written.orEmpty()}",
                checked = hibernation == Hibernation.On,
                palette = palette,
                onChange = { choose(if (it) Hibernation.On else Hibernation.WithoutStorage) },
            )
        }
    }
}
