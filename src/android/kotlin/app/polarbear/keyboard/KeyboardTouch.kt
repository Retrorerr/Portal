package app.polarbear.keyboard

import kotlin.math.abs
import kotlin.math.hypot

internal enum class KeyFeel { Tap, Special, Step, Hold }

/** What touches on the key plane turn into. */
internal interface KeyboardTarget {
    /** Pressed and released like a real keyboard's key: the desktop repeats it, and games see it held. */
    fun physical(key: PlanKey): Boolean
    fun keyDown(key: PlanKey)
    fun keyUp(key: PlanKey, cancelled: Boolean)
    /** Pressed and let go at once; with [hint], the desktop key its hint names. */
    fun keyTap(key: PlanKey, hint: Boolean)
    /** A tap, at the point where the finger meant it. [sure] when it slid there and saw it chosen. */
    fun type(key: PlanKey, x: Float, y: Float, sure: Boolean)
    /** One of [optionsOf] the key, or its hint. */
    fun choose(key: PlanKey, text: String)
    fun optionsOf(key: PlanKey): List<String>
    fun canGlide(): Boolean
    /** x, y and milliseconds since it began, for each point. */
    fun glide(points: FloatArray)
    fun erase()
    fun eraseWord()
    /** Marks this many more words before the caret for erasing; fewer when negative. */
    fun markWords(change: Int)
    fun eraseMarked(words: Int)
    fun caret(right: Int, down: Int)
    /** Shift under a finger; when lifted, [used] says it served as a real Shift meanwhile. */
    fun shiftDown()
    fun shiftUp(used: Boolean)
    fun open(page: KeyPage)
    fun feel(feel: KeyFeel)
    /** Something drawn has changed. */
    fun changed()
}

/** Turns fingers on the key plane into typing. Knows nothing of Android, so tests can drive it. */
internal class KeyboardTouch(private val target: KeyboardTarget) {
    private enum class Mode { Pending, Physical, Options, Glide, Steer, Erase, Repeat, Slide, Done }

    private class Finger(var key: PlanKey, val x: Float, val y: Float, val time: Long) {
        val first = key
        var mode = Mode.Pending
        var nowX = x
        var nowY = y
        var deadline = Long.MAX_VALUE
        var points = FloatArray(0)
        var count = 0
        /** Where the last caret step or marked word was counted from. */
        var anchorX = x
        var anchorY = y
        var steps = 0
        var options: List<String> = emptyList()
        var chosen = 0
        var vertical = false
        /** The page to go back to once a slide off a page key has typed something. */
        var back: KeyPage? = null
        var shift = false

        fun record(x: Float, y: Float, at: Long) {
            if (count * 3 + 3 > points.size) points = points.copyOf(maxOf(96, points.size * 2))
            points[count * 3] = x; points[count * 3 + 1] = y; points[count * 3 + 2] = (at - time).toFloat()
            count++
        }
    }

    /** The choices above a held key. */
    class Popup(val key: PlanKey, val options: List<String>, val chosen: Int, val left: Float, val top: Float, val cell: Float, val columns: Int, val cellHeight: Float)

    var plan: KeyboardPlan? = null
        set(value) { if (field !== value) { field = value; onPlan() } }
    var holdDelay = 300L
    /** Room above the keys that a popup may cover. */
    var headroom = 0f

    private val fingers = LinkedHashMap<Long, Finger>()

    // --- For drawing ---------------------------------------------------------

    val pressed: List<PlanKey> get() = fingers.values.filter { it.mode != Mode.Done && it.mode != Mode.Glide && it.mode != Mode.Steer }.map { it.key }
    /** Keys whose letter is shown above the finger. */
    val previews: List<PlanKey> get() = fingers.values
        .filter { it.mode == Mode.Pending || it.mode == Mode.Slide }.map { it.key }
        .filter { it.role == KeyRole.Letter || it.role == KeyRole.Text }
    var popup: Popup? = null; private set
    /** The caret follows the finger; the letters step back. */
    val steering: Boolean get() = fingers.values.any { it.mode == Mode.Steer }
    val busy: Boolean get() = fingers.isNotEmpty()

    /** Points of the running glide, three numbers each; null when there is none. */
    fun trail(): Pair<FloatArray, Int>? = fingers.values.firstOrNull { it.mode == Mode.Glide }?.let { it.points to it.count }

    // --- Fingers ---------------------------------------------------------------

    fun down(id: Long, x: Float, y: Float, time: Long) {
        val plan = plan ?: return
        // Fast typists press the next key before letting go of the last.
        fingers.values.toList().forEach { settle(it, time) }
        val key = plan.at(x, y) ?: return
        val finger = Finger(key, x, y, time)
        fingers[id] = finger
        target.feel(if (key.role == KeyRole.Letter || key.role == KeyRole.Text || key.role == KeyRole.Space) KeyFeel.Tap else KeyFeel.Special)
        when {
            key.role == KeyRole.Page -> {
                finger.mode = Mode.Slide
                finger.back = plan.spec.page
                key.page?.let(target::open)
            }
            target.physical(key) -> {
                if (key.hintCode != 0) finger.deadline = time + HINT_DELAY
                else { finger.mode = Mode.Physical; target.keyDown(key) }
            }
            key.role == KeyRole.Shift -> {
                finger.mode = Mode.Slide
                finger.shift = true
                target.shiftDown()
            }
            key.role == KeyRole.Backspace -> { target.erase(); finger.deadline = time + REPEAT_DELAY }
            key.role == KeyRole.Space || target.optionsOf(key).isNotEmpty() -> finger.deadline = time + holdDelay
        }
        if (key.role == KeyRole.Letter) finger.record(x, y, time)
        target.changed()
    }

    fun move(id: Long, x: Float, y: Float, time: Long) {
        val finger = fingers[id] ?: return
        val plan = plan ?: return
        finger.nowX = x; finger.nowY = y
        val dx = x - finger.x
        val dy = y - finger.y
        val key = finger.first
        when (finger.mode) {
            Mode.Pending -> when {
                key.role == KeyRole.Space -> if (abs(dx) > key.height * 0.3f) steer(finger, x, y)
                key.role == KeyRole.Backspace -> if (-dx > key.width * 0.45f) {
                    finger.mode = Mode.Erase; finger.anchorX = x; finger.deadline = Long.MAX_VALUE
                    mark(finger, 1)
                }
                key.role == KeyRole.Letter && target.canGlide() -> {
                    finger.record(x, y, time)
                    val under = plan.at(x, y)
                    if (hypot(dx, dy) > key.width * 0.7f && under != null && under !== key && under.role == KeyRole.Letter) {
                        finger.mode = Mode.Glide; finger.deadline = Long.MAX_VALUE
                        target.changed()
                    }
                }
                key.role == KeyRole.Letter || key.role == KeyRole.Text -> {
                    if (hypot(dx, dy) > key.width * 0.5f) finger.deadline = Long.MAX_VALUE
                    follow(finger, plan, x, y)
                }
            }
            Mode.Glide -> { finger.record(x, y, time); target.changed() }
            Mode.Options -> choose(finger, x, y)
            Mode.Steer -> steerTo(finger, x, y)
            Mode.Erase -> {
                val wanted = maxOf(0, 1 + ((finger.anchorX - x) / (key.width * 0.55f)).toInt())
                if (x > finger.x - key.width * 0.2f) mark(finger, 0) else mark(finger, wanted)
            }
            Mode.Slide -> follow(finger, plan, x, y)
            Mode.Physical, Mode.Repeat, Mode.Done -> {}
        }
    }

    fun up(id: Long, x: Float, y: Float, time: Long) {
        val finger = fingers[id] ?: return
        if (finger.mode != Mode.Done && (x != finger.nowX || y != finger.nowY)) move(id, x, y, time)
        settle(finger, time, lifted = true)
        fingers.remove(id)
        target.changed()
    }

    /** Touches taken away: nothing more is typed. */
    fun cancel() {
        if (fingers.isEmpty()) return
        for (finger in fingers.values) {
            when (finger.mode) {
                Mode.Physical -> target.keyUp(finger.key, cancelled = true)
                Mode.Erase -> mark(finger, 0)
                Mode.Slide -> if (finger.shift) target.shiftUp(used = true)
                else -> {}
            }
        }
        fingers.clear()
        popup = null
        target.changed()
    }

    /** When [tick] has something to do next. */
    fun deadline(): Long = fingers.values.minOfOrNull { it.deadline } ?: Long.MAX_VALUE

    fun tick(time: Long) {
        for (finger in fingers.values.toList()) if (finger.deadline <= time) {
            finger.deadline = Long.MAX_VALUE
            val key = finger.key
            when {
                finger.mode == Mode.Repeat -> {
                    if (finger.steps++ < REPEATS_BEFORE_WORDS) { target.erase(); finger.deadline = time + REPEAT_EVERY }
                    else { target.eraseWord(); target.feel(KeyFeel.Step); finger.deadline = time + WORD_EVERY }
                }
                finger.mode != Mode.Pending -> {}
                key.role == KeyRole.Backspace -> { finger.mode = Mode.Repeat; finger.deadline = time + REPEAT_EVERY }
                key.role == KeyRole.Space -> { steer(finger, finger.nowX, finger.nowY); target.feel(KeyFeel.Hold) }
                key.hintCode != 0 && target.physical(key) -> { finger.mode = Mode.Physical; target.keyDown(key) }
                else -> offer(finger)
            }
        }
        target.changed()
    }

    // --- Parts -------------------------------------------------------------

    /** What the finger has done so far counts, because it lifted or another one landed. */
    private fun settle(finger: Finger, time: Long, lifted: Boolean = false) {
        val key = finger.key
        when (finger.mode) {
            Mode.Pending -> {
                if (flicked(finger, time)) {
                    if (finger.first.hintCode != 0) target.keyTap(finger.first, hint = true)
                    else target.choose(finger.first, finger.first.hint)
                } else if (key.role != KeyRole.Backspace) {
                    if (target.physical(key)) target.keyTap(key, hint = false)
                    else if (key === finger.first) target.type(key, finger.x, finger.y, sure = false)
                    else target.type(key, finger.nowX, finger.nowY, sure = true)
                }
            }
            Mode.Glide -> when {
                flicked(finger, time) -> target.choose(finger.first, finger.first.hint)
                // A tap that slipped onto the next key.
                time - finger.time < SLIP_TIME && hypot(finger.nowX - finger.x, finger.nowY - finger.y) < key.width ->
                    target.type(finger.first, finger.x, finger.y, sure = false)
                else -> target.glide(finger.points.copyOf(finger.count * 3))
            }
            // These go on under a second finger: a held key, and Shift for it.
            Mode.Physical -> { if (!lifted) return; target.keyUp(key, cancelled = false) }
            Mode.Slide -> {
                if (!lifted) { finger.steps++; return }
                val typed = key !== finger.first && key.role != KeyRole.Page && key.role != KeyRole.Shift
                if (typed) {
                    if (target.physical(key)) target.keyTap(key, hint = false)
                    else if (key.role == KeyRole.Backspace) target.erase()
                    else target.type(key, key.centerX, key.centerY, sure = true)
                }
                // Held like a Shift, the page lasts as long as the finger.
                if (typed || finger.steps > 0) finger.back?.let(target::open)
                if (finger.shift) target.shiftUp(used = typed || finger.steps > 0)
            }
            Mode.Options -> {
                popup = null
                finger.options.getOrNull(finger.chosen)?.let { target.choose(finger.first, it) }
            }
            Mode.Erase -> { val words = finger.steps; finger.steps = 0; if (words > 0) target.eraseMarked(words) }
            Mode.Steer, Mode.Repeat, Mode.Done -> {}
        }
        finger.mode = Mode.Done
        finger.deadline = Long.MAX_VALUE
    }

    /** A short, quick stroke straight down over a key with a hint. */
    private fun flicked(finger: Finger, time: Long): Boolean {
        val key = finger.first
        if (key.hint.isEmpty() || time - finger.time > FLICK_TIME) return false
        val dx = abs(finger.nowX - finger.x)
        val dy = finger.nowY - finger.y
        return dy > key.height * 0.32f && dy < key.height * 1.6f && dx < dy * 0.5f && dx < key.width * 0.38f
    }

    /** The key under a finger that slides without gliding. */
    private fun follow(finger: Finger, plan: KeyboardPlan, x: Float, y: Float) {
        // A little past the edge still means the key it is on.
        if (finger.key.distance(x, y) < (finger.key.height * 0.12f).let { it * it }) return
        val key = plan.at(x, y) ?: return
        if (key === finger.key) return
        finger.key = key
        target.feel(KeyFeel.Step)
        target.changed()
    }

    private fun steer(finger: Finger, x: Float, y: Float) {
        finger.mode = Mode.Steer
        finger.deadline = Long.MAX_VALUE
        finger.anchorX = x; finger.anchorY = y
        target.changed()
    }

    private fun steerTo(finger: Finger, x: Float, y: Float) {
        val across = finger.first.height * 0.2f
        val along = finger.first.height * 0.55f
        val right = ((x - finger.anchorX) / across).toInt()
        val down = ((y - finger.anchorY) / along).toInt()
        if (right == 0 && down == 0) return
        finger.anchorX += right * across
        finger.anchorY += down * along
        target.caret(right, down)
        target.feel(KeyFeel.Step)
    }

    private fun mark(finger: Finger, words: Int) {
        val change = words - finger.steps
        if (change == 0) return
        finger.steps = words
        target.markWords(change)
        target.feel(KeyFeel.Step)
    }

    private fun offer(finger: Finger) {
        val plan = plan ?: return
        val key = finger.key
        val options = target.optionsOf(key)
        if (options.isEmpty()) return
        finger.mode = Mode.Options
        finger.options = options
        // Long options (web endings, languages) get the room they need.
        val widest = options.maxOf { it.length }
        val cell = maxOf(minOf(key.width, key.height * 0.95f), key.height * 0.3f * (widest + 1))
        val most = (plan.spec.width / cell).toInt().coerceAtLeast(1)
        val columns = minOf(options.size, most, if (options.size > 5) (options.size + 1) / 2 else 5)
        val rows = (options.size + columns - 1) / columns
        val cellHeight = key.height * 0.95f
        val width = columns * cell
        // The first choice stands right above the finger where there is room.
        val left = (key.centerX - cell / 2).coerceIn(0f, (plan.spec.width - width).coerceAtLeast(0f))
        val top = maxOf(-headroom, key.y - plan.spec.gap - rows * cellHeight)
        popup = Popup(key, options, 0, left, top, cell, columns, cellHeight)
        finger.chosen = columnUnder(popup!!, key.centerX)
        popup = with(popup!!) { Popup(key, options, finger.chosen, left, top, cell, columns, cellHeight) }
        finger.anchorX = finger.nowX; finger.anchorY = finger.nowY
        target.feel(KeyFeel.Hold)
        target.changed()
    }

    private fun columnUnder(popup: Popup, x: Float) = ((x - popup.left) / popup.cell).toInt().coerceIn(0, popup.columns - 1)

    /**
     * The finger is on the key, not on the choices, so moves count from there:
     * sideways along the nearest row, and up a row at a time. Well away from both, none is chosen.
     */
    private fun choose(finger: Finger, x: Float, y: Float) {
        val popup = popup ?: return
        val key = popup.key
        val rows = (popup.options.size + popup.columns - 1) / popup.columns
        val column = columnUnder(popup, key.centerX + (x - finger.anchorX))
        val up = ((finger.anchorY - y + popup.cellHeight * 0.35f) / popup.cellHeight).toInt().coerceIn(0, rows - 1)
        val index = up * popup.columns + column
        val chosen = if (y - finger.anchorY > key.height * 1.3f) -1 else index.coerceAtMost(popup.options.size - 1)
        if (chosen == finger.chosen) return
        finger.chosen = chosen
        this.popup = Popup(key, popup.options, chosen, popup.left, popup.top, popup.cell, popup.columns, popup.cellHeight)
        target.feel(KeyFeel.Step)
        target.changed()
    }

    /** The keys changed under the fingers: each keeps to the key now beneath it. */
    private fun onPlan() {
        val plan = plan ?: return
        for (finger in fingers.values) if (finger.mode == Mode.Slide && finger.first.role == KeyRole.Page) {
            // Sliding back to where it began types nothing.
            finger.key = finger.first
            if (plan.spec.page == finger.back) finger.back = null
        }
    }

    private companion object {
        /** A key with a hint waits this long for a flick before it goes down. */
        const val HINT_DELAY = 130L
        const val FLICK_TIME = 260L
        const val SLIP_TIME = 100L
        const val REPEAT_DELAY = 380L
        const val REPEAT_EVERY = 45L
        const val WORD_EVERY = 140L
        const val REPEATS_BEFORE_WORDS = 24
    }
}
