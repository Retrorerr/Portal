//! The engine behind Portal's keyboard: what the taps and glides were meant to
//! say, what comes next, and what this user writes.
//!
//! Nothing here knows about Android or the desktop. [`session`] turns keys into
//! edits; the other modules answer its questions.

pub mod decoder;
pub mod dictionaries;
pub mod glide;
pub mod lexicon;
pub mod session;
pub mod shell;
pub mod starters;
pub mod user;

use lexicon::Lexicon;
use std::sync::Arc;
use user::UserModel;

/// A letter key: its centre and size, all in one unit of the caller's choice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    pub ch: char,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The letter keys on screen, in the coordinates of [`Tap`] and [`PathPoint`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Geometry {
    pub keys: Vec<Key>,
    /// The top edge of the space bar, for taps that were meant for it.
    pub space_top: f32,
}

/// One typed character and where the finger landed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tap {
    pub ch: char,
    pub x: f32,
    pub y: f32,
    /// Chosen on purpose (a long press, a real keyboard): never read as a slip.
    pub exact: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathPoint {
    pub x: f32,
    pub y: f32,
    /// Milliseconds since the finger went down.
    pub t: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Strength {
    Off,
    Gentle,
    #[default]
    Standard,
    Strong,
}

/// What stands before the word being typed.
#[derive(Clone, Debug, Default)]
pub struct Context {
    /// The word before, as written; empty at the start of a sentence.
    pub previous: String,
    /// The word before that one.
    pub before_previous: String,
    pub sentence_start: bool,
    pub strength: Strength,
    /// Days since the Unix epoch, for the age of learned words.
    pub day: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// What the keys say, letter by letter.
    Typed,
    /// A known word with exactly these letters (accents and apostrophes aside).
    Exact,
    Correction,
    Completion,
    /// Two words whose space was missed.
    Split,
    /// The word after, before any letter of it was typed.
    Next,
    /// The user's own abbreviation written out.
    Shortcut,
}

/// A word to offer, spelled as in the word list: the caller fits its capitals.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub text: String,
    pub kind: Kind,
    /// Higher is better; comparable only within one answer.
    pub score: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decoded {
    /// Best first. The typed text is always among them.
    pub candidates: Vec<Candidate>,
    /// The one to write in place of the typed text when the word ends.
    pub autocorrect: Option<usize>,
}

/// Everything the decoders read.
#[derive(Default)]
pub struct Engine {
    /// The main language first.
    pub lexicons: Vec<Arc<Lexicon>>,
    pub geometry: Geometry,
    pub user: UserModel,
    pub scratch: glide::Scratch,
}
