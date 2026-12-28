package app.polarbear.keyboard

/** One letter key. [code] is the evdev key it stands for, [alternates] what a long press offers, likeliest first. */
internal class LetterKey(val base: Char, val code: Int, val alternates: String)

/** The letter page of one language: three rows, without shift, backspace and the bottom row. */
internal class KeyboardLayout(
    val id: String,
    /** In its own language. */
    val name: String,
    /** Short label for the space bar. */
    val tag: String,
    val rows: List<List<LetterKey>>,
    val latin: Boolean,
    /** The word list's name in AOSP, or null when there is none in this script. */
    val dictionary: String?,
)

internal object KeyboardLayouts {
    private const val MAX_ALTERNATES = 9
    private const val QWERTY = "qwertyuiop asdfghjkl zxcvbnm"
    private const val QWERTZ = "qwertzuiop asdfghjkl yxcvbnm"

    // A Latin letter sends the key that has it on a US board, wherever the layout shows it:
    // shortcuts like Ctrl+Z go by the letter.
    private val usCodes = codes("qwertyuiop", 16) + codes("asdfghjkl", 30) + codes("zxcvbnm", 44)

    // Accents of other languages, offered after a layout's own.
    private val commonAccents = accents(
        "aáàâäãåāæą cçćč dďđð eéèêëēęėě gğģ iíìîïīįı kķ lłľļ nñńňņ oóòôöõøōœő rřŕ sßśšşș tťțþ uúùûüūůűų yýÿ zžźż"
    )

    val all: List<KeyboardLayout> = listOf(
        latin("en", "English (US)", "EN", QWERTY, "en_US"),
        latin("en-GB", "English (UK)", "EN GB", QWERTY, "en_GB"),
        latin("en-dvorak", "English (Dvorak)", "EN", "pyfgcrl aoeuidhtns qjkxbmwvz", "en_US"),
        latin("en-colemak", "English (Colemak)", "EN", "qwfpgjluy arstdhneio zxcvbkm", "en_US"),
        latin("en-workman", "English (Workman)", "EN", "qdrwbjfup ashtgyneoi zxmcvkl", "en_US"),
        latin("cs", "Čeština", "CS", QWERTZ, "cs", "aá cč dď eěé ií nň oó rř sš tť uůú yý zž"),
        latin("da", "Dansk", "DA", "qwertyuiopå asdfghjklæø zxcvbnm", "da", "eé", "å26 æ39 ø40"),
        latin("de", "Deutsch", "DE", "qwertzuiopü asdfghjklöä yxcvbnm", "de", "sß eé", "ü26 ö39 ä40"),
        latin("es", "Español", "ES", "qwertyuiop asdfghjklñ zxcvbnm", "es", "aá eé ií oó uúü", "ñ39"),
        latin("fr", "Français", "FR", "azertyuiop qsdfghjklm wxcvbn", "fr", "aàâæ cç eéèêë iîï oôœ uùûü yÿ"),
        // Canada types French on QWERTY.
        latin("fr-CA", "Français (Canada)", "FR", QWERTY, "fr", "aàâæ cç eéèêë iîï oôœ uùûü yÿ"),
        latin("hr", "Hrvatski", "HR", QWERTZ, "hr", "cčć dđ sš zž"),
        latin("it", "Italiano", "IT", QWERTY, "it", "aà eèé iìî oòó uù"),
        latin("lv", "Latviešu", "LV", QWERTY, "lv", "aā cč eē gģ iī kķ lļ nņ sš uū zž"),
        latin("lt", "Lietuvių", "LT", QWERTY, "lt", "aą cč eėę iį sš uųū zž"),
        latin("nl", "Nederlands", "NL", QWERTY, "nl", "aáä eéëè iïí oóö uüú"),
        latin("nb", "Norsk", "NO", "qwertyuiopå asdfghjkløæ zxcvbnm", "nb", "eéè oòóô", "å26 ø39 æ40"),
        latin("pl", "Polski", "PL", QWERTY, "pl", "aą cć eę lł nń oó sś zżź"),
        latin("pt-BR", "Português (Brasil)", "PT", QWERTY, "pt_BR", "aãáàâ cç eéê ií oõóô uúü"),
        latin("pt-PT", "Português (Portugal)", "PT PT", QWERTY, "pt_PT", "aãáàâ cç eéê ií oõóô uú"),
        latin("ro", "Română", "RO", QWERTY, "ro", "aăâ iî sș tț"),
        latin("sl", "Slovenščina", "SL", QWERTZ, "sl", "cčć dđ sš zž"),
        latin("fi", "Suomi", "FI", "qwertyuiopå asdfghjklöä zxcvbnm", "fi", "sš zž", "å26 ö39 ä40"),
        latin("sv", "Svenska", "SV", "qwertyuiopå asdfghjklöä zxcvbnm", "sv", "eé", "å26 ö39 ä40"),
        // The dotless ı has the US board's I, as on a Turkish PC keyboard; the dotted i sits by ş.
        latin(
            "tr", "Türkçe", "TR", "qwertyuıopğü asdfghjklşi zxcvbnmöç", "tr", "aâ iî uû",
            "ı23 ğ26 ü27 ş39 i40 ö51 ç52"
        ),
        // The word list for Serbian is Cyrillic only.
        latin("sr-Latn", "Srpski (latinica)", "SR", QWERTZ, null, "cčć dđ sš zž"),
        other(
            "el", "Ελληνικά", "ΕΛ", "ςερτυθιοπ ασδφγηξκλ ζχψωβνμ", "el",
            codes("ςερτυθιοπ", 17) + codes("ασδφγηξκλ", 30) + codes("ζχψωβνμ", 44),
            "αά εέ ηή ιίϊΐ οό υύϋΰ ωώ σς"
        ),
        other(
            "ru", "Русский", "РУ", "йцукенгшщзх фывапролджэ ячсмитьбю", "ru",
            codes("йцукенгшщзх", 16) + codes("фывапролджэ", 30) + codes("ячсмитьбю", 44),
            "её ьъ хъ"
        ),
        other(
            "sr", "Српски", "СР", "љњертзуиопш асдфгхјклчћ ѕџцвбнмђж", "sr",
            codes("љњертзуиопш", 16) + codes("асдфгхјклчћ", 30) + codes("ѕџцвбнм", 44) +
                mapOf('ђ' to 27, 'ж' to 43),
            "еѐ иѝ"
        ),
        other(
            "he", "עברית", "עב", "קראטוןםפ שדגכעיחלךף זסבהנמצתץ", "iw",
            codes("קראטוןםפ", 18) + codes("שדגכעיחלךף", 30) + codes("זסבהנמצתץ", 44), ""
        ),
    )

    private val ids = all.associateBy { it.id }

    // Codes that name a layout above by another name: Java's old ones, and the two written Norwegians.
    private val aliases = mapOf("iw" to "he", "no" to "nb", "nn" to "nb")

    // English outside these follows British spelling.
    private val americanEnglish = setOf("", "US", "PH", "PR", "GU", "VI", "AS", "MP", "UM")

    fun byId(id: String): KeyboardLayout? = ids[id]

    /** The layout for a BCP 47 tag, by language, script and region; English when there is none. */
    fun forLanguage(tag: String): KeyboardLayout {
        val parts = tag.split('-', '_')
        val language = parts[0].lowercase().let { aliases[it] ?: it }
        val script = parts.drop(1).firstOrNull { it.length == 4 && it[0].isLetter() }.orEmpty()
        val region = parts.drop(1).firstOrNull { it.length == 2 }.orEmpty().uppercase()
        val id = when (language) {
            "en" -> if (region in americanEnglish) "en" else "en-GB"
            "pt" -> if (region.isEmpty() || region == "BR") "pt-BR" else "pt-PT"
            "fr" -> if (region == "CA") "fr-CA" else "fr"
            "sr" -> if (script.equals("Latn", ignoreCase = true)) "sr-Latn" else "sr"
            else -> language
        }
        return ids[id] ?: ids.getValue("en")
    }

    /** [places] gives letters a US board lacks their key on the country's PC keyboard, as "ü26". */
    private fun latin(
        id: String, name: String, tag: String, rows: String, dictionary: String?,
        own: String = "", places: String = "",
    ): KeyboardLayout {
        val codes = usCodes + words(places).associate { it[0] to it.drop(1).toInt() }
        return KeyboardLayout(id, name, tag, rows(rows, codes, accents(own), commonAccents), true, dictionary)
    }

    private fun other(
        id: String, name: String, tag: String, rows: String, dictionary: String?,
        codes: Map<Char, Int>, own: String,
    ) = KeyboardLayout(id, name, tag, rows(rows, codes, accents(own), emptyMap()), false, dictionary)

    private fun rows(
        rows: String, codes: Map<Char, Int>, own: Map<Char, String>, common: Map<Char, String>,
    ) = words(rows).map { row ->
        row.map { letter ->
            // A letter with a key of its own needs no long press.
            val alternates = (own[letter].orEmpty() + common[letter].orEmpty())
                .filter { it !in rows }.toList().distinct().take(MAX_ALTERNATES).joinToString("")
            LetterKey(letter, codes.getValue(letter), alternates)
        }
    }

    /** Neighbouring keys have consecutive evdev codes. */
    private fun codes(letters: String, first: Int) = letters.withIndex().associate { (i, c) -> c to first + i }

    /** "aáà cç" -> a: áà, c: ç */
    private fun accents(text: String) = words(text).associate { it[0] to it.drop(1) }

    private fun words(text: String) = text.split(' ').filter { it.isNotEmpty() }
}
