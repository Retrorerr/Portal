//! A word list compiled for fast lookup.
//!
//! [`compile`] turns AOSP's `.combined` text into one file, and [`Lexicon`]
//! reads that file in place, so it can be memory-mapped. The file is a trie
//! over folded words (see [`fold`]), stored level by level: the children of
//! node `n` are the nodes `first[n]..first[n + 1]`, always further on than `n`.

use super::user::UserModel;
use anyhow::{bail, ensure, Context as _, Result};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::Arc;

/// The compiled file, however the caller holds it (read or mapped).
pub type LexiconBytes = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// Longest folded word kept, in letters.
pub const MAX_WORD: usize = 48;

const MAGIC: [u8; 8] = *b"PKBLEX\0\x01";
const HEADER: usize = 80;
const LOCALE: usize = 24;

const OFFENSIVE: u8 = 1;
/// Spelled differently from its key: the spelling is in the text section.
const NAMED: u8 = 2;
/// More spellings share the key.
const SHARED: u8 = 4;
/// Spelled as its key with a capital first letter.
const CAPITAL: u8 = 8;

/// Letters the user would tap as another letter, by that letter.
const ACCENTS: &[(&str, &str)] = &[
    ("a", "áàâäãåāăąǎạảấầẩẫậắằẳẵặ"),
    ("ae", "æ"),
    ("c", "çćčĉċ"),
    ("d", "ďđð"),
    ("e", "éèêëēĕėęěẹẻẽếềểễệ"),
    ("g", "ğģĝġ"),
    ("h", "ĥħ"),
    ("i", "íìîïĩīĭįıỉịǐ"),
    ("j", "ĵ"),
    ("k", "ķ"),
    ("l", "łĺļľŀ"),
    ("n", "ñńņňŋ"),
    ("o", "óòôöõøōŏőǒơọỏốồổỗộớờởỡợ"),
    ("oe", "œ"),
    ("r", "ŕŗř"),
    ("s", "śŝşšș"),
    ("ss", "ß"),
    ("t", "ţťŧț"),
    ("th", "þ"),
    ("u", "úùûüũūŭůűųǔưụủứừửữự"),
    ("w", "ŵẁẃẅ"),
    ("y", "ýÿŷỳỵỷỹ"),
    ("z", "źżž"),
    ("е", "ё"),
    ("α", "ά"),
    ("ε", "έ"),
    ("η", "ή"),
    ("ι", "ίϊΐ"),
    ("ο", "ό"),
    ("υ", "ύϋΰ"),
    ("ω", "ώ"),
    ("σ", "ς"),
];

/// Calls `out` with each letter `ch` is filed under: lowercase, no accent.
/// Apostrophes, hyphens and everything that is not a letter give nothing.
pub fn fold_char(ch: char, mut out: impl FnMut(char)) {
    if ch.is_ascii() {
        if ch.is_ascii_alphabetic() {
            out(ch.to_ascii_lowercase());
        }
        return;
    }
    for lower in ch.to_lowercase() {
        if !lower.is_alphabetic() {
            continue;
        }
        match ACCENTS.iter().find(|(_, set)| set.contains(lower)) {
            Some((base, _)) => base.chars().for_each(&mut out),
            None => out(lower),
        }
    }
}

/// The key a word is filed under: "Don't" and "dont" are both "dont", "über"
/// and "uber" both "uber".
pub fn fold(word: &str) -> String {
    let mut key = String::with_capacity(word.len());
    for ch in word.chars() {
        fold_char(ch, |c| key.push(c));
    }
    key
}

pub const fn is_apostrophe(ch: char) -> bool {
    matches!(ch, '\'' | '’')
}

/// Lowercase, with a plain apostrophe: what makes two spellings one word.
pub fn normalised(word: &str) -> String {
    word.chars()
        .flat_map(char::to_lowercase)
        .map(|c| if is_apostrophe(c) { '\'' } else { c })
        .collect()
}

fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map_or_default(|c| c.to_uppercase().chain(chars).collect())
}

struct Entry {
    key: u32,
    key_len: u8,
    frequency: u8,
    offensive: bool,
    word: u32,
    word_len: u8,
}

#[derive(Default)]
struct Source {
    locale: String,
    labels: Vec<char>,
    label_of: HashMap<char, u8>,
    keys: Vec<u8>,
    text: String,
    entries: Vec<Entry>,
    /// Usual misspellings with the word they stand for.
    aliases: Vec<(String, String)>,
}

impl Source {
    fn key<'a>(&'a self, entry: &Entry) -> &'a [u8] {
        &self.keys[entry.key as usize..][..usize::from(entry.key_len)]
    }

    fn word<'a>(&'a self, entry: &Entry) -> &'a str {
        &self.text[entry.word as usize..][..usize::from(entry.word_len)]
    }

    fn add(&mut self, word: &str, frequency: u8, offensive: bool) {
        let spelled = word
            .chars()
            .all(|c| c.is_alphabetic() || is_apostrophe(c) || c == '-');
        if !spelled || word.len() > usize::from(u8::MAX) {
            return;
        }
        let key = self.keys.len();
        let mut known = true;
        for ch in word.chars() {
            fold_char(ch, |c| {
                let next = self.labels.len();
                let label = *self.label_of.entry(c).or_insert_with(|| {
                    self.labels.push(c);
                    next.min(255) as u8
                });
                known &= label < 255;
                self.keys.push(label);
            });
        }
        let key_len = self.keys.len() - key;
        if !known || key_len == 0 || key_len > MAX_WORD {
            self.keys.truncate(key);
            return;
        }
        self.entries.push(Entry {
            key: key as u32,
            key_len: key_len as u8,
            frequency,
            offensive,
            word: self.text.len() as u32,
            word_len: word.len() as u8,
        });
        self.text.push_str(word);
    }

    fn read(mut source: impl BufRead) -> Result<Self> {
        let mut this = Self::default();
        let mut raw = Vec::new();
        // The last line's word when it is a misspelling: its shortcuts follow.
        let mut misspelt: Option<String> = None;
        while {
            raw.clear();
            source.read_until(b'\n', &mut raw)? != 0
        } {
            let Ok(line) = std::str::from_utf8(&raw) else {
                continue;
            };
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("word=") {
                misspelt = None;
                let mut fields = rest.split(',');
                let word = fields.next().unwrap_or_default();
                let (mut frequency, mut offensive, mut real) = (0, false, true);
                for field in fields {
                    match field.split_once('=') {
                        Some(("f", value)) => frequency = value.parse().unwrap_or(0),
                        // Its "nonword" flag is for slang (gonna, kinda),
                        // which people do mean to write.
                        Some(("flags", value)) => offensive |= value.contains("offensive"),
                        Some(("possibly_offensive", "true")) => offensive = true,
                        Some(("not_a_word", "true")) => real = false,
                        _ => {}
                    }
                }
                if real {
                    this.add(word, frequency, offensive);
                } else {
                    misspelt = Some(word.to_owned());
                }
            } else if let Some(rest) = line.strip_prefix("shortcut=") {
                if let (Some(word), Some(target)) = (&misspelt, rest.strip_suffix(",f=whitelist")) {
                    if word.len() < 64 && target.len() < 64 {
                        this.aliases.push((normalised(word), target.to_owned()));
                    }
                }
            } else if let Some(rest) = line.strip_prefix("dictionary=") {
                let locale = rest.split(',').find_map(|f| f.strip_prefix("locale="));
                this.locale = locale.unwrap_or_default().into();
            }
        }
        this.labels.truncate(255);
        Ok(this)
    }
}

#[derive(Default)]
struct Built {
    first: Vec<u32>,
    label: Vec<u8>,
    best: Vec<u8>,
    /// Per node, whether words end there.
    ends: Vec<bool>,
    words: Vec<[u8; 2]>,
    named: Vec<[u32; 2]>,
    shared: Vec<[u32; 3]>,
    text: Vec<u8>,
}

impl Built {
    fn put_text(&mut self, text: &str) -> u32 {
        let at = self.text.len() as u32;
        self.text.push(text.len() as u8);
        self.text.extend_from_slice(text.as_bytes());
        at
    }

    /// Files the words of one key, best first.
    fn put_words(&mut self, source: &Source, entries: &[Entry]) {
        let id = self.words.len() as u32;
        for (at, entry) in entries.iter().enumerate() {
            let word = source.word(entry);
            let mut flags = if entry.offensive { OFFENSIVE } else { 0 };
            if at > 0 {
                let text = self.put_text(word);
                let info = u32::from(entry.frequency) | u32::from(flags) << 8;
                self.shared.push([id, info, text]);
                continue;
            }
            let key: String = source
                .key(entry)
                .iter()
                .map(|&label| source.labels[usize::from(label)])
                .collect();
            if word == capitalised(&key) {
                flags |= CAPITAL;
            } else if word != key {
                flags |= NAMED;
                let text = self.put_text(word);
                self.named.push([id, text]);
            }
            if entries.len() > 1 {
                flags |= SHARED;
            }
            self.words.push([entry.frequency, flags]);
        }
    }

    fn new(source: &Source) -> Self {
        let mut this = Self::default();
        let entries = &source.entries;
        let mut level = vec![(0_usize, entries.len())];
        this.label.push(0);
        let mut depth = 0;
        while !level.is_empty() {
            let mut below = Vec::new();
            for (mut at, end) in level {
                this.first.push(this.label.len() as u32);
                let words = entries[at..end]
                    .iter()
                    .take_while(|entry| usize::from(entry.key_len) == depth)
                    .count();
                this.ends.push(words > 0);
                let best = entries[at..at + words].iter().find(|e| !e.offensive);
                this.best.push(best.map_or(0, |entry| entry.frequency));
                if words > 0 {
                    this.put_words(source, &entries[at..at + words]);
                    at += words;
                }
                while at < end {
                    let label = source.key(&entries[at])[depth];
                    let same = entries[at..end]
                        .iter()
                        .take_while(|entry| source.key(entry)[depth] == label)
                        .count();
                    this.label.push(label);
                    below.push((at, at + same));
                    at += same;
                }
            }
            level = below;
            depth += 1;
        }
        this.first.push(this.label.len() as u32);
        for node in (0..this.best.len()).rev() {
            let children = this.first[node] as usize..this.first[node + 1] as usize;
            let below = this.best[children].iter().copied().max().unwrap_or(0);
            this.best[node] = this.best[node].max(below);
        }
        this
    }
}

/// Compiles an AOSP `.combined` word list into the file [`Lexicon`] opens.
pub fn compile(source: impl BufRead, out: &mut impl Write) -> Result<()> {
    let mut source = Source::read(source)?;
    ensure!(!source.entries.is_empty(), "the word list has no words");
    let mut entries = std::mem::take(&mut source.entries);
    entries.sort_by(|a, b| {
        source.key(a).cmp(source.key(b)).then_with(|| {
            (a.offensive, Reverse(a.frequency)).cmp(&(b.offensive, Reverse(b.frequency)))
        })
    });
    source.entries = entries;
    source.aliases.sort();
    source.aliases.dedup_by(|a, b| a.0 == b.0);

    let mut built = Built::new(&source);
    let mut aliases = Vec::with_capacity(source.aliases.len());
    for (typed, meant) in &source.aliases {
        aliases.push(built.put_text(typed));
        built.put_text(meant);
    }

    let mut bits = Vec::with_capacity(built.ends.len().div_ceil(64) * 12);
    let mut rank = 0_u32;
    for block in built.ends.chunks(64) {
        let mut word = 0_u64;
        for (bit, _) in block.iter().enumerate().filter(|(_, &end)| end) {
            word |= 1 << bit;
        }
        bits.extend_from_slice(&word.to_le_bytes());
        bits.extend_from_slice(&rank.to_le_bytes());
        rank += word.count_ones();
    }

    let counts = [
        source.labels.len(),
        built.label.len(),
        built.words.len(),
        built.named.len(),
        built.shared.len(),
        aliases.len(),
        built.text.len(),
        source.entries.len(),
    ];
    let mut header = Vec::with_capacity(HEADER);
    header.extend_from_slice(&MAGIC);
    for count in counts {
        header.extend_from_slice(&u32::try_from(count)?.to_le_bytes());
    }
    let mut locale = source.locale.into_bytes();
    locale.resize(LOCALE, 0);
    header.extend_from_slice(&locale);
    header.resize(HEADER - 4, 0);
    header.extend_from_slice(&checksum(&header).to_le_bytes());

    out.write_all(&header)?;
    let numbers = source.labels.iter().map(|&label| u32::from(label));
    write_numbers(out, numbers)?;
    write_numbers(out, built.first.into_iter())?;
    write_numbers(out, built.named.into_iter().flatten())?;
    write_numbers(out, built.shared.into_iter().flatten())?;
    write_numbers(out, aliases.into_iter())?;
    out.write_all(&bits)?;
    out.write_all(&built.label)?;
    out.write_all(&built.best)?;
    out.write_all(&built.words.concat())?;
    out.write_all(&built.text)?;
    Ok(())
}

fn write_numbers(out: &mut impl Write, numbers: impl Iterator<Item = u32>) -> Result<()> {
    let bytes: Vec<u8> = numbers.flat_map(u32::to_le_bytes).collect();
    Ok(out.write_all(&bytes)?)
}

fn checksum(bytes: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(bytes);
    crc.sum()
}

/// Where a section lies in the file.
#[derive(Clone, Copy, Default)]
struct Section {
    start: usize,
    len: usize,
}

impl Section {
    fn of(self, bytes: &[u8]) -> &[u8] {
        bytes.get(self.start..self.start + self.len).unwrap_or(&[])
    }
}

/// An open word list. Every read is bounds-checked: a damaged file gives
/// wrong or no words, never a panic or an endless walk.
pub struct Lexicon {
    bytes: LexiconBytes,
    locale: String,
    labels: Vec<char>,
    word_count: usize,
    first: Section,
    named: Section,
    shared: Section,
    aliases: Section,
    bits: Section,
    label: Section,
    best: Section,
    words: Section,
    text: Section,
}

impl std::fmt::Debug for Lexicon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lexicon")
            .field("locale", &self.locale)
            .field("words", &self.word_count)
            .finish_non_exhaustive()
    }
}

/// A word as the list spells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    /// 0 to 255, on a logarithmic scale.
    pub frequency: u8,
    pub offensive: bool,
}

impl Lexicon {
    pub fn open(bytes: LexiconBytes) -> Result<Self> {
        let data: &[u8] = (*bytes).as_ref();
        let header = data.get(..HEADER).context("the word list is cut short")?;
        ensure!(header[..8] == MAGIC, "not a word list of this version");
        ensure!(
            number(header, HEADER / 4 - 1) == Some(checksum(&header[..HEADER - 4])),
            "the word list's header is damaged"
        );
        let count = |at: usize| number(header, 2 + at).unwrap_or(0) as usize;
        let nodes = count(1);
        ensure!(count(0) <= 255 && nodes > 0, "the word list makes no sense");
        let mut at = HEADER;
        let mut section = |items: usize, size: usize| -> Result<Section> {
            let len = items
                .checked_mul(size)
                .context("the word list is too big")?;
            let section = Section { start: at, len };
            at = at.checked_add(len).context("the word list is too big")?;
            Ok(section)
        };
        let label_chars = section(count(0), 4)?;
        let first = section(nodes + 1, 4)?;
        let named = section(count(3), 8)?;
        let shared = section(count(4), 12)?;
        let aliases = section(count(5), 4)?;
        let bits = section(nodes.div_ceil(64), 12)?;
        let label = section(nodes, 1)?;
        let best = section(nodes, 1)?;
        let words = section(count(2), 2)?;
        let text = section(count(6), 1)?;
        if at != data.len() {
            bail!("the word list is {} bytes, not {at}", data.len());
        }
        let labels = label_chars
            .of(data)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|raw| {
                char::from_u32(u32::from_le_bytes(*raw))
                    .context("the word list has a letter that is none")
            })
            .collect::<Result<_>>()?;
        let locale = String::from_utf8_lossy(&header[40..40 + LOCALE])
            .trim_end_matches('\0')
            .to_owned();
        let word_count = count(7);
        Ok(Self {
            bytes,
            locale,
            labels,
            word_count,
            first,
            named,
            shared,
            aliases,
            bits,
            label,
            best,
            words,
            text,
        })
    }

    /// As the list names it, e.g. `en_US`.
    pub fn locale(&self) -> &str {
        &self.locale
    }

    /// Whether the list is for `language`, e.g. `en`.
    pub fn is_language(&self, language: &str) -> bool {
        self.locale
            .split(['_', '-'])
            .next()
            .is_some_and(|own| own.eq_ignore_ascii_case(language))
    }

    pub const fn word_count(&self) -> usize {
        self.word_count
    }

    /// The frequency of exactly this spelling.
    pub fn frequency(&self, surface: &str) -> Option<u8> {
        self.spellings(surface)
            .into_iter()
            .find(|word| word.text == surface)
            .map(|word| word.frequency)
    }

    pub fn contains(&self, surface: &str) -> bool {
        self.frequency(surface).is_some()
    }

    /// The best frequency of the word in any capitalisation. Accents and
    /// apostrophes still count.
    pub fn frequency_ignoring_case(&self, surface: &str) -> Option<u8> {
        let wanted = normalised(surface);
        self.spellings(surface)
            .into_iter()
            .filter(|word| normalised(&word.text) == wanted)
            .map(|word| word.frequency)
            .max()
    }

    pub fn contains_ignoring_case(&self, surface: &str) -> bool {
        self.frequency_ignoring_case(surface).is_some()
    }

    /// Every word that shares the folded key of `surface`, best first.
    pub fn spellings(&self, surface: &str) -> Vec<Word> {
        let mut found = Vec::new();
        let key = fold(surface);
        let reader = self.reader();
        if key.is_empty() {
            return found;
        }
        let mut node = 0;
        for ch in key.chars() {
            let Some(label) = self.labels.iter().position(|&c| c == ch) else {
                return found;
            };
            let next = reader
                .children(node)
                .find(|&child| usize::from(reader.label(child)) == label);
            let Some(next) = next else {
                return found;
            };
            node = next;
        }
        reader.words(node, &key, &mut found);
        found
    }

    /// What the list says a usual misspelling stands for.
    pub fn alias(&self, typed: &str) -> Option<&str> {
        let typed = normalised(typed);
        let reader = self.reader();
        let (mut low, mut high) = (0, self.aliases.len / 4);
        while low < high {
            let middle = usize::midpoint(low, high);
            let at = number(reader.aliases, middle)?;
            let entry = reader.text(at)?;
            match entry.cmp(&typed) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => return reader.text(at + 1 + entry.len() as u32),
            }
        }
        None
    }

    fn reader(&self) -> Reader<'_> {
        let data: &[u8] = (*self.bytes).as_ref();
        Reader {
            labels: &self.labels,
            nodes: self.label.len as u32,
            first: self.first.of(data),
            named: self.named.of(data),
            shared: self.shared.of(data),
            aliases: self.aliases.of(data),
            bits: self.bits.of(data),
            label: self.label.of(data),
            best: self.best.of(data),
            words: self.words.of(data),
            text: self.text.of(data),
        }
    }

    /// The list as the decoders walk it.
    pub fn trie(&self) -> Trie<'_> {
        Trie::Listed(self.reader())
    }
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    let raw = bytes.get(at * 4..at * 4 + 4)?;
    Some(u32::from_le_bytes(raw.try_into().ok()?))
}

#[derive(Clone, Copy)]
pub struct Reader<'a> {
    labels: &'a [char],
    nodes: u32,
    first: &'a [u8],
    named: &'a [u8],
    shared: &'a [u8],
    aliases: &'a [u8],
    bits: &'a [u8],
    label: &'a [u8],
    best: &'a [u8],
    words: &'a [u8],
    text: &'a [u8],
}

impl<'a> Reader<'a> {
    fn children(&self, node: u32) -> std::ops::Range<u32> {
        let start = number(self.first, node as usize).unwrap_or(0);
        let end = number(self.first, node as usize + 1).unwrap_or(0);
        // A child always comes later, so no walk can go in circles, and no
        // node has more children than there are letters.
        if start <= node || end > self.nodes || end.saturating_sub(start) > 255 {
            return 0..0;
        }
        start..end
    }

    fn label(&self, node: u32) -> u8 {
        self.label.get(node as usize).copied().unwrap_or(0)
    }

    fn best(&self, node: u32) -> u8 {
        self.best.get(node as usize).copied().unwrap_or(0)
    }

    /// The number of the key that ends at `node`, if one does.
    fn end(&self, node: u32) -> Option<u32> {
        let at = node as usize / 64 * 12;
        let block = self.bits.get(at..at + 12)?;
        let word = u64::from_le_bytes(block[..8].try_into().ok()?);
        let bit = node % 64;
        if word >> bit & 1 == 0 {
            return None;
        }
        let before = u32::from_le_bytes(block[8..].try_into().ok()?);
        Some(before + (word & ((1 << bit) - 1)).count_ones())
    }

    fn text(&self, at: u32) -> Option<&'a str> {
        let at = at as usize;
        let len = usize::from(*self.text.get(at)?);
        std::str::from_utf8(self.text.get(at + 1..at + 1 + len)?).ok()
    }

    /// The first record of `width` numbers whose first number is not below `id`.
    fn search(records: &[u8], width: usize, id: u32) -> usize {
        let (mut low, mut high) = (0, records.len() / (width * 4));
        while low < high {
            let middle = usize::midpoint(low, high);
            if number(records, middle * width).unwrap_or(u32::MAX) < id {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }

    fn words(&self, node: u32, key: &str, out: &mut Vec<Word>) {
        let Some(id) = self.end(node) else { return };
        let Some(&[frequency, flags]) = self
            .words
            .get(id as usize * 2..id as usize * 2 + 2)
            .and_then(|raw| <&[u8; 2]>::try_from(raw).ok())
        else {
            return;
        };
        let text = if flags & NAMED != 0 {
            let at = Self::search(self.named, 2, id);
            let text = number(self.named, at * 2 + 1).and_then(|at| self.text(at));
            text.map(str::to_owned)
        } else if flags & CAPITAL != 0 {
            Some(capitalised(key))
        } else {
            Some(key.to_owned())
        };
        out.extend(text.map(|text| Word {
            text,
            frequency,
            offensive: flags & OFFENSIVE != 0,
        }));
        if flags & SHARED == 0 {
            return;
        }
        let from = Self::search(self.shared, 3, id);
        for at in from..from + 16 {
            if number(self.shared, at * 3) != Some(id) {
                break;
            }
            let info = number(self.shared, at * 3 + 1).unwrap_or(0);
            let text = number(self.shared, at * 3 + 2).and_then(|at| self.text(at));
            out.extend(text.map(|text| Word {
                text: text.to_owned(),
                frequency: info as u8,
                offensive: (info >> 8) as u8 & OFFENSIVE != 0,
            }));
        }
    }

    /// The letters from the root to `node`.
    fn key(&self, mut node: u32) -> String {
        let mut letters = Vec::new();
        while node > 0 && letters.len() <= MAX_WORD {
            letters.push(self.labels.get(usize::from(self.label(node))).copied());
            // The parent is the last node whose children start at or before.
            let (mut low, mut high) = (0, node);
            while low < high {
                let middle = u32::midpoint(low, high);
                if number(self.first, middle as usize).unwrap_or(u32::MAX) <= node {
                    low = middle + 1;
                } else {
                    high = middle;
                }
            }
            node = low.saturating_sub(1);
        }
        letters.into_iter().rev().flatten().collect()
    }
}

/// A place in a [`Trie`]: a node of a word list, or a range of learned words
/// that share their first `depth` letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Node {
    pub(super) start: u32,
    pub(super) end: u32,
    pub(super) depth: u8,
}

/// Words by their folded letters, from a word list or from the user.
pub enum Trie<'a> {
    Listed(Reader<'a>),
    Learned { user: &'a UserModel, day: u32 },
}

impl Trie<'_> {
    /// The letters that child labels stand for.
    pub fn labels(&self) -> &[char] {
        match self {
            Self::Listed(reader) => reader.labels,
            Self::Learned { user, .. } => user.labels(),
        }
    }

    pub fn root(&self) -> Node {
        Node {
            start: 0,
            end: match self {
                Self::Listed(_) => 0,
                Self::Learned { user, .. } => user.index_len(),
            },
            depth: 0,
        }
    }

    /// Calls `visit` with the label, place and best frequency of each child.
    #[inline]
    pub fn children(&self, node: Node, mut visit: impl FnMut(u8, Node, u8)) {
        let depth = node.depth + 1;
        if usize::from(depth) > MAX_WORD {
            return;
        }
        match self {
            Self::Listed(reader) => {
                for child in reader.children(node.start) {
                    let place = Node {
                        start: child,
                        end: 0,
                        depth,
                    };
                    let label = reader.label(child);
                    if usize::from(label) < reader.labels.len() {
                        visit(label, place, reader.best(child));
                    }
                }
            }
            Self::Learned { user, .. } => user.children(node, visit),
        }
    }

    /// The best frequency of any word at or below `node`.
    pub fn best(&self, node: Node) -> u8 {
        match self {
            Self::Listed(reader) => reader.best(node.start),
            Self::Learned { .. } => u8::MAX,
        }
    }

    pub fn is_end(&self, node: Node) -> bool {
        match self {
            Self::Listed(reader) => reader.end(node.start).is_some(),
            Self::Learned { user, .. } => user.is_end(node),
        }
    }

    /// The words that end at `node`, best first.
    pub fn words(&self, node: Node) -> Vec<Word> {
        let mut out = Vec::new();
        match self {
            Self::Listed(reader) => {
                if reader.end(node.start).is_some() {
                    reader.words(node.start, &reader.key(node.start), &mut out);
                }
            }
            Self::Learned { user, day } => user.words_at(node, *day, &mut out),
        }
        out
    }
}
