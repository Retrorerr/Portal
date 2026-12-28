//! Gesture typing: the word a finger drew across the keys.
//!
//! The path is cut into equal steps. A word fits when its keys can be placed
//! along the path in order, each near the point it is placed at, with the
//! stretch between two of them near the straight line from key to key. The best
//! placing is found letter by letter while walking the word list, so words
//! that begin alike share the work and hopeless beginnings end early.

use super::decoder::folded_keys;
use super::lexicon::{fold, normalised, Node, Trie};
use super::{Candidate, Context, Engine, Geometry, Kind, PathPoint};
use std::collections::HashMap;

/// Points the path is cut into.
const POINTS: usize = 48;
/// A row of keys lies this much further apart than its height says.
const ROW: f32 = 1.2;
/// Spread of a path around the key it aims for, and around the line between
/// two of them, in key widths.
const SIGMA_KEY: f32 = 0.42;
const SIGMA_LINE: f32 = 0.42;
/// Where the finger went down and up says more, but is also hasty.
const SIGMA_END: f32 = 0.5;
/// Passing a sharp turn or a stop without a letter there.
const UNEXPLAINED: f32 = 3.0;
/// Nats per step of the lists' 0 to 255 frequency.
const RARITY: f32 = 0.05;
const WIDTH: f32 = 9.0;
/// Worse than this is not a reading, only noise.
const HOPELESS: f32 = 60.0;
const MAX_VISITS: u32 = 150_000;
const NO_KEY: u8 = u8::MAX;

type Row = [f32; POINTS];

/// Buffers kept from one glide to the next.
#[derive(Default)]
pub struct Scratch {
    /// Per letter, where its key is.
    keys: Vec<[f32; 2]>,
    /// Per letter, the cost of placing it at each point.
    near: Vec<Row>,
    /// Per pair of letters, the running cost of the points on the way.
    lines: Vec<Row>,
    lines_known: Vec<bool>,
    rows: Vec<Row>,
}

/// The path in key widths, evenly spaced.
struct Path {
    points: [[f32; 2]; POINTS],
    /// How surely a letter was meant at each point, 0 to 1.
    marked: Row,
    length: f32,
}

fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

impl Path {
    fn new(path: &[PathPoint], width: f32, height: f32) -> Option<Self> {
        let raw: Vec<([f32; 2], f32)> = path
            .iter()
            .map(|p| ([p.x / width, p.y / height * ROW], p.t))
            .filter(|(p, t)| p[0].is_finite() && p[1].is_finite() && t.is_finite())
            .collect();
        let (first, last) = (raw.first()?, raw.last()?);
        let length: f32 = raw.windows(2).map(|w| distance(w[0].0, w[1].0)).sum();
        let mut points = [last.0; POINTS];
        let mut times = [last.1; POINTS];
        points[0] = first.0;
        times[0] = first.1;
        let step = length / (POINTS - 1) as f32;
        let (mut at, mut passed) = (1, 0.0);
        for pair in raw.windows(2) {
            let part = distance(pair[0].0, pair[1].0);
            while at < POINTS - 1 && part > 0.0 && passed + part >= step * at as f32 {
                let share = (step * at as f32 - passed) / part;
                let between = |a: f32, b: f32| share.mul_add(b - a, a);
                points[at] = [
                    between(pair[0].0[0], pair[1].0[0]),
                    between(pair[0].0[1], pair[1].0[1]),
                ];
                times[at] = between(pair[0].1, pair[1].1);
                at += 1;
            }
            passed += part;
        }
        let mut this = Self {
            points,
            marked: [0.0; POINTS],
            length,
        };
        this.mark(&times, step);
        Some(this)
    }

    /// Finds the sharp turns and the stops.
    fn mark(&mut self, times: &Row, step: f32) {
        // Turns are judged over about half a key on either side.
        let reach = ((0.5 / step.max(1e-3)).round() as usize).clamp(1, 6);
        let mut turns = [0.0_f32; POINTS];
        let pace = (times[POINTS - 1] - times[0]) / (POINTS - 1) as f32;
        for at in reach..POINTS - reach {
            let here = self.points[at];
            let (before, after) = (self.points[at - reach], self.points[at + reach]);
            let come = [here[0] - before[0], here[1] - before[1]];
            let go = [after[0] - here[0], after[1] - here[1]];
            let cross = come[0].mul_add(go[1], -come[1] * go[0]);
            let dot = come[0].mul_add(go[0], come[1] * go[1]);
            let turn = cross.atan2(dot).abs();
            turns[at] = ((turn - 0.9) / 1.2).clamp(0.0, 1.0);
            let stay = (times[at + 1] - times[at - 1]) / 2.0;
            if pace > 0.0 && stay > pace * 4.0 {
                turns[at] = turns[at].max(0.7);
            }
        }
        for at in 0..POINTS {
            let around = &turns[at.saturating_sub(reach)..(at + reach + 1).min(POINTS)];
            let most = around.iter().copied().fold(0.0, f32::max);
            let first = turns[at.saturating_sub(reach)..at]
                .iter()
                .all(|&t| t < most);
            if turns[at] > 0.0 && turns[at] >= most && first {
                self.marked[at] = turns[at];
            }
        }
    }
}

impl Scratch {
    fn prepare(&mut self, path: &Path, geometry: &Geometry, width: f32, height: f32) -> Vec<char> {
        let mut letters: Vec<char> = Vec::new();
        self.keys.clear();
        self.near.clear();
        // A letter's own key first, then those that only fold to it (ü to u).
        let mut folded = folded_keys(geometry);
        folded.sort_by_key(|&(ch, at)| geometry.keys[at].ch.to_lowercase().next() != Some(ch));
        for (ch, at) in folded {
            let key = &geometry.keys[at];
            let place = [key.x / width, key.y / height * ROW];
            let costs: Row = std::array::from_fn(|point| {
                let end = point == 0 || point == POINTS - 1;
                let sigma = if end { SIGMA_END } else { SIGMA_KEY };
                let off = distance(path.points[point], place) / sigma;
                0.5 * off * off
            });
            if let Some(known) = letters.iter().position(|&letter| letter == ch) {
                for (cost, other) in self.near[known].iter_mut().zip(costs) {
                    *cost = cost.min(other);
                }
            } else if letters.len() < usize::from(NO_KEY) {
                letters.push(ch);
                self.keys.push(place);
                self.near.push(costs);
            }
        }
        let pairs = letters.len() * letters.len();
        self.lines_known.clear();
        self.lines_known.resize(pairs, false);
        self.lines.resize(pairs, [0.0; POINTS]);
        letters
    }

    /// The cost of each point on the way from one letter to another.
    fn line(&mut self, path: &Path, from: u8, to: u8) -> usize {
        let pair = usize::from(from) * self.keys.len() + usize::from(to);
        if !std::mem::replace(&mut self.lines_known[pair], true) {
            let (a, b) = (self.keys[usize::from(from)], self.keys[usize::from(to)]);
            let along = [b[0] - a[0], b[1] - a[1]];
            let square = along[0].mul_add(along[0], along[1] * along[1]);
            // Points close together are not independent: what counts is how
            // much of the way was off, not in how many pieces.
            let weight = path.length / POINTS as f32 / (2.0 * SIGMA_LINE * SIGMA_LINE);
            self.lines[pair] = std::array::from_fn(|at| {
                let p = path.points[at];
                let dot = (p[0] - a[0]).mul_add(along[0], (p[1] - a[1]) * along[1]);
                let share = if square > 0.0 {
                    (dot / square).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let foot = [share.mul_add(along[0], a[0]), share.mul_add(along[1], a[1])];
                let off = distance(p, foot);
                weight.mul_add(off * off, UNEXPLAINED * path.marked[at])
            });
        }
        pair
    }
}

struct Walk<'a> {
    trie: &'a Trie<'a>,
    source: u8,
    /// Per label, the letter it is on the keyboard.
    letters: Vec<u8>,
    path: &'a Path,
    scratch: &'a mut Scratch,
    found: &'a mut Vec<(f32, u8, Node)>,
    best: &'a mut f32,
    visits: u32,
}

impl Walk<'_> {
    fn below(&mut self, node: Node, last: u8, row: usize) {
        let trie = self.trie;
        trie.children(node, |label, child, best| {
            let letter = self.letters[usize::from(label)];
            if letter == NO_KEY || self.visits >= MAX_VISITS {
                return;
            }
            self.visits += 1;
            let hope = RARITY * f32::from(255 - best);
            let limit = (*self.best + WIDTH).min(HOPELESS) - hope;
            // A doubled letter leaves no trace on the path.
            let next = match last {
                _ if letter == last => row,
                NO_KEY => 0,
                _ => row + 1,
            };
            if letter != last && self.place(last, letter, row, limit) {
                return;
            }
            if trie.is_end(child) {
                let cost = self.scratch.rows[next][POINTS - 1] + hope;
                if cost < limit + hope {
                    self.found.push((cost, self.source, child));
                    // A word further down may be what made the hope so high.
                    let worst = self.scratch.rows[next][POINTS - 1] + RARITY * 195.0;
                    *self.best = self.best.min(worst.max(cost));
                }
            }
            self.below(child, letter, next);
        });
    }

    /// Places `letter` after `last`, which is in `row`; true when no placing is worth going on.
    fn place(&mut self, last: u8, letter: u8, row: usize, limit: f32) -> bool {
        let near = usize::from(letter);
        let mut least = f32::INFINITY;
        if last == NO_KEY {
            // The finger may dither at the first key before it sets off.
            let near = &self.scratch.near[near];
            let weight = self.path.length / POINTS as f32;
            let mut stay = 0.0;
            let first: Row = std::array::from_fn(|at| {
                if at > 0 {
                    stay += weight * near[at] + UNEXPLAINED * self.path.marked[at];
                }
                near[0] + stay
            });
            least = first[0];
            self.scratch.rows[0] = first;
            return least > limit;
        }
        let line = self.scratch.line(self.path, last, letter);
        let Scratch {
            near, lines, rows, ..
        } = &mut *self.scratch;
        let (near, line) = (&near[usize::from(letter)], &lines[line]);
        let (before, after) = rows.split_at_mut(row + 1);
        let (before, after) = (&before[row], &mut after[0]);
        let mut way = before[0];
        after[0] = f32::INFINITY;
        for at in 1..POINTS {
            // The letter takes the point, so its line need not explain it.
            let cost = way.min(before[at]) + near[at];
            after[at] = cost;
            least = least.min(cost);
            way = (way + line[at]).min(before[at]);
        }
        least > limit
    }
}

/// The words a glide may have meant, best first.
pub fn decode_glide(
    engine: &mut Engine,
    path: &[PathPoint],
    context: &Context,
    limit: usize,
) -> Vec<Candidate> {
    let mut scratch = std::mem::take(&mut engine.scratch);
    let found = decode(engine, &mut scratch, path, context, limit);
    engine.scratch = scratch;
    found
}

/// The size most keys have.
fn usual(sizes: impl Iterator<Item = f32>) -> Option<f32> {
    let mut sizes: Vec<f32> = sizes.filter(|size| *size > 0.0).collect();
    sizes.sort_by(f32::total_cmp);
    sizes.get(sizes.len() / 2).copied()
}

fn decode(
    engine: &Engine,
    scratch: &mut Scratch,
    path: &[PathPoint],
    context: &Context,
    limit: usize,
) -> Vec<Candidate> {
    let keys = &engine.geometry.keys;
    let (Some(width), Some(height)) = (
        usual(keys.iter().map(|key| key.width)),
        usual(keys.iter().map(|key| key.height)),
    ) else {
        return Vec::new();
    };
    let Some(path) = Path::new(path, width, height) else {
        return Vec::new();
    };
    let letters = scratch.prepare(&path, &engine.geometry, width, height);
    scratch
        .rows
        .resize(super::lexicon::MAX_WORD + 1, [0.0; POINTS]);

    let mut tries: Vec<Trie<'_>> = engine.lexicons.iter().map(|list| list.trie()).collect();
    if engine.user.index_len() > 0 {
        tries.push(Trie::Learned {
            user: &engine.user,
            day: context.day,
        });
    }
    let mut ends = Vec::new();
    let mut best = f32::INFINITY;
    for (source, trie) in tries.iter().enumerate() {
        let letters = trie
            .labels()
            .iter()
            .map(|label| {
                let at = letters.iter().position(|letter| letter == label);
                at.map_or(NO_KEY, |at| at as u8)
            })
            .collect();
        let mut walk = Walk {
            trie,
            source: source as u8,
            letters,
            path: &path,
            scratch,
            found: &mut ends,
            best: &mut best,
            visits: 0,
        };
        walk.below(trie.root(), NO_KEY, 0);
    }
    ends.sort_by(|a, b| a.0.total_cmp(&b.0));
    ends.truncate(120);
    rank(engine, &tries, &ends, context, limit)
}

/// Turns the ends of the walk into words, with the context weighed in.
fn rank(
    engine: &Engine,
    tries: &[Trie<'_>],
    ends: &[(f32, u8, Node)],
    context: &Context,
    limit: usize,
) -> Vec<Candidate> {
    let followers: HashMap<String, f32> = super::starters::followers(engine, context)
        .into_iter()
        .map(|(text, strength)| (normalised(&text), strength))
        .collect();
    let mut found: Vec<Candidate> = Vec::new();
    for &(hoped, source, node) in ends {
        let trie = &tries[usize::from(source)];
        let shape = RARITY.mul_add(-f32::from(255 - trie.best(node)), hoped);
        for word in trie.words(node).into_iter().filter(|word| !word.offensive) {
            let own = engine.user.frequency(&word.text, context.day);
            let frequency = word.frequency.max(own.unwrap_or(0));
            let bonus = followers.get(&normalised(&word.text)).copied();
            let mut cost = RARITY.mul_add(f32::from(255 - frequency), shape);
            cost -= bonus.unwrap_or(0.0);
            // One letter is a tap, unless it is a word.
            if fold(&word.text).chars().count() == 1 && !matches!(&*word.text, "a" | "I") {
                cost += 4.0;
            }
            if engine.user.is_blocked(&word.text) {
                continue;
            }
            match found.iter_mut().find(|known| known.text == word.text) {
                Some(known) => known.score = known.score.max(-cost),
                None => found.push(Candidate {
                    text: word.text,
                    kind: Kind::Correction,
                    score: -cost,
                }),
            }
        }
    }
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    found.truncate(limit);
    found
}
