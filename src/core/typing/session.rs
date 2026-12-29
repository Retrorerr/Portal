//! What each key does to the text: the word being typed, its correction and what
//! is offered above the keys.
//!
//! Every letter goes in as it is typed, so searches and completions see it at once: to
//! most apps an underlined word is not there yet. A word that changes afterwards is
//! rewritten from the first letter that differs.

use super::shell::Shell;
use super::{decoder, glide, starters, Context, Decoded, Engine, Kind, PathPoint, Strength, Tap};
use crate::core::ime_policy::{FieldFlags, FieldKind};
use std::collections::{HashMap, HashSet, VecDeque};

/// Characters kept from before the caret, enough for a sentence and its context.
const KEEP_BEFORE: usize = 240;
const MAX_SUGGESTIONS: usize = 12;
/// Names of a program that are kept to offer them.
const MAX_SEEN: usize = 300;
/// Two spaces this close together end the sentence.
const DOUBLE_SPACE_MS: u64 = 700;
/// Reports of the text around the caret still under way after our own edits.
const KEEP_STATES: usize = 64;

/// The field with the caret, as its app describes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Field {
    pub kind: FieldKind,
    pub flags: FieldFlags,
    pub private: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// Each is a switch of its own in Portal's settings.
#[allow(clippy::struct_excessive_bools)]
pub struct Settings {
    pub strength: Strength,
    pub suggestions: bool,
    pub auto_caps: bool,
    pub double_space: bool,
    pub undo_with_backspace: bool,
    pub learn: bool,
    pub emoji: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            strength: Strength::Standard,
            suggestions: true,
            auto_caps: true,
            double_space: true,
            undo_with_backspace: true,
            learn: true,
            emoji: true,
        }
    }
}

/// One step towards the app, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Commit(String),
    /// This many presses of `BackSpace`.
    Delete(usize),
    Enter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    Word(Kind),
    Emoji,
    /// The rest of a command line.
    Command,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub text: String,
    pub offer: Offer,
    /// Space writes this one.
    pub applied: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Caps {
    #[default]
    Off,
    /// The next letter.
    Once,
    Lock,
}

/// A correction that `BackSpace` can still take back.
#[derive(Debug)]
struct Undo {
    typed: String,
    corrected: String,
    /// What followed the word, deleted with it.
    ending: String,
}

/// The text before the caret after one of our edits.
#[derive(Debug, Default)]
struct State {
    text: String,
    /// The edit that led here: characters taken away, then text put in.
    deleted: usize,
    added: String,
}

/// When an app reports its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Timing {
    #[default]
    Unknown,
    /// Soon after each edit.
    Prompt,
    /// With the next edit, so the last one is never in it. Chromium's.
    Late,
}

/// The text around the caret, as far as it is known.
#[derive(Debug, Default)]
struct Around {
    /// Up to the word being typed.
    before: String,
    /// What the field has of the word being typed.
    word: String,
    after: String,
    /// `before` starts where the field or paragraph does.
    whole: bool,
    /// Text is selected, and goes with the next key.
    selected: bool,
    /// The app tells what stands here.
    reported: bool,
    /// Texts before the caret that reports may still show, oldest first; the last is the
    /// one there now.
    states: VecDeque<State>,
    timing: Timing,
    /// The last report fitted nothing and was taken for one that was late.
    guessed: bool,
    /// A report that fitted nothing was taken for the latest text. Had it been late, these
    /// texts would follow.
    otherwise: Vec<String>,
}

impl Around {
    /// Remembers the text after an edit, and the edit itself.
    fn note(&mut self, deleted: usize, added: &str) {
        if self.states.is_empty() {
            // What our edits start from, known or not.
            self.states.push_back(State::default());
        }
        self.states.push_back(State {
            text: format!("{}{}", self.before, self.word),
            deleted,
            added: added.to_owned(),
        });
        if self.states.len() > KEEP_STATES {
            self.states.pop_front();
        }
    }

    /// The word is done: from here on it is text like any other.
    fn settle(&mut self) {
        let word = std::mem::take(&mut self.word);
        self.before.push_str(&word);
        self.trim();
    }

    /// Takes `text`, which stands right before the word, into the word.
    fn reopen(&mut self, text: &str) -> bool {
        let Some(rest) = self.before.strip_suffix(text) else {
            return false;
        };
        self.before.truncate(rest.len());
        self.word.insert_str(0, text);
        true
    }

    fn push(&mut self, text: &str) {
        self.selected = false;
        self.before.push_str(text);
        self.trim();
        self.note(0, text);
    }

    fn trim(&mut self) {
        let extra = self.before.chars().count().saturating_sub(KEEP_BEFORE);
        if extra > 0 {
            self.before = self.before.chars().skip(extra).collect();
            self.whole = false;
        }
    }

    fn pop(&mut self, count: usize) {
        for _ in 0..count - usize::from(std::mem::take(&mut self.selected)).min(count) {
            self.before.pop();
            // An app may tell of each one.
            self.note(1, "");
        }
    }

    fn forget(&mut self) {
        *self = Self {
            reported: self.reported,
            timing: self.timing,
            ..Self::default()
        };
    }

    /// The state a report shows that fits none of them, if it was written before our last
    /// edits arrived: what the edits put in must stand at its end.
    fn latest_fit(&self, reported: &str) -> usize {
        let mut fit = 0;
        let mut added = String::new();
        for (at, state) in self.states.iter().enumerate().skip(1) {
            for _ in 0..state.deleted {
                added.pop();
            }
            added.push_str(&state.added);
            let last = at + 1 == self.states.len();
            if reported.ends_with(&added) && !(last && self.timing == Timing::Late) {
                fit = at;
            }
        }
        fit
    }

    /// The text of each state from `at` on, had the app `reported` that one.
    fn replay(&self, reported: &str, mut selected: bool, at: usize) -> Vec<String> {
        let mut text = reported.to_owned();
        let mut texts = vec![text.clone()];
        for state in self.states.iter().skip(at + 1) {
            for _ in usize::from(std::mem::take(&mut selected) && state.deleted > 0)..state.deleted
            {
                text.pop();
            }
            text.push_str(&state.added);
            texts.push(text.clone());
        }
        texts
    }

    /// The app reported state `at`: what stands there now follows from our edits since. False
    /// if the word being typed is not at its end.
    fn adopt(&mut self, reported: &str, selected: bool, at: usize) -> bool {
        let texts = self.replay(reported, selected, at);
        self.states.drain(..at.min(self.states.len()));
        self.states.resize_with(texts.len(), State::default);
        self.selected = selected && texts.len() == 1;
        for (state, text) in self.states.iter_mut().zip(&texts) {
            state.text.clone_from(text);
        }
        let text = texts.last().map_or("", String::as_str);
        let rest = text.strip_suffix(self.word.as_str());
        let kept = rest.is_some();
        rest.unwrap_or(text).clone_into(&mut self.before);
        if !kept {
            self.word.clear();
        }
        self.trim();
        kept
    }
}

/// The word being typed.
#[derive(Debug, Default)]
struct Word {
    taps: Vec<Tap>,
    /// A glide wrote it: shown and deleted as one.
    glided: Option<String>,
    /// Letters of it that were in the field already.
    prefix: String,
    /// The caret is inside a word, where nothing can be guessed.
    inside: bool,
    /// Nobody said what stands before it: it may be the rest of a word.
    blind: bool,
    decoded: Decoded,
}

impl Word {
    fn is_empty(&self) -> bool {
        self.taps.is_empty() && self.glided.is_none()
    }

    fn typed(&self) -> String {
        self.glided
            .clone()
            .unwrap_or_else(|| self.taps.iter().map(|tap| tap.ch).collect())
    }
}

/// How letters reach the field.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The word is corrected when it ends.
    Compose,
    /// As typed, with words to pick.
    Live,
    Shell,
    /// As typed and nothing kept.
    Plain,
}

pub struct Session {
    pub engine: Engine,
    pub settings: Settings,
    pub shell: Shell,
    /// A line began with a program that is not known. It may be new.
    pub unknown_command: bool,
    /// Today, in days since 1970.
    pub day: u32,
    /// Names this desktop uses (programs, apps), lowercase: never corrected.
    names: HashSet<String>,
    /// Names in the program text the caret has been near, the latest last. Many editors tell
    /// of a single line. Never written down.
    seen: VecDeque<String>,
    emoji: HashMap<String, String>,
    field: Field,
    around: Around,
    word: Word,
    /// A picked or glided word wants a space before the next one.
    space_due: bool,
    last_space: Option<u64>,
    undo: Option<Undo>,
    /// The command line typed since the last prompt, while it is known.
    line: Option<String>,
    suggestions: Vec<Suggestion>,
    edits: Vec<Edit>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new(Engine::default())
    }
}

impl Session {
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            settings: Settings::default(),
            shell: Shell::default(),
            unknown_command: false,
            day: 0,
            names: HashSet::new(),
            seen: VecDeque::new(),
            emoji: HashMap::new(),
            field: Field::default(),
            around: Around::default(),
            word: Word::default(),
            space_due: false,
            last_space: None,
            undo: None,
            line: Some(String::new()),
            suggestions: Vec::new(),
            edits: Vec::new(),
        }
    }

    pub fn set_names(&mut self, names: impl IntoIterator<Item = String>) {
        self.names = names.into_iter().map(|name| name.to_lowercase()).collect();
    }

    pub fn set_emoji(&mut self, emoji: HashMap<String, String>) {
        self.emoji = emoji;
    }

    /// What the keyboard shows for `suggestion`.
    pub fn label<'a>(&self, suggestion: &'a Suggestion) -> &'a str {
        match (suggestion.offer, &self.line) {
            (Offer::Command, Some(line)) => Shell::label(line, &suggestion.text),
            _ => &suggestion.text,
        }
    }

    pub fn suggestions(&self) -> &[Suggestion] {
        &self.suggestions
    }

    pub fn field(&self) -> Field {
        self.field
    }

    pub fn is_composing(&self) -> bool {
        !self.word.is_empty()
    }

    /// The edits since the last call, for the app.
    pub fn take_edits(&mut self) -> Vec<Edit> {
        std::mem::take(&mut self.edits)
    }

    fn mode(&self) -> Mode {
        let field = self.field;
        if field.private {
            return Mode::Plain;
        }
        match field.kind {
            FieldKind::Terminal => Mode::Shell,
            FieldKind::Code if self.settings.suggestions => Mode::Live,
            FieldKind::Text | FieldKind::Name if self.settings.suggestions => {
                if field.flags.no_correct {
                    Mode::Live
                } else {
                    Mode::Compose
                }
            }
            _ => Mode::Plain,
        }
    }

    // --- The field ---------------------------------------------------------

    /// Another field, or none.
    pub fn focus(&mut self, field: Field) {
        self.field = field;
        self.forget_word();
        self.around = Around::default();
        self.line = Some(String::new());
        self.refresh();
    }

    /// The same field described anew.
    pub fn describe(&mut self, field: Field) {
        if self.field == field {
            return;
        }
        self.field = field;
        if self.is_composing() && self.mode() != Mode::Compose {
            let text = self.word.typed();
            self.commit(&text);
            self.forget_word();
        }
        self.refresh();
    }

    /// The app tells what stands around the caret.
    pub fn report(&mut self, before: &str, after: &str, selected: bool) {
        // Web editors keep a space at the end of a line this way.
        let before = &before.replace('\u{a0}', " ");
        let around = &mut self.around;
        around.reported = true;
        around.whole = before.chars().count() < KEEP_BEFORE;
        let last = around.states.len().saturating_sub(1);
        // The oldest that fits: a rewritten word goes through the same letters twice.
        let fits = around
            .states
            .iter()
            .position(|state| same_end(&state.text, before));
        let kept = if let Some(at) = fits {
            if at == last && last > 0 {
                around.timing = Timing::Prompt;
            } else if around.guessed {
                around.timing = Timing::Late;
            }
            around.guessed = false;
            around.otherwise.clear();
            if before.len() > around.states[at].text.len() {
                // It tells more than we knew.
                around.adopt(before, selected, at)
            } else {
                around.states.drain(..at);
                around.selected = selected && at == last;
                true
            }
        } else {
            // The caret moved, or something else changed the text. The report may still be
            // older than our last edits: taken for the latest, it would cost them, and every
            // later one would too.
            self.undo = None;
            if around.guessed {
                around.timing = Timing::Prompt;
            } else if around.otherwise.iter().any(|text| same_end(text, before)) {
                around.timing = Timing::Late;
            }
            around.otherwise.clear();
            let at = around.latest_fit(before);
            // Nothing says that it is still the word we were at.
            let elsewhere = (at < last || last == 0) && around.word.is_empty();
            if around.timing == Timing::Prompt {
                around.guessed = false;
                if at < last {
                    around.otherwise = around.replay(before, selected, at);
                }
                around.adopt(before, selected, last) && !elsewhere
            } else {
                around.guessed = at < last;
                around.adopt(before, selected, at) && (at < last || !elsewhere)
            }
        };
        after.clone_into(&mut around.after);
        if kept {
            self.place_word();
        } else {
            self.forget_word();
        }
        self.see_names(before, after);
        self.refresh();
    }

    /// Keeps the names in program text, but not the one at the caret, which may be half typed.
    fn see_names(&mut self, before: &str, after: &str) {
        if self.field.kind != FieldKind::Code {
            return;
        }
        let whole = before
            .rsplit(apart_in_code)
            .skip(1)
            .chain(after.split(apart_in_code).skip(1));
        for name in whole {
            if count(name) < 3 || name.starts_with(|ch: char| ch.is_ascii_digit()) {
                continue;
            }
            match self.seen.iter().position(|seen| seen == name) {
                Some(at) => {
                    self.seen.remove(at);
                }
                None if self.seen.len() == MAX_SEEN => {
                    self.seen.pop_front();
                }
                None => {}
            }
            self.seen.push_back(name.to_owned());
        }
    }

    /// The app starts over with its text field. One that tells what stands there says more
    /// by that.
    pub fn reset(&mut self) {
        if !self.around.reported {
            self.moved();
        }
    }

    /// The caret went somewhere else.
    pub fn moved(&mut self) {
        self.forget_word();
        self.around.forget();
        self.line = None;
        self.refresh();
    }

    /// The keyboard goes away: the word stays as typed.
    pub fn pause(&mut self) {
        self.forget_word();
        self.refresh();
    }

    /// A click, touch or key on the desktop, which may take the caret elsewhere.
    pub fn leave(&mut self) {
        let around = &self.around;
        let empty = around.reported
            && around.whole
            && around.before.is_empty()
            && around.word.is_empty()
            && around.after.is_empty();
        // In an empty field there is nowhere to go.
        if !empty {
            self.moved();
        }
    }

    /// A real key was pressed that may have moved the caret or changed the text. A shell's
    /// line is known again when the key `empties` it.
    pub fn key_sent(&mut self, empties: bool) {
        self.moved();
        if empties {
            self.line = Some(String::new());
            self.refresh();
        }
    }

    fn forget_word(&mut self) {
        self.word = Word::default();
        self.around.settle();
        self.space_due = false;
        self.last_space = None;
        self.undo = None;
    }

    // --- Keys --------------------------------------------------------------

    /// A character key, already in the case the key showed.
    pub fn tap(&mut self, tap: Tap) {
        match self.mode() {
            Mode::Compose if self.belongs_to_word(tap.ch) => self.letter(tap),
            Mode::Compose => self.separator(tap.ch),
            _ => {
                if !tap.ch.is_alphanumeric() && self.space_due {
                    self.space_due = self.space_due && closes(tap.ch, &self.around.before);
                } else {
                    self.due_space();
                }
                self.undo = None;
                self.last_space = None;
                self.commit(tap.ch.encode_utf8(&mut [0; 4]));
            }
        }
        self.refresh();
    }

    fn belongs_to_word(&self, ch: char) -> bool {
        ch.is_alphabetic()
            || is_mark(ch)
            || (!self.word.is_empty() && (ch.is_numeric() || is_apostrophe(ch)))
    }

    fn letter(&mut self, tap: Tap) {
        self.undo = None;
        self.last_space = None;
        if self.word.glided.is_some() {
            // An apostrophe goes on with the glided word, a letter starts another.
            if is_apostrophe(tap.ch) {
                self.word.glided = None;
            } else {
                self.finish(None);
                self.space_due = true;
            }
        }
        if self.word.is_empty() {
            self.begin();
        }
        self.word.taps.push(tap);
        let typed = self.word.typed();
        self.show(&typed);
    }

    /// A new word at the caret.
    fn begin(&mut self) {
        self.due_space();
        self.word = Word::default();
        self.place_word();
    }

    /// What stands around the word being typed.
    fn place_word(&mut self) {
        if self.word.glided.is_some() {
            return;
        }
        let before = &self.around.before;
        let start = before
            .char_indices()
            .rev()
            .take_while(|(_, ch)| ch.is_alphanumeric() || is_mark(*ch) || is_apostrophe(*ch))
            .last()
            .map_or(before.len(), |(at, _)| at);
        before[start..].clone_into(&mut self.word.prefix);
        self.word.inside = starts_word(&self.around.after);
        self.word.blind = before.is_empty() && !self.around.whole;
    }

    fn due_space(&mut self) {
        if std::mem::take(&mut self.space_due) && !ends_blank(&self.around.before) {
            self.commit(" ");
        }
    }

    pub fn glide(&mut self, path: &[PathPoint], caps: Caps) {
        if !matches!(self.mode(), Mode::Compose | Mode::Live) {
            return;
        }
        if self.is_composing() {
            self.finish(None);
            self.space_due = true;
        }
        // Unlike a tapped letter, a glide never goes on with the word before it.
        if self
            .around
            .before
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_alphanumeric() || ".,!?;:".contains(ch))
        {
            self.space_due = true;
        }
        self.undo = None;
        self.last_space = None;
        let context = self.context();
        let mut found = glide::decode_glide(&mut self.engine, path, &context, MAX_SUGGESTIONS);
        for candidate in &mut found {
            candidate.text = match caps {
                Caps::Off => std::mem::take(&mut candidate.text),
                Caps::Once => capitalised(&candidate.text),
                Caps::Lock => candidate.text.to_uppercase(),
            };
        }
        let Some(best) = found.first().map(|candidate| candidate.text.clone()) else {
            self.refresh();
            return;
        };
        self.due_space();
        self.word = Word {
            glided: Some(best.clone()),
            decoded: Decoded {
                candidates: found,
                autocorrect: None,
            },
            ..Word::default()
        };
        if self.mode() == Mode::Live {
            // Nothing is corrected here, so the word is done at once.
            self.finish(None);
            self.space_due = true;
        } else {
            self.show(&best);
        }
        self.refresh();
    }

    pub fn space(&mut self, now: u64) {
        let twice = self
            .last_space
            .take()
            .is_some_and(|at| now.saturating_sub(at) < DOUBLE_SPACE_MS);
        if self.is_composing() {
            self.finish(Some(' '));
            self.last_space = Some(now);
        } else if twice && self.settings.double_space && self.ends_word_and_space() {
            self.undo = None;
            self.space_due = false;
            self.delete(1);
            self.commit(". ");
        } else {
            self.undo = None;
            self.space_due = false;
            self.commit(" ");
            self.last_space = Some(now);
        }
        self.refresh();
    }

    fn ends_word_and_space(&self) -> bool {
        matches!(self.mode(), Mode::Compose | Mode::Live)
            && self.around.before.strip_suffix(' ').is_some_and(|rest| {
                rest.chars()
                    .next_back()
                    .is_some_and(|ch| ch.is_alphanumeric() || ")\"'’”%".contains(ch))
            })
    }

    fn separator(&mut self, ch: char) {
        self.last_space = None;
        if self.is_composing() {
            let glided = self.word.glided.is_some();
            self.finish(Some(ch));
            self.space_due = glided && closes(ch, &self.around.before);
        } else {
            self.undo = None;
            if self.space_due && !closes(ch, &self.around.before) {
                self.due_space();
            }
            self.commit(ch.encode_utf8(&mut [0; 4]));
        }
        self.refresh();
    }

    /// Text that is not typed letter by letter: an emoji, a paste, a snippet.
    pub fn insert(&mut self, text: &str) {
        if self.is_composing() {
            self.finish(None);
            self.space_due = true;
        }
        self.due_space();
        self.undo = None;
        self.last_space = None;
        self.commit(text);
        self.refresh();
    }

    pub fn backspace(&mut self) {
        self.last_space = None;
        if self.is_composing() {
            if self.word.glided.take().is_none() {
                self.word.taps.pop();
            } else {
                self.word.taps.clear();
            }
            let typed = self.word.typed();
            if self.word.is_empty() {
                self.word = Word::default();
            }
            self.show(&typed);
        } else if let Some(undo) = self
            .undo
            .take()
            .filter(|_| self.settings.undo_with_backspace)
        {
            let written = format!("{}{}", undo.corrected, undo.ending);
            if !self.around.reopen(&written) {
                self.delete(count(&written));
            }
            self.engine.user.reject(&undo.typed, &undo.corrected);
            self.commit(&undo.typed);
        } else {
            self.space_due = false;
            self.delete(1);
        }
        self.refresh();
    }

    pub fn enter(&mut self) {
        if self.is_composing() {
            // Enter may send the text at once, too late to take a correction back.
            if self.field.flags.multiline {
                self.finish(Some('\n'));
                if let Some(Edit::Commit(text)) = self.edits.last_mut() {
                    // Enter itself is a key.
                    text.pop();
                    if text.is_empty() {
                        self.edits.pop();
                    }
                }
            } else {
                self.word.decoded.autocorrect = None;
                self.finish(None);
                self.around.push("\n");
            }
        } else {
            self.around.push("\n");
        }
        self.edits.push(Edit::Enter);
        if self.mode() == Mode::Shell {
            if let Some(line) = self.line.replace(String::new()) {
                self.unknown_command |= !self.shell.ran(&line);
            }
        }
        self.forget_word();
        self.refresh();
    }

    // --- Words above the keys ----------------------------------------------

    pub fn pick(&mut self, index: usize) {
        let Some(picked) = self.suggestions.get(index).cloned() else {
            return;
        };
        self.undo = None;
        self.last_space = None;
        match picked.offer {
            Offer::Command => {
                let typed = self.line.clone().unwrap_or_default();
                let rest = self.shell.rest(&typed, &picked.text);
                self.commit(&rest);
            }
            Offer::Emoji => {
                if self.is_composing() {
                    self.word.decoded.autocorrect = None;
                    self.finish(None);
                }
                self.space_due = !ends_blank(&self.around.before);
                self.due_space();
                self.commit(&picked.text);
                self.space_due = true;
            }
            Offer::Word(kind) => {
                let context = self.context();
                let typed = self.word.typed();
                // The letters as typed: those that are in the field already stay there.
                let text = if kind == Kind::Typed {
                    typed.clone()
                } else {
                    picked.text.clone()
                };
                if kind == Kind::Next {
                    self.space_due = true;
                    if self.around.before.is_empty() || ends_opening(&self.around.before) {
                        self.space_due = false;
                    }
                    self.due_space();
                } else {
                    let corrected = self
                        .suggestions
                        .iter()
                        .find(|suggestion| suggestion.applied)
                        .map(|suggestion| suggestion.text.clone());
                    if let (Kind::Typed, Some(corrected)) = (kind, corrected) {
                        self.engine.user.reject(&typed, &corrected);
                    }
                    if kind != Kind::Typed {
                        let prefix = self.replaced_prefix();
                        self.around.reopen(&prefix);
                    }
                }
                self.word = Word::default();
                if kind == Kind::Typed {
                    self.keep(&context, &picked.text);
                }
                self.learn(&context, &picked.text);
                self.commit(&text);
                self.space_due = true;
            }
        }
        self.refresh();
    }

    /// The letters in the field that a picked word stands in for.
    fn replaced_prefix(&self) -> String {
        if self.is_composing() {
            self.word.prefix.clone()
        } else {
            last_word(&self.around.before).to_owned()
        }
    }

    /// Never offer this word again.
    pub fn forget(&mut self, index: usize) {
        if let Some(suggestion) = self.suggestions.get(index) {
            let word = suggestion.text.clone();
            match suggestion.offer {
                Offer::Word(_) => {
                    self.engine.user.forget(&word);
                    self.engine.user.block(&word);
                }
                Offer::Command => self.shell.forget(&word),
                Offer::Emoji => return,
            }
            self.refresh();
        }
    }

    // --- Inner workings ----------------------------------------------------

    /// Makes the word in the field read `text`, from the first letter that differs.
    fn show(&mut self, text: &str) {
        let shown: Vec<char> = self.around.word.chars().collect();
        let wanted: Vec<char> = text.chars().collect();
        let mut same = shown
            .iter()
            .zip(&wanted)
            .take_while(|(one, other)| one == other)
            .count();
        // An accent goes with its letter.
        while same > 0
            && [shown.get(same), wanted.get(same)]
                .into_iter()
                .flatten()
                .any(|ch| is_mark(*ch))
        {
            same -= 1;
        }
        let extra = shown.len() - same;
        if extra > 0 {
            self.press_backspace(extra);
            for _ in 0..extra {
                self.around.word.pop();
                self.around.note(1, "");
            }
        }
        if same < wanted.len() {
            let rest: String = wanted[same..].iter().collect();
            self.around.word.push_str(&rest);
            self.around.selected = false;
            self.around.note(0, &rest);
            // One step for the app where it can be one.
            if let Some(Edit::Commit(last)) = self.edits.last_mut() {
                last.push_str(&rest);
            } else {
                self.edits.push(Edit::Commit(rest));
            }
        }
    }

    fn press_backspace(&mut self, count: usize) {
        if let Some(Edit::Delete(last)) = self.edits.last_mut() {
            *last += count;
        } else {
            self.edits.push(Edit::Delete(count));
        }
    }

    /// Text for good, in place of the word being typed.
    fn commit(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.show(text);
        self.around.settle();
        if let Some(line) = &mut self.line {
            line.push_str(text);
        }
    }

    fn delete(&mut self, count: usize) {
        self.press_backspace(count);
        self.around.pop(count);
        if let Some(line) = &mut self.line {
            for _ in 0..count {
                line.pop();
            }
        }
    }

    /// The word ends, by `ending` if a key ended it. Corrects and learns.
    fn finish(&mut self, ending: Option<char>) {
        let context = self.context();
        let typed = self.word.typed();
        let meant = self.correction(&typed);
        let doubtful = meant.is_some();
        let corrected = meant.filter(|_| {
            ending.is_some_and(|ch| ch.is_whitespace() || ".,!?;:)\"'”’…".contains(ch))
        });
        let ending = ending.map_or_default(String::from);
        let written = corrected.clone().unwrap_or_else(|| typed.clone());
        // A slip that got through is not a word to remember.
        let sure = corrected.is_some() || !doubtful;
        if sure && self.word.prefix.is_empty() && !self.word.inside && !self.word.blind {
            self.learn(&context, &written);
        }
        self.word = Word::default();
        self.commit(&format!("{written}{ending}"));
        self.undo = corrected.map(|corrected| Undo {
            typed,
            corrected,
            ending,
        });
    }

    /// What stands in for `typed` when the word ends, if anything.
    fn correction(&self, typed: &str) -> Option<String> {
        if self.word.glided.is_some()
            || self.word.inside
            || self.word.blind
            || !self.word.prefix.is_empty()
            || looks_like_code(last_line(&self.around.before))
        {
            return None;
        }
        let candidate = self
            .word
            .decoded
            .candidates
            .get(self.word.decoded.autocorrect?)?;
        // An abbreviation the user made is a wish, not a correction.
        if self.settings.strength == Strength::Off && candidate.kind != Kind::Shortcut {
            return None;
        }
        // A name of something on this system is meant, unless its letters only changed places:
        // "tset" is a program too.
        if self.names.contains(&typed.to_lowercase()) && !same_letters(typed, &candidate.text) {
            return None;
        }
        let fitted = fit_case(&candidate.text, typed);
        (fitted != typed).then_some(fitted)
    }

    fn learn(&mut self, context: &Context, word: &str) {
        if !self.settings.learn
            || self.field.private
            || self.field.kind == FieldKind::Code
            || looks_like_code(last_line(&self.around.before))
        {
            return;
        }
        // The capital of a sentence's first word is not the word's own.
        let lower = word.to_lowercase();
        let plain = context.sentence_start
            && self
                .engine
                .lexicons
                .iter()
                .any(|lexicon| lexicon.contains(&lower));
        self.engine
            .user
            .observe(context, if plain { &lower } else { word }, self.day);
    }

    /// A word no list has, picked as it was typed, is one the user wants known.
    fn keep(&mut self, context: &Context, word: &str) {
        let lower = word.to_lowercase();
        let known = |word: &str| self.engine.lexicons.iter().any(|list| list.contains(word));
        if self.settings.learn && !self.field.private && !known(word) && !known(&lower) {
            // Its capital may be the sentence's.
            let word = if context.sentence_start && word == capitalised(&lower) {
                &lower
            } else {
                word
            };
            self.engine.user.add(word, None);
        }
    }

    /// The words before the one at the caret.
    fn context(&self) -> Context {
        let before = &self.around.before;
        let before = before
            .strip_suffix(self.word.prefix.as_str())
            .unwrap_or(before);
        let sentence = last_sentence(before);
        let mut words = sentence
            .split(|ch: char| !(ch.is_alphanumeric() || is_apostrophe(ch) || is_mark(ch)))
            .filter(|word| !word.is_empty())
            .rev();
        let previous = words.next().unwrap_or_default().to_owned();
        Context {
            before_previous: words.next().unwrap_or_default().to_owned(),
            sentence_start: previous.is_empty() && self.starts_sentence(before),
            previous,
            strength: self.settings.strength,
            day: self.day,
        }
    }

    fn starts_sentence(&self, before: &str) -> bool {
        if before.trim().is_empty() {
            return self.around.whole || before.contains('\n');
        }
        last_sentence(before).trim().is_empty()
    }

    /// The case of the next letter.
    pub fn caps(&self) -> Caps {
        if self.field.flags.uppercase {
            return Caps::Lock;
        }
        let kind = self.field.kind;
        if !self.settings.auto_caps
            || self.field.flags.no_caps
            || self.field.private
            || self.is_composing()
            || !matches!(kind, FieldKind::Text | FieldKind::Name)
        {
            return Caps::Off;
        }
        let before = &self.around.before;
        let each_word = kind == FieldKind::Name || self.field.flags.titlecase;
        let blank = self.space_due || ends_blank(before) || ends_opening(before);
        let begins = if each_word {
            blank || (before.is_empty() && self.around.whole)
        } else {
            (blank || before.is_empty())
                && self.starts_sentence(before.trim_end_matches(|ch: char| "([{\"“¿¡".contains(ch)))
        };
        if begins && !looks_like_code(last_line(before)) {
            Caps::Once
        } else {
            Caps::Off
        }
    }

    /// Looks up the words above the keys again; also after a list, a word or a setting changed.
    pub fn refresh(&mut self) {
        self.suggestions.clear();
        if !self.settings.suggestions {
            return;
        }
        match self.mode() {
            Mode::Plain => {}
            Mode::Shell => {
                if let Some(line) = &self.line {
                    self.suggestions = self
                        .shell
                        .suggest(line, MAX_SUGGESTIONS)
                        .into_iter()
                        .map(|text| Suggestion {
                            text,
                            offer: Offer::Command,
                            applied: false,
                        })
                        .collect();
                }
            }
            Mode::Compose | Mode::Live => self.suggest_words(),
        }
    }

    fn suggest_words(&mut self) {
        if self.word.glided.is_some() {
            let decoded = &self.word.decoded;
            self.suggestions = decoded
                .candidates
                .iter()
                .enumerate()
                .map(|(at, candidate)| Suggestion {
                    text: candidate.text.clone(),
                    offer: Offer::Word(candidate.kind),
                    applied: at == 0,
                })
                .collect();
            self.suggest_emoji();
            return;
        }
        if self.word.is_empty() {
            let word = last_word(&self.around.before);
            let at_end = !self.space_due
                && !self.around.selected
                && !word.is_empty()
                && !starts_word(&self.around.after);
            if at_end && word.chars().any(char::is_alphabetic) {
                // The caret touches a finished word: offer to finish or change it.
                let word = word.to_owned();
                let taps = self.taps_for(&word);
                let mut context = self.context();
                (context.previous, context.before_previous) =
                    (std::mem::take(&mut context.before_previous), String::new());
                let decoded = self.decode(taps, &context);
                self.offer(&decoded, &word, false);
                if self.field.kind == FieldKind::Code {
                    self.offer_code(&word);
                }
            } else if !starts_word(&self.around.after) && self.field.kind != FieldKind::Code {
                let context = self.context();
                let sentence_case = self.caps() == Caps::Once;
                self.suggestions = starters::predict(&self.engine, &context, MAX_SUGGESTIONS)
                    .into_iter()
                    .map(|candidate| Suggestion {
                        text: if sentence_case {
                            capitalised(&candidate.text)
                        } else {
                            candidate.text
                        },
                        offer: Offer::Word(Kind::Next),
                        applied: false,
                    })
                    .collect();
            }
            return;
        }
        if self.word.inside {
            return;
        }
        let mut taps = self.taps_for(&self.word.prefix);
        taps.extend_from_slice(&self.word.taps);
        let context = self.context();
        let typed: String = taps.iter().map(|tap| tap.ch).collect();
        let decoded = self.decode(taps, &context);
        self.word.decoded.clone_from(&decoded);
        let applied = self.correction(&self.word.typed()).is_some();
        self.offer(&decoded, &typed, applied);
        self.suggest_emoji();
    }

    fn offer(&mut self, decoded: &Decoded, typed: &str, applied: bool) {
        let mut seen = HashSet::new();
        if let Some(candidate) = decoded
            .autocorrect
            .filter(|_| applied)
            .and_then(|at| decoded.candidates.get(at))
        {
            let text = fit_case(&candidate.text, typed);
            seen.insert(text.clone());
            self.suggestions.push(Suggestion {
                text,
                offer: Offer::Word(candidate.kind),
                applied: true,
            });
        }
        if seen.insert(typed.to_owned()) {
            self.suggestions.push(Suggestion {
                text: typed.to_owned(),
                offer: Offer::Word(Kind::Typed),
                applied: false,
            });
        }
        for candidate in &decoded.candidates {
            let text = fit_case(&candidate.text, typed);
            if candidate.kind != Kind::Typed && seen.insert(text.clone()) {
                self.suggestions.push(Suggestion {
                    text,
                    offer: Offer::Word(candidate.kind),
                    applied: false,
                });
            }
        }
        self.suggestions.truncate(MAX_SUGGESTIONS);
    }

    /// Before the words of prose: what this text itself has that starts like `typed`, the
    /// nearest first, and then what Linux calls things.
    fn offer_code(&mut self, typed: &str) {
        if typed.is_empty() {
            return;
        }
        let before = &self.around.before;
        let before = before.strip_suffix(typed).unwrap_or(before);
        // A word ends at `_`, a name does not: `portal_w` is about `portal_width`, whose
        // `width` is then what to write in place of the `w`.
        let begun = before.rsplit(apart_in_code).next().unwrap_or("");
        let before = &before[..before.len() - begun.len()];
        let mut found: Vec<String> = Vec::new();
        let mut add = |name: &str| {
            if let Some(name) = name.strip_prefix(begun) {
                if name.len() > typed.len()
                    && name.starts_with(typed)
                    && found.len() < 4
                    && found.iter().all(|known| known != name)
                {
                    found.push(name.to_owned());
                }
            }
        };
        before.rsplit(apart_in_code).for_each(&mut add);
        self.around.after.split(apart_in_code).for_each(&mut add);
        self.seen.iter().rev().for_each(|name| add(name));
        if begun.is_empty() && count(typed) > 1 {
            starters::terms(typed).for_each(&mut add);
        }
        self.suggestions
            .retain(|suggestion| !found.contains(&suggestion.text));
        let at = self.suggestions.len().min(1);
        self.suggestions.splice(
            at..at,
            found.into_iter().map(|text| Suggestion {
                text,
                offer: Offer::Word(Kind::Completion),
                applied: false,
            }),
        );
        self.suggestions.truncate(MAX_SUGGESTIONS);
    }

    fn suggest_emoji(&mut self) {
        if !self.settings.emoji {
            return;
        }
        let word = self
            .suggestions
            .iter()
            .find(|suggestion| suggestion.applied)
            .map_or_else(|| self.word.typed(), |suggestion| suggestion.text.clone());
        if let Some(emoji) = self.emoji.get(&word.to_lowercase()) {
            let at = self.suggestions.len().min(2);
            self.suggestions.insert(
                at,
                Suggestion {
                    text: emoji.clone(),
                    offer: Offer::Emoji,
                    applied: false,
                },
            );
        }
    }

    /// Capitals within a word are meant, and so is a short word of nothing else; a longer one
    /// is a word like any other, typed under caps lock.
    fn decode(&self, mut taps: Vec<Tap>, context: &Context) -> Decoded {
        if taps.len() >= 5 && taps.iter().all(|tap| tap.ch.is_uppercase()) {
            for tap in &mut taps {
                tap.ch = tap.ch.to_lowercase().next().unwrap_or(tap.ch);
            }
        }
        decoder::decode_taps(&self.engine, &taps, context, MAX_SUGGESTIONS)
    }

    /// Taps in the middle of the keys, for letters no finger was seen typing.
    fn taps_for(&self, word: &str) -> Vec<Tap> {
        word.chars()
            .map(|ch| {
                let lower = ch.to_lowercase().next().unwrap_or(ch);
                let key = self.engine.geometry.keys.iter().find(|key| key.ch == lower);
                Tap {
                    ch,
                    x: key.map_or(0.0, |key| key.x),
                    y: key.map_or(0.0, |key| key.y),
                    exact: key.is_none(),
                }
            })
            .collect()
    }
}

fn count(text: &str) -> usize {
    text.chars().count()
}

fn is_apostrophe(ch: char) -> bool {
    matches!(ch, '\'' | '’')
}

/// Accents that follow their letter.
fn is_mark(ch: char) -> bool {
    matches!(ch, '\u{300}'..='\u{36f}' | '\u{591}'..='\u{5c7}')
}

fn starts_word(text: &str) -> bool {
    text.chars()
        .next()
        .is_some_and(|ch| ch.is_alphanumeric() || is_mark(ch))
}

fn ends_blank(text: &str) -> bool {
    text.chars().next_back().is_none_or(char::is_whitespace)
}

/// After an opening bracket or quote a word follows without a space.
fn ends_opening(text: &str) -> bool {
    match text.chars().next_back() {
        Some('"') => text.matches('"').count() % 2 == 1,
        Some(ch) => "([{“‘«¿¡/@#".contains(ch),
        None => false,
    }
}

/// This character belongs to the word before it.
fn closes(ch: char, before: &str) -> bool {
    if ch == '"' {
        return before.matches('"').count() % 2 == 1;
    }
    ".,!?;:)]}”’»…%".contains(ch)
}

fn last_word(text: &str) -> &str {
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, ch)| ch.is_alphanumeric() || is_mark(*ch) || is_apostrophe(*ch))
        .last()
        .map_or(text.len(), |(at, _)| at);
    text[start..].trim_start_matches(is_apostrophe)
}

fn last_line(text: &str) -> &str {
    text.rsplit('\n').next().unwrap_or(text)
}

/// The text after the last sentence that has ended.
fn last_sentence(text: &str) -> &str {
    let line = last_line(text);
    let mut start = 0;
    let mut chars = line.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        let ends = match ch {
            '!' | '?' => true,
            '.' => !is_abbreviation(&line[..at]) && !line[..at].ends_with('.'),
            _ => false,
        };
        if !ends {
            continue;
        }
        // Quotes and brackets close with the sentence.
        while chars.next_if(|(_, ch)| "\"')”’»".contains(*ch)).is_some() {}
        if let Some((next, _)) = chars.next_if(|(_, ch)| ch.is_whitespace()) {
            start = next;
        }
    }
    &line[start..]
}

/// The full stop after `text` shortens a word instead of ending a sentence.
fn is_abbreviation(text: &str) -> bool {
    let word = text
        .rsplit(|ch: char| ch.is_whitespace() || ch == '(')
        .next()
        .unwrap_or_default();
    matches!(
        word.to_lowercase().as_str(),
        "e.g" | "i.e" | "etc" | "vs" | "mr" | "mrs" | "ms" | "dr" | "prof" | "st" | "no" | "approx"
    ) || (count(word) == 1 && word.chars().all(char::is_alphabetic) && word != "I")
}

/// Program text, where a corrected word is a broken one.
pub fn looks_like_code(line: &str) -> bool {
    const MARKS: [&str; 17] = [
        "::", "->", "=>", "</", "/>", "()", "{", "}", "==", "!=", " = ", "&&", "||", "();", "$(",
        "#include", "[]",
    ];
    MARKS.iter().any(|mark| line.contains(mark)) || line.matches('`').count() % 2 == 1
}

/// Whether two views of the text before the caret show the same place. Apps report no more
/// than a paragraph, and no more than a stretch of it.
fn same_end(ours: &str, reported: &str) -> bool {
    if ours == reported {
        return true;
    }
    let (long, short) = if ours.len() > reported.len() {
        (ours, reported)
    } else {
        (reported, ours)
    };
    long.strip_suffix(short)
        .is_some_and(|rest| rest.ends_with('\n') || count(short) >= 40)
}

fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Whether one is the other with letters in other places.
fn same_letters(one: &str, other: &str) -> bool {
    let sorted = |text: &str| {
        let mut letters: Vec<char> = text.to_lowercase().chars().collect();
        letters.sort_unstable();
        letters
    };
    sorted(one) == sorted(other)
}

/// A word from the list in the case the user typed.
fn fit_case(word: &str, typed: &str) -> String {
    let mut letters = typed.chars().filter(|ch| ch.is_alphabetic());
    let first = letters.next().is_some_and(char::is_uppercase);
    let rest = letters.clone().count() > 0 && letters.all(char::is_uppercase);
    if first && rest {
        word.to_uppercase()
    } else if first {
        capitalised(word)
    } else {
        word.to_owned()
    }
}

/// Between the names of program text.
fn apart_in_code(ch: char) -> bool {
    !ch.is_alphanumeric() && ch != '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sentence_ends_at_its_mark_and_not_at_a_short_form() {
        assert_eq!(last_sentence("One. Two").trim(), "Two");
        assert_eq!(last_sentence("One! ").trim(), "");
        assert_eq!(last_sentence("See e.g. this"), "See e.g. this");
        assert_eq!(last_sentence("Wait... what"), "Wait... what");
        assert_eq!(last_sentence("Version 3.4 is"), "Version 3.4 is");
        assert_eq!(last_sentence("He said \"no.\" Then").trim(), "Then");
        assert_eq!(last_sentence("one\ntwo"), "two");
    }

    #[test]
    fn words_take_the_case_that_was_typed() {
        assert_eq!(fit_case("the", "Teh"), "The");
        assert_eq!(fit_case("the", "TEH"), "THE");
        assert_eq!(fit_case("London", "london"), "London");
        assert_eq!(fit_case("a", "A"), "A");
    }

    #[test]
    fn reports_match_what_was_written_only_at_the_same_place() {
        assert!(same_end("one\ntwo", "two"));
        assert!(same_end("one\n", ""));
        assert!(!same_end("banana", "a"));
        assert!(!same_end("word", ""));
    }

    #[test]
    fn program_text_is_not_prose() {
        assert!(looks_like_code("let x = foo"));
        assert!(looks_like_code("std::vec"));
        assert!(looks_like_code("run `cargo"));
        assert!(!looks_like_code("run `cargo test` and"));
        assert!(!looks_like_code("It works (I think)."));
    }
}
