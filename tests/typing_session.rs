//! Portal's keyboard against a text field that behaves like an app's.

use localdesktop::core::ime_policy::{FieldFlags, FieldKind};
use localdesktop::core::typing::lexicon::{compile, Lexicon};
use localdesktop::core::typing::session::{Caps, Edit, Field, Session, Settings};
use localdesktop::core::typing::{Engine, Geometry, Key, PathPoint, Strength, Tap};
use std::io::BufReader;
use std::sync::Arc;

const ENGLISH: &str = "\
dictionary=main:en_us,locale=en_US,description=English (US),date=1414726260,version=54
 word=the,f=222,flags=
 word=of,f=214,flags=
 word=a,f=208,flags=
 word=I,f=196,flags=
 word=it,f=190,flags=
 word=don't,f=185,flags=
 word=I'm,f=180,flags=
 word=that,f=180,flags=
 word=this,f=178,flags=
 word=is,f=200,flags=
 word=work,f=160,flags=
 word=works,f=150,flags=
 word=test,f=150,flags=
 word=stop,f=150,flags=
 word=hello,f=140,flags=
 word=help,f=150,flags=
 word=define,f=120,flags=
 word=new,f=170,flags=
";

const ITALIAN: &str = "\
dictionary=main:it,locale=it,description=Italiano,date=1414726260,version=54
 word=decina,f=140,flags=
 word=una,f=200,flags=
 word=circa,f=170,flags=
";

fn list(source: &str) -> Arc<Lexicon> {
    let mut file = Vec::new();
    compile(BufReader::new(source.as_bytes()), &mut file).expect("the list compiles");
    Arc::new(Lexicon::open(Arc::new(file)).expect("the list opens"))
}

fn keys() -> Geometry {
    let rows = [("qwertyuiop", 0.0), ("asdfghjkl", 0.5), ("zxcvbnm", 1.5)];
    let keys = rows
        .iter()
        .enumerate()
        .flat_map(|(row, (letters, indent))| {
            letters.chars().enumerate().map(move |(column, ch)| Key {
                ch,
                x: (column as f32 + 0.5 + indent) * 36.0,
                y: (row as f32 + 0.5) * 52.0,
                width: 36.0,
                height: 52.0,
            })
        });
    Geometry {
        keys: keys.collect(),
        space_top: 156.0,
    }
}

/// An app's text field: it holds the text and reports back.
struct App {
    session: Session,
    text: String,
    after: String,
    entered: usize,
    now: u64,
}

impl App {
    fn new(kind: FieldKind, flags: FieldFlags, text: &str) -> Self {
        let engine = Engine {
            lexicons: vec![list(ENGLISH), list(ITALIAN)],
            geometry: keys(),
            ..Engine::default()
        };
        let mut session = Session::new(engine);
        session.focus(Field {
            kind,
            flags,
            private: kind == FieldKind::Password,
        });
        let mut app = Self {
            session,
            text: text.to_owned(),
            after: String::new(),
            entered: 0,
            now: 10_000,
        };
        app.session.report(text, "", false);
        app
    }

    fn prose(text: &str) -> Self {
        let flags = FieldFlags {
            multiline: true,
            ..FieldFlags::default()
        };
        Self::new(FieldKind::Text, flags, text)
    }

    /// Applies what the keyboard asked for and reports each step, as apps do.
    fn settle(&mut self) {
        for state in self.apply() {
            self.session.report(&state, &self.after, false);
        }
        assert!(
            self.session.take_edits().is_empty(),
            "a report types nothing"
        );
    }

    /// The text after each key and commit.
    fn apply(&mut self) -> Vec<String> {
        let mut states = Vec::new();
        for edit in self.session.take_edits() {
            match edit {
                Edit::Commit(text) => {
                    assert!(!text.is_empty(), "an empty commit");
                    self.text.push_str(&text);
                    states.push(self.text.clone());
                }
                Edit::Delete(count) => {
                    for _ in 0..count {
                        self.text.pop().expect("something to delete");
                        states.push(self.text.clone());
                    }
                }
                Edit::Enter => {
                    self.text.push('\n');
                    states.push(self.text.clone());
                    self.entered += 1;
                }
            }
        }
        states.push(self.text.clone());
        states
    }

    /// Types as on the keys: `<` is backspace, a newline Enter.
    fn keys(&mut self, typed: &str) -> &mut Self {
        for ch in typed.chars() {
            self.now += 400;
            match ch {
                ' ' => self.session.space(self.now),
                '<' => self.session.backspace(),
                '\n' => self.session.enter(),
                ch => {
                    let lower = ch.to_ascii_lowercase();
                    let at = keys().keys.into_iter().find(|key| key.ch == lower);
                    self.session.tap(Tap {
                        ch,
                        x: at.as_ref().map_or(0.0, |key| key.x),
                        y: at.as_ref().map_or(0.0, |key| key.y),
                        exact: at.is_none(),
                    });
                }
            }
            self.settle();
        }
        self
    }

    fn shown(&self) -> String {
        self.text.clone()
    }

    fn offers(&self) -> Vec<&str> {
        self.session
            .suggestions()
            .iter()
            .map(|offer| offer.text.as_str())
            .collect()
    }

    fn pick(&mut self, word: &str) -> &mut Self {
        let offers = self.offers();
        let at = offers
            .iter()
            .position(|offer| *offer == word)
            .unwrap_or_else(|| panic!("{word} is not among {offers:?}"));
        self.session.pick(at);
        self.settle();
        self
    }

    fn glide(&mut self, word: &str) -> &mut Self {
        let keys = keys();
        let at = |ch| keys.keys.iter().find(|key| key.ch == ch).expect("a letter");
        let letters: Vec<char> = word.chars().collect();
        let mut path = Vec::new();
        for pair in letters.windows(2) {
            let (from, to) = (at(pair[0]), at(pair[1]));
            for step in 0..10 {
                let part = step as f32 / 10.0;
                path.push(PathPoint {
                    x: from.x + (to.x - from.x) * part,
                    y: from.y + (to.y - from.y) * part,
                    t: path.len() as f32 * 8.0,
                });
            }
        }
        let last = at(letters[letters.len() - 1]);
        path.push(PathPoint {
            x: last.x,
            y: last.y,
            t: path.len() as f32 * 8.0,
        });
        self.session.glide(&path, Caps::Off);
        self.settle();
        self
    }
}

#[test]
fn slips_are_corrected_when_the_word_ends() {
    let mut app = App::prose("");
    app.keys("teh ");
    assert_eq!(app.shown(), "the ");
    app.keys("wrok. ");
    assert_eq!(app.shown(), "the work. ");
    app.keys("It dont");
    assert_eq!(app.shown(), "the work. It dont");
    app.keys(" ");
    assert_eq!(app.shown(), "the work. It don't ");
}

#[test]
fn backspace_takes_a_correction_back_for_good() {
    let mut app = App::prose("");
    app.keys("teh <");
    assert_eq!(app.shown(), "teh");
    app.keys(" ");
    assert_eq!(app.shown(), "teh ");
    app.keys("teh ");
    assert_eq!(app.shown(), "teh teh ");
}

#[test]
fn programs_keep_their_names_unless_the_letters_only_changed_places() {
    let mut app = App::prose("a ");
    app.session
        .set_names(["btop".to_owned(), "tset".to_owned()]);
    app.keys("btop tset ");
    assert_eq!(app.shown(), "a btop test ");
}

#[test]
fn a_new_word_picked_as_typed_is_kept() {
    let mut app = App::prose("this is ");
    app.keys("tesst").pick("tesst").keys("hello").pick("hello");
    app.keys("tesst ");
    assert_eq!(app.shown(), "this is tesst hello tesst ");
    let kept: Vec<String> = app
        .session
        .engine
        .user
        .entries()
        .into_iter()
        .filter(|entry| entry.added)
        .map(|entry| entry.text)
        .collect();
    assert_eq!(kept, ["tesst"]);
}

#[test]
fn the_language_being_written_wins() {
    let mut app = App::prose("this is ");
    app.keys("defina ");
    assert_eq!(app.shown(), "this is define ");
    let mut app = App::prose("circa una ");
    app.keys("defina ");
    assert_eq!(app.shown(), "circa una decina ");
}

#[test]
fn a_picked_word_brings_its_space_and_punctuation_takes_it_back() {
    let mut app = App::prose("");
    app.keys("hel").pick("hello");
    app.keys("this ");
    assert_eq!(app.shown(), "hello this ");
    app.keys("work").pick("works").keys(".");
    assert_eq!(app.shown(), "hello this works.");
}

#[test]
fn glided_words_space_themselves() {
    let mut app = App::prose("");
    app.glide("this")
        .glide("is")
        .keys("a ")
        .glide("test")
        .keys(".");
    assert_eq!(app.shown(), "this is a test.");
    // The word just glided goes at once.
    app.keys(" ").glide("hello").keys("<");
    assert_eq!(app.shown(), "this is a test. ");
}

#[test]
fn two_quick_spaces_make_a_full_stop() {
    let mut app = App::prose("");
    app.keys("it works");
    app.session.space(app.now);
    app.settle();
    app.session.space(app.now + 200);
    app.settle();
    assert_eq!(app.shown(), "it works. ");
    assert_eq!(app.session.caps(), Caps::Once);
    app.keys("  ");
    assert!(!app.shown().contains(".."));
}

#[test]
fn sentences_begin_with_a_capital_and_names_with_one_each() {
    let mut app = App::prose("");
    assert_eq!(app.session.caps(), Caps::Once);
    app.keys("It works");
    assert_eq!(app.session.caps(), Caps::Off);
    app.keys(". ");
    assert_eq!(app.session.caps(), Caps::Once);
    app.keys("A\n");
    assert_eq!(app.session.caps(), Caps::Once);
    let mut name = App::new(FieldKind::Name, FieldFlags::default(), "");
    name.keys("Ada ");
    assert_eq!(name.session.caps(), Caps::Once);
    let url = App::new(FieldKind::Url, FieldFlags::default(), "");
    assert_eq!(url.session.caps(), Caps::Off);
}

#[test]
fn enter_corrects_in_a_note_and_not_in_a_line_it_sends() {
    let mut note = App::prose("");
    note.keys("teh\n");
    assert_eq!((note.shown().as_str(), note.entered), ("the\n", 1));
    let mut chat = App::new(FieldKind::Text, FieldFlags::default(), "");
    chat.keys("teh\n");
    assert_eq!((chat.shown().as_str(), chat.entered), ("teh\n", 1));
}

#[test]
fn code_addresses_and_secrets_are_typed_letter_by_letter() {
    let mut code = App::prose("let x = ");
    code.keys("teh ");
    assert_eq!(code.shown(), "let x = teh ");
    for kind in [
        FieldKind::Url,
        FieldKind::Email,
        FieldKind::Terminal,
        FieldKind::Password,
        FieldKind::Number,
    ] {
        let mut app = App::new(kind, FieldFlags::default(), "");
        app.keys("teh ");
        assert_eq!(app.text, "teh ", "{kind:?}");
        assert!(!app.session.is_composing());
    }
    let mut secret = App::new(FieldKind::Password, FieldFlags::default(), "");
    secret.keys("hel");
    assert!(secret.offers().is_empty());
}

#[test]
fn program_text_keeps_its_letters_and_offers_its_own_names() {
    let mut app = App::new(FieldKind::Code, FieldFlags::default(), "");
    assert!(app.offers().is_empty(), "{:?}", app.offers());
    app.keys("sudo ");
    assert_eq!(app.text, "sudo ");
    app.keys("teh helloWorld = 1 hel");
    assert_eq!(app.text, "sudo teh helloWorld = 1 hel");
    assert_eq!(app.offers()[1], "helloWorld", "{:?}", app.offers());
    app.pick("helloWorld");
    assert_eq!(app.text.trim_end(), "sudo teh helloWorld = 1 helloWorld");
    app.keys(" system");
    assert!(app.offers().contains(&"systemctl"), "{:?}", app.offers());

    let mut app = App::new(FieldKind::Code, FieldFlags::default(), "portal_width = 3; ");
    app.keys("p");
    assert_eq!(app.offers()[1], "portal_width", "{:?}", app.offers());
    app.pick("portal_width");
    assert_eq!(app.text.trim_end(), "portal_width = 3; portal_width");
    let mut app = App::new(FieldKind::Code, FieldFlags::default(), "portal_width = 3; ");
    app.keys("portal_w");
    assert_eq!(app.offers()[1], "width", "{:?}", app.offers());
    app.pick("width");
    assert_eq!(app.text.trim_end(), "portal_width = 3; portal_width");

    // An editor that tells of the line with the caret only.
    let mut app = App::new(FieldKind::Code, FieldFlags::default(), "int half_ty");
    app.session.report("int portal_width = ", "3;", false);
    app.text.clear();
    app.session.report("", "", false);
    app.keys("p");
    assert_eq!(app.offers()[1], "portal_width", "{:?}", app.offers());
    app.keys("\n");
    app.keys("half");
    assert!(!app.offers().contains(&"half_ty"), "{:?}", app.offers());
}

#[test]
fn a_finished_word_can_still_be_changed() {
    let mut app = App::prose("this is teh");
    assert!(app.offers().contains(&"the"), "{:?}", app.offers());
    app.pick("the");
    assert_eq!(app.shown().trim_end(), "this is the");
}

#[test]
fn numbers_and_symbols_end_a_word_where_they_should() {
    let mut app = App::prose("");
    app.keys("it's 3.5 (test) and/or");
    assert_eq!(app.shown(), "it's 3.5 (test) and/or");
}

#[test]
fn an_emoji_or_snippet_stands_apart_from_the_word_before() {
    let mut app = App::prose("");
    app.keys("teh");
    app.session.insert("🙂");
    app.settle();
    assert_eq!(app.shown(), "teh 🙂");
}

#[test]
fn a_slip_that_got_through_is_not_learned() {
    let mut app = App::prose("");
    for _ in 0..3 {
        app.keys("wrok");
        app.session.insert("🙂 ");
        app.settle();
    }
    app.keys("wrok ");
    assert!(app.shown().ends_with("🙂 work "), "{}", app.shown());
}

#[test]
fn a_click_elsewhere_keeps_the_word_as_typed() {
    let mut app = App::prose("this ");
    app.keys("teh");
    app.session.leave();
    app.settle();
    assert_eq!(app.text, "this teh");
    app.keys(" ");
    assert_eq!(app.text, "this teh ");
}

#[test]
fn an_app_sees_every_letter_at_once_and_only_the_slip_is_rewritten() {
    let mut app = App::prose("");
    app.keys("tes");
    assert_eq!(app.text, "tes");
    app.keys("t thsi");
    app.session.space(app.now);
    let edits = app.session.take_edits();
    assert_eq!(edits, [Edit::Delete(2), Edit::Commit("is ".into())]);
}

#[test]
fn late_reports_disturb_nothing() {
    let mut app = App::prose("");
    let mut late = std::collections::VecDeque::new();
    for ch in "this is teh tset dont stop ".chars() {
        app.now += 400;
        if ch == ' ' {
            app.session.space(app.now);
        } else {
            let key = keys().keys.into_iter().find(|key| key.ch == ch);
            let key = key.expect("a letter");
            app.session.tap(Tap {
                ch,
                x: key.x,
                y: key.y,
                exact: false,
            });
        }
        late.extend(app.apply());
        // The app is a few letters behind.
        while late.len() > 7 {
            let state = late.pop_front().expect("a state");
            app.session.report(&state, "", false);
        }
    }
    assert_eq!(app.text, "this is the test don't stop ");
}

#[test]
fn an_app_may_rewrite_the_word_before() {
    let mut app = App::prose("");
    app.keys("i te");
    // As an office program does by itself.
    app.text = "I te".into();
    app.settle();
    app.keys("h ");
    assert_eq!(app.text, "I the ");
}

#[test]
fn a_web_editors_spaces_are_spaces() {
    let mut app = App::prose("");
    app.keys("teh ");
    app.session.report("the\u{a0}", "", false);
    app.keys("teh ");
    assert_eq!(app.text, "the the ");
}

#[test]
fn off_means_off() {
    let mut app = App::prose("");
    app.session.settings = Settings {
        strength: Strength::Off,
        ..Settings::default()
    };
    app.keys("teh ");
    assert_eq!(app.shown(), "teh ");
    app.session.settings = Settings {
        suggestions: false,
        ..Settings::default()
    };
    app.keys("teh");
    assert_eq!(app.text, "teh teh");
    assert!(app.offers().is_empty());
}

#[test]
fn caps_lock_is_corrected_and_an_acronym_is_not() {
    let mut app = App::prose("this ");
    app.keys("WRSOK HELOL TEH ");
    assert!(app.shown().ends_with("HELLO TEH "), "{}", app.shown());
}

#[test]
fn a_word_begun_in_the_dark_may_be_the_rest_of_one() {
    let mut app = App::prose("");
    app.session.moved();
    for ch in "teh".chars() {
        let key = keys()
            .keys
            .into_iter()
            .find(|key| key.ch == ch)
            .expect("a letter");
        app.session.tap(Tap {
            ch,
            x: key.x,
            y: key.y,
            exact: false,
        });
    }
    app.session.space(app.now);
    let written: String = app
        .session
        .take_edits()
        .into_iter()
        .filter_map(|edit| match edit {
            Edit::Commit(text) => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(written, "teh ");
}

/// Types into an app that reports its text only with the next commit, and then as it was
/// before that commit, as Chromium does. Backspaces it never tells of. `picks` are words to
/// tap once the keys of the same place are typed.
fn type_late(app: &mut App, keys_typed: &str, pick: Option<&str>) {
    let step = |app: &mut App| {
        for edit in app.session.take_edits() {
            match edit {
                Edit::Commit(text) => {
                    let before = app.text.clone();
                    app.text.push_str(&text);
                    if !before.is_empty() {
                        app.session.report(&before, "", false);
                    }
                }
                Edit::Delete(count) => {
                    for _ in 0..count {
                        app.text.pop().expect("something to delete");
                    }
                }
                Edit::Enter => app.text.clear(),
            }
        }
    };
    for ch in keys_typed.chars() {
        app.now += 1000;
        match ch {
            ' ' => app.session.space(app.now),
            '<' => app.session.backspace(),
            '\n' => app.session.enter(),
            _ => {
                let key = keys().keys.into_iter().find(|key| key.ch == ch);
                app.session.tap(Tap {
                    ch,
                    x: key.map_or(0.0, |key| key.x),
                    y: key.map_or(0.0, |key| key.y),
                    exact: key.is_none(),
                });
            }
        }
        step(app);
    }
    if let Some(word) = pick {
        let at = app.session.suggestions().iter();
        let at = at.clone().position(|offer| offer.text == word);
        app.session
            .pick(at.unwrap_or_else(|| panic!("{word} is not offered for {}", app.text)));
        step(app);
    }
}

/// A field with `text` where nothing but the focus is known.
fn unread(kind: FieldKind, text: &str) -> App {
    let mut app = App::new(kind, FieldFlags::default(), "");
    app.session.focus(Field {
        kind,
        ..Field::default()
    });
    text.clone_into(&mut app.text);
    app
}

#[test]
fn an_app_that_tells_of_each_edit_one_late_loses_no_letter() {
    for kind in [FieldKind::Text, FieldKind::Code] {
        for text in ["", "one ", "cat ", "that t "] {
            let mut app = unread(kind, text);
            type_late(&mut app, "this wrok", Some("work"));
            assert_eq!(app.text, format!("{text}this work"));
            // The caret goes to the end again, by a touch.
            app.session.leave();
            type_late(&mut app, " tset", Some("test"));
            assert_eq!(app.text, format!("{text}this work test"));
            app.session.leave();
            type_late(&mut app, " thsi<<<his helo", Some("hello"));
            assert_eq!(app.text, format!("{text}this work test this hello"));
        }
    }
}

#[test]
fn slips_are_corrected_in_an_app_that_reports_late() {
    let mut app = unread(FieldKind::Text, "one");
    type_late(&mut app, " teh tset teh ", None);
    assert_eq!(app.text, "one the test the ");
    type_late(&mut app, "<", None);
    assert_eq!(app.text, "one the test teh");
    app.session.leave();
    type_late(&mut app, " wrok\nthsi wrok ", None);
    assert!(app.text.ends_with("this work "), "{}", app.text);
    // The touch leaves the caret behind a letter the next word begins with.
    let mut app = unread(FieldKind::Text, "one t");
    app.session.leave();
    type_late(&mut app, "teh wrok ", None);
    assert_eq!(app.text, "one tteh work ");
}

#[test]
fn an_app_that_reports_at_once_may_change_what_is_typed() {
    // In capitals, say.
    let mut app = unread(FieldKind::Text, "");
    for ch in "teh tset ".chars() {
        app.keys(&ch.to_string());
        app.text = app.text.to_uppercase();
        app.session.report(&app.text.clone(), "", false);
    }
    assert_eq!(app.text.chars().count(), 9);
    app.keys("wrok");
    app.pick("work");
    assert_eq!(app.text, "TEH TSET work");
}
