package app.polarbear

/** Evdev codes that change what other keys do. */
internal object DesktopKeyCodes {
    val modifiers = setOf(42, 54, 29, 56, 125, 100)
    val locks = setOf(58, 69, 70)
}

/** Own every press, including cancellation, sticky modifiers and multi-touch chords. */
internal class DesktopKeyboardState(private val send: (Int, Boolean) -> Unit, private val changed: () -> Unit = {}) {
    private data class ModifierState(var latch: Int = 0, var held: Boolean = false, var used: Boolean = false)
    private val modifiers = DesktopKeyCodes.modifiers.associateWith { ModifierState() }
    private val held = mutableSetOf<Int>()
    private val pressed = mutableSetOf<Int>()
    private val locks = mutableSetOf<Int>()
    val capsLock get() = 58 in locks
    fun level(code: Int): Int = modifiers[code]?.let { if (it.held) maxOf(1, it.latch) else it.latch } ?: if (code in locks) 2 else 0
    fun isPressed(code: Int) = code in pressed
    private fun down(code: Int) { if (held.add(code)) send(code, true) }
    private fun up(code: Int) { if (held.remove(code)) send(code, false) }
    fun press(code: Int) {
        if (!pressed.add(code)) return
        val modifier = modifiers[code]
        if (modifier != null) {
            // A scroll may start here too. Stage physical modifiers until a
            // chord needs them or a successful tap arms the sticky state.
            modifier.held = true; modifier.used = false
            if (pressed.any { it !in modifiers }) { modifier.used = true; down(code) }
        } else {
            if (code in DesktopKeyCodes.locks && !locks.add(code)) locks.remove(code)
            modifiers.forEach { (key, state) ->
                if (state.held || state.latch > 0) {
                    if (state.held) state.used = true
                    down(key)
                }
            }
            down(code)
        }
        changed()
    }
    fun release(code: Int, cancelled: Boolean = false) {
        if (!pressed.remove(code)) return
        val modifier = modifiers[code]
        if (modifier != null) {
            modifier.held = false
            modifier.latch = when {
                cancelled && !modifier.used -> modifier.latch
                modifier.used -> if (modifier.latch == 2) 2 else 0
                else -> (modifier.latch + 1) % 3
            }
            if (modifier.latch == 0) up(code) else down(code)
        } else {
            up(code)
            if (pressed.none { it !in modifiers }) modifiers.forEach { (key, state) ->
                if (state.latch == 1 && !state.held) { state.latch = 0; up(key) }
            }
        }
        changed()
    }
    fun tap(code: Int) { press(code); release(code) }
    fun shortcut(vararg codes: Int) {
        // Never alter a chord already under the user's fingers.
        if (pressed.isNotEmpty()) return
        reset()
        codes.forEach(::down)
        codes.reversed().forEach(::up)
        changed()
    }
    fun reset() {
        if (held.isEmpty() && pressed.isEmpty() && modifiers.values.none { it.latch != 0 || it.held }) return
        held.toList().asReversed().forEach(::up)
        pressed.clear()
        modifiers.values.forEach { it.latch = 0; it.held = false; it.used = false }
        changed()
    }
}
