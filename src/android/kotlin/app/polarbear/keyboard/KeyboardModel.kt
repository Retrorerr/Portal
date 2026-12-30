package app.polarbear.keyboard

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.polarbear.SessionControls

/** What stands where the keys are. */
internal enum class KeyboardPanel { Keys, Emoji, Clipboard, Editing, Snippets, Shape }

/** Text typed into the keyboard itself instead of the desktop. */
internal enum class Asking(val prompt: String) { Emoji("Search emoji"), Snippet("Type a snippet, then Enter") }

private const val BACKSPACE = 14
private const val CTRL = 29
private const val SHIFT = 42
private const val ALT = 56
private const val SUPER = 125
private const val ALT_GR = 100
private const val V = 47
private const val C = 46

/** One keyboard for the app: what its keys mean right now, and where they go. Main thread only. */
internal class KeyboardModel private constructor(private val context: Context) : KeyboardTarget {
    val settings = KeyboardSettings.of(context)
    val clips = ClipHistory(context, settings, ::copied)
    private val feel = KeyboardFeel(context)
    private val desktop get() = SessionControls.desktopKeyboard
    private val main = Handler(Looper.getMainLooper())

    /** What was copied a moment ago, offered for a tap until something else is typed. */
    var offered by mutableStateOf<String?>(null); private set
    private val withdraw = Runnable { offered = null }

    private fun copied(text: String) {
        offered = text
        main.removeCallbacks(withdraw)
        main.postDelayed(withdraw, OFFER_TIME)
    }

    fun putOffered() {
        val text = offered ?: return
        tick()
        offered = null
        // Anything longer goes over as it was copied, not letter by letter.
        if (TypingEngine.face.text && '\n' !in text && text.length <= SHORT_CLIP) TypingEngine.insert(text) else paste()
    }

    fun trySound() = feel.play(KeyFeel.Tap, 0, settings.soundLevel, null)

    var page by mutableStateOf(KeyPage.Letters); private set
    var panel by mutableStateOf(KeyboardPanel.Keys); private set
    /** Counts what the fingers change; drawing reads it. */
    var revision by mutableIntStateOf(0); private set
    /** The strip shows its buttons although there is something to suggest. */
    var toolsPinned by mutableStateOf(false)

    /** Fingers were on it within [REST] ms: the display keeps its full rate and the glass its last sample. */
    var inUse by mutableStateOf(false); private set
    private var lastTouch = 0L
    private val rest = object : Runnable {
        override fun run() {
            val left = lastTouch + REST - SystemClock.uptimeMillis()
            if (left > 0) main.postDelayed(this, left) else inUse = false
        }
    }
    private var shownAt = 0L
    /** Coming up makes the windows around it move, so the glass still follows the desktop for a while. */
    val glassRests get() = inUse && SystemClock.uptimeMillis() - shownAt > SETTLED
    fun touched() {
        lastTouch = SystemClock.uptimeMillis()
        if (!inUse) { inUse = true; main.postDelayed(rest, REST) }
    }

    private var lastTab = 0L
    /** Keys are steering the desktop, so a field losing focus does not mean typing is over. */
    val steersDesktop: Boolean get() =
        touch.pressed.isNotEmpty() || chording || SystemClock.uptimeMillis() - lastTab < TAB_MOVES

    val touch = KeyboardTouch(this)
    var plan by mutableStateOf<KeyboardPlan?>(null); private set
    private var spec: PlanSpec? = null

    // --- Keys ---------------------------------------------------------------

    /** Where and how large the keys are; the page is this model's own business. */
    fun fit(next: PlanSpec) {
        val wanted = next.copy(page = page)
        if (wanted == spec) return
        spec = wanted
        rebuild()
    }

    private fun rebuild() {
        val built = KeyboardPlans.build(spec ?: return)
        plan = built
        touch.plan = built
        touch.holdDelay = settings.holdDelay.toLong()
        if (page == KeyPage.Letters) TypingEngine.keys(built)
    }

    override fun open(page: KeyPage) {
        this.page = page
        symbolTyped = false
        spec = spec?.copy(page = page)
        rebuild()
    }

    fun show(panel: KeyboardPanel) {
        touch.cancel()
        if (panel != KeyboardPanel.Keys) { asking = null; answer = "" }
        this.panel = panel
        if (panel == KeyboardPanel.Keys && page != KeyPage.Letters) open(KeyPage.Letters)
    }

    fun showPage(page: KeyPage) {
        show(KeyboardPanel.Keys)
        open(if (this.page == page) KeyPage.Letters else page)
    }

    // --- Its own text -------------------------------------------------------------

    var asking by mutableStateOf<Asking?>(null); private set
    var answer by mutableStateOf(""); private set

    fun ask(what: Asking) { show(KeyboardPanel.Keys); answer = ""; asking = what }

    fun endAsking() {
        val was = asking ?: return
        asking = null; answer = ""
        show(if (was == Asking.Emoji) KeyboardPanel.Emoji else KeyboardPanel.Snippets)
    }

    private fun answered() {
        val text = answer.trim()
        if (asking == Asking.Snippet && text.isNotEmpty()) settings.snippets = listOf(text) + settings.snippets.filter { it != text }
        endAsking()
    }

    // --- Shift ------------------------------------------------------------------

    private var shiftChosen by mutableIntStateOf(0)
    private var shiftHeld by mutableStateOf(false)
    /** The person turned the automatic capital off. */
    private var capsRefused by mutableStateOf(false)
    private var shiftLifted = 0L

    /** 0 off, 1 for one letter, 2 locked. */
    val shift: Int get() = when {
        shiftHeld -> maxOf(1, shiftChosen)
        asking != null -> shiftChosen
        !TypingEngine.face.text -> desktop.level(SHIFT)
        shiftChosen > 0 -> shiftChosen
        capsRefused -> 0
        else -> TypingEngine.face.caps
    }
    /** Shift by the person's own hand, not a sentence's first letter. */
    private val shiftMeant get() = shiftHeld || shiftChosen > 0

    /** What a key types now. A sentence's capital and caps lock are for letters only, as on a laptop. */
    fun labelOf(key: PlanKey): String = when {
        shift == 0 -> key.label
        key.role == KeyRole.Text && TypingEngine.face.text && !shiftHeld && shiftChosen != 1 -> key.label
        else -> key.shifted
    }

    override fun shiftDown() { shiftHeld = true }

    override fun shiftUp(used: Boolean) {
        val now = SystemClock.uptimeMillis()
        shiftHeld = false
        when {
            used -> if (shiftChosen != 2) shiftChosen = 0
            now - shiftLifted < DOUBLE_TAP -> { shiftChosen = 2; capsRefused = false }
            shift > 0 -> { shiftChosen = 0; capsRefused = true }
            else -> { shiftChosen = 1; capsRefused = false }
        }
        shiftLifted = now
    }

    private fun shiftServed() {
        capsRefused = false
        if (shiftChosen == 1) shiftChosen = 0
    }

    fun level(code: Int): Int { SessionControls.desktopKeyboardRevision; return desktop.level(code) }
    /** Ctrl, Alt or Super is on: keys are shortcuts. */
    val chording: Boolean get() = level(CTRL) > 0 || level(ALT) > 0 || level(SUPER) > 0 || level(ALT_GR) > 0

    // --- Where a key goes ---------------------------------------------------------

    private fun place(key: PlanKey): UsKeys.Place {
        val on = when (key.role) {
            KeyRole.Letter -> if (KeyboardLayouts.byId(spec?.layout.orEmpty())?.latin != false) UsKeys.find(key.label[0]) else null
            KeyRole.Text -> UsKeys.find(key.label[0])?.takeIf { key.code in 1..58 }
            else -> null
        }
        return on ?: UsKeys.Place(key.code, false)
    }

    override fun physical(key: PlanKey): Boolean = if (asking != null) false else when (key.role) {
        KeyRole.Raw, KeyRole.Modifier -> true
        KeyRole.Letter, KeyRole.Text, KeyRole.Space, KeyRole.Enter, KeyRole.Backspace ->
            place(key).code != 0 && (!TypingEngine.face.text || chording)
        KeyRole.Shift -> !TypingEngine.face.text
        else -> false
    }

    /** Keys that hold the desktop's Shift down while they are. */
    private val shifted = mutableSetOf<PlanKey>()

    override fun keyDown(key: PlanKey) {
        val place = place(key)
        val modifier = key.role == KeyRole.Modifier || key.role == KeyRole.Shift
        if (!modifier && (place.shift || TypingEngine.face.text && shiftMeant)) { desktop.press(SHIFT); shifted += key }
        desktop.press(place.code)
        if (place.code == TAB) lastTab = SystemClock.uptimeMillis()
    }

    override fun keyUp(key: PlanKey, cancelled: Boolean) {
        desktop.release(place(key).code, cancelled)
        if (shifted.remove(key)) { desktop.release(SHIFT); if (shiftChosen == 1) shiftChosen = 0 }
    }

    override fun keyTap(key: PlanKey, hint: Boolean) {
        if (asking != null) return
        if (!hint) { keyDown(key); keyUp(key, false); return }
        if (shiftMeant) chord(SHIFT, key.hintCode) else desktop.tap(key.hintCode)
        shiftServed()
    }

    /** Pressed in order, let go in reverse, with whatever was held put aside. */
    fun chord(vararg codes: Int) = desktop.shortcut(*codes)

    private var symbolTyped = false

    override fun type(key: PlanKey, x: Float, y: Float, sure: Boolean) {
        val label = labelOf(key)
        if (asking != null) {
            when (key.role) {
                KeyRole.Letter, KeyRole.Text -> { answer += label; shiftServed() }
                KeyRole.Space -> answer += " "
                KeyRole.Enter -> answered()
                KeyRole.Language -> settings.nextLayout()
                else -> {}
            }
            return
        }
        when (key.role) {
            KeyRole.Letter -> { letter(label, x, y, sure); shiftServed() }
            KeyRole.Text -> {
                letter(label, x, y, sure = true)
                shiftServed()
                symbolTyped = true
                if (page == KeyPage.Symbols && label == "'") open(KeyPage.Letters)
            }
            KeyRole.Space -> {
                TypingEngine.space()
                if (page == KeyPage.Symbols && symbolTyped) open(KeyPage.Letters)
            }
            KeyRole.Enter -> if (shiftMeant) { chord(SHIFT, key.code); shiftServed() } else TypingEngine.enter()
            KeyRole.Emoji -> show(KeyboardPanel.Emoji)
            KeyRole.Language -> settings.nextLayout()
            else -> {}
        }
    }

    /** One character ends or goes on with the word being written; several stand by themselves. */
    private fun letter(text: String, x: Float, y: Float, sure: Boolean) {
        if (text.length == 1) TypingEngine.tap(text[0], x, y, sure) else TypingEngine.insert(text)
    }

    override fun optionsOf(key: PlanKey): List<String> = when (key.role) {
        KeyRole.Letter -> if (shift > 0) key.options.map { if (it[0].isLetter()) it.uppercase() else it } else key.options
        KeyRole.Text -> key.options
        KeyRole.Language -> settings.layouts.takeIf { it.size > 1 }?.map { it.name }.orEmpty()
        KeyRole.Emoji -> settings.recentEmoji.take(6)
        else -> emptyList()
    }

    override fun choose(key: PlanKey, text: String) {
        if (asking != null && key.role != KeyRole.Language) { answer += text; shiftServed(); return }
        when (key.role) {
            KeyRole.Language -> settings.layouts.firstOrNull { it.name == text }?.let(settings::use)
            KeyRole.Letter -> {
                letter(text, key.centerX, key.centerY, sure = true)
                shiftServed()
            }
            KeyRole.Emoji -> emoji(text)
            else -> letter(text, key.centerX, key.centerY, sure = true)
        }
    }

    override fun canGlide() = asking == null && settings.glide && settings.suggestions && page == KeyPage.Letters &&
        TypingEngine.face.let { it.text && (it.field == 't' || it.field == 'm') } && !chording

    override fun glide(points: FloatArray) { TypingEngine.glide(points, shift); shiftServed() }

    private val inTerminal get() = TypingEngine.face.field == 's'

    override fun erase() { if (asking != null) answer = answer.dropLast(1) else TypingEngine.backspace() }

    override fun eraseWord() = if (asking != null) answer = "" else if (inTerminal) chord(CTRL, W) else chord(CTRL, BACKSPACE)

    override fun markWords(change: Int) {
        // A shell has no selection: its words go when the finger lifts.
        if (!inTerminal && asking == null) repeat(kotlin.math.abs(change)) { chord(CTRL, SHIFT, if (change > 0) LEFT else RIGHT) }
    }

    override fun eraseMarked(words: Int) {
        if (asking != null) answer = "" else if (inTerminal) repeat(words) { chord(CTRL, W) } else chord(BACKSPACE)
    }

    override fun caret(right: Int, down: Int) {
        if (asking != null) return
        fun step(code: Int, times: Int) = repeat(times) { if (shiftMeant) chord(SHIFT, code) else chord(code) }
        step(if (right > 0) RIGHT else LEFT, kotlin.math.abs(right))
        step(if (down > 0) DOWN else UP, kotlin.math.abs(down))
    }

    override fun feel(feel: KeyFeel) =
        this.feel.play(feel, settings.haptics, settings.soundLevel, touch.pressed.lastOrNull()?.role)

    // --- Drawing -------------------------------------------------------------

    private var lit: List<PlanKey> = emptyList()
    /** Keys let go a moment ago, whose light still fades, with the time they were. */
    val fading = LinkedHashMap<PlanKey, Long>()

    override fun changed() {
        val now = touch.pressed
        for (key in lit) if (key !in now) fading[key] = SystemClock.uptimeMillis()
        for (key in now) fading.remove(key)
        lit = now
        if (now.isNotEmpty()) offered = null
        revision++
    }

    fun faded(now: Long) {
        fading.values.removeAll { now - it > FADE_TIME }
        revision++
    }

    // --- Buttons and panels -----------------------------------------------------

    fun run(tool: KeyboardTool, onSettings: () -> Unit) {
        feel.play(KeyFeel.Special, settings.haptics, settings.soundLevel, null)
        fun toggle(wanted: KeyboardPanel) = show(if (panel == wanted) KeyboardPanel.Keys else wanted)
        when (tool) {
            KeyboardTool.Clipboard -> toggle(KeyboardPanel.Clipboard)
            KeyboardTool.Emoji -> toggle(KeyboardPanel.Emoji)
            KeyboardTool.Editing -> toggle(KeyboardPanel.Editing)
            KeyboardTool.Snippets -> toggle(KeyboardPanel.Snippets)
            KeyboardTool.Shape -> toggle(KeyboardPanel.Shape)
            KeyboardTool.Undo -> if (inTerminal) chord(CTRL, SHIFT, MINUS) else chord(CTRL, Z)
            KeyboardTool.Redo -> chord(CTRL, SHIFT, Z)
            KeyboardTool.Copy -> copy()
            KeyboardTool.Paste -> paste()
            KeyboardTool.SelectAll -> if (inTerminal) chord(CTRL, SHIFT, A) else chord(CTRL, A)
            KeyboardTool.Numbers -> showPage(KeyPage.Numbers)
            KeyboardTool.FunctionKeys -> showPage(KeyPage.Desktop)
            KeyboardTool.Settings -> onSettings()
        }
    }

    fun copy() = if (inTerminal) chord(CTRL, SHIFT, C) else chord(CTRL, C)
    fun cut() = if (inTerminal) chord(CTRL, SHIFT, C) else chord(CTRL, X)
    fun paste() = if (inTerminal) chord(CTRL, SHIFT, V) else chord(CTRL, V)

    fun tick() = feel.play(KeyFeel.Special, settings.haptics, settings.soundLevel, null)

    /** Read off the main thread, some time before the panel opens. */
    var emojiTable by mutableStateOf<EmojiTable?>(null); private set
    private var emojiAsked = false
    val pictures = EmojiPictures()
    fun toned(emoji: Emoji) = if (emoji.tones) EmojiTable.toned(emoji.text, settings.skinTone) else emoji.text
    fun readEmoji(textSize: Float, ink: Int) {
        if (emojiAsked) return
        emojiAsked = true
        Thread({
            android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_BACKGROUND)
            val table = try { EmojiTable.parse(context.assets.open("keyboard/emoji.txt").bufferedReader().use { it.readText() }) } catch (_: Exception) { null }
            main.post { emojiTable = table }
            pictures.fit(textSize, ink)
            val first = settings.recentEmoji.take(RECENT_EMOJI) + table?.groups.orEmpty().flatMap { it.emoji }.take(SEEN_FIRST).map(::toned)
            for (some in first.chunked(8)) pictures.make(some, keep = true)
        }, "portal-emoji").start()
    }

    fun emoji(text: String) {
        tick()
        put(text)
        settings.recentEmoji = (listOf(text) + settings.recentEmoji.filter { it != text }).take(40)
    }

    /** Text from a panel. Several lines go by way of the clipboard, so a shell does not run each one. */
    fun put(text: String) {
        val face = TypingEngine.face
        if (face.text && '\n' !in text) { TypingEngine.insert(text); return }
        val clipboard = context.getSystemService(ClipboardManager::class.java) ?: return
        clips.own = text
        clipboard.setPrimaryClip(ClipData.newPlainText(null, text))
        main.postDelayed({ paste() }, CLIP_TRAVEL)
    }

    /** The keyboard comes up or goes away. */
    fun shown(shown: Boolean) {
        TypingEngine.shown(shown)
        if (shown) {
            if (leaving) { main.removeCallbacks(clean); clean.run() }
            shownAt = SystemClock.uptimeMillis()
            touched()
            feel.warm(settings.soundLevel)
            return
        }
        touch.cancel()
        desktop.reset()
        shiftChosen = 0; shiftHeld = false; capsRefused = false
        // It leaves looking as it did, and is itself again once out of sight.
        leaving = true
        main.removeCallbacks(clean)
        main.postDelayed(clean, OUT_OF_SIGHT)
    }

    private var leaving = false
    private val clean = Runnable {
        leaving = false
        toolsPinned = false
        asking = null; answer = ""
        pictures.rest()
        show(KeyboardPanel.Keys)
    }

    companion object {
        const val FADE_TIME = 160L
        private const val REST = 3000L
        private const val OUT_OF_SIGHT = 300L
        private const val SETTLED = 1500L
        private const val OFFER_TIME = 60_000L
        private const val SHORT_CLIP = 200
        private const val SEEN_FIRST = 72
        private const val TAB_MOVES = 1000L
        private const val TAB = 15
        private const val DOUBLE_TAP = 320L
        /** For a copied text to reach the desktop before it is pasted there. */
        private const val CLIP_TRAVEL = 350L
        private const val W = 17
        private const val A = 30
        private const val Z = 44
        private const val X = 45
        private const val MINUS = 12
        private const val UP = 103
        private const val LEFT = 105
        private const val RIGHT = 106
        private const val DOWN = 108

        @Suppress("StaticFieldLeak") // The application's context.
        private var instance: KeyboardModel? = null
        /** Portal is the app in front again, and something may have been copied in another. */
        fun returned() { instance?.clips?.look() }
        fun of(context: Context): KeyboardModel =
            instance ?: KeyboardModel(context.applicationContext).also { instance = it }
    }
}
