package app.polarbear.keyboard

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

internal class TypedSuggestion(val kind: Char, val applied: Boolean, val text: String) {
    val isWord get() = kind == WORD || kind == TYPED
    companion object { const val TYPED = 't'; const val WORD = 'w'; const val EMOJI = 'e'; const val COMMAND = 'c' }
}

/** What the engine tells the keyboard: how keys reach the desktop, and what to offer. */
internal class TypingFace(
    /** Text goes in as text; otherwise keys are pressed like a real keyboard's. */
    val text: Boolean = false,
    /** 0 off, 1 for the next letter, 2 locked. */
    val caps: Int = 0,
    /** t text, s terminal, u address, e email, n number, h phone, m name, p password. */
    val field: Char = 't',
    val composing: Boolean = false,
    val suggestions: List<TypedSuggestion> = emptyList(),
) {
    companion object {
        fun parse(value: String): TypingFace {
            val lines = value.split('\n')
            val head = lines.first()
            if (head.length < 4) return TypingFace()
            return TypingFace(
                text = head[0] == 't', caps = head[1] - '0', field = head[2], composing = head[3] == '1',
                suggestions = lines.drop(1).filter { it.length > 2 }.map { TypedSuggestion(it[0], it[1] == '1', it.substring(2)) },
            )
        }
    }
}

/**
 * The native half: correction, suggestions and what goes out to the desktop
 * (src/android/typing.rs). One thread of ours runs it; every key passes through it in order.
 */
object TypingEngine {
    private external fun nativeOpen()
    private external fun nativeRun(emoji: String)
    private external fun nativeShown(shown: Boolean)
    private external fun nativeRoom(thousandths: Int)
    private external fun nativeTerminal(inFront: Boolean)
    private external fun nativeKeys(letters: String, boxes: FloatArray, spaceTop: Float)
    private external fun nativeTap(ch: Int, x: Float, y: Float, exact: Boolean)
    private external fun nativeGlide(points: FloatArray, shift: Int)
    private external fun nativeEdit(edit: Int)
    private external fun nativeInsert(text: String)
    private external fun nativePick(index: Int, forget: Boolean)
    private external fun nativeKey(code: Int, down: Boolean)
    private external fun nativeConfigure(strength: Int, switches: Int)
    private external fun nativeLanguages(names: String)
    private external fun nativeListStates(names: String): IntArray
    private external fun nativeWords(): String
    private external fun nativeEditWord(word: String, shortcut: String, remove: Boolean)

    private val main = Handler(Looper.getMainLooper())
    private var started = false
    @Volatile private var latest = ""
    private val showLatest = Runnable { face = TypingFace.parse(latest) }

    internal var face by mutableStateOf(TypingFace()); private set

    internal class Word(val text: String, val shortcut: String, val added: Boolean)

    enum class ListState { Missing, Ready, Fetching, Failed, None }

    /** Starts the engine's thread, once. It rests until the first key. */
    internal fun start(context: Context) {
        if (started) return
        started = true
        val assets = context.applicationContext.assets
        val settings = KeyboardSettings.of(context)
        native(Unit) { nativeOpen() }
        Thread({
            val emoji = try { assets.open("keyboard/emoji.txt").bufferedReader().use { it.readText() } } catch (_: Exception) { "" }
            try { nativeRun(emoji) } catch (e: UnsatisfiedLinkError) { Log.w("PortalKeyboard", "no typing engine", e) }
        }, "portal-typing").start()
        settings.configureEngine()
    }

    /** Called on the engine's thread. */
    @Suppress("unused")
    private fun onFace(value: String) {
        latest = value
        main.removeCallbacks(showLatest)
        main.post(showLatest)
    }

    private inline fun <T> native(otherwise: T, call: () -> T): T = try { call() } catch (_: UnsatisfiedLinkError) { otherwise }

    internal fun shown(shown: Boolean) = native(Unit) { nativeShown(shown) }
    /** How much of the screen's height the keyboard covers, in thousandths. */
    internal fun room(thousandths: Int) = native(Unit) { nativeRoom(thousandths) }
    /** The desktop's active window is a terminal, or no longer one. */
    internal fun terminalInFront(inFront: Boolean) = native(Unit) { nativeTerminal(inFront) }
    internal fun keys(plan: KeyboardPlan) {
        val letters = plan.letters.filter { it.label.length == 1 }
        val boxes = FloatArray(letters.size * 4)
        letters.forEachIndexed { i, key ->
            boxes[i * 4] = key.centerX; boxes[i * 4 + 1] = key.centerY; boxes[i * 4 + 2] = key.width; boxes[i * 4 + 3] = key.height
        }
        native(Unit) { nativeKeys(letters.joinToString("") { it.label }, boxes, plan.space?.y ?: plan.height) }
    }
    internal fun tap(ch: Char, x: Float, y: Float, exact: Boolean) = native(Unit) { nativeTap(ch.code, x, y, exact) }
    internal fun glide(points: FloatArray, shift: Int) = native(Unit) { nativeGlide(points, shift) }
    internal fun space() = native(Unit) { nativeEdit(0) }
    internal fun backspace() = native(Unit) { nativeEdit(1) }
    internal fun enter() = native(Unit) { nativeEdit(2) }
    internal fun insert(text: String) = native(Unit) { nativeInsert(text) }
    internal fun pick(index: Int, forget: Boolean = false) = native(Unit) { nativePick(index, forget) }
    internal fun key(code: Int, down: Boolean) = native(Unit) { nativeKey(code, down) }
    internal fun configure(strength: Int, switches: Int) = native(Unit) { nativeConfigure(strength, switches) }
    internal fun languages(names: List<String>) = native(Unit) { nativeLanguages(names.joinToString(",")) }
    internal fun listStates(names: List<String>): List<ListState> = if (names.isEmpty()) emptyList() else
        native(IntArray(0)) { nativeListStates(names.joinToString(",")) }.map { ListState.entries.getOrElse(it) { ListState.None } }
    /** Waits for the engine; not for the main thread while typing. */
    internal fun words(): List<Word> = native("") { nativeWords() }.lines().mapNotNull { line ->
        val parts = line.split('\t')
        if (parts.size < 3 || parts[0].isEmpty()) null else Word(parts[0], parts[1], parts[2] == "1")
    }
    internal fun addWord(word: String, shortcut: String) = native(Unit) { nativeEditWord(word, shortcut, false) }
    internal fun removeWord(word: String) = native(Unit) { nativeEditWord(word, "", true) }
    internal fun forgetLearned() = native(Unit) { nativeEditWord("", "", true) }
}
