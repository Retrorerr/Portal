package app.polarbear.keyboard

import androidx.compose.foundation.layout.*
import androidx.compose.material3.Text
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.polarbear.Folding
import app.polarbear.LocalUtilityContentActiveState
import app.polarbear.QuietButton
import app.polarbear.SettingsDivider
import app.polarbear.SettingsGroup
import app.polarbear.SettingsRowText
import app.polarbear.SettingsSectionHeading
import app.polarbear.SettingsToggle
import app.polarbear.UtilitySettingsCard
import app.polarbear.gaming.NavRow
import app.polarbear.gaming.OptionRow
import app.polarbear.setup.components.SliderRow
import app.polarbear.setup.PortalPalette
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

@Composable
internal fun KeyboardSettingsContent(palette: PortalPalette, width: Dp, maxHeight: Dp, open: Boolean, onBack: () -> Unit) {
    val context = LocalContext.current
    val settings = remember { KeyboardSettings.of(context) }
    UtilitySettingsCard(palette, width, maxHeight, onBack, header = {
        Text("Keyboard", fontSize = 19.sp, fontWeight = FontWeight.SemiBold, color = palette.textPrimary)
    }) {
        Languages(settings, palette, open)
        SettingsSectionHeading("Typing", palette)
        SettingsGroup(palette) {
            SettingsToggle(
                "Suggestions", if (settings.suggestions) "Words above the keys as you type" else "Each letter goes straight to the app",
                settings.suggestions, palette, info = "Off also turns off correction and glide typing. Terminals suggest your own commands.",
            ) { settings.suggestions = it }
            Folding(settings.suggestions) {
                Column {
                    SettingsDivider(palette)
                    OptionRow(
                        "Correct mistakes",
                        when (settings.correction) {
                            Correction.Off -> "Words stay as you type them"
                            Correction.Gentle -> "Only clear slips"
                            Correction.Standard -> "When you press Space or a full stop"
                            Correction.Strong -> "Also when it is less sure"
                        },
                        Correction.entries, settings.correction, { it.label }, palette,
                    ) { settings.correction = it }
                    SettingsDivider(palette)
                    SettingsToggle("Glide typing", "Slide from letter to letter", settings.glide, palette) { settings.glide = it }
                    SettingsDivider(palette)
                    SettingsToggle("Backspace undoes a correction", null, settings.undoCorrection, palette) { settings.undoCorrection = it }
                    SettingsDivider(palette)
                    SettingsToggle("Suggest emoji", null, settings.emojiSuggestions, palette) { settings.emojiSuggestions = it }
                }
            }
            SettingsDivider(palette)
            SettingsToggle("Capital at the start of a sentence", null, settings.autoCaps, palette) { settings.autoCaps = it }
            SettingsDivider(palette)
            SettingsToggle("Two spaces make a full stop", null, settings.doubleSpace, palette) { settings.doubleSpace = it }
        }
        Words(settings, palette, open)
        SettingsSectionHeading("Keys", palette)
        SettingsGroup(palette) {
            OptionRow(
                "Desktop keys", "Esc, Tab, Ctrl, Alt, Super and arrows above the letters",
                DesktopKeys.entries, settings.desktopKeys, { it.label }, palette,
            ) { settings.desktopKeys = it }
            SettingsDivider(palette)
            SettingsToggle("Number row", null, settings.numberRow, palette) { settings.numberRow = it }
            SettingsDivider(palette)
            SettingsToggle("Symbols on the letters", "Flick a key down or hold it to type its symbol", settings.hints, palette) { settings.hints = it }
            SettingsDivider(palette)
            SettingsToggle("Show the letter above your finger", null, settings.previews, palette) { settings.previews = it }
            SettingsDivider(palette)
            SettingsToggle("Key borders", null, settings.borders, palette) { settings.borders = it }
            SettingsDivider(palette)
            SliderRow("Hold a key for", settings.holdDelay.toFloat(), 150f..600f, "${settings.holdDelay} ms", palette, { settings.holdDelay = Math.round(it / 25f) * 25 }, {})
        }
        SettingsSectionHeading("Size", palette)
        SettingsGroup(palette) {
            val tall = LocalConfiguration.current.screenWidthDp < 600
            if (tall) OptionRow("Shape", "For one hand, smaller and to that side", listOf(KeyboardShape.Left, KeyboardShape.Whole, KeyboardShape.Right), settings.shapeTall, { it.label }, palette) { settings.shapeTall = it }
            else OptionRow("Shape", "Whole, in two halves, or small on one side", listOf(KeyboardShape.Left, KeyboardShape.Whole, KeyboardShape.Split, KeyboardShape.Right), settings.shapeWide, { it.label }, palette) { settings.shapeWide = it }
            SettingsDivider(palette)
            val height = if (tall) settings.heightTall else settings.heightWide
            SliderRow("Height", height.toFloat(), 75f..140f, "$height%", palette, {
                val next = Math.round(it / 5f) * 5
                if (tall) settings.heightTall = next else settings.heightWide = next
            }, {})
            SettingsDivider(palette)
            SettingsToggle("Make room in windows", "They end above the keyboard while it is at the bottom", settings.makeRoom, palette) { settings.makeRoom = it }
        }
        val context = LocalContext.current
        val vibrates = remember { KeyboardFeel.vibrates(context) }
        val model = remember { KeyboardModel.of(context) }
        SettingsSectionHeading("Feel", palette)
        SettingsGroup(palette) {
            if (vibrates) {
                OptionRow("Vibration", "Under each key", listOf(0, 1, 2, 3), settings.haptics, { listOf("Off", "Light", "Medium", "Strong")[it] }, palette) { settings.haptics = it }
                SettingsDivider(palette)
            }
            SettingsToggle("Key sounds", null, settings.sounds, palette) { settings.sounds = it; model.trySound() }
            AnimatedVisibility(settings.sounds) {
                SliderRow("Volume", settings.soundVolume.toFloat(), 5f..100f, "${settings.soundVolume}%", palette, { settings.soundVolume = Math.round(it / 5f) * 5 }) { model.trySound() }
            }
        }
        Tools(settings, palette)
        SettingsSectionHeading("Clipboard", palette)
        SettingsGroup(palette) {
            SettingsToggle(
                "Clipboard history", if (settings.clipboardHistory) "Keeps what you copy until Portal closes" else "Only pinned text is kept",
                settings.clipboardHistory, palette,
            ) { settings.clipboardHistory = it; if (!it) KeyboardModel.of(context).clips.clear() }
        }
    }
}

@Composable
private fun Languages(settings: KeyboardSettings, palette: PortalPalette, open: Boolean) {
    var adding by remember { mutableStateOf(false) }
    val layouts = settings.layouts
    var states by remember { mutableStateOf<Map<String, TypingEngine.ListState>>(emptyMap()) }
    LaunchedEffect(open, layouts) {
        while (open) {
            val names = layouts.mapNotNull { it.dictionary }.distinct()
            states = names.zip(withContext(Dispatchers.IO) { TypingEngine.listStates(names) }).toMap()
            delay(1500)
        }
    }
    SettingsSectionHeading("Languages", palette)
    SettingsGroup(palette) {
        for (layout in layouts) key(layout.id) {
            Row(Modifier.fillMaxWidth().padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                val detail = when (layout.dictionary?.let { states[it] ?: TypingEngine.ListState.Missing }) {
                    null, TypingEngine.ListState.None -> "Keys only, there is no word list"
                    TypingEngine.ListState.Ready -> "Corrects and suggests"
                    TypingEngine.ListState.Fetching -> "Fetching its word list"
                    TypingEngine.ListState.Failed -> "The word list could not be fetched. Portal tries again."
                    TypingEngine.ListState.Missing -> "Its word list comes with the first connection"
                }
                SettingsRowText(layout.name, detail, palette, Modifier.weight(1f).padding(end = 10.dp))
                if (layouts.size > 1) QuietButton("Remove", palette) { settings.layouts = layouts - layout }
            }
            SettingsDivider(palette)
        }
        NavRow(if (adding) "Close the list" else "Add a language", if (settings.followsSystem) "These follow Android's languages" else null, palette) { adding = !adding }
        Folding(adding) {
            Column {
                for (layout in KeyboardLayouts.all) if (layout !in layouts) key(layout.id) {
                    SettingsDivider(palette)
                    NavRow(layout.name, null, palette) { settings.layouts = layouts + layout; adding = false }
                }
            }
        }
        if (!settings.followsSystem) {
            SettingsDivider(palette)
            NavRow("Follow Android's languages", null, palette) { settings.followSystem() }
        }
    }
}

@Composable
private fun Words(settings: KeyboardSettings, palette: PortalPalette, open: Boolean) {
    var shown by remember { mutableStateOf(false) }
    var words by remember { mutableStateOf<List<TypingEngine.Word>>(emptyList()) }
    var changes by remember { mutableIntStateOf(0) }
    LaunchedEffect(open, shown, changes) { if (open) words = withContext(Dispatchers.IO) { TypingEngine.words() } }
    LaunchedEffect(open) { if (!open) shown = false }
    SettingsSectionHeading("Your words", palette)
    SettingsGroup(palette) {
        SettingsToggle(
            "Learn new words", if (settings.learn) "From what you type, on this device only" else "Nothing you type is remembered",
            settings.learn, palette,
        ) { settings.learn = it }
        if (words.isNotEmpty()) {
            SettingsDivider(palette)
            NavRow(if (shown) "Hide them" else "Words it knows from you", "${words.size}", palette) { shown = !shown }
            Folding(shown) {
                Column {
                    for (word in words.take(MOST_WORDS)) key(word.text) {
                        Row(Modifier.fillMaxWidth().padding(vertical = 5.dp), verticalAlignment = Alignment.CenterVertically) {
                            SettingsRowText(word.text, word.shortcut.ifEmpty { null }?.let { "For “$it”" }, palette, Modifier.weight(1f).padding(end = 10.dp))
                            QuietButton("Forget", palette) { TypingEngine.forget(word.text); changes++ }
                        }
                    }
                    Row(Modifier.padding(vertical = 8.dp)) { QuietButton("Forget all", palette) { TypingEngine.forgetWords(); changes++ } }
                }
            }
        }
    }
}

private const val MOST_WORDS = 60

@Composable
private fun Tools(settings: KeyboardSettings, palette: PortalPalette) {
    val tools = settings.tools
    val active = LocalUtilityContentActiveState.current
    SettingsSectionHeading("Buttons above the keys", palette)
    SettingsGroup(palette) {
        val all = tools + KeyboardTool.entries.filter { it !in tools }
        all.forEachIndexed { index, tool ->
            key(tool) {
                if (index > 0) SettingsDivider(palette)
                val on = tool in tools
                SettingsToggle(
                    tool.label, null, on, palette,
                    accessory = {
                        if (on && index > 0) Box(Modifier.height(36.dp).padding(end = 8.dp)) {
                            StripButton(Marks.Up, "Move ${tool.label} up", palette, active) {
                                settings.tools = tools.toMutableList().apply { removeAt(index); add(index - 1, tool) }
                            }
                        }
                    },
                ) { settings.tools = if (it) tools + tool else tools - tool }
            }
        }
    }
}
