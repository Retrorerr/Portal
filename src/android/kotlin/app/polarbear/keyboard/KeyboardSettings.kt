package app.polarbear.keyboard

import android.content.Context
import android.content.SharedPreferences
import android.content.res.Resources
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** Where the desktop's own keys stand above the letters. */
internal enum class DesktopKeys(val label: String) { Always("Always"), Terminal("Terminals"), Never("Never") }

internal enum class Correction(val label: String) { Off("Off"), Gentle("Gentle"), Standard("Medium"), Strong("Strong") }

internal enum class KeyboardShape(val label: String) { Whole("Full"), Left("Left"), Right("Right"), Split("Split") }

/** The buttons along the top; the person picks which, and in what order. */
internal enum class KeyboardTool(val label: String) {
    Clipboard("Clipboard"), Emoji("Emoji"), Editing("Cursor and editing"), Snippets("Snippets"),
    Undo("Undo"), Redo("Redo"), Copy("Copy"), Paste("Paste"), SelectAll("Select all"),
    Shape("Shape and size"), Numbers("Number pad"), FunctionKeys("Function keys"), Settings("Keyboard settings"),
}

/** The keyboard's settings, remembered by the app for every workspace. Read them in composition or on the main thread. */
internal class KeyboardSettings private constructor(private val store: SharedPreferences) {
    private inner class Flag(private val key: String, default: Boolean) {
        private var state by mutableStateOf(store.getBoolean(key, default))
        operator fun getValue(owner: Any?, property: Any?) = state
        operator fun setValue(owner: Any?, property: Any?, value: Boolean) {
            state = value; store.edit().putBoolean(key, value).apply(); configureEngine()
        }
    }

    private inner class Choice<T : Enum<T>>(private val key: String, private val values: List<T>, default: T) {
        private var state by mutableStateOf(values.firstOrNull { it.name == store.getString(key, null) } ?: default)
        operator fun getValue(owner: Any?, property: Any?) = state
        operator fun setValue(owner: Any?, property: Any?, value: T) {
            state = value; store.edit().putString(key, value.name).apply(); configureEngine()
        }
    }

    private inner class Amount(private val key: String, default: Int, private val range: IntRange) {
        private var state by mutableStateOf(store.getInt(key, default).coerceIn(range))
        operator fun getValue(owner: Any?, property: Any?) = state
        operator fun setValue(owner: Any?, property: Any?, value: Int) {
            state = value.coerceIn(range); store.edit().putInt(key, state).apply()
        }
    }

    private inner class Texts(private val key: String, default: List<String>) {
        private var state by mutableStateOf(store.getString(key, null)?.split(SEPARATOR)?.filter { it.isNotEmpty() } ?: default)
        operator fun getValue(owner: Any?, property: Any?) = state
        operator fun setValue(owner: Any?, property: Any?, value: List<String>) {
            state = value; store.edit().putString(key, value.joinToString(SEPARATOR)).apply()
        }
    }

    // Typing
    var correction by Choice("correction", Correction.entries, Correction.Standard)
    var suggestions by Flag("suggestions", true)
    var autoCaps by Flag("auto_caps", true)
    var doubleSpace by Flag("double_space", true)
    var undoCorrection by Flag("undo_correction", true)
    var learn by Flag("learn", true)
    var emojiSuggestions by Flag("emoji_suggestions", true)
    var glide by Flag("glide", true)

    // Keys
    var desktopKeys by Choice("desktop_keys", DesktopKeys.entries, DesktopKeys.Always)
    var numberRow by Flag("number_row", false)
    var hints by Flag("hints", true)
    var borders by Flag("borders", true)
    var previews by Flag("previews", true)
    var haptics by Amount("haptics", 2, 0..3)
    var sounds by Flag("sounds", false)
    var soundVolume by Amount("sound_volume", 70, 5..100)
    /** 0 while they are off. */
    val soundLevel get() = if (sounds) soundVolume else 0
    var holdDelay by Amount("hold_delay", 300, 150..600)

    // Size and place, apart for a tall screen and a wide one
    var heightTall by Amount("height_tall", 100, 75..140)
    var heightWide by Amount("height_wide", 100, 75..140)
    var shapeTall by Choice("shape_tall", listOf(KeyboardShape.Whole, KeyboardShape.Left, KeyboardShape.Right), KeyboardShape.Whole)
    var shapeWide by Choice("shape_wide", KeyboardShape.entries, KeyboardShape.Whole)
    var makeRoom by Flag("make_room", true)

    // What the person keeps here
    private var toolNames by Texts("tools", DefaultTools.map { it.name })
    var tools: List<KeyboardTool>
        get() = toolNames.mapNotNull { name -> KeyboardTool.entries.firstOrNull { it.name == name } }
        set(value) { toolNames = value.map { it.name } }
    var snippets by Texts("snippets", emptyList())
    var clipboardHistory by Flag("clipboard_history", true)
    var recentEmoji by Texts("recent_emoji", emptyList())
    var skinTone by Amount("skin_tone", 0, 0..5)

    /** Ids from [KeyboardLayouts]; the first is the one on the keys. */
    private var layoutIds by Texts("layouts", emptyList())
    var layouts: List<KeyboardLayout>
        get() = layoutIds.mapNotNull(KeyboardLayouts::byId).ifEmpty { systemLayouts() }
        set(value) { layoutIds = value.map { it.id }; configureLanguages() }
    /** Follows Android's languages until the person picks some here. */
    val followsSystem get() = layoutIds.isEmpty()
    fun followSystem() { layoutIds = emptyList(); configureLanguages() }
    private var currentId by mutableStateOf(store.getString("layout", null))
    val layout: KeyboardLayout get() = layouts.let { all -> all.firstOrNull { it.id == currentId } ?: all.first() }

    fun use(layout: KeyboardLayout) {
        currentId = layout.id
        store.edit().putString("layout", layout.id).apply()
        configureLanguages()
    }

    fun nextLayout() { val all = layouts; use(all[(all.indexOf(layout) + 1) % all.size]) }

    fun configureEngine() {
        val switches = listOf(suggestions, autoCaps, doubleSpace, undoCorrection, learn, emojiSuggestions)
        TypingEngine.configure(correction.ordinal, switches.foldIndexed(0) { bit, all, on -> if (on) all or (1 shl bit) else all })
        configureLanguages()
    }

    /** The language on the keys first; words of the others are known too. */
    fun configureLanguages() = TypingEngine.languages(dictionaries())

    fun dictionaries(): List<String> = (listOf(layout) + layouts).mapNotNull { it.dictionary }.distinct()

    companion object {
        /** Never typed: it keeps apart what may itself hold lines. */
        private const val SEPARATOR = "\u001f"
        val DefaultTools = listOf(
            KeyboardTool.Clipboard, KeyboardTool.Emoji, KeyboardTool.Editing, KeyboardTool.Undo,
            KeyboardTool.Snippets, KeyboardTool.Shape, KeyboardTool.Settings,
        )

        private var instance: KeyboardSettings? = null
        fun of(context: Context): KeyboardSettings = instance ?: KeyboardSettings(
            context.applicationContext.getSharedPreferences("portal_keyboard", Context.MODE_PRIVATE),
        ).also { instance = it }

        private fun systemLayouts(): List<KeyboardLayout> {
            val locales = Resources.getSystem().configuration.locales
            return (0 until locales.size()).map { KeyboardLayouts.forLanguage(locales[it].toLanguageTag()) }.distinct()
                .ifEmpty { listOf(KeyboardLayouts.forLanguage("en")) }
        }
    }
}
