package app.polarbear.keyboard

internal class Emoji(val text: String, val name: String, private val keywords: String, val tones: Boolean) {
    /** 0 when it does not fit, else higher the closer. */
    fun fits(words: List<String>): Int {
        var score = 0
        for (word in words) score += when {
            name.startsWith(word) -> 4
            name.contains(" $word") -> 3
            keywords.startsWith(word) || keywords.contains(" $word") -> 2
            else -> return 0
        }
        return score
    }
}

internal class EmojiGroup(val name: String, val emoji: List<Emoji>)

/** Every emoji with its English names, from assets/keyboard/emoji.txt. */
internal class EmojiTable private constructor(val groups: List<EmojiGroup>) {
    fun find(query: String, limit: Int): List<Emoji> {
        val words = query.lowercase().split(' ').filter { it.isNotEmpty() }
        if (words.isEmpty()) return emptyList()
        return groups.asSequence().flatMap { it.emoji }.map { it to it.fits(words) }.filter { it.second > 0 }
            .sortedByDescending { it.second }.take(limit).map { it.first }.toList()
    }

    companion object {
        fun parse(text: String): EmojiTable {
            val groups = mutableListOf<EmojiGroup>()
            var name = ""
            var list = mutableListOf<Emoji>()
            fun close() { if (list.isNotEmpty()) groups += EmojiGroup(name, list); list = mutableListOf() }
            for (line in text.lineSequence()) {
                val parts = line.split('\t')
                if (parts.size < 3) { if (line.startsWith("# ")) { close(); name = line.substring(2) } }
                else list += Emoji(parts[0], parts[1], parts[2], parts.getOrNull(3) == "*")
            }
            close()
            return EmojiTable(groups)
        }

        private val tones = listOf("", "\uD83C\uDFFB", "\uD83C\uDFFC", "\uD83C\uDFFD", "\uD83C\uDFFE", "\uD83C\uDFFF")
        private val people = setOf(0x1F468, 0x1F469, 0x1F9D1)

        /** [text] with skin tone 1 to 5; 0 leaves it yellow. A couple gets it on both people. */
        fun toned(text: String, tone: Int): String {
            if (tone !in 1..5) return text
            val points = text.codePoints().toArray()
            val couple = points.count { it in people } > 1
            return buildString {
                points.forEachIndexed { i, point ->
                    // A tone takes the place of the mark that asks for a coloured picture.
                    if (point == 0xFE0F && i == 1) return@forEachIndexed
                    appendCodePoint(point)
                    if (if (couple) point in people else i == 0) append(tones[tone])
                }
            }
        }
    }
}
