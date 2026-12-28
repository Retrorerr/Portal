//! What the taps of one word were meant to say.
//!
//! A beam search walks the word lists one tap at a time. Every reading has a
//! cost, in nats: how far the fingers landed from its letters, what was left
//! out, added or swapped, and how rare the word is.

use super::lexicon::{fold, fold_char, is_apostrophe, normalised, Lexicon, Node, Trie};
use super::{Candidate, Context, Decoded, Engine, Geometry, Kind, Strength, Tap};
use std::collections::{BinaryHeap, HashMap};

/// Longer than this is no word.
const MAX_TAPS: usize = 48;

/// Spread of the taps around a key, in key sizes.
const SIGMA_X: f32 = 0.45;
const SIGMA_Y: f32 = 0.42;

/// Nats per step of the lists' 0 to 255 frequency.
const RARITY: f32 = 0.05;

/// A wrong letter from anywhere on the keyboard, and a vowel for a vowel.
const WRONG: f32 = 6.0;
const WRONG_VOWEL: f32 = 4.2;
const EXTRA: f32 = 4.6;
const EXTRA_DOUBLE: f32 = 2.6;
const MISSING: f32 = 4.0;
const MISSING_DOUBLE: f32 = 1.8;
const SWAPPED: f32 = 2.8;
/// On top, when the very first letter is not the one typed.
const FIRST: f32 = 1.2;
const SPACE_MISSED: f32 = 3.0;
const SPACE_SLIPPED: f32 = 1.6;
/// An accent or apostrophe left out.
const PLAIN: f32 = 0.3;
const COMPLETION: f32 = 1.6;
const COMPLETION_LETTER: f32 = 0.35;

/// Readings kept per tap: whole words, and second words after a lost space.
const BEAM: usize = 90;
const SPLIT_BEAM: usize = 24;
/// Readings this much worse than the best are dropped.
const BEAM_WIDTH: f32 = 14.0;

/// Weight of what usually follows the previous word.
const CONTEXT: f32 = 1.0;
/// What a word of another language than the one being written costs.
const FOREIGN: f32 = 4.0;

/// One folded letter and its tap: `ß` gives two.
struct Step {
    ch: char,
    tap: Tap,
}

#[derive(Clone, Copy)]
struct Reading {
    node: Node,
    source: u8,
    label: u8,
    edits: u8,
    /// 1 + the index of the first word, after a lost space.
    first: u16,
    cost: f32,
    /// The cost with the most usual word still possible.
    hope: f32,
}

impl Reading {
    const fn place(&self) -> (u16, u8, Node) {
        (self.first, self.source, self.node)
    }
}

struct FirstWord {
    text: String,
    /// Touches, edits and rarity.
    cost: f32,
    frequency: u8,
    slipped: bool,
}

/// A finished reading.
struct Found {
    text: String,
    kind: Kind,
    cost: f32,
    frequency: u8,
    /// Whether the reading may be written without asking, as far as its own
    /// making goes.
    sure: bool,
}

fn is_vowel(ch: char) -> bool {
    matches!(ch, 'a' | 'e' | 'i' | 'o' | 'u' | 'y')
}

/// Square distance from a tap to where a letter lives, in nats.
fn touch(geometry: &Geometry, folded: &[(char, usize)], letter: char, tap: &Tap) -> f32 {
    folded
        .iter()
        .filter(|(ch, _)| *ch == letter)
        .map(|&(_, at)| {
            let key = &geometry.keys[at];
            let x = (tap.x - key.x) / key.width.max(1e-3) / SIGMA_X;
            let y = (tap.y - key.y) / key.height.max(1e-3) / SIGMA_Y;
            0.5 * x.mul_add(x, y * y)
        })
        .fold(f32::INFINITY, f32::min)
}

/// The keys by the letter they are filed under.
pub(super) fn folded_keys(geometry: &Geometry) -> Vec<(char, usize)> {
    let mut folded = Vec::with_capacity(geometry.keys.len());
    for (at, key) in geometry.keys.iter().enumerate() {
        let mut first = true;
        fold_char(key.ch, |c| {
            if std::mem::take(&mut first) {
                folded.push((c, at));
            }
        });
    }
    folded
}

struct Search<'a> {
    engine: &'a Engine,
    steps: &'a [Step],
    tries: &'a [Trie<'a>],
    /// Per trie, the cost of each label for each step.
    touches: Vec<Vec<f32>>,
    /// How far down towards the space bar each step landed, if that far.
    slips: Vec<Option<f32>>,
    firsts: Vec<FirstWord>,
    max_edits: u8,
}

impl<'a> Search<'a> {
    fn new(engine: &'a Engine, steps: &'a [Step], tries: &'a [Trie<'a>]) -> Self {
        let geometry = &engine.geometry;
        let folded = folded_keys(geometry);
        let touches = tries
            .iter()
            .map(|trie| {
                let mut costs = Vec::with_capacity(steps.len() * trie.labels().len());
                for step in steps {
                    for &letter in trie.labels() {
                        costs.push(Self::letter_cost(geometry, &folded, step, letter));
                    }
                }
                costs
            })
            .collect();
        let bottom = geometry
            .keys
            .iter()
            .map(|key| key.y)
            .fold(f32::NEG_INFINITY, f32::max);
        let slips = steps
            .iter()
            .map(|step| {
                let key = geometry.keys.iter().find(|key| {
                    key.ch == step.tap.ch && key.y > key.height.mul_add(-0.5, bottom)
                })?;
                if step.tap.exact || geometry.space_top <= key.y {
                    return None;
                }
                Some((step.tap.y - key.y) / key.height.max(1e-3))
            })
            .collect();
        let max_edits = match steps.len() {
            0..=3 => 1,
            4..=7 => 2,
            _ => 3,
        };
        Self {
            engine,
            steps,
            tries,
            touches,
            slips,
            firsts: Vec::new(),
            max_edits,
        }
    }

    fn letter_cost(
        geometry: &Geometry,
        folded: &[(char, usize)],
        step: &Step,
        letter: char,
    ) -> f32 {
        if step.tap.exact {
            return if step.ch == letter {
                0.0
            } else {
                f32::INFINITY
            };
        }
        let near = touch(geometry, folded, letter, &step.tap);
        if step.ch == letter {
            // The keyboard took it for this key, so it cannot be far off.
            return if near.is_finite() { near.min(1.5) } else { 0.0 };
        }
        let wrong = if is_vowel(step.ch) && is_vowel(letter) {
            WRONG_VOWEL
        } else {
            WRONG
        };
        // Being next to the letter still counts for a slip across two keys.
        near.min((0.15 * near.min(12.0)).mul_add(1.0, wrong - 0.9))
    }

    fn touch(&self, source: u8, step: usize, label: u8) -> f32 {
        let source = usize::from(source);
        let labels = self.tries[source].labels().len();
        self.touches[source][step * labels + usize::from(label)]
    }

    fn extra_cost(&self, at: usize) -> f32 {
        let step = &self.steps[at];
        if step.tap.exact {
            return f32::INFINITY;
        }
        let same = |other: Option<&Step>| other.is_some_and(|other| other.ch == step.ch);
        if same(at.checked_sub(1).and_then(|at| self.steps.get(at))) {
            return EXTRA_DOUBLE;
        }
        // A finger that brushed the neighbour of the letter next to it.
        let close = |other: Option<&Step>| {
            let Some(key) = self.engine.geometry.keys.first() else {
                return false;
            };
            other.is_some_and(|other| {
                (other.tap.x - step.tap.x).abs() < key.width * 1.25
                    && (other.tap.y - step.tap.y).abs() < key.height * 0.6
            })
        };
        let brushed = close(at.checked_sub(1).and_then(|at| self.steps.get(at)))
            || close(self.steps.get(at + 1));
        let first = if at == 0 { FIRST } else { 0.0 };
        first + if brushed { EXTRA - 0.8 } else { EXTRA }
    }

    /// The readings of one more tap, `layers[at]` into the two layers after.
    fn advance(
        &self,
        at: usize,
        from: &[Reading],
        next: &mut Vec<Reading>,
        after: &mut Vec<Reading>,
    ) {
        let best = from.iter().map(|r| r.hope).fold(f32::INFINITY, f32::min);
        let limit = best + BEAM_WIDTH;
        let extra = self.extra_cost(at);
        let two = at + 1 < self.steps.len();
        let swappable = two && !self.steps[at].tap.exact && !self.steps[at + 1].tap.exact;
        for reading in from {
            let trie = &self.tries[usize::from(reading.source)];
            let rarest = |frequency: u8| RARITY * f32::from(255 - frequency);
            let edits_left = reading.first == 0 && reading.edits < self.max_edits;
            let opening = if reading.node.depth == 0 { FIRST } else { 0.0 };
            if edits_left {
                let hope = reading.hope + extra;
                if hope < limit {
                    next.push(Reading {
                        cost: reading.cost + extra,
                        hope,
                        edits: reading.edits + 1,
                        ..*reading
                    });
                }
            }
            trie.children(reading.node, |label, node, frequency| {
                let rarity = rarest(frequency);
                let touched = self.touch(reading.source, at, label);
                let same = self.steps[at].ch == trie.labels()[usize::from(label)];
                let opened = if same { 0.0 } else { opening * 0.5 };
                let cost = reading.cost + touched + opened;
                if cost + rarity < limit {
                    let far = touched > 4.0 && !same;
                    if !far || edits_left {
                        next.push(Reading {
                            node,
                            label,
                            cost,
                            hope: cost + rarity,
                            edits: reading.edits + u8::from(far),
                            ..*reading
                        });
                    }
                }
                if !edits_left {
                    return;
                }
                // This letter was left out, and the tap is the one after it.
                let doubled = label == reading.label && reading.node.depth > 0;
                let missing = if doubled {
                    MISSING_DOUBLE
                } else {
                    MISSING + opening
                };
                let missed = reading.cost + missing;
                if missed + rarity < limit {
                    trie.children(node, |label, node, frequency| {
                        let touched = self.touch(reading.source, at, label);
                        let missing = if doubled || same && touched < 1.5 {
                            // The letter typed is there, only later.
                            0.0
                        } else {
                            0.2
                        };
                        let cost = missed + touched + missing;
                        let hope = cost + rarest(frequency);
                        if hope < limit && touched < 4.0 {
                            next.push(Reading {
                                node,
                                label,
                                cost,
                                hope,
                                edits: reading.edits + 1,
                                ..*reading
                            });
                        }
                    });
                }
                if !swappable {
                    return;
                }
                let early = self.touch(reading.source, at + 1, label);
                let swapped = reading.cost + SWAPPED + early + opening * 0.4;
                if early < 3.0 && swapped + rarity < limit {
                    trie.children(node, |label, node, frequency| {
                        let late = self.touch(reading.source, at, label);
                        let cost = swapped + late;
                        let hope = cost + rarest(frequency);
                        if late < 3.0 && hope < limit {
                            after.push(Reading {
                                node,
                                label,
                                cost,
                                hope,
                                edits: reading.edits + 1,
                                ..*reading
                            });
                        }
                    });
                }
            });
        }
    }

    /// Reads a lost space at `at`: before that tap, or in its place.
    fn split(&mut self, at: usize, layer: &mut Vec<Reading>, after: &mut Vec<Reading>) {
        // Good first words, whichever list they are from.
        let mut firsts: Vec<(FirstWord, u8)> = Vec::new();
        for reading in layer.iter().take(24) {
            let trie = &self.tries[usize::from(reading.source)];
            if reading.first != 0 || reading.edits > 1 || !trie.is_end(reading.node) {
                continue;
            }
            for word in trie.words(reading.node) {
                let letters = reading.node.depth;
                if word.offensive || !stands_alone(&word.text, letters) || word.frequency < 70 {
                    continue;
                }
                let plain = f32::from(u8::from(word.text.contains('\''))) * PLAIN;
                let first = FirstWord {
                    cost: reading.cost + plain + RARITY * f32::from(255 - word.frequency),
                    frequency: word.frequency,
                    text: word.text,
                    slipped: false,
                };
                firsts.push((first, reading.source));
            }
        }
        firsts.sort_by(|a, b| a.0.cost.total_cmp(&b.0.cost));
        firsts.dedup_by(|a, b| a.0.text == b.0.text);
        let exact = self.steps[at].tap.exact;
        for (first, source) in firsts.into_iter().take(3) {
            let root = self.tries[usize::from(source)].root();
            let mut start = |lost: f32, slipped: bool, layer: &mut Vec<Reading>| {
                let cost = first.cost + lost;
                self.firsts.push(FirstWord {
                    text: first.text.clone(),
                    slipped,
                    ..first
                });
                layer.push(Reading {
                    node: root,
                    source,
                    label: 0,
                    edits: 0,
                    first: self.firsts.len() as u16,
                    cost,
                    hope: cost,
                });
            };
            if at + 1 < self.steps.len() || !exact {
                start(SPACE_MISSED, false, layer);
            }
            if let Some(low) = self.slips[at].filter(|_| at + 1 < self.steps.len()) {
                // At the space bar's edge it is as good as a space.
                let off = (0.5 - low).max(0.0) / SIGMA_Y;
                start(SPACE_SLIPPED + 0.5 * off * off, true, after);
            }
        }
    }

    fn run(&mut self) -> Vec<Reading> {
        let count = self.steps.len();
        let mut layer: Vec<Reading> = self
            .tries
            .iter()
            .enumerate()
            .map(|(source, trie)| {
                let rarity = RARITY * f32::from(255 - trie.best(trie.root()));
                Reading {
                    node: trie.root(),
                    source: source as u8,
                    label: 0,
                    edits: 0,
                    first: 0,
                    cost: 0.0,
                    hope: rarity,
                }
            })
            .collect();
        let (mut next, mut after) = (Vec::with_capacity(2048), Vec::with_capacity(512));
        for at in 0..count {
            next.clear();
            next.append(&mut after);
            if at > 0 {
                self.split(at, &mut layer, &mut next);
            }
            self.advance(at, &layer, &mut next, &mut after);
            prune(&mut next);
            std::mem::swap(&mut layer, &mut next);
            if layer.is_empty() && after.is_empty() {
                break;
            }
        }
        layer
    }
}

/// Only "a" and "I" are words of one letter.
fn stands_alone(text: &str, letters: u8) -> bool {
    letters > 1 || !text.is_ascii() || matches!(text, "a" | "I")
}

/// Keeps the best readings, one per place.
fn prune(layer: &mut Vec<Reading>) {
    let best = layer.iter().map(|r| r.hope).fold(f32::INFINITY, f32::min);
    layer.retain(|r| r.hope < best + BEAM_WIDTH);
    layer.sort_unstable_by(|a, b| {
        let order = a.place().cmp(&b.place());
        order.then_with(|| a.cost.total_cmp(&b.cost))
    });
    layer.dedup_by_key(|r| r.place());
    layer.sort_unstable_by(|a, b| a.hope.total_cmp(&b.hope));
    let (mut whole, mut split) = (0, 0);
    layer.retain(|r| {
        let (count, most) = if r.first == 0 {
            (&mut whole, BEAM)
        } else {
            (&mut split, SPLIT_BEAM)
        };
        *count += 1;
        *count <= most
    });
}

/// Longer words that begin as typed, or nearly.
fn complete(search: &Search<'_>, layer: &[Reading], limit: usize, found: &mut Vec<Found>) {
    #[derive(PartialEq)]
    struct Waiting {
        cost: f32,
        base: f32,
        extra: u8,
        source: u8,
        node: Node,
        text: Option<(String, u8)>,
    }
    impl Eq for Waiting {}
    impl PartialOrd for Waiting {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }
    impl Ord for Waiting {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            other.cost.total_cmp(&self.cost)
        }
    }
    let price = |base: f32, extra: u8, frequency: u8| {
        COMPLETION_LETTER.mul_add(f32::from(extra), base) + RARITY * f32::from(255 - frequency)
    };
    let mut waiting = BinaryHeap::new();
    for reading in layer.iter().filter(|r| r.first == 0 && r.node.depth > 0) {
        waiting.push(Waiting {
            cost: reading.hope + COMPLETION,
            base: reading.cost + COMPLETION,
            extra: 0,
            source: reading.source,
            node: reading.node,
            text: None,
        });
    }
    let mut count = 0;
    for _ in 0..400 {
        let Some(top) = waiting.pop() else { break };
        if let Some((text, frequency)) = top.text {
            count += 1;
            found.push(Found {
                text,
                kind: Kind::Completion,
                cost: top.cost,
                frequency,
                sure: false,
            });
            if count >= limit {
                break;
            }
            continue;
        }
        let trie = &search.tries[usize::from(top.source)];
        let extra = top.extra + 1;
        trie.children(top.node, |_, node, best| {
            let mut push = |cost, text| {
                waiting.push(Waiting {
                    cost,
                    base: top.base,
                    extra,
                    source: top.source,
                    node,
                    text,
                });
            };
            if trie.is_end(node) {
                for word in trie.words(node).into_iter().filter(|word| !word.offensive) {
                    let cost = price(top.base, extra, word.frequency);
                    push(cost, Some((word.text, word.frequency)));
                }
            }
            push(price(top.base, extra, best), None);
        });
    }
}

/// Whether the user would be surprised to see `typed` changed at all.
fn is_deliberate(typed: &str) -> bool {
    let inside = |c: char| c.is_numeric() || !(c.is_alphabetic() || is_apostrophe(c) || c == '-');
    typed.chars().any(inside) || typed.chars().skip(1).any(char::is_uppercase)
}

/// Whether some enabled list, the user or common use knows `typed` as it is.
fn is_known(engine: &Engine, typed: &str) -> bool {
    let known = |word: &str| {
        engine.user.knows(word)
            || engine
                .lexicons
                .iter()
                .any(|list| list.contains_ignoring_case(word))
    };
    if known(typed) || super::starters::is_term(&normalised(typed)) {
        return true;
    }
    let typed = normalised(typed);
    if let Some(owner) = typed.strip_suffix("'s") {
        return known(owner) || super::starters::is_term(owner);
    }
    typed.contains('-') && typed.split('-').all(|part| !part.is_empty() && known(part))
}

/// A form the lists have as a word, though the apostrophe is what is meant
/// ("cant"): only when the full form is far more usual, and never where the
/// plain one is a word people do write.
fn wants_apostrophe(typed: &str, plain: Option<u8>, full: &str, frequency: u8) -> bool {
    const REAL: [&str; 10] = [
        "ill", "well", "were", "id", "its", "hell", "shell", "wed", "shed", "lets",
    ];
    full.contains('\'')
        && frequency >= 130
        && plain.is_none_or(|plain| frequency >= plain.saturating_add(60))
        && !REAL.contains(&typed)
}

/// How much worse than the typed letters a word may fit and still be written.
fn tolerance(letters: usize, strength: Strength) -> f32 {
    let base = match letters {
        0 | 1 => return 0.0,
        2 => 5.0,
        3 => 7.0,
        4 => 9.2,
        5 => 11.0,
        6 => 12.5,
        7 => 13.5,
        _ => 0.8_f32.mul_add(letters as f32 - 8.0, 14.5),
    };
    base * match strength {
        Strength::Off => 0.0,
        Strength::Gentle => 0.72,
        Strength::Standard => 1.0,
        Strength::Strong => 1.2,
    }
}

/// "sooooo" is meant that way; "helllo" is not, nor are three slips that
/// happened to end on one key.
fn is_drawn_out(engine: &Engine, taps: &[Tap], typed: &str, corrected: &str) -> bool {
    let letters: Vec<char> = typed.chars().collect();
    let size = engine.geometry.keys.first().map_or(1.0, |key| key.width);
    let again = |a: &Tap, b: &Tap| a.ch == b.ch && (a.x - b.x).hypot(a.y - b.y) < 0.4 * size;
    if !taps
        .windows(3)
        .any(|w| again(&w[0], &w[1]) && again(&w[1], &w[2]))
    {
        return false;
    }
    let squeeze = |text: &str| {
        let mut letters: Vec<char> = text.chars().collect();
        letters.dedup();
        letters
    };
    letters.windows(4).any(|w| w.iter().all(|&c| c == w[0]))
        || letters.len() < 5
        || squeeze(typed) != squeeze(corrected)
}

fn literal(typed: &str) -> Decoded {
    Decoded {
        candidates: vec![Candidate {
            text: typed.to_owned(),
            kind: Kind::Typed,
            score: 0.0,
        }],
        autocorrect: None,
    }
}

/// Reads one word. The text must be in the case it was typed in, except under
/// caps lock, where the caller passes lowercase and puts the capitals back:
/// capitals after the first letter are otherwise taken as meant.
pub fn decode_taps(engine: &Engine, taps: &[Tap], context: &Context, limit: usize) -> Decoded {
    let typed: String = taps.iter().map(|tap| tap.ch).collect();
    let mut answer = literal(&typed);
    if taps.len() > MAX_TAPS || taps.is_empty() {
        return answer;
    }
    let deliberate = is_deliberate(&typed);
    if deliberate && !typed.chars().all(char::is_alphabetic) {
        return answer;
    }
    let mut steps: Vec<Step> = Vec::with_capacity(taps.len() + 1);
    for tap in taps {
        fold_char(tap.ch, |ch| steps.push(Step { ch, tap: *tap }));
    }
    if steps.is_empty() {
        return answer;
    }

    let mut tries: Vec<Trie<'_>> = engine.lexicons.iter().map(|list| list.trie()).collect();
    if engine.user.index_len() > 0 {
        tries.push(Trie::Learned {
            user: &engine.user,
            day: context.day,
        });
    }
    let known = is_known(engine, &typed);
    let mut search = Search::new(engine, &steps, &tries);
    let folded: String = steps.iter().map(|step| step.ch).collect();
    let own: f32 = if tries.is_empty() {
        0.0
    } else {
        own_cost(engine, &steps)
    };

    let layer = search.run();
    let mut found = collect(&search, &layer, &folded, context);
    complete(&search, &layer, limit.max(4) + 4, &mut found);

    let mut followers: HashMap<String, f32> = HashMap::new();
    for (text, strength) in super::starters::followers(engine, context) {
        followers.insert(normalised(&text), strength);
    }
    refine(engine, taps, &typed, context, &followers, &mut found);

    let normal = normalised(&typed);
    let allowed = tolerance(steps.len(), context.strength);
    let plain = engine
        .lexicons
        .iter()
        .filter_map(|list| list.frequency_ignoring_case(&typed))
        .max();
    let typed_cost = if known {
        let frequency = engine.user.frequency(&typed, context.day);
        let frequency = plain.max(frequency).unwrap_or(60);
        let bonus = followers.get(&normal).copied().unwrap_or(0.0);
        own + RARITY * f32::from(255 - frequency) - CONTEXT * bonus
    } else {
        own + tolerance(steps.len(), Strength::Standard)
    };

    let chosen = if deliberate {
        None
    } else {
        let typed = Typed {
            taps,
            text: &typed,
            known,
            plain,
        };
        choose(engine, &typed, context.strength, own + allowed, &found)
    };

    answer.candidates.clear();
    answer.candidates.push(Candidate {
        text: typed.clone(),
        kind: Kind::Typed,
        score: -typed_cost,
    });
    for word in found {
        if answer
            .candidates
            .iter()
            .all(|known| known.text != word.text)
        {
            answer.candidates.push(Candidate {
                text: word.text,
                kind: word.kind,
                score: -word.cost,
            });
        }
    }
    let rank = |c: &Candidate| (chosen.as_ref() != Some(&c.text), -c.score);
    answer.candidates.sort_by(|a, b| {
        let (a, b) = (rank(a), rank(b));
        a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1))
    });
    if answer.candidates.len() > limit.max(1) {
        let at = answer.candidates.iter().position(|c| c.kind == Kind::Typed);
        let kept = answer.candidates.swap_remove(at.unwrap_or(0));
        // swap_remove put the last one in its place: set the order right.
        answer.candidates.sort_by(|a, b| {
            let (a, b) = (rank(a), rank(b));
            a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1))
        });
        let most = limit.max(if chosen.is_some() { 2 } else { 1 });
        answer.candidates.truncate(most - 1);
        let at = at.unwrap_or(0).min(answer.candidates.len());
        answer.candidates.insert(at, kept);
    }
    if let Some(first) = answer.candidates.first_mut().filter(|_| chosen.is_some()) {
        // A word one letter short is also the beginning of it.
        if first.kind == Kind::Completion {
            first.kind = Kind::Correction;
        }
    }
    answer.autocorrect = chosen.map(|_| 0);
    answer
}

/// What the typed letters themselves cost.
fn own_cost(engine: &Engine, steps: &[Step]) -> f32 {
    let folded = folded_keys(&engine.geometry);
    steps
        .iter()
        .map(|step| Search::letter_cost(&engine.geometry, &folded, step, step.ch))
        .sum()
}

/// The words the readings of all taps end in.
fn collect(search: &Search<'_>, layer: &[Reading], folded: &str, context: &Context) -> Vec<Found> {
    let mut found = Vec::new();
    for reading in layer {
        let trie = &search.tries[usize::from(reading.source)];
        if reading.node.depth == 0 {
            continue;
        }
        let first = usize::from(reading.first)
            .checked_sub(1)
            .and_then(|at| search.firsts.get(at));
        for word in trie
            .words(reading.node)
            .into_iter()
            .filter(|word| !word.offensive)
        {
            let cost = reading.cost + RARITY * f32::from(255 - word.frequency);
            let Some(first) = first else {
                let exact = fold(&word.text) == folded;
                found.push(Found {
                    kind: if exact { Kind::Exact } else { Kind::Correction },
                    text: word.text,
                    cost,
                    frequency: word.frequency,
                    sure: true,
                });
                continue;
            };
            if !stands_alone(&word.text, reading.node.depth) || word.frequency < 70 {
                continue;
            }
            // Two words are only written unasked when they belong together,
            // or the finger was plainly on its way to the space bar.
            let bond = super::starters::bond(search.engine, &first.text, &word.text, context.day);
            let least = first.frequency.min(word.frequency);
            let whole = first.text.len() > 1 && word.text.len() > 1;
            let usual = if first.slipped { 90 } else { 165 };
            let sure = bond > 0.0 || whole && least >= usual;
            found.push(Found {
                text: format!("{} {}", first.text, word.text),
                kind: Kind::Split,
                cost: cost - 1.5 * bond,
                frequency: least,
                sure,
            });
        }
        // One last letter left out reads as a correction too.
        if reading.first == 0 && reading.edits < search.max_edits && search.steps.len() > 3 {
            trie.children(reading.node, |label, node, _| {
                if !trie.is_end(node) {
                    return;
                }
                let doubled = label == reading.label;
                let missing = if doubled {
                    MISSING_DOUBLE
                } else {
                    MISSING + 1.0
                };
                for word in trie.words(node).into_iter().filter(|word| !word.offensive) {
                    found.push(Found {
                        cost: reading.cost + missing + RARITY * f32::from(255 - word.frequency),
                        kind: Kind::Correction,
                        text: word.text,
                        frequency: word.frequency,
                        sure: true,
                    });
                }
            });
        }
    }
    found
}

/// With several languages, the list of the one being written: that of the word before, else the
/// one on the keys.
fn spoken_list<'a>(engine: &'a Engine, context: &Context) -> Option<&'a Lexicon> {
    let (first, others) = engine.lexicons.split_first()?;
    if others.is_empty() {
        return None;
    }
    for word in [&context.previous, &context.before_previous] {
        if word.is_empty() || first.contains_ignoring_case(word) {
            break;
        }
        if let Some(list) = others.iter().find(|list| list.contains_ignoring_case(word)) {
            return Some(list);
        }
    }
    Some(first)
}

/// Weighs in the context, the accents and what the user wants, sorts, and
/// drops what must not be offered.
fn refine(
    engine: &Engine,
    taps: &[Tap],
    typed: &str,
    context: &Context,
    followers: &HashMap<String, f32>,
    found: &mut Vec<Found>,
) {
    for list in &engine.lexicons {
        if let Some(meant) = list.alias(typed) {
            found.push(Found {
                text: meant.to_owned(),
                kind: if meant.contains(' ') {
                    Kind::Split
                } else {
                    Kind::Correction
                },
                cost: 1.0,
                frequency: 130,
                sure: true,
            });
        }
    }
    let spoken = spoken_list(engine, context);
    let marks = |text: &str| text.chars().filter(|c| !c.is_ascii()).count();
    let typed_marks = marks(typed);
    let typed_apostrophe = typed.contains(is_apostrophe);
    for word in found.iter_mut() {
        if let Some(own) = engine
            .user
            .frequency(&word.text, context.day)
            .filter(|&own| own > word.frequency && word.kind != Kind::Split)
        {
            word.cost -= RARITY * f32::from(own - word.frequency);
            word.frequency = own;
        }
        if word.kind == Kind::Split {
            continue;
        }
        if let Some(strength) = followers.get(&normalised(&word.text)) {
            word.cost -= CONTEXT * strength;
        }
        if spoken.is_some_and(|list| !list.contains_ignoring_case(&word.text))
            && !engine.user.knows(&word.text)
        {
            word.cost += FOREIGN;
        }
        // Accents that were typed count; ones left out hardly do.
        if marks(&word.text) != typed_marks {
            word.cost += if typed_marks > 0 { 3.0 } else { PLAIN };
        }
        if word.text.contains('\'') != typed_apostrophe {
            word.cost += if typed_apostrophe { 2.5 } else { PLAIN };
        }
    }
    if let Some(full) = engine.user.expansion(typed) {
        found.push(Found {
            text: full.to_owned(),
            kind: Kind::Shortcut,
            cost: 0.0,
            frequency: 255,
            sure: true,
        });
    }
    found.retain(|word| {
        let kept = |ch: char| {
            let lower = normalised(&ch.to_string());
            normalised(&word.text).contains(&lower)
        };
        word.cost.is_finite()
            && (word.kind == Kind::Shortcut
                || taps.iter().filter(|tap| tap.exact).all(|tap| kept(tap.ch)))
            && !engine.user.is_blocked(&word.text)
    });
    found.sort_by(|a, b| a.cost.total_cmp(&b.cost));
}

/// The text as it stands, and what is known of it.
struct Typed<'a> {
    taps: &'a [Tap],
    text: &'a str,
    known: bool,
    /// Its frequency in the lists, in any capitals.
    plain: Option<u8>,
}

/// The word to write without asking, if one is clearly meant. The user's own
/// abbreviations are written out even when corrections are off.
fn choose(
    engine: &Engine,
    &Typed {
        taps,
        text: typed,
        known,
        plain,
    }: &Typed<'_>,
    strength: Strength,
    limit: f32,
    found: &[Found],
) -> Option<String> {
    let normal = normalised(typed);
    let accept = |word: &Found| {
        let fine = !engine.user.is_rejected(typed, &word.text) && word.text != typed;
        fine.then(|| word.text.clone())
    };
    if let Some(full) = found.iter().find(|word| word.kind == Kind::Shortcut) {
        return accept(full);
    }
    if strength == Strength::Off {
        return None;
    }
    if normal == "i" {
        return found.iter().find(|word| word.text == "I").and_then(accept);
    }
    if normal.chars().count() < 2 || engine.user.knows(typed) {
        return None;
    }
    if known {
        // The same letters, spelled the only way the lists have them.
        let same = found.iter().filter(|word| word.kind == Kind::Exact);
        let best = same.max_by_key(|word| word.frequency)?;
        let apostrophe = wants_apostrophe(&normal, plain, &best.text, best.frequency);
        // "monday" is only a word with its capital.
        let capital = strength >= Strength::Standard
            && best.frequency >= 90
            && normalised(&best.text) == typed
            && (typed.len() > 2 || !best.text.ends_with(char::is_uppercase))
            && !super::starters::is_term(typed)
            && !engine.lexicons.iter().any(|list| list.contains(typed));
        return if apostrophe || capital {
            accept(best)
        } else {
            None
        };
    }
    let best = found.iter().find(|word| word.kind != Kind::Completion)?;
    let hyphenated = typed.contains('-') && best.kind != Kind::Exact;
    if !best.sure
        || best.cost >= limit
        || hyphenated
        || is_drawn_out(engine, taps, &normal, &best.text)
    {
        return None;
    }
    accept(best)
}
