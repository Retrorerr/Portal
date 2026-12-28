package app.polarbear.keyboard

private class Recorder : KeyboardTarget {
    val log = mutableListOf<String>()
    var raw = false
    var glides = true
    lateinit var touch: KeyboardTouch
    var spec = PlanSpec(KeyPage.Letters, "en", 1000f, 100f, 10f, wide = false)
    override fun physical(key: PlanKey) = key.code != 0 && (raw || key.role == KeyRole.Raw || key.role == KeyRole.Modifier)
    override fun keyDown(key: PlanKey) { log += "+${key.code}" }
    override fun keyUp(key: PlanKey, cancelled: Boolean) { log += "-${key.code}" }
    override fun keyTap(key: PlanKey, hint: Boolean) { log += "tap ${if (hint) key.hintCode else key.code}" }
    override fun type(key: PlanKey, x: Float, y: Float, sure: Boolean) { log += if (key.role == KeyRole.Space) "space" else key.label + if (sure) "!" else "" }
    override fun choose(key: PlanKey, text: String) { log += "choose $text" }
    override fun optionsOf(key: PlanKey) = key.options
    override fun canGlide() = glides
    override fun glide(points: FloatArray) { log += "glide" }
    override fun erase() { log += "erase" }
    override fun eraseWord() { log += "word" }
    override fun markWords(change: Int) { log += "mark $change" }
    override fun eraseMarked(words: Int) { log += "erase $words" }
    override fun caret(right: Int, down: Int) { log += "caret $right $down" }
    override fun shiftDown() { log += "shift" }
    override fun shiftUp(used: Boolean) { log += "unshift $used" }
    override fun open(page: KeyPage) { log += page.name; spec = spec.copy(page = page); touch.plan = KeyboardPlans.build(spec) }
    override fun feel(feel: KeyFeel) {}
    override fun changed() {}
}

fun main() {
    val out = Recorder()
    val touch = KeyboardTouch(out)
    out.touch = touch
    touch.plan = KeyboardPlans.build(out.spec)
    fun key(label: String) = touch.plan!!.keys.first { it.label == label }
    fun role(role: KeyRole) = touch.plan!!.keys.first { it.role == role }
    fun expect(vararg wanted: String) { check(out.log == wanted.toList()) { "${out.log} != ${wanted.toList()}" }; out.log.clear() }
    fun down(id: Long, key: PlanKey, t: Long) = touch.down(id, key.centerX, key.centerY, t)
    fun up(id: Long, key: PlanKey, t: Long) = touch.up(id, key.centerX, key.centerY, t)

    down(1, key("a"), 0); expect(); up(1, key("a"), 50); expect("a")
    // The next key lands before the last one lifts.
    down(1, key("t"), 0); down(2, key("h"), 40); expect("t"); up(1, key("t"), 60); expect(); up(2, key("h"), 90); expect("h")
    // Hold for accents: straight up is the hint, then sideways through the rest.
    val e = key("e")
    down(1, e, 0); check(touch.deadline() == 300L); touch.tick(300); check(touch.popup!!.options.first() == "3")
    up(1, e, 400); expect("choose 3"); check(touch.popup == null)
    down(1, e, 0); touch.tick(300); val cell = touch.popup!!.cell
    touch.move(1, e.centerX + cell, e.centerY, 350); touch.up(1, e.centerX + cell, e.centerY, 400); expect("choose ${e.options[1]}")
    down(1, e, 0); touch.tick(300); touch.move(1, e.centerX, e.centerY + 200, 350); touch.up(1, e.centerX, e.centerY + 200, 400); expect()
    // Flick down for the hint; a glide needs the finger to leave for other letters.
    down(1, e, 0); touch.move(1, e.centerX + 4, e.centerY + 60, 60); touch.up(1, e.centerX + 5, e.centerY + 80, 90); expect("choose 3")
    val h = key("h"); val i = key("i")
    down(1, h, 0); (1..10).forEach { n -> touch.move(1, h.centerX + (i.centerX - h.centerX) * n / 10, h.centerY + (i.centerY - h.centerY) * n / 10, n * 20L) }
    check(touch.trail()!!.second == 11); up(1, i, 210); expect("glide")
    out.glides = false
    down(1, h, 0); touch.move(1, i.centerX, i.centerY, 200); check(touch.previews.single() === i); up(1, i, 300); expect("i!")
    out.glides = true
    // Space: a tap, a caret swipe, and a hold that steers both ways.
    val space = role(KeyRole.Space)
    down(1, space, 0); up(1, space, 60); expect("space")
    down(1, space, 0); touch.move(1, space.centerX + 40, space.centerY, 50); touch.move(1, space.centerX + 81, space.centerY, 80)
    check(touch.steering); touch.up(1, space.centerX + 81, space.centerY, 100); expect("caret 2 0")
    down(1, space, 0); touch.tick(300); touch.move(1, space.centerX, space.centerY - 56, 350); touch.up(1, space.centerX, space.centerY - 56, 400); expect("caret 0 -1")
    // Backspace: at once, then again and again, then words; a swipe marks words and can go back.
    val back = role(KeyRole.Backspace)
    down(1, back, 0); expect("erase"); touch.tick(380); touch.tick(425); touch.tick(470); expect("erase", "erase"); up(1, back, 480); expect()
    down(1, back, 0); touch.move(1, back.centerX - back.width * 0.5f, back.centerY, 50); expect("erase", "mark 1")
    touch.move(1, back.centerX - back.width * 1.1f, back.centerY, 90); expect("mark 1"); touch.up(1, back.centerX - back.width * 1.1f, back.centerY, 120); expect("erase 2")
    down(1, back, 0); touch.move(1, back.centerX - back.width * 0.5f, back.centerY, 50); up(1, back, 90); expect("erase", "mark 1", "mark -1")
    // Shift: tapped, held for another finger, slid off.
    val shift = role(KeyRole.Shift)
    down(1, shift, 0); up(1, shift, 60); expect("shift", "unshift false")
    down(1, shift, 0); down(2, key("a"), 50); up(2, key("a"), 90); up(1, shift, 120); expect("shift", "a", "unshift true")
    down(1, shift, 0); touch.move(1, h.centerX, h.centerY, 90); up(1, h, 100); expect("shift", "h!", "unshift true")
    // A page key: tapped it stays, slid off it types one key and returns.
    down(1, key("?123"), 0); up(1, key("ABC"), 60); expect("Symbols"); check(touch.plan!!.spec.page == KeyPage.Symbols)
    down(1, key("ABC"), 0); up(1, key("?123"), 60); expect("Letters")
    down(1, key("?123"), 0); val seven = key("7"); touch.move(1, seven.centerX, seven.centerY, 80); up(1, seven, 120); expect("Symbols", "7!", "Letters")
    down(1, key("?123"), 0); down(2, key("5"), 40); up(2, key("5"), 70); up(1, key("ABC"), 90); expect("Symbols", "5", "Letters")
    // Real keys go down and up with the finger; arrows leave time for a flick.
    down(1, key("Tab"), 0); expect("+15"); up(1, key("Tab"), 500); expect("-15")
    val left = key("←")
    down(1, left, 0); expect(); up(1, left, 60); expect("tap 105")
    down(1, left, 0); touch.tick(130); expect("+105"); up(1, left, 900); expect("-105")
    down(1, left, 0); touch.move(1, left.centerX, left.centerY + 50, 50); touch.up(1, left.centerX, left.centerY + 50, 60); expect("tap 102")
    // Without a text field letters are real keys too, several at once.
    out.raw = true
    down(1, key("w"), 0); down(2, key("a"), 50); expect("+17", "+30"); up(1, key("w"), 800); expect("-17"); touch.cancel(); expect("-30")
    out.raw = false
    down(1, key("a"), 0); touch.cancel(); expect(); check(!touch.busy)

    // Every layout fills its rows, in every form, and leaves no key without a place.
    for (layout in KeyboardLayouts.all) for (wide in listOf(false, true)) for (numbers in listOf(false, true)) for (split in listOf(0f, 300f)) for (page in KeyPage.entries) {
        val plan = KeyboardPlans.build(PlanSpec(page, layout.id, if (wide) 1600f else 1000f, 100f, 10f, wide, if (wide) split else 0f, numbers, languages = true))
        for (key in plan.keys) {
            check(key.width > 20 && key.height > 20) { "${layout.id} $page wide=$wide: ${key.label} is ${key.width}x${key.height}" }
            check(key.x >= -0.5f && key.x + key.width <= plan.spec.width + 0.5f && key.y + key.height <= plan.height + 0.5f) { "${layout.id} $page ${key.label} lies outside" }
            check(key.role !in listOf(KeyRole.Raw, KeyRole.Modifier) || key.code in 1..127) { key.label }
        }
        for (a in plan.keys) for (b in plan.keys) if (a !== b)
            check(a.x + a.width <= b.x + 0.5f || b.x + b.width <= a.x + 0.5f || a.y + a.height <= b.y + 0.5f || b.y + b.height <= a.y + 0.5f) { "${layout.id} $page wide=$wide split=$split: ${a.label} covers ${b.label}" }
        check(plan.at(-50f, -50f) != null)
        if (page == KeyPage.Letters) for (needed in listOf(",", ".")) check(plan.keys.any { it.label == needed }) { "${layout.id} wide=$wide has no $needed" }
    }
    val shell = KeyboardPlans.build(PlanSpec(KeyPage.Letters, "en", 1000f, 100f, 10f, wide = false, field = 's'))
    check(shell.keys.any { it.label == "-" } && shell.keys.any { it.label == "/" } && shell.keys.none { it.role == KeyRole.Emoji })
    check(ShortcutNames.of(46, inTerminal = false, shift = false) == "Copy" && ShortcutNames.of(46, inTerminal = true, shift = true) == "Copy")
    println("Keyboard: taps, rollover, accents, flicks, glides, caret, erasing, shift, pages, real keys and every layout passed")
}
