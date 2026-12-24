package app.polarbear

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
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
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import app.polarbear.setup.PortalPalette
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

/** What the desktop takes up, and what happens to it while Portal is out of sight. */
@Composable
internal fun MemorySettings(palette: PortalPalette, settingsOpen: Boolean) {
    val context = LocalContext.current
    var allowed by remember(settingsOpen) { mutableStateOf(BackgroundAccess.allowed(context)) }
    var whileLocked by remember(settingsOpen) { mutableStateOf(DesktopWake.whileLocked(context)) }
    var hibernation by remember(settingsOpen) { mutableStateOf(Hibernation.load(context.filesDir)) }
    // Kept as the page closes, so nothing jumps on its way out.
    var memory by remember { mutableStateOf<DesktopMemory?>(null) }
    LaunchedEffect(settingsOpen) {
        while (settingsOpen) {
            memory = withContext(Dispatchers.IO) { DesktopSleep.memory(look = true) }
            delay(2_000)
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

    @Composable
    fun Setting(title: String, subtitle: String, info: String, on: Boolean, onChange: (Boolean) -> Unit) {
        Column {
            SettingsDivider(palette)
            SettingsToggle(
                title = title,
                subtitle = subtitle,
                info = info,
                checked = on,
                palette = palette,
                onChange = onChange,
            )
        }
    }

    SettingsSectionHeading("Portal memory management", palette)
    SettingsGroup(palette) {
        MemoryBar(memory, settingsOpen, palette)
        if (!allowed) {
            SettingsDivider(palette)
            Row(Modifier.fillMaxWidth().padding(vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                SettingsRowText(
                    title = "Android may close the desktop",
                    subtitle = BackgroundAccess.instruction,
                    palette = palette,
                    modifier = Modifier.weight(1f).padding(end = 12.dp),
                )
                QuietButton(BackgroundAccess.actionLabel, palette) { BackgroundAccess.open(context) }
            }
        }
        val compress = hibernation != Hibernation.Off
        Setting(
            title = "Compress idle apps",
            subtitle = if (compress) "Big idle apps pause when you leave" else "All apps keep running when you leave",
            info = "When your Linux apps need a lot of memory, Portal pauses the big idle ones about 15 seconds after " +
                "you leave, and Android shrinks what they hold to about a third. They go on where they were when you " +
                "return, but can't notify you before. Without this, Android closes Portal sooner.",
            on = compress,
        ) { choose(if (it) Hibernation.On else Hibernation.Off) }
        Folding(compress) {
            // Off with the rest, it folds away as it was.
            val store = hibernation != Hibernation.WithoutStorage
            val wear = memory?.let {
                " To spare the storage, Portal writes at most ${DesktopMemory.gigabytes(it.writable)} a day. " +
                    "Today it wrote ${DesktopMemory.gigabytes(it.written)}."
            }
            Setting(
                title = "Move them to storage",
                subtitle = if (store) "After 10 minutes, or if memory is low" else "Compressed apps stay in memory",
                info = "Gives Android the memory that compressed apps still take, so it has less reason to close Portal. " +
                    "They come back from storage when you return.${wear.orEmpty()}",
                on = store,
            ) { choose(if (it) Hibernation.On else Hibernation.WithoutStorage) }
        }
        Setting(
            title = "Work while locked",
            subtitle = if (whileLocked) "Apps keep running with the screen off" else "Apps pause when the device sleeps",
            info = "Keeps the device awake behind the lock screen, so that downloads and builds finish. It uses more " +
                "battery. Music, and Linux apps that ask the system not to sleep, go on either way.",
            on = whileLocked,
        ) {
            DesktopWake.setWhileLocked(context, it)
            whileLocked = it
        }
    }
}
