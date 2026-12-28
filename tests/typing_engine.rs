//! The keyboard's typing engine: small lists for behaviour, and the real
//! American list for accuracy when `PORTAL_TEST_WORDLIST` names it.

use localdesktop::core::typing::decoder::decode_taps;
use localdesktop::core::typing::glide::decode_glide;
use localdesktop::core::typing::lexicon::{self, compile, Lexicon};
use localdesktop::core::typing::starters::{context_count, predict};
use localdesktop::core::typing::user::UserModel;
use localdesktop::core::typing::{
    Candidate, Context, Decoded, Engine, Geometry, Key, Kind, PathPoint, Strength, Tap,
};
use std::fmt::Write as _;
use std::io::BufReader;
use std::sync::Arc;
use std::time::Instant;

const DAY: u32 = 20_000;

/// A phone's keys, in density-independent pixels: taller than wide.
const KEY_WIDTH: f32 = 36.0;
const KEY_HEIGHT: f32 = 52.0;

fn layout(rows: &[(&str, f32)]) -> Geometry {
    let mut keys = Vec::new();
    for (row, (letters, indent)) in rows.iter().enumerate() {
        for (column, ch) in letters.chars().enumerate() {
            keys.push(Key {
                ch,
                x: (column as f32 + 0.5 + indent) * KEY_WIDTH,
                y: (row as f32 + 0.5) * KEY_HEIGHT,
                width: KEY_WIDTH,
                height: KEY_HEIGHT,
            });
        }
    }
    Geometry {
        keys,
        space_top: rows.len() as f32 * KEY_HEIGHT,
    }
}

fn qwerty() -> Geometry {
    layout(&[("qwertyuiop", 0.0), ("asdfghjkl", 0.5), ("zxcvbnm", 1.5)])
}

fn qwertz() -> Geometry {
    layout(&[
        ("qwertzuiopü", 0.0),
        ("asdfghjklöä", 0.0),
        ("yxcvbnmß", 1.0),
    ])
}

/// A small seeded generator (`SplitMix64`), so every run sees the same slips.
struct Noise(u64);

impl Noise {
    fn unit(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 40) as f32 / (1_u64 << 24) as f32
    }

    /// A normally distributed number.
    fn normal(&mut self) -> f32 {
        let radius = (-2.0 * (1.0 - self.unit()).ln()).sqrt();
        radius * (std::f32::consts::TAU * self.unit()).cos()
    }
}

fn key(geometry: &Geometry, ch: char) -> Option<&Key> {
    let lower = ch.to_lowercase().next().unwrap_or(ch);
    geometry.keys.iter().find(|key| key.ch == lower)
}

/// Every letter struck in the middle of its key.
fn taps(geometry: &Geometry, text: &str) -> Vec<Tap> {
    text.chars()
        .map(|ch| {
            let at = key(geometry, ch);
            Tap {
                ch,
                x: at.map_or(0.0, |key| key.x),
                y: at.map_or(0.0, |key| key.y),
                exact: at.is_none(),
            }
        })
        .collect()
}

/// The letters struck with a finger that misses by `sigma` (in pixels).
fn noisy_taps(geometry: &Geometry, text: &str, sigma: [f32; 2], noise: &mut Noise) -> Vec<Tap> {
    let mut struck = taps(geometry, text);
    for tap in struck.iter_mut().filter(|tap| !tap.exact) {
        tap.x += noise.normal() * sigma[0];
        tap.y += noise.normal() * sigma[1];
        let off = |key: &Key| {
            let x = ((key.x - tap.x) / key.width).abs();
            let y = ((key.y - tap.y) / key.height).abs();
            x.max(y)
        };
        let nearest = geometry
            .keys
            .iter()
            .min_by(|a, b| off(a).total_cmp(&off(b)))
            .expect("a layout has keys");
        tap.ch = nearest.ch;
    }
    struck
}

fn open(source: &[u8]) -> Lexicon {
    let mut file = Vec::new();
    compile(BufReader::new(source), &mut file).expect("the list compiles");
    Lexicon::open(Arc::new(file)).expect("the list opens")
}

fn engine_with(lists: Vec<Lexicon>, geometry: Geometry) -> Engine {
    Engine {
        lexicons: lists.into_iter().map(Arc::new).collect(),
        geometry,
        ..Engine::default()
    }
}

fn context(previous: &str) -> Context {
    Context {
        previous: previous.to_owned(),
        sentence_start: previous.is_empty(),
        day: DAY,
        ..Context::default()
    }
}

/// What ends up in the text when the word is finished with a space.
fn written(decoded: &Decoded, typed: &[Tap]) -> String {
    decoded.autocorrect.map_or_else(
        || typed.iter().map(|tap| tap.ch).collect(),
        |at| decoded.candidates[at].text.clone(),
    )
}

fn write_word(engine: &Engine, previous: &str, text: &str) -> String {
    let taps = taps(&engine.geometry, text);
    written(&decode_taps(engine, &taps, &context(previous), 8), &taps)
}

const SMALL: &str = "\
dictionary=main:en_us,locale=en_US,description=English (US),date=1414726260,version=54
 word=the,f=222,flags=,originalFreq=222
 word=of,f=214,flags=,originalFreq=214
 word=a,f=208,flags=,originalFreq=208
 word=I,f=196,flags=,originalFreq=152
 word=you,f=190,flags=
 word=were,f=186,flags=
 word=don't,f=185,flags=
 word=well,f=168,flags=
 word=I'll,f=164,flags=
 word=it's,f=162,flags=
 word=can't,f=160,flags=
 word=its,f=158,flags=
 word=hello,f=140,flags=
 word=help,f=150,flags=
 word=held,f=130,flags=
 word=hell,f=108,flags=
 word=he'll,f=94,flags=
 word=I'm,f=116,flags=
 word=ill,f=112,flags=
 word=I'd,f=136,flags=
 word=id,f=99,flags=
 word=cant,f=70,flags=
 word=we're,f=106,flags=
 word=we'll,f=94,flags=
 word=keyboard,f=110,flags=
 word=thank,f=130,flags=
 word=cat,f=125,flags=
 word=tomorrow,f=130,flags=
 word=London,f=140,flags=
 word=polish,f=90,flags=
 word=Polish,f=110,flags=
 word=caf\u{e9},f=90,flags=
 word=then,f=170,flags=
 word=they,f=180,flags=
 word=weird,f=110,flags=
 word=friend,f=130,flags=
 word=shit,f=100,flags=offensive
 word=shirt,f=100,flags=
 word=arse,f=0,flags=,originalFreq=62,possibly_offensive=true
 word=im,f=0,not_a_word=true
  shortcut=I'm,f=whitelist
 word=alot,f=0,not_a_word=true
  shortcut=a lot,f=whitelist
 word=wrongg,f=0,not_a_word=true
 word=gonna,f=96,flags=nonword
";

fn small() -> Engine {
    engine_with(vec![open(SMALL.as_bytes())], qwerty())
}

const GERMAN: &str = "\
dictionary=main:de,locale=de,version=54
 word=\u{fc}ber,f=190,flags=
 word=stra\u{df}e,f=140,flags=
 word=sch\u{f6}n,f=160,flags=
 word=schon,f=170,flags=
 word=auch,f=190,flags=
 word=nicht,f=200,flags=
";

#[test]
fn a_list_keeps_words_spellings_and_frequencies() {
    let list = open(SMALL.as_bytes());
    assert_eq!(list.locale(), "en_US");
    assert!(list.is_language("en") && !list.is_language("de"));
    assert_eq!(list.frequency("the"), Some(222));
    assert_eq!(list.frequency("don't"), Some(185));
    assert_eq!(list.frequency("dont"), None);
    assert_eq!(list.frequency("London"), Some(140));
    assert_eq!(list.frequency("london"), None);
    assert_eq!(list.frequency_ignoring_case("LONDON"), Some(140));
    assert_eq!(list.frequency("polish"), Some(90));
    assert_eq!(list.frequency("Polish"), Some(110));
    assert!(!list.contains("wrongg") && !list.contains("im") && !list.contains("th"));
    assert_eq!(list.alias("alot"), Some("a lot"));
    assert_eq!(list.alias("the"), None);
    let spellings = list.spellings("polish");
    assert_eq!(spellings[0].text, "Polish");
    assert!(list.spellings("arse")[0].offensive);
}

#[test]
fn a_damaged_list_is_refused_or_harmless() {
    let mut file = Vec::new();
    compile(BufReader::new(SMALL.as_bytes()), &mut file).expect("the list compiles");
    for length in (0..file.len()).step_by(7) {
        assert!(Lexicon::open(Arc::new(file[..length].to_vec())).is_err());
    }
    assert!(compile(&b"dictionary=x\n"[..], &mut Vec::new()).is_err());
    let path = path_of(&qwerty(), "hello", 0.0, &mut Noise(1));
    for at in 0..file.len() {
        let mut damaged = file.clone();
        damaged[at] ^= 0xff;
        let Ok(list) = Lexicon::open(Arc::new(damaged)) else {
            continue;
        };
        let mut engine = engine_with(vec![list], qwerty());
        write_word(&engine, "", "helko");
        engine.lexicons[0].alias("alot");
        predict(&engine, &context("zebra"), 5);
        decode_glide(&mut engine, &path, &context(""), 5);
    }
}

#[test]
fn slips_are_corrected() {
    let engine = small();
    for (typed, meant) in [
        ("teh", "the"),
        ("hte", "the"),
        ("thw", "the"),
        ("hwllo", "hello"),
        ("helllo", "hello"),
        ("helo", "hello"),
        ("keybpard", "keyboard"),
        ("keybord", "keyboard"),
        ("keyboardd", "keyboard"),
        ("tommorow", "tomorrow"),
        ("wierd", "weird"),
        ("freind", "friend"),
        ("dont", "don't"),
        ("cant", "can't"),
        ("im", "I'm"),
        ("i", "I"),
        ("cafe", "café"),
        ("london", "London"),
        ("alot", "a lot"),
        ("thankyou", "thank you"),
        ("ofthe", "of the"),
    ] {
        assert_eq!(write_word(&engine, "", typed), meant, "{typed}");
    }
}

#[test]
fn what_was_meant_is_left_alone() {
    let engine = small();
    for typed in [
        "the",
        "ill",
        "well",
        "were",
        "id",
        "its",
        "hell",
        "polish",
        "shit",
        "arse",
        "x",
        "iPhone",
        "NASA",
        "h3llo",
        "hello.c",
        "he_lo",
        "a/b",
        "c:\\d",
        "you@me",
        "xkcdqz",
        "sooo",
        "cat's",
        "The",
        "git",
        "sudo",
        "systemd",
        "well-held",
        "gonna",
    ] {
        assert_eq!(write_word(&engine, "", typed), typed, "{typed}");
    }
    let mut off = context("");
    off.strength = Strength::Off;
    let teh = taps(&engine.geometry, "teh");
    let decoded = decode_taps(&engine, &teh, &off, 5);
    assert_eq!(decoded.autocorrect, None);
    assert_eq!(decoded.candidates[0].kind, Kind::Correction);
}

#[test]
fn offensive_words_are_never_offered() {
    let engine = small();
    for typed in ["shi", "shut", "sgit", "ars", "arsr"] {
        let taps = taps(&engine.geometry, typed);
        let decoded = decode_taps(&engine, &taps, &context(""), 20);
        let bad = |c: &Candidate| matches!(&*c.text, "shit" | "arse");
        assert!(!decoded.candidates.iter().any(bad), "{typed}");
    }
}

#[test]
fn the_typed_text_and_longer_words_are_offered() {
    let engine = small();
    let taps = taps(&engine.geometry, "hel");
    let decoded = decode_taps(&engine, &taps, &context(""), 5);
    let has = |text: &str, kind: Kind| {
        let fits = |c: &Candidate| c.text == text && c.kind == kind;
        decoded.candidates.iter().any(fits)
    };
    assert!(has("hel", Kind::Typed) && has("help", Kind::Completion));
    assert!(decoded.candidates.len() <= 5);
    let one = decode_taps(&engine, &taps, &context(""), 1);
    assert_eq!(one.candidates[0].kind, Kind::Typed);

    let long: String = "a".repeat(60);
    let taps = self::taps(&engine.geometry, &long);
    let decoded = decode_taps(&engine, &taps, &context(""), 5);
    assert_eq!((decoded.candidates.len(), decoded.autocorrect), (1, None));
}

#[test]
fn a_letter_chosen_on_purpose_stays() {
    let engine = small();
    let mut typed = taps(&engine.geometry, "thw");
    typed[2].exact = true;
    let decoded = decode_taps(&engine, &typed, &context(""), 8);
    assert_eq!(decoded.autocorrect, None);
    let kept = |c: &Candidate| c.text.contains('w');
    assert!(decoded.candidates.iter().all(kept), "{decoded:?}");
}

#[test]
fn a_low_tap_can_be_the_space_bar() {
    let engine = small();
    let mut typed = taps(&engine.geometry, "thebcat");
    typed[3].y += KEY_HEIGHT * 0.42;
    let decoded = decode_taps(&engine, &typed, &context(""), 8);
    assert_eq!(written(&decoded, &typed), "the cat");
}

#[test]
fn accents_have_their_own_keys_and_can_be_left_out() {
    let engine = engine_with(vec![open(GERMAN.as_bytes())], qwertz());
    for (typed, meant) in [
        ("uber", "über"),
        ("über", "über"),
        ("strasse", "straße"),
        ("straße", "straße"),
        ("schön", "schön"),
        ("schon", "schon"),
        ("nivht", "nicht"),
    ] {
        assert_eq!(write_word(&engine, "", typed), meant, "{typed}");
    }
}

#[test]
fn every_enabled_language_counts() {
    let lists = vec![open(SMALL.as_bytes()), open(GERMAN.as_bytes())];
    let engine = engine_with(lists, qwertz());
    assert_eq!(write_word(&engine, "", "auch"), "auch");
    assert_eq!(write_word(&engine, "", "hwllo"), "hello");
    assert_eq!(write_word(&engine, "", "nivht"), "nicht");
}

#[test]
fn letters_without_a_key_or_list_do_no_harm() {
    let mut engine = small();
    engine.geometry = Geometry::default();
    assert_eq!(write_word(&engine, "", "hello"), "hello");
    assert!(decode_glide(&mut engine, &[], &context(""), 5).is_empty());
    let engine = Engine::default();
    assert_eq!(write_word(&engine, "", "hello"), "hello");
    assert!(predict(&engine, &context("hello"), 5).is_empty());
    let decoded = decode_taps(&engine, &[], &context(""), 5);
    assert_eq!(decoded.autocorrect, None);
}

#[test]
fn an_undone_correction_is_not_made_again() {
    let mut engine = small();
    assert_eq!(write_word(&engine, "", "teh"), "the");
    engine.user.reject("teh", "the");
    assert_eq!(write_word(&engine, "", "teh"), "teh");
}

#[test]
fn words_are_learned_on_the_second_use() {
    let mut engine = small();
    let start = context("");
    engine.user.observe(&context("the"), "Zorblat", DAY);
    assert!(!engine.user.knows("zorblat"));
    engine.user.observe(&context("the"), "Zorblat", DAY);
    assert!(engine.user.knows("zorblat"));
    assert_eq!(write_word(&engine, "", "Zorblat"), "Zorblat");
    assert_eq!(write_word(&engine, "", "zorblsr"), "Zorblat");
    let next = predict(&engine, &context("the"), 3);
    assert_eq!(next[0].text, "Zorblat");

    engine.user.block("zorblat");
    assert_ne!(write_word(&engine, "", "zorblsr"), "Zorblat");
    engine.user.observe(&start, "zorblat", DAY);
    engine.user.observe(&start, "zorblat", DAY);
    assert!(!engine.user.knows("zorblat"));
    engine.user.unblock("zorblat");

    for junk in ["a", "ab3", "'tis", "tis'", "x--y", "http://x"] {
        engine.user.observe(&start, junk, DAY);
        engine.user.observe(&start, junk, DAY);
        assert!(!engine.user.knows(junk), "{junk}");
    }
    // The capital belongs to the sentence, not to the word.
    engine.user.observe(&start, "Quuxing", DAY);
    engine.user.observe(&start, "Quuxing", DAY);
    let entries = engine.user.entries();
    assert!(entries.iter().any(|entry| entry.text == "quuxing"));
}

#[test]
fn blocked_words_vanish_from_the_lists_too() {
    let mut engine = small();
    engine.user.block("help");
    let typed = taps(&engine.geometry, "hel");
    let decoded = decode_taps(&engine, &typed, &context(""), 20);
    assert!(decoded.candidates.iter().all(|c| c.text != "help"));
}

#[test]
fn a_shortcut_is_written_out() {
    let mut engine = small();
    engine.user.add("on my way", Some("omw"));
    assert_eq!(write_word(&engine, "", "omw"), "on my way");
    engine.user.add("Retro", None);
    assert_eq!(write_word(&engine, "", "retro"), "retro");
    assert_eq!(engine.user.entries().len(), 2);
    engine.user.remove("on my way");
    assert_eq!(write_word(&engine, "", "omw"), "omw");
}

#[test]
fn old_habits_fade() {
    let mut user = UserModel::default();
    for _ in 0..10 {
        user.observe(&context("the"), "habit", DAY);
    }
    let now = user.frequency("habit", DAY).expect("learned");
    let later = user.frequency("habit", DAY + 720).expect("still known");
    assert!(later < now);
}

#[test]
fn a_model_survives_saving_and_refuses_damage() {
    let mut user = UserModel::default();
    for _ in 0..3 {
        user.observe(&context("the"), "Zorblat", DAY);
    }
    user.add("on my way", Some("omw"));
    user.block("moist");
    user.reject("teh", "the");
    let bytes = user.to_bytes();
    let back = UserModel::from_bytes(&bytes).expect("reads back");
    assert_eq!(back.to_bytes(), bytes);
    assert_eq!(back.entries(), user.entries());
    assert!(back.is_blocked("Moist") && back.is_rejected("Teh", "the"));
    assert_eq!(back.expansion("omw"), Some("on my way"));
    for at in 0..bytes.len() {
        assert!(UserModel::from_bytes(&bytes[..at]).is_err());
        let mut damaged = bytes.clone();
        damaged[at] ^= 0x55;
        assert!(UserModel::from_bytes(&damaged).is_err());
    }
}

/// A word for each number, all letters.
fn numbered(mut number: u32) -> String {
    let mut word = String::from("q");
    for _ in 0..5 {
        word.push(char::from(b'a' + (number % 26) as u8));
        number /= 26;
    }
    word
}

#[test]
fn a_model_stays_bounded() {
    let mut user = UserModel::default();
    let started = Instant::now();
    for number in 0..40_000 {
        let after = context(&numbered(number / 3));
        user.observe(&after, &numbered(number), DAY + number / 500);
    }
    for _ in 0..3 {
        user.observe(&context("the"), "kept", DAY + 90);
    }
    println!("40000 new words learned in {:?}", started.elapsed());
    let bytes = user.to_bytes();
    assert!(user.knows("kept"));
    assert!(bytes.len() < 1_500_000, "{} bytes", bytes.len());
}

#[test]
fn the_next_word_is_guessed() {
    let engine = small();
    assert!(context_count() > 900, "{}", context_count());
    let first = |previous: &str| predict(&engine, &context(previous), 3)[0].text.clone();
    assert_eq!(first(""), "I");
    assert_eq!(first("thank"), "you");
    let mut thank_you = context("you");
    thank_you.before_previous = "Thank".to_owned();
    assert_eq!(predict(&engine, &thank_you, 3)[0].text, "so");
    assert_eq!(first("zebra"), "the");
    let decoded = predict(&engine, &context("zebra"), 3);
    assert!(decoded.len() == 3 && decoded.iter().all(|c| c.kind == Kind::Next));
}

/// A finger drawing `word`: corners cut, off by `sigma` key widths at each
/// letter, trembling on the way, and slower where it turns.
fn path_of(geometry: &Geometry, word: &str, sigma: f32, noise: &mut Noise) -> Vec<PathPoint> {
    let mut stops: Vec<[f32; 2]> = Vec::new();
    let mut last = None;
    for ch in lexicon::fold(word).chars() {
        if last == Some(ch) {
            continue;
        }
        last = Some(ch);
        let key = key(geometry, ch).expect("a letter key");
        stops.push([
            sigma.mul_add(noise.normal() * KEY_WIDTH, key.x),
            sigma.mul_add(noise.normal() * KEY_WIDTH, key.y),
        ]);
    }
    let mut raw = vec![stops[0]; 3];
    for pair in stops.windows(2) {
        let way = (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]);
        let steps = (way / 9.0).ceil().max(2.0) as usize;
        for step in 1..=steps {
            // Eased, so points crowd near the letters.
            let t = step as f32 / steps as f32;
            let t = t * t * 2.0_f32.mul_add(-t, 3.0);
            raw.push([
                t.mul_add(pair[1][0] - pair[0][0], pair[0][0]),
                t.mul_add(pair[1][1] - pair[0][1], pair[0][1]),
            ]);
        }
    }
    raw.push(raw[raw.len() - 1]);
    // A finger rounds its corners.
    for _ in 0..2 {
        let sharp = raw.clone();
        for at in 1..raw.len() - 1 {
            for axis in 0..2 {
                raw[at][axis] =
                    0.25 * (sharp[at - 1][axis] + sharp[at + 1][axis]) + 0.5 * sharp[at][axis];
            }
        }
    }
    let tremble = sigma * 0.1 * KEY_WIDTH;
    raw.iter()
        .enumerate()
        .map(|(at, p)| PathPoint {
            x: noise.normal().mul_add(tremble, p[0]),
            y: noise.normal().mul_add(tremble, p[1]),
            t: at as f32 * 8.0,
        })
        .collect()
}

#[test]
fn glides_find_their_words() {
    let mut engine = small();
    let mut noise = Noise(7);
    for word in [
        "hello", "keyboard", "the", "tomorrow", "friend", "don't", "you", "London",
    ] {
        let path = path_of(&engine.geometry, word, 0.15, &mut noise);
        let found = decode_glide(&mut engine, &path, &context(""), 3);
        assert_eq!(found[0].text, word);
    }
    let words = |path: &[PathPoint], engine: &mut Engine| {
        let found = decode_glide(engine, path, &context(""), 10);
        found.into_iter().map(|c| c.text).collect::<Vec<_>>()
    };
    let path = path_of(&engine.geometry, "shit", 0.0, &mut noise);
    assert!(!words(&path, &mut engine).contains(&"shit".to_owned()));
    for _ in 0..2 {
        engine.user.observe(&context(""), "zorblat", DAY);
    }
    let path = path_of(&engine.geometry, "zorblat", 0.1, &mut noise);
    assert_eq!(words(&path, &mut engine)[0], "zorblat");
}

// From here on, the real list.

fn real_list() -> Option<(Vec<u8>, Lexicon)> {
    let path = std::env::var_os("PORTAL_TEST_WORDLIST")?;
    let raw = std::fs::read(path).expect("the word list reads");
    let mut text = Vec::new();
    if raw.starts_with(&[0x1f, 0x8b]) {
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&*raw), &mut text)
            .expect("the word list unpacks");
    } else {
        text = raw;
    }
    let started = Instant::now();
    let mut file = Vec::new();
    compile(&*text, &mut file).expect("the word list compiles");
    let compiled = started.elapsed();
    let size = file.len();
    let started = Instant::now();
    let list = Lexicon::open(Arc::new(file)).expect("the word list opens");
    println!(
        "{} words, {size} bytes, compiled in {compiled:?}, opened in {:?}",
        list.word_count(),
        started.elapsed()
    );
    assert!(size < 3_500_000);
    Some((text, list))
}

/// The words of the list from the most usual down, offensive ones left out.
fn usual_words(text: &[u8]) -> Vec<(String, u8)> {
    let text = String::from_utf8_lossy(text);
    let mut words: Vec<(String, u8)> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("word="))
        .filter(|line| !line.contains("offensive") && !line.contains("not_a_word"))
        .filter_map(|line| {
            let (word, rest) = line.split_once(",f=")?;
            Some((word.to_owned(), rest.split(',').next()?.parse().ok()?))
        })
        .collect();
    words.sort_by_key(|(_, frequency)| std::cmp::Reverse(*frequency));
    words
}

/// Slips people make, with the word before where it matters.
const TYPOS: &[(&str, &str)] = &[
    ("teh", "the"),
    ("adn", "and"),
    ("hte", "the"),
    ("thr", "the"),
    ("taht", "that"),
    ("wiht", "with"),
    ("waht", "what"),
    ("jsut", "just"),
    ("whta", "what"),
    ("thst", "that"),
    ("becuase", "because"),
    ("becasue", "because"),
    ("recieve", "receive"),
    ("beleive", "believe"),
    ("freind", "friend"),
    ("wierd", "weird"),
    ("thier", "their"),
    ("definately", "definitely"),
    ("seperate", "separate"),
    ("occured", "occurred"),
    ("untill", "until"),
    ("tommorow", "tomorrow"),
    ("tomorow", "tomorrow"),
    ("goverment", "government"),
    ("enviroment", "environment"),
    ("neccessary", "necessary"),
    ("begining", "beginning"),
    ("beautifull", "beautiful"),
    ("realy", "really"),
    ("probaly", "probably"),
    ("diffrent", "different"),
    ("intresting", "interesting"),
    ("accross", "across"),
    ("adress", "address"),
    ("wich", "which"),
    ("knwo", "know"),
    ("somthing", "something"),
    ("poeple", "people"),
    ("peopel", "people"),
    ("pwople", "people"),
    ("prople", "people"),
    ("hapoy", "happy"),
    ("tgank", "thank"),
    ("thabks", "thanks"),
    ("rhanks", "thanks"),
    ("pleade", "please"),
    ("oleasw", "please"),
    ("morninf", "morning"),
    ("mornimg", "morning"),
    ("tonighr", "tonight"),
    ("wprking", "working"),
    ("workinh", "working"),
    ("computwr", "computer"),
    ("keybiard", "keyboard"),
    ("windoe", "window"),
    ("messsage", "message"),
    ("helllo", "hello"),
    ("gello", "hello"),
    ("questiom", "question"),
    ("anotjer", "another"),
    ("shoukd", "should"),
    ("woukd", "would"),
    ("cpuld", "could"),
    ("dont", "don't"),
    ("didnt", "didn't"),
    ("doesnt", "doesn't"),
    ("cant", "can't"),
    ("wont", "won't"),
    ("isnt", "isn't"),
    ("ive", "I've"),
    ("im", "I'm"),
    ("thats", "that's"),
    ("whats", "what's"),
    ("youre", "you're"),
    ("theyre", "they're"),
    ("i", "I"),
    ("monday", "Monday"),
    ("english", "English"),
    ("thankyou", "thank you"),
    ("ofthe", "of the"),
    ("inthe", "in the"),
    ("alot", "a lot"),
];

/// Names, commands and words with a look-alike: to be left as typed.
const KEPT: &[&str] = &[
    "ill",
    "well",
    "were",
    "id",
    "its",
    "hell",
    "shell",
    "wed",
    "shed",
    "lets",
    "sudo",
    "grep",
    "systemd",
    "nginx",
    "github",
    "chmod",
    "ssh",
    "tmux",
    "yaml",
    "json",
    "localhost",
    "neovim",
    "kde",
    "plasma",
    "ubuntu",
    "debian",
    "regex",
    "async",
    "npm",
    "ls",
    "cd",
    "lol",
    "btw",
    "omg",
    "hmmm",
    "sooo",
    "noooo",
    "iPhone",
    "GitHub",
    "README",
    "x86",
    "main.rs",
    "foo_bar",
    "user@host",
    "/etc",
    "form",
    "from",
    "then",
    "than",
    "quite",
    "quiet",
    "loose",
    "lose",
    "retrorerr",
    "xkcdqz",
    "kernel's",
    "well-known",
    "ok",
    "gonna",
    "wanna",
    "mark",
    "may",
    "us",
    "bash",
    "linux",
];

fn percent(part: usize, whole: usize) -> f64 {
    100.0 * part as f64 / whole.max(1) as f64
}

#[derive(Default)]
struct Timing(Vec<f64>);

impl Timing {
    fn run<T>(&mut self, work: impl FnOnce() -> T) -> T {
        let started = Instant::now();
        let result = work();
        self.0.push(started.elapsed().as_secs_f64() * 1000.0);
        result
    }

    fn report(&mut self, what: &str) -> (f64, f64) {
        self.0.sort_by(f64::total_cmp);
        let at = |share: usize| self.0[(self.0.len() - 1) * share / 1000];
        println!(
            "{what}: median {:.3} ms, 99 % {:.3} ms, worst {:.3} ms over {}",
            at(500),
            at(990),
            at(1000),
            self.0.len()
        );
        (at(500), at(1000))
    }
}

#[test]
fn real_typos() {
    let Some((_, list)) = real_list() else { return };
    let engine = engine_with(vec![list], qwerty());
    let mut wrong = String::new();
    let mut noise = Noise(42);
    let mut right = 0;
    for (typed, meant) in TYPOS {
        // Struck a little off the middle, as fingers do.
        let mut struck = taps(&engine.geometry, typed);
        for tap in &mut struck {
            tap.x += noise.normal() * 0.12 * KEY_WIDTH;
            tap.y += noise.normal() * 0.12 * KEY_WIDTH;
        }
        let decoded = decode_taps(&engine, &struck, &context("zebra"), 5);
        let got = written(&decoded, &struck);
        if got == *meant {
            right += 1;
        } else {
            let _ = writeln!(
                wrong,
                "{typed}: {got}, not {meant}: {:?}",
                decoded.candidates
            );
        }
    }
    println!("typos put right: {right} of {}\n{wrong}", TYPOS.len());
    assert_eq!(right, TYPOS.len());
}

#[test]
fn real_words_are_kept() {
    let Some((text, list)) = real_list() else {
        return;
    };
    let engine = engine_with(vec![list], qwerty());
    let mut changed = Vec::new();
    for typed in KEPT {
        let got = write_word(&engine, "zebra", typed);
        if got != *typed {
            changed.push(format!("{typed}: {got}"));
        }
    }
    assert!(changed.is_empty(), "{changed:?}");

    // Meant apostrophes are the only change a listed word may see.
    let meant = ["cant", "wont", "whats", "hows"];
    let mut strong = context("");
    strong.strength = Strength::Strong;
    for (word, _) in usual_words(&text) {
        let taps = taps(&engine.geometry, &word);
        let got = written(&decode_taps(&engine, &taps, &strong, 5), &taps);
        if got != word && !meant.contains(&&*word) {
            changed.push(format!("{word}: {got}"));
        }
    }
    println!("listed words changed: {}", changed.len());
    assert!(changed.is_empty(), "{changed:?}");
}

/// How many of the usual words come out right, and what goes wrong.
fn noisy_accuracy(engine: &Engine, words: &[&str], sigma: [f32; 2], timing: &mut Timing) -> f64 {
    let mut noise = Noise(2026);
    let (mut right, mut plain, mut offered, mut listed, mut left) = (0, 0, 0, 0, 0);
    let mut wrong = String::new();
    for &word in words {
        let struck = noisy_taps(&engine.geometry, word, sigma, &mut noise);
        let typed: String = struck.iter().map(|tap| tap.ch).collect();
        let decoded = timing.run(|| decode_taps(engine, &struck, &context("zebra"), 3));
        let got = written(&decoded, &struck);
        plain += usize::from(typed.eq_ignore_ascii_case(word));
        offered += usize::from(decoded.candidates.iter().any(|c| c.text == word));
        if got.eq_ignore_ascii_case(word) {
            right += 1;
            continue;
        }
        let known = engine.lexicons[0].contains_ignoring_case(&typed);
        listed += usize::from(known);
        left += usize::from(!known && got == typed);
        if wrong.len() < 1500 {
            let _ = write!(
                wrong,
                "{word}<{typed}>{got}{}  ",
                if known { "!" } else { "" }
            );
        }
    }
    println!(
        "noise {sigma:?} px: typed right {:.1} %, after correction {:.1} %, among three {:.1} %; \
         {listed} slips are words themselves, {left} left alone\n{wrong}",
        percent(plain, words.len()),
        percent(right, words.len()),
        percent(offered, words.len()),
    );
    percent(right, words.len())
}

#[test]
fn real_noisy_taps() {
    let Some((text, list)) = real_list() else {
        return;
    };
    let engine = engine_with(vec![list], qwerty());
    let words = usual_words(&text);
    let usual: Vec<&str> = words
        .iter()
        .map(|(word, _)| word.as_str())
        .filter(|word| word.len() >= 4 && word.chars().all(|c| c.is_ascii_alphabetic()))
        .take(2000)
        .collect();
    let mut timing = Timing::default();
    let finger = 0.35 * KEY_WIDTH;
    let accuracy = noisy_accuracy(&engine, &usual, [finger, finger], &mut timing);
    // The same share of a key's height: a finger half as sure again.
    let harsh = [finger, 0.35 * KEY_HEIGHT];
    noisy_accuracy(&engine, &usual, harsh, &mut timing);
    // Someone who has written a lot is served no worse, nor slower.
    let mut used = Engine {
        lexicons: engine.lexicons.clone(),
        geometry: qwerty(),
        ..Engine::default()
    };
    for (at, (word, _)) in words.iter().step_by(3).take(7000).enumerate() {
        for _ in 0..=at % 4 {
            used.user.observe(&context("the"), word, DAY);
        }
    }
    let mut used_timing = Timing::default();
    let experienced = noisy_accuracy(&used, &usual, [finger, finger], &mut used_timing);
    used_timing.report("tap words with much learned");
    assert!(experienced >= 93.0, "{experienced}");

    let long: Vec<&str> = words
        .iter()
        .map(|(word, _)| word.as_str())
        .filter(|word| (12..=20).contains(&word.len()) && word.is_ascii())
        .take(1000)
        .collect();
    let mut long_timing = Timing::default();
    noisy_accuracy(&engine, &long, [finger, finger], &mut long_timing);
    let (median, _) = timing.report("tap words");
    let (long_median, _) = long_timing.report("tap words of 12 to 20 letters");
    assert!(accuracy >= 93.0, "{accuracy}");
    if !cfg!(debug_assertions) {
        assert!(median < 1.0 && long_median < 4.0);
    }
}

#[test]
fn real_glides() {
    let Some((text, list)) = real_list() else {
        return;
    };
    let mut engine = engine_with(vec![list], qwerty());
    let words: Vec<String> = usual_words(&text)
        .into_iter()
        .map(|(word, _)| word)
        .filter(|word| lexicon::fold(word).len() >= 3)
        .take(3000)
        .collect();
    for (sigma, asked, step) in [(0.25, 0, 50), (0.25, 1, 3), (0.35, 2, 3)] {
        let mut noise = Noise(11 + asked);
        let mut timing = Timing::default();
        let (mut first, mut three, mut count) = (0, 0, 0);
        let mut wrong = String::new();
        for word in words.iter().step_by(step) {
            let path = path_of(&engine.geometry, word, sigma, &mut noise);
            let found = timing.run(|| decode_glide(&mut engine, &path, &context("zebra"), 3));
            let same = |c: &Candidate| lexicon::fold(&c.text) == lexicon::fold(word);
            count += 1;
            first += usize::from(found.first().is_some_and(same));
            three += usize::from(found.iter().any(same));
            if !found.first().is_some_and(same) && wrong.len() < 1200 {
                let got: Vec<&str> = found.iter().map(|c| &*c.text).collect();
                let _ = write!(wrong, "{word}>{got:?} ");
            }
        }
        println!(
            "glides, {sigma} keys off: first {:.1} %, among three {:.1} % of {count}\n{wrong}",
            percent(first, count),
            percent(three, count)
        );
        let (median, _) = timing.report("glides");
        if asked < 2 {
            assert!(percent(first, count) >= 85.0 && percent(three, count) >= 95.0);
        }
        if !cfg!(debug_assertions) {
            assert!(median < 8.0);
        }
    }
}

/// Names and coinages in no list, typed cleanly.
const UNLISTED: &[&str] = &[
    "Wojciech",
    "Siobhan",
    "Nguyen",
    "Priyanka",
    "Oluwaseun",
    "Zelenskyy",
    "Kwame",
    "Xiaomi",
    "Huawei",
    "Mistral",
    "Copenhagen",
    "Figma",
    "Spotify",
    "Netflix",
    "Discord",
    "Reddit",
    "Twitch",
    "Roblox",
    "Minecraft",
    "Fortnite",
    "Valheim",
    "Hyprland",
    "Caelestia",
    "Noctalia",
    "tawcroot",
    "freedreno",
    "zink",
    "smithay",
    "tokio",
    "serde",
    "axum",
    "bevy",
    "tauri",
    "deno",
    "vite",
    "svelte",
    "nixos",
    "alacritty",
    "kitty",
    "ripgrep",
    "fzf",
    "btop",
    "eza",
    "yolo",
    "rizz",
    "skibidi",
    "bruh",
    "sus",
    "simp",
    "vibe",
    "covid",
    "crypto",
    "bitcoin",
    "ethereum",
    "doge",
    "vlog",
    "selfie",
    "emoji",
    "hashtag",
    "airpods",
    "uber",
    "lyft",
    "doordash",
    "venmo",
    "tiktok",
    "whatsapp",
    "gmail",
];

#[test]
fn real_unlisted_names() {
    let Some((_, list)) = real_list() else { return };
    let engine = engine_with(vec![list], qwerty());
    let mut changed = Vec::new();
    for typed in UNLISTED {
        let got = write_word(&engine, "zebra", typed);
        if !got.eq_ignore_ascii_case(typed) {
            changed.push(format!("{typed}: {got}"));
        }
    }
    println!(
        "unlisted names changed: {} of {}: {changed:?}",
        changed.len(),
        UNLISTED.len()
    );
}
