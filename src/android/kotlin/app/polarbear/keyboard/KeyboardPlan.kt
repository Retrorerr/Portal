package app.polarbear.keyboard

/** What a key does. */
internal enum class KeyRole {
    /** A letter of the language: tapped, held for its accents, or glided over. */
    Letter,
    /** Any other text. */
    Text,
    /** A key of the desktop, by its evdev code. */
    Raw,
    /** Ctrl, Alt, Super or AltGr. */
    Modifier,
    Shift, Backspace, Enter, Space,
    /** Another set of keys; sliding off it types one key there. */
    Page,
    Emoji, Language,
}

internal enum class KeyPage { Letters, Symbols, Numbers, Desktop }

/** Drawn in place of a label. */
internal enum class KeyMark { Shift, Backspace, Enter, Emoji, Globe, Left, Right, Up, Down, Tab }

internal class PlanKey(
    val role: KeyRole,
    val label: String,
    /** What Shift makes of it. */
    val shifted: String = label,
    val code: Int = 0,
    /** Typed by a short flick down, and offered first when held. */
    val hint: String = "",
    /** The desktop key a flick down presses, named by [hint]. */
    val hintCode: Int = 0,
    val alternates: List<String> = emptyList(),
    val mark: KeyMark? = null,
    val page: KeyPage? = null,
    /** For screen readers; the label where it reads well. */
    val spoken: String = label,
    val weight: Float = 1f,
) {
    var x = 0f; private set
    var y = 0f; private set
    var width = 0f; private set
    var height = 0f; private set
    val centerX get() = x + width / 2
    val centerY get() = y + height / 2

    fun place(x: Float, y: Float, width: Float, height: Float) {
        this.x = x; this.y = y; this.width = width; this.height = height
    }

    /** Squared distance from a point to the key's edge; 0 inside. */
    fun distance(px: Float, py: Float): Float {
        val dx = maxOf(x - px, 0f, px - (x + width))
        val dy = maxOf(y - py, 0f, py - (y + height))
        return dx * dx + dy * dy
    }

    /** What holding it offers. */
    val options: List<String> get() = if (hint.isEmpty() || hintCode != 0) alternates else listOf(hint) + (alternates - hint)
}

/** Everything the key plane depends on. Sizes are in pixels. */
internal data class PlanSpec(
    val page: KeyPage,
    val layout: String,
    val width: Float,
    val rowHeight: Float,
    val gap: Float,
    /** Room for a laptop's keyboard: Tab, punctuation and modifiers around the letters. */
    val wide: Boolean,
    /** Free space between the halves; 0 keeps them together. */
    val split: Float = 0f,
    val numberRow: Boolean = false,
    /** Esc, Tab, Ctrl, Alt, Super and arrows above the letters. */
    val desktopRow: Boolean = true,
    /** A key to change the language. */
    val languages: Boolean = false,
    val hints: Boolean = true,
    /** The field with the caret, as [TypingFace.field] names it. */
    val field: Char = 't',
)

internal class KeyboardPlan(val spec: PlanSpec, val keys: List<PlanKey>, val height: Float) {
    val space: PlanKey? = keys.firstOrNull { it.role == KeyRole.Space }
    val letters: List<PlanKey> = keys.filter { it.role == KeyRole.Letter }

    /** The key a finger means: the nearest, so the gaps between them never swallow a touch. */
    fun at(x: Float, y: Float): PlanKey? = keys.minByOrNull { it.distance(x, y) }
}

internal object KeyboardPlans {
    /** Rows of the desktop's keys and of numbers are a little lower than the letters'. */
    private const val LOW_ROW = 0.78f

    private const val EXTRA_PUNCTUATION = ".,?!:;'\"-_/@#&()"
    private val moreOf = mapOf(
        '1' to "¹½⅓¼", '2' to "²⅔", '3' to "³¾", '4' to "⁴", '0' to "⁰∅", '5' to "⅝", '7' to "⅞",
        '$' to "€£¥¢₹₽₿", '-' to "–—·", '+' to "±", '*' to "×★†", '/' to "÷", '=' to "≠≈∞", '%' to "‰",
        '(' to "<{[", ')' to ">}]", '"' to "“”„«»", '\'' to "‘’‚‹›", '.' to "…•", '!' to "¡", '?' to "¿‽",
        '&' to "§¶", '#' to "№", '<' to "≤«‹", '>' to "≥»›", '~' to "≈", '^' to "↑", '|' to "¦", '_' to "‗",
        '`' to "´", '@' to "©®™", '[' to "", ']' to "", '{' to "", '}' to "", '\\' to "", ':' to "", ';' to "",
    )
    private const val SECOND_ROW = "@#$&_-+()/|"
    private const val THIRD_ROW = "*\"':;!?~=\\"
    private val desktopKeys = listOf(
        raw("Esc", 1, spoken = "Escape"),
        PlanKey(KeyRole.Raw, "Tab", code = 15, spoken = "Tab"),
        modifier("Ctrl", 29, "Control"),
        modifier("Alt", 56, "Alt"),
        modifier("Super", 125, "Super"),
        PlanKey(KeyRole.Page, "Fn", page = KeyPage.Desktop, spoken = "Function keys"),
    )
    private val arrows = listOf(
        PlanKey(KeyRole.Raw, "←", code = 105, hint = "Home", hintCode = 102, mark = KeyMark.Left, spoken = "Left arrow"),
        PlanKey(KeyRole.Raw, "↓", code = 108, hint = "PgDn", hintCode = 109, mark = KeyMark.Down, spoken = "Down arrow"),
        PlanKey(KeyRole.Raw, "↑", code = 103, hint = "PgUp", hintCode = 104, mark = KeyMark.Up, spoken = "Up arrow"),
        PlanKey(KeyRole.Raw, "→", code = 106, hint = "End", hintCode = 107, mark = KeyMark.Right, spoken = "Right arrow"),
    )

    private fun raw(label: String, code: Int, weight: Float = 1f, spoken: String = label) =
        PlanKey(KeyRole.Raw, label, code = code, weight = weight, spoken = spoken)

    private fun modifier(label: String, code: Int, spoken: String, weight: Float = 1f) =
        PlanKey(KeyRole.Modifier, label, code = code, weight = weight, spoken = spoken)

    private fun shift(weight: Float) =
        PlanKey(KeyRole.Shift, "⇧", code = 42, mark = KeyMark.Shift, weight = weight, spoken = "Shift")

    private fun backspace(weight: Float) =
        PlanKey(KeyRole.Backspace, "⌫", code = 14, mark = KeyMark.Backspace, weight = weight, spoken = "Backspace")

    private fun enter(weight: Float) =
        PlanKey(KeyRole.Enter, "⏎", code = 28, mark = KeyMark.Enter, weight = weight, spoken = "Enter")

    private fun space(weight: Float) = PlanKey(KeyRole.Space, " ", code = 57, weight = weight, spoken = "Space")

    private fun page(label: String, page: KeyPage, weight: Float, spoken: String) =
        PlanKey(KeyRole.Page, label, page = page, weight = weight, spoken = spoken)

    private fun text(ch: Char, shifted: Char = ch, weight: Float = 1f, hint: String = "") = PlanKey(
        KeyRole.Text, ch.toString(), shifted.toString(), code = UsKeys.find(ch)?.code ?: 0, weight = weight,
        hint = hint, alternates = moreOf[ch].orEmpty().map { it.toString() },
    )

    private fun emoji(weight: Float) =
        PlanKey(KeyRole.Emoji, "☺", mark = KeyMark.Emoji, weight = weight, spoken = "Emoji")

    private fun globe(weight: Float) =
        PlanKey(KeyRole.Language, "", mark = KeyMark.Globe, weight = weight, spoken = "Next language")

    private class Row(val keys: List<PlanKey>, val height: Float = 1f, val units: Float = 0f, val middle: Int = -1)

    fun build(spec: PlanSpec): KeyboardPlan {
        val rows = when (spec.page) {
            KeyPage.Letters -> if (spec.wide) wideLetters(spec) else letters(spec)
            KeyPage.Symbols -> symbols(spec)
            KeyPage.Numbers -> numbers(spec)
            KeyPage.Desktop -> desktop()
        }
        // Each page is as tall as the letters, so changing it moves nothing.
        val letters = if (spec.page == KeyPage.Letters) rows else {
            if (spec.wide) wideLetters(spec) else letters(spec)
        }
        fun tall(all: List<Row>) = all.sumOf { it.height.toDouble() }.toFloat() * spec.rowHeight + spec.gap * (all.size - 1)
        val height = tall(letters)
        val unit = (height - spec.gap * (rows.size - 1)) / rows.sumOf { it.height.toDouble() }.toFloat()
        var y = 0f
        for (row in rows) {
            val rowHeight = unit * row.height
            layRow(row, spec, y, rowHeight)
            y += rowHeight + spec.gap
        }
        return KeyboardPlan(spec, rows.flatMap { it.keys }, height)
    }

    private fun layRow(row: Row, spec: PlanSpec, y: Float, height: Float) {
        fun lay(keys: List<PlanKey>, from: Float, width: Float, units: Float) {
            val total = keys.sumOf { it.weight.toDouble() }.toFloat()
            // A row with fewer keys than its neighbours keeps their size and stands centred.
            val all = maxOf(units, total)
            val unit = (width + spec.gap) / all
            var x = from + unit * (all - total) / 2
            for (key in keys) {
                key.place(x, y, unit * key.weight - spec.gap, height)
                x += unit * key.weight
            }
        }
        val middle = row.middle
        if (spec.split <= 0f || middle <= 0) {
            lay(row.keys, 0f, spec.width, row.units)
            return
        }
        val half = (spec.width - spec.split) / 2
        lay(row.keys.take(middle), 0f, half, 0f)
        lay(row.keys.drop(middle), half + spec.split, half, 0f)
    }

    // --- Pages -------------------------------------------------------------

    private fun letterKeys(spec: PlanSpec): List<List<PlanKey>> {
        val layout = KeyboardLayouts.byId(spec.layout) ?: KeyboardLayouts.forLanguage("en")
        return layout.rows.mapIndexed { r, row ->
            row.mapIndexed { i, letter ->
                val hint = when {
                    !spec.hints -> null
                    r == 0 -> if (spec.numberRow) null else "1234567890".getOrNull(i)
                    // The laptop's rows have these keys of their own.
                    spec.wide -> null
                    r == 1 -> SECOND_ROW.getOrNull(i)
                    else -> THIRD_ROW.getOrNull(i)
                }
                val base = letter.base.toString()
                PlanKey(
                    KeyRole.Letter, base, upper(letter.base, layout.id), code = letter.code,
                    hint = hint?.toString().orEmpty(), alternates = letter.alternates.map { it.toString() },
                )
            }
        }
    }

    private fun letters(spec: PlanSpec): List<Row> {
        val (first, second, third) = letterKeys(spec)
        val units = maxOf(first.size.toFloat(), second.size.toFloat(), third.size + 2.4f)
        val side = (units - third.size) / 2
        return buildList {
            if (spec.desktopRow) add(Row(desktopKeys.map { it.fresh() } + arrows.map { it.fresh() }, LOW_ROW))
            if (spec.numberRow) add(numberRow())
            add(Row(first, units = units))
            add(Row(second, units = units))
            add(Row(listOf(shift(side)) + third + backspace(side)))
            add(bottom(spec, page("?123", KeyPage.Symbols, 1.4f, "Symbols"), units))
        }
    }

    private fun numberRow() = Row("1234567890".map { text(it, "!@#$%^&*()"["1234567890".indexOf(it)]) }, LOW_ROW)

    private fun bottom(spec: PlanSpec, first: PlanKey, units: Float): Row {
        val address = when (spec.field) { 'u', 's' -> "/"; 'e' -> "@"; else -> "," }
        val before = PlanKey(
            KeyRole.Text, address, code = UsKeys.find(address[0])?.code ?: 0,
            alternates = when {
                address == "," -> listOf(";", ":", "'", "\"", "-")
                spec.field == 's' -> listOf("|", ">", "<", "&", ";", "*", ",")
                else -> listOf(",", "-", "_", ":")
            },
        )
        val stop = PlanKey(
            KeyRole.Text, ".", code = 52,
            alternates = if (spec.field == 'u' || spec.field == 'e') listOf(".com", ".org", ".net", ".io", "…")
            else EXTRA_PUNCTUATION.drop(1).map { it.toString() }.take(10) + "…",
        )
        val sides = 1.4f + 1f + (if (spec.languages) 1f else 0f) + 1f + 1f + 1.4f
        return Row(listOfNotNull(
            first,
            // Every other command has a dash, and hardly any an emoji.
            if (spec.field == 's') PlanKey(KeyRole.Text, "-", code = 12, alternates = listOf("_", "~", "$", "\"", "'", "=")) else emoji(1f),
            if (spec.languages) globe(1f) else null, before,
            space((units.coerceAtLeast(10f) - sides).coerceAtLeast(2.4f)), stop, enter(1.4f),
        ))
    }

    /** As on a laptop, with Esc where Caps Lock would be: a second tap on Shift locks capitals. */
    private fun wideLetters(spec: PlanSpec): List<Row> {
        val (first, second, third) = letterKeys(spec)
        // Every row keeps its letters, and the last one its comma and full stop.
        val units = maxOf(if (spec.numberRow) 14.5f else 13f, first.size + 3f, second.size + 3.5f, third.size + 6f)
        fun fill(letters: List<PlanKey>, sides: Float, vararg more: PlanKey) =
            letters + more.take((units - sides - letters.size).toInt().coerceAtLeast(0))
        return buildList {
            if (spec.numberRow) add(Row(
                listOf(text('`', '~')) + "1234567890".mapIndexed { i, ch -> text(ch, "!@#$%^&*()"[i]) } +
                    text('-', '_') + text('=', '+') + backspace(1.5f),
                LOW_ROW + 0.08f, middle = 6,
            ))
            val top = if (spec.numberRow) {
                fill(first, 1.5f, text('[', '{'), text(']', '}'), text('\\', '|', 1f))
            } else fill(first, 3f)
            add(Row(
                listOf(PlanKey(KeyRole.Raw, "Tab", code = 15, weight = 1.5f)) + top.sized(units - 1.5f - if (spec.numberRow) 0f else 1.5f) +
                    if (spec.numberRow) emptyList() else listOf(backspace(1.5f)),
                middle = 1 + (first.size + 1) / 2,
            ))
            val home = fill(second, 3.5f, text(';', ':'), text('\'', '"'))
            add(Row(
                listOf(raw("Esc", 1, 1.75f, "Escape")) + home + enter(units - 1.75f - home.size),
                middle = 1 + (second.size + 1) / 2,
            ))
            val low = fill(third, 4f, text(',', '<'), text('.', '>'), text('/', '?'))
            val rest = units - low.size - 1f
            add(Row(
                listOf(shift(rest * 0.6f)) + low + arrows[2].fresh() + PlanKey(
                    KeyRole.Page, "Fn", page = KeyPage.Desktop, weight = rest * 0.4f, spoken = "Function keys",
                ),
                middle = 1 + (third.size + 1) / 2,
            ))
            val before = listOf(
                modifier("Ctrl", 29, "Control", 1.25f), modifier("Super", 125, "Super"), modifier("Alt", 56, "Alt", 1.25f),
                page("?123", KeyPage.Symbols, 1.25f, "Symbols"),
            )
            val after = listOfNotNull(if (spec.languages) globe(1f) else null) + listOf(arrows[0], arrows[1], arrows[3]).map { it.fresh() }
            // Two halves have a space bar under each thumb.
            add(
                if (spec.split > 0f) Row(before + space(2f) + space(2f) + emoji(1f) + after, middle = before.size + 1)
                else Row(before + emoji(1f) + space(units - 5.75f - after.size) + after)
            )
        }
    }

    /** The same keys at a new size, so a row fills its width. */
    private fun List<PlanKey>.sized(units: Float): List<PlanKey> = if (isEmpty()) this else {
        val last = last()
        val rest = units - (size - 1)
        if (last.role == KeyRole.Letter || rest <= 0f) map { it.fresh(units / size) } else dropLast(1) + last.fresh(rest)
    }

    private fun symbols(spec: PlanSpec): List<Row> {
        fun row(text: String) = text.map { text(it) }
        val back = page("ABC", KeyPage.Letters, 1.4f, "Letters")
        return buildList {
            if (spec.desktopRow && !spec.wide) add(Row(desktopKeys.map { it.fresh() } + arrows.map { it.fresh() }, LOW_ROW))
            add(Row(row("1234567890"), middle = 5))
            add(Row(row("@#$%&*-+()"), middle = 5))
            add(Row(row("~`|\\/={}[]"), middle = 5))
            add(Row(listOf(page("789", KeyPage.Numbers, 1.5f, "Number pad")) + row("_^\"':;!") + backspace(1.5f), middle = 5))
            add(Row(listOf(
                back, text(','), text('<'), space(3.2f), text('>'), text('.'), text('?'), enter(1.4f),
            )))
        }
    }

    /** Laid out as a desktop's number pad, or as a phone's in a field for one. */
    private fun numbers(spec: PlanSpec): List<Row> {
        val phone = spec.field == 'h' || spec.field == 'n'
        fun digit(ch: Char) = PlanKey(
            KeyRole.Text, ch.toString(), code = numpadCodes.getValue(ch), weight = 1.6f,
        )
        val rows = if (phone) listOf("123", "456", "789") else listOf("789", "456", "123")
        val left = listOf(text('+'), text('-'), text('*'))
        val more = listOf(text('('), text(')'), text('%'))
        val right = listOf(backspace(1.2f), PlanKey(KeyRole.Raw, "Tab", code = 15, weight = 1.2f), text(':', weight = 1.2f))
        return rows.mapIndexed { i, digits ->
            Row(listOf(left[i], more[i]) + digits.map(::digit) + right[i], middle = 3)
        } + Row(listOf(
            page("ABC", KeyPage.Letters, 1.2f, "Letters"), text('/', weight = 0.8f), text(','), digit('0'), text('.'),
            space(1.2f), enter(1.2f),
        ), middle = 4)
    }

    private val numpadCodes = mapOf(
        '7' to 71, '8' to 72, '9' to 73, '4' to 75, '5' to 76, '6' to 77, '1' to 79, '2' to 80, '3' to 81, '0' to 82,
    )

    private fun desktop(): List<Row> {
        val functions = (1..12).map { raw("F$it", if (it <= 10) 58 + it else 76 + it) }
        return listOf(
            Row(desktopKeys.dropLast(1).map { it.fresh() } + arrows.map { it.fresh() }, LOW_ROW, middle = 5),
            Row(functions.take(6), middle = 3),
            Row(functions.drop(6), middle = 3),
            Row(listOf(
                raw("PrtSc", 99, spoken = "Print screen"), raw("Pause", 119), raw("Ins", 110, spoken = "Insert"),
                raw("Home", 102), raw("PgUp", 104, spoken = "Page up"), modifier("AltGr", 100, "Alt graph"),
            ), middle = 3),
            Row(listOf(
                page("ABC", KeyPage.Letters, 1f, "Letters"), raw("Menu", 127), raw("Del", 111, spoken = "Delete"),
                raw("End", 107), raw("PgDn", 109, spoken = "Page down"), raw("Caps", 58, spoken = "Caps lock"),
            ), middle = 3),
        )
    }

    private fun PlanKey.fresh(weight: Float = this.weight) = PlanKey(
        role, label, shifted, code, hint, hintCode, alternates, mark, page, spoken, weight,
    )

    /** Turkish has two of each i. */
    private fun upper(ch: Char, layout: String): String = when {
        layout == "tr" && ch == 'i' -> "İ"
        layout == "tr" && ch == 'ı' -> "I"
        ch == 'ς' -> "Σ"
        ch == 'ß' -> "ẞ"
        else -> ch.uppercase()
    }
}

/** Where a character sits on a US board, for the desktop's own keys. */
internal object UsKeys {
    class Place(val code: Int, val shift: Boolean)

    private val places = buildMap {
        fun row(plain: String, shifted: String, first: Int) = plain.indices.forEach {
            put(plain[it], Place(first + it, false)); put(shifted[it], Place(first + it, true))
        }
        row("1234567890-=", "!@#$%^&*()_+", 2)
        row("qwertyuiop[]", "QWERTYUIOP{}", 16)
        row("asdfghjkl;'`", "ASDFGHJKL:\"~", 30)
        row("\\zxcvbnm,./", "|ZXCVBNM<>?", 43)
        put(' ', Place(57, false))
    }

    fun find(ch: Char): Place? = places[ch]
}

/** What Ctrl does with a letter, so a held Ctrl shows its shortcuts on the keys. */
internal object ShortcutNames {
    private val everywhere = mapOf(
        30 to "All", 46 to "Copy", 47 to "Paste", 45 to "Cut", 44 to "Undo", 21 to "Redo", 31 to "Save", 33 to "Find",
        49 to "New", 24 to "Open", 25 to "Print", 17 to "Close", 20 to "Tab", 16 to "Quit", 48 to "Bold", 23 to "Italic",
        22 to "Under", 19 to "Reload", 38 to "Go to",
    )
    private val terminal = mapOf(
        46 to "Stop", 32 to "End", 38 to "Clear", 19 to "Search", 30 to "Start", 18 to "End", 22 to "Cut line",
        17 to "Cut word", 37 to "Cut rest", 44 to "Pause", 21 to "Paste",
    )
    private val terminalShifted = mapOf(46 to "Copy", 47 to "Paste", 20 to "Tab", 49 to "New", 17 to "Close", 33 to "Find")
    private val shifted = mapOf(44 to "Redo", 20 to "Reopen", 47 to "Plain", 31 to "Save as", 49 to "Private")

    fun of(code: Int, inTerminal: Boolean, shift: Boolean): String? = when {
        inTerminal && shift -> terminalShifted[code]
        inTerminal -> terminal[code]
        shift -> shifted[code]
        else -> everywhere[code]
    }
}
