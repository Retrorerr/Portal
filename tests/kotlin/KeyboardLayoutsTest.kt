package app.polarbear.keyboard

fun main() {
    check(KeyboardLayouts.all.map { it.id }.toSet().size == KeyboardLayouts.all.size)
    for (layout in KeyboardLayouts.all) {
        val keys = layout.rows.flatten()
        val at = layout.id
        check(layout.rows.size == 3) { at }
        // Turkish phones really have twelve keys in the first row.
        val widest = if (at == "tr") 12 else 11
        check(layout.rows.all { it.size in 1..widest }) { at }
        check(keys.map { it.base }.toSet().size == keys.size) { "$at has a letter twice" }
        check(keys.map { it.code }.toSet().size == keys.size) { "$at has a code twice" }
        check(keys.all { it.code in 1..127 }) { at }
        check(keys.all { it.base.isLetter() && it.base.isLowerCase() || !layout.latin }) { at }
        for (key in keys) {
            val offered = key.alternates
            check(offered.length <= 9 && offered.toSet().size == offered.length) { "$at ${key.base}: $offered" }
            check(offered.all { it.isLetter() } && key.base !in offered) { "$at ${key.base}: $offered" }
        }
        if (layout.latin) check(('a'..'z').all { letter -> keys.any { it.base == letter } }) { at }
        check(layout.name.isNotEmpty() && layout.tag.isNotEmpty())
        check(KeyboardLayouts.byId(at) === layout)
    }

    // Every word list Android offers has a layout that asks for it.
    val lists = ("cs da de el en_GB en_US es fi fr hr it iw lt lv nb nl pl pt_BR pt_PT ro ru sl sr sv tr").split(' ')
    for (list in lists) check(KeyboardLayouts.forLanguage(list.replace('_', '-')).dictionary == list) { list }
    check(KeyboardLayouts.all.mapNotNull { it.dictionary }.toSet() == lists.toSet())

    fun expect(tag: String, id: String) =
        check(KeyboardLayouts.forLanguage(tag).id == id) { "$tag -> ${KeyboardLayouts.forLanguage(tag).id}" }
    expect("en", "en"); expect("en-US", "en"); expect("en-AU", "en-GB"); expect("en-Latn-US", "en")
    expect("pt", "pt-BR"); expect("pt-AO", "pt-PT"); expect("fr-CA", "fr-CA"); expect("fr-BE", "fr")
    expect("sr-RS", "sr"); expect("sr-Latn-RS", "sr-Latn"); expect("he-IL", "he"); expect("no", "nb")
    expect("es-419", "es"); expect("zh-Hans-CN", "en"); expect("", "en"); expect("und", "en")
    check(KeyboardLayouts.byId("xx") == null)

    fun key(id: String, letter: Char) = KeyboardLayouts.byId(id)!!.rows.flatten().first { it.base == letter }
    check(key("de", 'z').code == 44 && key("de", 'y').code == 21) // Ctrl+Z follows the letter.
    check(key("ru", 'я').code == 44 && key("he", 'ש').code == 30 && key("el", 'ω').code == 47)
    check(key("cs", 'e').alternates.startsWith("ěé") && 'ü' !in key("de", 'u').alternates)
}
