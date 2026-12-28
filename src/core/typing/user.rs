//! What this user writes: learned words, what follows what, the personal
//! dictionary, and the corrections they took back.
//!
//! Days are passed in and nothing reads a clock, so a test can age a model.

use super::lexicon::{fold, is_apostrophe, normalised, Node, Word, MAX_WORD};
use super::Context;
use anyhow::{ensure, Context as _, Result};
use std::collections::{BTreeMap, HashMap, HashSet};

const MAX_WORDS: usize = 8000;
const MAX_FOLLOWERS: usize = 30_000;
/// Words considered after any one context.
const MAX_OFFERED: usize = 300;
const MAX_REJECTED: usize = 2000;
/// Times a word must be written before it is offered.
const LEARNED_AFTER: f32 = 1.5;
/// Days after which a use counts half.
const HALF_LIFE: f32 = 90.0;
const MAGIC: [u8; 8] = *b"PKBUSR\0\x01";

#[derive(Clone, Debug, PartialEq)]
struct Learned {
    /// As the user writes it.
    text: String,
    /// Uses, each fading with age, as of `day`.
    uses: f32,
    day: u32,
    /// Put in the personal dictionary by hand.
    added: bool,
    shortcut: Option<String>,
}

impl Learned {
    fn uses_on(&self, day: u32) -> f32 {
        faded(self.uses, self.day, day)
    }

    const fn offered(&self) -> bool {
        self.added || self.uses >= LEARNED_AFTER
    }

    fn frequency(&self, day: u32) -> u8 {
        let used = 118.0 + 14.0 * (self.uses_on(day) + 0.25).log2();
        let least = if self.added { 140.0 } else { 40.0 };
        used.clamp(least, 210.0) as u8
    }
}

fn faded(uses: f32, then: u32, now: u32) -> f32 {
    uses * (-(now.saturating_sub(then) as f32) / HALF_LIFE).exp2()
}

#[derive(Clone, Debug, PartialEq)]
struct Follower {
    text: String,
    uses: f32,
    day: u32,
}

impl Follower {
    fn strength(&self, day: u32) -> f32 {
        0.6_f32.mul_add((1.0 + faded(self.uses, self.day, day)).log2(), 0.7)
    }
}

/// One word of the personal dictionary or learned from typing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub text: String,
    pub shortcut: Option<String>,
    /// Added by hand rather than learned.
    pub added: bool,
}

#[derive(Clone, Debug, Default)]
pub struct UserModel {
    /// By normalised spelling.
    words: HashMap<String, Learned>,
    /// What came after a word (`thank`) or after two (`thank you`).
    followers: HashMap<String, Vec<Follower>>,
    follower_count: usize,
    blocked: HashSet<String>,
    /// Typed text and the correction the user undid, with how often.
    rejected: BTreeMap<(String, String), u32>,
    labels: Vec<char>,
    /// The offered words by folded letters, sorted: a trie to walk.
    index: Vec<(Box<[u8]>, String)>,
}

/// Whether `word` is something to learn: letters, with apostrophes and
/// hyphens only between them.
fn learnable(word: &str) -> bool {
    let count = word.chars().count();
    let joint = |c: char| is_apostrophe(c) || c == '-';
    (2..=32).contains(&count)
        && word.chars().all(|c| c.is_alphabetic() || joint(c))
        && word.starts_with(char::is_alphabetic)
        && word.ends_with(char::is_alphabetic)
        && !word.contains("--")
}

fn starts_capital_only(word: &str) -> bool {
    let mut chars = word.chars();
    chars.next().is_some_and(char::is_uppercase) && !chars.any(char::is_uppercase)
}

impl UserModel {
    /// Learns that `word` was written after `context`.
    pub fn observe(&mut self, context: &Context, word: &str, day: u32) {
        if !learnable(word) {
            return;
        }
        let key = normalised(word);
        if self.blocked.contains(&key) {
            return;
        }
        // A capital that only the sentence start asked for is not learned.
        let text = if context.sentence_start && starts_capital_only(word) {
            key.clone()
        } else {
            word.to_owned()
        };
        let previous = normalised(&context.previous);
        if !context.sentence_start && learnable_context(&previous) {
            let before = normalised(&context.before_previous);
            if learnable_context(&before) {
                self.follow(format!("{before} {previous}"), &text, day);
            }
            self.follow(previous, &text, day);
        }

        let was_offered;
        if let Some(learned) = self.words.get_mut(&key) {
            was_offered = learned.offered();
            learned.uses = learned.uses_on(day) + 1.0;
            learned.day = learned.day.max(day);
            if !learned.added && !context.sentence_start && learned.text != text {
                learned.text = text;
                if was_offered {
                    let text = learned.text.clone();
                    self.unindex(&key);
                    self.index(&text);
                    return;
                }
            }
        } else {
            was_offered = false;
            let learned = Learned {
                text,
                uses: 1.0,
                day,
                added: false,
                shortcut: None,
            };
            self.words.insert(key.clone(), learned);
            if self.words.len() > MAX_WORDS {
                self.evict_words(day);
            }
        }
        if let Some(learned) = self.words.get(&key) {
            if learned.offered() && !was_offered {
                let text = learned.text.clone();
                self.index(&text);
            }
        }
    }

    fn follow(&mut self, context: String, text: &str, day: u32) {
        let list = self.followers.entry(context).or_default();
        let wanted = normalised(text);
        if let Some(known) = list.iter_mut().find(|f| normalised(&f.text) == wanted) {
            known.uses = faded(known.uses, known.day, day) + 1.0;
            known.day = known.day.max(day);
            text.clone_into(&mut known.text);
            return;
        }
        list.push(Follower {
            text: text.to_owned(),
            uses: 1.0,
            day,
        });
        self.follower_count += 1;
        if self.follower_count > MAX_FOLLOWERS {
            self.evict_followers(day);
        }
    }

    /// Drops the least used tenth, so that evicting stays rare.
    fn evict_words(&mut self, day: u32) {
        let mut values: Vec<f32> = self
            .words
            .values()
            .filter(|word| !word.added)
            .map(|word| word.uses_on(day))
            .collect();
        let Some(limit) = lowest(&mut values, MAX_WORDS / 10) else {
            // All added by hand: the oldest habit gives way to nothing new.
            self.words.retain(|_, word| word.added);
            return;
        };
        let mut room = MAX_WORDS / 10;
        self.words.retain(|_, word| {
            let goes = room > 0 && !word.added && word.uses_on(day) <= limit;
            room -= usize::from(goes);
            !goes
        });
        self.reindex();
    }

    fn evict_followers(&mut self, day: u32) {
        let mut values: Vec<f32> = self
            .followers
            .values()
            .flatten()
            .map(|f| faded(f.uses, f.day, day))
            .collect();
        let mut room = MAX_FOLLOWERS / 10;
        let Some(limit) = lowest(&mut values, room) else {
            return;
        };
        self.followers.retain(|_, list| {
            list.retain(|f| {
                let goes = room > 0 && faded(f.uses, f.day, day) <= limit;
                room -= usize::from(goes);
                !goes
            });
            !list.is_empty()
        });
        self.follower_count = self.followers.values().map(Vec::len).sum();
    }

    /// Unlearns a word and everything that led to it.
    pub fn forget(&mut self, word: &str) {
        let key = normalised(word);
        self.unindex(&key);
        self.words.remove(&key);
        for list in self.followers.values_mut() {
            list.retain(|f| normalised(&f.text) != key);
        }
        self.followers.retain(|_, list| !list.is_empty());
        self.follower_count = self.followers.values().map(Vec::len).sum();
    }

    /// Never offers `word` again, whichever list it is in.
    pub fn block(&mut self, word: &str) {
        self.forget(word);
        self.blocked.insert(normalised(word));
    }

    pub fn unblock(&mut self, word: &str) {
        self.blocked.remove(&normalised(word));
    }

    pub fn is_blocked(&self, word: &str) -> bool {
        !self.blocked.is_empty() && self.blocked.contains(&normalised(word))
    }

    /// The blocked words, in order.
    pub fn blocked(&self) -> Vec<String> {
        let mut words: Vec<String> = self.blocked.iter().cloned().collect();
        words.sort();
        words
    }

    /// Puts a word or phrase in the personal dictionary.
    pub fn add(&mut self, word: &str, shortcut: Option<&str>) {
        let word = word.trim();
        if word.is_empty() || word.len() > 512 {
            return;
        }
        let key = normalised(word);
        self.blocked.remove(&key);
        self.unindex(&key);
        let known = self.words.remove(&key);
        let shortcut = shortcut
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 64);
        let (uses, day) = known.map_or((0.0, 0), |word| (word.uses, word.day));
        let learned = Learned {
            text: word.to_owned(),
            uses,
            day,
            added: true,
            shortcut: shortcut.map(str::to_owned),
        };
        self.words.insert(key, learned);
        self.index(word);
    }

    /// Takes a word out of the personal dictionary, learned uses included.
    pub fn remove(&mut self, word: &str) {
        self.forget(word);
    }

    /// Notes that the user undid a correction: it is not made again.
    pub fn reject(&mut self, typed: &str, corrected: &str) {
        if self.rejected.len() >= MAX_REJECTED {
            let least = self.rejected.iter().min_by_key(|(_, &count)| count);
            if let Some(pair) = least.map(|(pair, _)| pair.clone()) {
                self.rejected.remove(&pair);
            }
        }
        let pair = (normalised(typed), normalised(corrected));
        *self.rejected.entry(pair).or_default() += 1;
    }

    pub fn is_rejected(&self, typed: &str, corrected: &str) -> bool {
        !self.rejected.is_empty()
            && self
                .rejected
                .contains_key(&(normalised(typed), normalised(corrected)))
    }

    /// The words offered from here, by hand ones first, then by spelling.
    pub fn entries(&self) -> Vec<Entry> {
        let mut entries: Vec<Entry> = self
            .words
            .values()
            .filter(|word| word.offered())
            .map(|word| Entry {
                text: word.text.clone(),
                shortcut: word.shortcut.clone(),
                added: word.added,
            })
            .collect();
        entries.sort_by(|a, b| (!a.added, &a.text).cmp(&(!b.added, &b.text)));
        entries
    }

    /// Whether the user has made `word` one of theirs.
    pub fn knows(&self, word: &str) -> bool {
        self.words
            .get(&normalised(word))
            .is_some_and(Learned::offered)
    }

    /// How usual the word is for this user, on the word lists' scale.
    pub fn frequency(&self, word: &str, day: u32) -> Option<u8> {
        self.words
            .get(&normalised(word))
            .filter(|word| word.offered())
            .map(|word| word.frequency(day))
    }

    /// What the abbreviation `typed` stands for.
    pub fn expansion(&self, typed: &str) -> Option<&str> {
        let typed = normalised(typed);
        self.words
            .values()
            .filter(|word| {
                let shortcut = word.shortcut.as_deref();
                shortcut.is_some_and(|shortcut| normalised(shortcut) == typed)
            })
            .map(|word| word.text.as_str())
            .min()
    }

    /// The words this user writes after `context`, best first, each with a
    /// strength that grows from about 1 to 3 with use.
    pub fn followers(&self, context: &Context, day: u32) -> Vec<(&str, f32)> {
        let mut found: Vec<(&str, f32)> = Vec::new();
        if context.sentence_start || context.previous.is_empty() {
            return found;
        }
        let previous = normalised(&context.previous);
        let pair = format!("{} {previous}", normalised(&context.before_previous));
        for (key, weight) in [(&pair, 1.5), (&previous, 1.0)] {
            // A list names no word twice: only those of the pair can recur.
            let after_pair = found.len();
            for follower in self.followers.get(key).into_iter().flatten() {
                let strength = (weight * follower.strength(day)).min(3.0);
                if self.is_blocked(&follower.text) {
                    continue;
                }
                let mut twice = found[..after_pair].iter_mut();
                match twice.find(|(text, _)| *text == follower.text) {
                    Some((_, known)) => *known = known.max(strength),
                    None => found.push((&follower.text, strength)),
                }
            }
        }
        found.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        found.truncate(MAX_OFFERED);
        found
    }

    /// How strongly `next` follows `previous` (normalised), 0 if it did not at
    /// least twice.
    pub(super) fn bond(&self, previous: &str, next: &str, day: u32) -> f32 {
        let list = self.followers.get(previous);
        let known = list.and_then(|list| list.iter().find(|f| f.text == next));
        known
            .filter(|follower| follower.uses >= LEARNED_AFTER)
            .map_or(0.0, |follower| follower.strength(day))
    }

    fn index(&mut self, text: &str) {
        if text.contains(char::is_whitespace) {
            return;
        }
        let mut key = Vec::with_capacity(text.len());
        for ch in fold(text).chars() {
            let label = self
                .labels
                .iter()
                .position(|&c| c == ch)
                .unwrap_or_else(|| {
                    self.labels.push(ch);
                    self.labels.len() - 1
                });
            let Ok(label) = u8::try_from(label) else {
                self.labels.truncate(256);
                return;
            };
            key.push(label);
        }
        if key.is_empty() || key.len() > MAX_WORD {
            return;
        }
        let entry = (key.into_boxed_slice(), text.to_owned());
        if let Err(at) = self.index.binary_search(&entry) {
            self.index.insert(at, entry);
        }
    }

    fn unindex(&mut self, normal: &str) {
        self.index.retain(|(_, text)| normalised(text) != normal);
    }

    fn reindex(&mut self) {
        self.index.clear();
        let mut texts: Vec<String> = self
            .words
            .values()
            .filter(|word| word.offered())
            .map(|word| word.text.clone())
            .collect();
        // Hash order must not decide the labels: a model saves the same twice.
        texts.sort();
        for text in texts {
            self.index(&text);
        }
    }

    pub(super) fn labels(&self) -> &[char] {
        &self.labels
    }

    pub(super) fn index_len(&self) -> u32 {
        self.index.len() as u32
    }

    fn range(&self, node: Node) -> &[(Box<[u8]>, String)] {
        self.index
            .get(node.start as usize..node.end as usize)
            .unwrap_or(&[])
    }

    pub(super) fn is_end(&self, node: Node) -> bool {
        // Shorter keys sort first.
        self.range(node)
            .first()
            .is_some_and(|(key, _)| key.len() == usize::from(node.depth))
    }

    pub(super) fn children(&self, node: Node, mut visit: impl FnMut(u8, Node, u8)) {
        let depth = usize::from(node.depth);
        let range = self.range(node);
        let mut at = range.partition_point(|(key, _)| key.len() <= depth);
        while let Some(&label) = range.get(at).and_then(|(key, _)| key.get(depth)) {
            let same = range[at..].partition_point(|(key, _)| key.get(depth) == Some(&label));
            let child = Node {
                start: node.start + at as u32,
                end: node.start + (at + same) as u32,
                depth: node.depth + 1,
            };
            visit(label, child, 170);
            at += same.max(1);
        }
    }

    pub(super) fn words_at(&self, node: Node, day: u32, out: &mut Vec<Word>) {
        for (key, text) in self.range(node) {
            if key.len() != usize::from(node.depth) {
                break;
            }
            out.extend(self.frequency(text, day).map(|frequency| Word {
                text: text.clone(),
                frequency,
                offensive: false,
            }));
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        let mut words: Vec<&Learned> = self.words.values().collect();
        words.sort_by(|a, b| a.text.cmp(&b.text));
        put_number(&mut out, words.len());
        for word in words {
            put_text(&mut out, &word.text);
            put_uses(&mut out, word.uses, word.day);
            out.push(u8::from(word.added));
            put_text(&mut out, word.shortcut.as_deref().unwrap_or_default());
        }
        let mut contexts: Vec<_> = self.followers.iter().collect();
        contexts.sort_by_key(|(context, _)| *context);
        put_number(&mut out, contexts.len());
        for (context, list) in contexts {
            put_text(&mut out, context);
            put_number(&mut out, list.len());
            for follower in list {
                put_text(&mut out, &follower.text);
                put_uses(&mut out, follower.uses, follower.day);
            }
        }
        let blocked = self.blocked();
        put_number(&mut out, blocked.len());
        for word in &blocked {
            put_text(&mut out, word);
        }
        put_number(&mut out, self.rejected.len());
        for ((typed, corrected), &count) in &self.rejected {
            put_text(&mut out, typed);
            put_text(&mut out, corrected);
            put_number(&mut out, count as usize);
        }
        let sum = checksum(&out);
        out.extend_from_slice(&sum.to_le_bytes());
        out
    }

    /// Reads what [`Self::to_bytes`] wrote. A damaged file is an error: the
    /// caller goes on with an empty model.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.starts_with(&MAGIC),
            "not a typing history of this version"
        );
        let (body, sum) = bytes
            .split_last_chunk::<4>()
            .context("the typing history is cut short")?;
        ensure!(
            checksum(body) == u32::from_le_bytes(*sum),
            "the typing history is damaged"
        );
        let mut input = Input(body.get(MAGIC.len()..).unwrap_or(&[]));
        let mut this = Self::default();
        for _ in 0..input.number()? {
            let text = input.text()?;
            let (uses, day) = input.uses()?;
            let added = input.byte()? != 0;
            let shortcut = Some(input.text()?).filter(|s| !s.is_empty());
            let learned = Learned {
                text,
                uses,
                day,
                added,
                shortcut,
            };
            this.words.insert(normalised(&learned.text), learned);
        }
        for _ in 0..input.number()? {
            let context = input.text()?;
            let list = this.followers.entry(context).or_default();
            for _ in 0..input.number()? {
                let text = input.text()?;
                let (uses, day) = input.uses()?;
                list.push(Follower { text, uses, day });
            }
        }
        for _ in 0..input.number()? {
            this.blocked.insert(input.text()?);
        }
        for _ in 0..input.number()? {
            let pair = (input.text()?, input.text()?);
            this.rejected.insert(pair, input.number()? as u32);
        }
        this.follower_count = this.followers.values().map(Vec::len).sum();
        this.reindex();
        Ok(this)
    }
}

fn learnable_context(word: &str) -> bool {
    word.chars().count() <= 32
        && word.starts_with(char::is_alphabetic)
        && word
            .chars()
            .all(|c| c.is_alphabetic() || c == '\'' || c == '-')
}

/// The value that `count` of `values` do not exceed.
fn lowest(values: &mut [f32], count: usize) -> Option<f32> {
    let at = count.min(values.len()).checked_sub(1)?;
    Some(*values.select_nth_unstable_by(at, f32::total_cmp).1)
}

fn checksum(bytes: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(bytes);
    crc.sum()
}

fn put_number(out: &mut Vec<u8>, mut number: usize) {
    while number >= 0x80 {
        out.push(number as u8 | 0x80);
        number >>= 7;
    }
    out.push(number as u8);
}

fn put_text(out: &mut Vec<u8>, text: &str) {
    put_number(out, text.len());
    out.extend_from_slice(text.as_bytes());
}

fn put_uses(out: &mut Vec<u8>, uses: f32, day: u32) {
    put_number(out, (uses * 16.0).round() as usize);
    put_number(out, day as usize);
}

struct Input<'a>(&'a [u8]);

impl Input<'_> {
    fn byte(&mut self) -> Result<u8> {
        let (&first, rest) = self
            .0
            .split_first()
            .context("the typing history ends early")?;
        self.0 = rest;
        Ok(first)
    }

    fn number(&mut self) -> Result<usize> {
        let mut number = 0_u64;
        for shift in (0..35).step_by(7) {
            let byte = self.byte()?;
            number |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Ok(usize::try_from(number)?);
            }
        }
        anyhow::bail!("the typing history has a number that never ends")
    }

    fn text(&mut self) -> Result<String> {
        let len = self.number()?;
        ensure!(len <= self.0.len(), "the typing history ends early");
        let (text, rest) = self.0.split_at(len);
        self.0 = rest;
        Ok(std::str::from_utf8(text)?.to_owned())
    }

    fn uses(&mut self) -> Result<(f32, u32)> {
        Ok((self.number()? as f32 / 16.0, self.number()? as u32))
    }
}
