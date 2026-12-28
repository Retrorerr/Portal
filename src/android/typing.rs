//! Portal's keyboard on the Android side.
//!
//! One thread owns the typing session. Keys, reports from the desktop and what goes out to it
//! all pass through here, so they keep one order. The thread is Kotlin's own
//! (`TypingEngine.start`), which lets it call back without looking classes up.

use crate::android::{accessibility, ime};
use crate::core::{
    config::APP_FILES_ROOT,
    desktop_account::active_desktop_home_rel,
    ime_policy::FieldKind,
    typing::{
        dictionaries,
        lexicon::{Lexicon, LexiconBytes},
        session::{Caps, Edit, Field, Offer, Session, Settings},
        shell::{read_aliases, read_history},
        user::UserModel,
        Geometry, Key, PathPoint, Strength, Tap,
    },
};
use jni::{
    objects::{JFloatArray, JObject, JString, JValue},
    sys::{jboolean, jfloat, jint, jintArray, jstring},
    JNIEnv,
};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        mpsc::{Receiver, RecvTimeoutError, Sender},
        Arc, Mutex, PoisonError,
    },
    time::{Duration, Instant, SystemTime},
};

/// Qt applies a key after text that arrives right behind it, so text waits this long.
const KEY_SETTLE: Duration = Duration::from_millis(60);
/// How long a key waits for the text before it to arrive.
const TEXT_SETTLE: Duration = Duration::from_millis(90);
/// Learned words are saved this long after the last change.
const SAVE_AFTER: Duration = Duration::from_secs(20);
const RETRY_AFTER: Duration = Duration::from_secs(60);
const MAX_HISTORY_BYTES: u64 = 256 * 1024;

const KEY_BACKSPACE: u32 = 14;
const KEY_ENTER: u32 = 28;

pub enum Op {
    // From the keyboard.
    Shown(bool),
    Keys(Geometry),
    Tap(Tap),
    Glide(Vec<PathPoint>, Caps),
    Space,
    Backspace,
    Enter,
    Insert(String),
    Pick(usize),
    Forget(usize),
    Key {
        code: u32,
        down: bool,
    },
    Configure(Settings),
    /// Word lists by name, the language being typed first.
    Languages(Vec<String>),
    RemoveWord(String),
    ForgetWords,
    ListWords(Sender<String>),
    Save,
    // From the desktop.
    Focus(Field),
    Describe(Field),
    Report {
        before: String,
        after: String,
        selected: bool,
    },
    Reset,
    /// The caret may go elsewhere.
    Leave,
    Workspace,
    // From this module's own workers.
    Fetched,
    Names(Box<Names>),
}

/// What the open workspace calls things.
#[derive(Default)]
pub struct Names {
    programs: Vec<String>,
    words: Vec<String>,
    history: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListState {
    Ready,
    Fetching,
    Failed,
}

static OPS: Mutex<Option<Sender<Op>>> = Mutex::new(None);
/// The other end of `OPS` until the engine's thread takes it.
static WAITING: Mutex<Option<Receiver<Op>>> = Mutex::new(None);
static WORKSPACE: Mutex<Option<PathBuf>> = Mutex::new(None);
static LISTS: Mutex<BTreeMap<String, ListState>> = Mutex::new(BTreeMap::new());

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Does nothing until the desktop has been up in this process.
pub fn post(op: Op) {
    if let Some(ops) = lock(&OPS).as_ref() {
        let _ = ops.send(op);
    }
}

/// A click, touch or physical key is on its way to the desktop.
pub fn caret_may_move() {
    post(Op::Leave);
}

/// A desktop session starts from this root filesystem.
pub fn workspace_started(rootfs: &Path) {
    *lock(&WORKSPACE) = Some(rootfs.to_owned());
    post(Op::Workspace);
}

fn folder() -> PathBuf {
    Path::new(APP_FILES_ROOT).join("keyboard")
}

fn list_path(name: &str) -> PathBuf {
    folder().join(format!("{name}.words"))
}

fn learned_path() -> PathBuf {
    folder().join("learned")
}

/// Commands that were held and forgotten, a line each.
fn hidden_path() -> PathBuf {
    folder().join("hidden-commands")
}

/// A file mapped into memory: a word list is read a few pages at a time.
struct Mapped {
    start: *const u8,
    len: usize,
}

// SAFETY: the mapping is private, read-only and lives as long as the value.
unsafe impl Send for Mapped {}
unsafe impl Sync for Mapped {}

impl Mapped {
    fn open(path: &Path) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        let file = std::fs::File::open(path)?;
        let len = usize::try_from(file.metadata()?.len()).unwrap_or(0);
        if len == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        // SAFETY: a fresh mapping of an open file; the result is checked.
        let start = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if start == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self {
            start: start.cast(),
            len,
        })
    }
}

impl AsRef<[u8]> for Mapped {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: the mapping covers `len` bytes. Lists are replaced by renaming, never in place.
        unsafe { std::slice::from_raw_parts(self.start, self.len) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: unmapped once, with the size it was mapped with.
        unsafe { libc::munmap(self.start.cast_mut().cast(), self.len) };
    }
}

/// The keyboard thread's own state around the session.
struct Typist {
    session: Session,
    shown: bool,
    languages: Vec<String>,
    /// When a real key last went out: text behind it waits.
    last_key: Option<Instant>,
    last_text: Option<Instant>,
    /// Ctrl, Alt or Super is held, so keys are shortcuts.
    held: Vec<u32>,
    unsaved: bool,
    face: String,
    last_fetch: Option<Instant>,
    names_from: Option<PathBuf>,
}

impl Typist {
    fn new() -> Self {
        let mut session = Session::default();
        match std::fs::read(learned_path()).map(|bytes| UserModel::from_bytes(&bytes)) {
            Ok(Ok(user)) => session.engine.user = user,
            Ok(Err(error)) => log::warn!("Learned words are unreadable: {error:#}"),
            Err(_) => {}
        }
        if let Ok(hidden) = std::fs::read_to_string(hidden_path()) {
            session.shell.set_hidden(hidden.lines().map(String::from));
        }
        Self {
            session,
            shown: false,
            languages: Vec::new(),
            last_key: None,
            last_text: None,
            held: Vec::new(),
            unsaved: false,
            face: String::new(),
            last_fetch: None,
            names_from: None,
        }
    }

    fn handle(&mut self, op: Op) {
        let session = &mut self.session;
        match op {
            Op::Shown(shown) => {
                self.shown = shown;
                if shown {
                    self.session.day = today();
                    self.read_names();
                    self.fetch_missing();
                } else {
                    self.session.pause();
                    self.save();
                }
                // The next opening starts from what the desktop says now.
                self.face.clear();
            }
            Op::Keys(geometry) => session.engine.geometry = geometry,
            Op::Tap(tap) => {
                self.unsaved = true;
                session.tap(tap);
            }
            Op::Glide(path, caps) => {
                self.unsaved = true;
                session.glide(&path, caps);
            }
            Op::Space => {
                self.unsaved = true;
                session.space(uptime_ms());
            }
            Op::Backspace => session.backspace(),
            Op::Enter => {
                session.enter();
                if std::mem::take(&mut session.unknown_command) {
                    self.names_from = None;
                    self.read_names();
                }
            }
            Op::Insert(text) => session.insert(&text),
            Op::Pick(index) => {
                self.unsaved = true;
                session.pick(index);
            }
            Op::Forget(index) => {
                self.unsaved = true;
                session.forget(index);
            }
            Op::Key { code, down } => self.key(code, down),
            Op::Configure(settings) => {
                session.settings = settings;
                session.refresh();
            }
            Op::Languages(names) => {
                if self.languages != names {
                    self.languages = names;
                    self.open_lists();
                    self.fetch_missing();
                }
            }
            Op::RemoveWord(word) => {
                self.unsaved = true;
                session.engine.user.remove(&word);
                session.engine.user.forget(&word);
            }
            Op::ForgetWords => {
                self.unsaved = true;
                session.engine.user = UserModel::default();
                session.shell.set_hidden([]);
            }
            Op::ListWords(answer) => {
                let words: Vec<String> = session
                    .engine
                    .user
                    .entries()
                    .iter()
                    .map(|entry| {
                        format!(
                            "{}\t{}\t{}",
                            entry.text,
                            entry.shortcut.as_deref().unwrap_or_default(),
                            u8::from(entry.added)
                        )
                    })
                    .collect();
                let _ = answer.send(words.join("\n"));
            }
            Op::Save => self.save(),
            Op::Focus(field) => {
                session.focus(field);
                if self.shown && field.kind == FieldKind::Terminal {
                    self.names_from = None;
                    self.read_names();
                }
            }
            Op::Describe(field) => session.describe(field),
            Op::Report {
                before,
                after,
                selected,
            } => session.report(&before, &after, selected),
            Op::Reset => session.reset(),
            Op::Leave => session.leave(),
            Op::Workspace => {
                session.shell.leave();
                self.names_from = None;
                if self.shown {
                    self.read_names();
                }
            }
            Op::Fetched => self.open_lists(),
            Op::Names(names) => {
                session.shell.set_programs(names.programs);
                session.shell.set_history(names.history);
                session.set_names(names.words);
            }
        }
        self.send_text();
    }

    /// A real key. Text on its way goes first, or the key would overtake it.
    fn key(&mut self, code: u32, down: bool) {
        let modifier = is_modifier(code);
        let recent = |at: Instant| at.elapsed() < TEXT_SETTLE;
        if down && !modifier && self.last_text.is_some_and(recent) {
            ime::settle_text(TEXT_SETTLE);
        }
        accessibility::desktop_key(code, down);
        if modifier {
            self.held.retain(|held| *held != code);
            if down {
                self.held.push(code);
            }
        } else if down {
            self.last_key = Some(Instant::now());
            // Function and volume keys leave the caret where it is.
            if !matches!(code, 59..=68 | 87 | 88 | 99 | 113..=116) {
                // Ctrl+C, D and U leave a shell with an empty line.
                let empties = self.held.iter().any(|held| matches!(held, 29 | 97))
                    && matches!(code, 46 | 32 | 22);
                self.session.key_sent(empties);
            }
        }
    }

    fn send_text(&mut self) {
        let edits = self.session.take_edits();
        if edits.is_empty() {
            return;
        }
        if !ime::is_ime_context_active() {
            // Nothing to write into: only what the key fallback can type gets through.
            for edit in edits {
                match edit {
                    Edit::Commit(text) => {
                        ime::dispatch_committed_text(text);
                    }
                    Edit::Delete(count) => {
                        accessibility::tap_ime_key(KEY_BACKSPACE, count.min(64));
                    }
                    Edit::Enter => {
                        accessibility::tap_ime_key(KEY_ENTER, 1);
                    }
                }
            }
            return;
        }
        if let Some(wait) = self
            .last_key
            .take()
            .and_then(|at| KEY_SETTLE.checked_sub(at.elapsed()))
        {
            std::thread::sleep(wait);
        }
        ime::send_edits(edits);
        self.last_text = Some(Instant::now());
    }

    fn open_lists(&mut self) {
        let mut lexicons = Vec::new();
        for name in &self.languages {
            let opened = Mapped::open(&list_path(name))
                .map_err(anyhow::Error::from)
                .and_then(|mapped| Lexicon::open(Arc::new(mapped) as LexiconBytes));
            match opened {
                Ok(lexicon) => {
                    lock(&LISTS).insert(name.clone(), ListState::Ready);
                    lexicons.push(Arc::new(lexicon));
                }
                Err(error) => {
                    // A list of an older version is fetched again.
                    if list_path(name).exists() {
                        log::warn!("Word list {name} is unusable: {error:#}");
                        let _ = std::fs::remove_file(list_path(name));
                    }
                }
            }
        }
        self.session.engine.lexicons = lexicons;
        self.session.refresh();
    }

    fn fetch_missing(&mut self) {
        let missing: Vec<String> = self
            .languages
            .iter()
            .filter(|name| dictionaries::find(name).is_some() && !list_path(name).exists())
            .cloned()
            .collect();
        if missing.is_empty() {
            return;
        }
        let mut lists = lock(&LISTS);
        if lists.values().any(|state| *state == ListState::Fetching) {
            return;
        }
        let known = missing.iter().all(|name| lists.contains_key(name));
        if known && self.last_fetch.is_some_and(|at| at.elapsed() < RETRY_AFTER) {
            return;
        }
        self.last_fetch = Some(Instant::now());
        for name in &missing {
            lists.insert(name.clone(), ListState::Fetching);
        }
        drop(lists);
        let spawned = std::thread::Builder::new()
            .name("portal-word-lists".into())
            .spawn(move || {
                for name in missing {
                    let state = match fetch(&name) {
                        Ok(()) => ListState::Ready,
                        Err(error) => {
                            log::warn!("Word list {name}: {error:#}");
                            ListState::Failed
                        }
                    };
                    lock(&LISTS).insert(name, state);
                    post(Op::Fetched);
                }
            });
        if spawned.is_err() {
            lock(&LISTS).retain(|_, state| *state != ListState::Fetching);
        }
    }

    fn read_names(&mut self) {
        let workspace = lock(&WORKSPACE).clone();
        if workspace.is_none() || self.names_from == workspace {
            return;
        }
        self.names_from.clone_from(&workspace);
        let _ = std::thread::Builder::new()
            .name("portal-word-names".into())
            .spawn(move || {
                if let Some(rootfs) = workspace {
                    post(Op::Names(Box::new(Names::read(&rootfs))));
                }
            });
    }

    fn save(&mut self) {
        if !std::mem::take(&mut self.unsaved) {
            return;
        }
        let hidden: Vec<&str> = self.session.shell.hidden().collect();
        for (path, bytes) in [
            (learned_path(), self.session.engine.user.to_bytes()),
            (hidden_path(), hidden.join("\n").into_bytes()),
        ] {
            let part = path.with_extension("part");
            let saved = std::fs::create_dir_all(folder())
                .and_then(|()| std::fs::write(&part, bytes))
                .and_then(|()| std::fs::rename(&part, &path));
            if let Err(error) = saved {
                log::warn!("Learned words could not be saved: {error}");
            }
        }
    }

    /// What the keyboard shows: how keys reach the desktop, the case, the kind of field, whether
    /// a word is being typed, then a line for each suggestion.
    fn face(&self) -> String {
        let text = ime::is_ime_context_active();
        let field = self.session.field();
        let mut face = format!(
            "{}{}{}{}",
            if text { 't' } else { 'k' },
            match self.session.caps() {
                Caps::Off => 0,
                Caps::Once => 1,
                Caps::Lock => 2,
            },
            match field.kind {
                FieldKind::Text | FieldKind::Code => 't',
                FieldKind::Terminal => 's',
                FieldKind::Url => 'u',
                FieldKind::Email => 'e',
                FieldKind::Number => 'n',
                FieldKind::Phone => 'h',
                FieldKind::Password => 'p',
                FieldKind::Name => 'm',
            },
            u8::from(self.session.is_composing())
        );
        if text {
            for suggestion in self.session.suggestions() {
                face.push('\n');
                face.push(match suggestion.offer {
                    Offer::Word(crate::core::typing::Kind::Typed) => 't',
                    Offer::Word(_) => 'w',
                    Offer::Emoji => 'e',
                    Offer::Command => 'c',
                });
                face.push(if suggestion.applied { '1' } else { '0' });
                face.push_str(self.session.label(suggestion));
            }
        }
        face
    }
}

pub fn is_modifier(code: u32) -> bool {
    matches!(code, 29 | 42 | 54 | 56 | 58 | 97 | 100 | 125 | 126)
}

fn today() -> u32 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |time| (time.as_secs() / 86_400) as u32)
}

fn uptime_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn fetch(name: &str) -> anyhow::Result<()> {
    let source = dictionaries::find(name).ok_or_else(|| anyhow::anyhow!("no such list"))?;
    let page = crate::android::update_net::get_text(&source.url(), source.page_limit())?;
    std::fs::create_dir_all(folder())?;
    let part = folder().join(format!("{name}.part"));
    let started = Instant::now();
    let mut out = std::io::BufWriter::new(std::fs::File::create(&part)?);
    source.build(&page, &mut out)?;
    out.into_inner()
        .map_err(std::io::IntoInnerError::into_error)?
        .sync_all()?;
    std::fs::rename(&part, list_path(name))?;
    log::info!(
        "Word list {name} is ready ({} ms to build)",
        started.elapsed().as_millis()
    );
    Ok(())
}

impl Names {
    fn read(rootfs: &Path) -> Self {
        let home = rootfs.join(active_desktop_home_rel(rootfs));
        let mut programs: Vec<String> = [
            rootfs.join("usr/bin"),
            rootfs.join("usr/sbin"),
            rootfs.join("usr/local/bin"),
            home.join(".local/bin"),
            home.join(".cargo/bin"),
        ]
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with(['.', '[']))
        .collect();
        for file in [
            ".bashrc",
            ".bash_aliases",
            ".zshrc",
            ".config/fish/config.fish",
        ] {
            programs.extend(
                read_end(&home.join(file))
                    .iter()
                    .flat_map(|text| read_aliases(text)),
            );
        }
        programs.extend(
            std::fs::read_dir(home.join(".config/fish/functions"))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    Some(name.strip_suffix(".fish")?.to_owned())
                }),
        );
        programs.extend(
            [
                "cd", "alias", "export", "source", "history", "exit", "jobs", "umask",
            ]
            .map(String::from),
        );
        let mut words: Vec<String> = programs
            .iter()
            .filter(|name| name.len() > 2 && name.chars().all(char::is_alphabetic))
            .cloned()
            .collect();
        for entry in std::fs::read_dir(rootfs.join("usr/share/applications"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            if let Some(name) = text.lines().find_map(|line| line.strip_prefix("Name=")) {
                words.extend(
                    name.split(|ch: char| !ch.is_alphabetic())
                        .filter(|word| word.len() > 2)
                        .map(String::from),
                );
            }
        }
        let history = [
            ".bash_history",
            ".zsh_history",
            ".local/share/fish/fish_history",
        ]
        .iter()
        .filter_map(|file| read_end(&home.join(file)))
        .flat_map(|text| read_history(&text))
        .collect();
        Self {
            programs,
            words,
            history,
        }
    }
}

/// The last part of a text file, from the start of a line.
fn read_end(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let skipped = len > MAX_HISTORY_BYTES;
    if skipped {
        file.seek(SeekFrom::End(-(MAX_HISTORY_BYTES as i64))).ok()?;
    }
    let mut bytes = Vec::new();
    file.take(MAX_HISTORY_BYTES).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if skipped {
        text.split_once('\n').map(|(_, rest)| rest.to_owned())
    } else {
        Some(text)
    }
}

/// The emoji a word stands for, from the keyboard's own table.
fn read_emoji(table: &str) -> HashMap<String, String> {
    let mut named = HashMap::new();
    let mut described: HashMap<String, (String, u32)> = HashMap::new();
    // Comments and group names have no tab; the emoji for # does.
    for line in table.lines() {
        let mut parts = line.split('\t');
        let (Some(emoji), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        let name = name.to_lowercase();
        let name = name.strip_suffix(" face").unwrap_or(&name);
        named
            .entry(name.to_owned())
            .or_insert_with(|| emoji.to_owned());
        for word in parts.next().unwrap_or_default().split(' ') {
            let entry = described
                .entry(word.to_lowercase())
                .or_insert_with(|| (emoji.to_owned(), 0));
            entry.1 += 1;
        }
    }
    // A word that fits many emoji says too little to pick one.
    for (word, (emoji, uses)) in described {
        if uses <= 2 && word.chars().count() > 2 {
            named.entry(word).or_insert(emoji);
        }
    }
    named
}

fn run(env: &mut JNIEnv<'_>, engine: &JObject<'_>, ops: &Receiver<Op>, emoji: &str) {
    let mut typist = Typist::new();
    typist.session.set_emoji(read_emoji(emoji));
    typist.session.day = today();
    loop {
        let op = if typist.unsaved {
            match ops.recv_timeout(SAVE_AFTER) {
                Ok(op) => op,
                Err(RecvTimeoutError::Timeout) => Op::Save,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            let Ok(op) = ops.recv() else { return };
            op
        };
        typist.handle(op);
        if !typist.shown {
            continue;
        }
        let face = typist.face();
        if face == typist.face {
            continue;
        }
        let shown = env.with_local_frame(4, |env| -> jni::errors::Result<()> {
            let text = env.new_string(&face)?;
            env.call_method(
                engine,
                "onFace",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&text)],
            )?;
            Ok(())
        });
        if shown.is_err() {
            let _ = env.exception_clear();
        }
        typist.face = face;
    }
}

// --- Called by TypingEngine.kt ------------------------------------------------

/// Called before the engine's thread starts, so that nothing said in between is lost.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeOpen(
    _env: JNIEnv<'_>,
    _engine: JObject<'_>,
) {
    let mut current = lock(&OPS);
    if current.is_none() {
        let (sender, ops) = std::sync::mpsc::channel();
        *current = Some(sender);
        *lock(&WAITING) = Some(ops);
    }
}

/// Serves the keyboard on the calling thread until the process ends.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeRun(
    mut env: JNIEnv<'_>,
    engine: JObject<'_>,
    emoji: JString<'_>,
) {
    let Some(ops) = lock(&WAITING).take() else {
        return;
    };
    let emoji = text(&mut env, &emoji);
    ime::report_focus();
    run(&mut env, &engine, &ops, &emoji);
}

fn text(env: &mut JNIEnv<'_>, value: &JString<'_>) -> String {
    env.get_string(value)
        .map_or_default(|text| text.to_string_lossy().into_owned())
}

fn caps(value: jint) -> Caps {
    match value {
        1 => Caps::Once,
        2 => Caps::Lock,
        _ => Caps::Off,
    }
}

fn floats(env: &JNIEnv<'_>, array: &JFloatArray<'_>) -> Vec<f32> {
    let len = env.get_array_length(array).unwrap_or(0).clamp(0, 16_384);
    let mut values = vec![0.0; len as usize];
    if env.get_float_array_region(array, 0, &mut values).is_err() {
        let _ = env.exception_clear();
        values.clear();
    }
    values
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeShown(
    _env: JNIEnv<'_>,
    _engine: JObject<'_>,
    shown: jboolean,
) {
    post(Op::Shown(shown != 0));
}

/// How much of the screen's height the keyboard covers, in thousandths. Windows end above it.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeRoom(
    _env: JNIEnv<'_>,
    _engine: JObject<'_>,
    thousandths: jint,
) {
    ime::send_ime_command(&format!("ROOM:{thousandths}"));
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeApp(
    _env: JNIEnv<'_>,
    _engine: JObject<'_>,
    kind: jint,
) {
    ime::set_app_in_front(u8::try_from(kind).unwrap_or(0));
}

/// The letter keys: their characters, then centre and size of each.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeKeys(
    mut env: JNIEnv<'_>,
    _engine: JObject<'_>,
    letters: JString<'_>,
    boxes: JFloatArray<'_>,
    space_top: jfloat,
) {
    let letters = text(&mut env, &letters);
    let boxes = floats(&env, &boxes);
    let keys = letters
        .chars()
        .zip(boxes.as_chunks::<4>().0)
        .map(|(ch, &[x, y, width, height])| Key {
            ch,
            x,
            y,
            width,
            height,
        })
        .collect();
    post(Op::Keys(Geometry { keys, space_top }));
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeTap(
    _env: JNIEnv<'_>,
    _engine: JObject<'_>,
    ch: jint,
    x: jfloat,
    y: jfloat,
    exact: jboolean,
) {
    if let Some(ch) = char::from_u32(ch as u32) {
        post(Op::Tap(Tap {
            ch,
            x,
            y,
            exact: exact != 0,
        }));
    }
}

/// The points of a glide as x, y and milliseconds since it began.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeGlide(
    env: JNIEnv<'_>,
    _engine: JObject<'_>,
    points: JFloatArray<'_>,
    shift: jint,
) {
    let points = floats(&env, &points);
    let path = points
        .as_chunks::<3>()
        .0
        .iter()
        .map(|&[x, y, t]| PathPoint { x, y, t })
        .collect();
    post(Op::Glide(path, caps(shift)));
}

/// Keys whose meaning is text: 0 space, 1 backspace, 2 enter.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeEdit(
    _env: JNIEnv<'_>,
    _engine: JObject<'_>,
    edit: jint,
) {
    post(match edit {
        0 => Op::Space,
        1 => Op::Backspace,
        _ => Op::Enter,
    });
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeInsert(
    mut env: JNIEnv<'_>,
    _engine: JObject<'_>,
    value: JString<'_>,
) {
    let value = text(&mut env, &value);
    if !value.is_empty() {
        post(Op::Insert(value));
    }
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativePick(
    _env: JNIEnv<'_>,
    _engine: JObject<'_>,
    index: jint,
    forget: jboolean,
) {
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    post(if forget == 0 {
        Op::Pick(index)
    } else {
        Op::Forget(index)
    });
}

/// A key of the desktop, by its evdev code.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeKey(
    _env: JNIEnv<'_>,
    _engine: JObject<'_>,
    code: jint,
    down: jboolean,
) {
    if (1..=127).contains(&code) {
        let (code, down) = (code as u32, down != 0);
        if lock(&OPS).is_some() {
            post(Op::Key { code, down });
        } else {
            accessibility::desktop_key(code, down);
        }
    }
}

/// Correction strength, then the switches as bits.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeConfigure(
    _env: JNIEnv<'_>,
    _engine: JObject<'_>,
    strength: jint,
    switches: jint,
) {
    let on = |bit: i32| switches & (1 << bit) != 0;
    post(Op::Configure(Settings {
        strength: match strength {
            0 => Strength::Off,
            1 => Strength::Gentle,
            3 => Strength::Strong,
            _ => Strength::Standard,
        },
        suggestions: on(0),
        auto_caps: on(1),
        double_space: on(2),
        undo_with_backspace: on(3),
        learn: on(4),
        emoji: on(5),
    }));
}

/// Names of word lists with commas between them, the language being typed first.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeLanguages(
    mut env: JNIEnv<'_>,
    _engine: JObject<'_>,
    names: JString<'_>,
) {
    let names = text(&mut env, &names);
    post(Op::Languages(
        names
            .split(',')
            .filter(|name| dictionaries::find(name).is_some())
            .map(String::from)
            .collect(),
    ));
}

/// For each list named: 0 not here, 1 ready, 2 on its way, 3 failed, 4 there is none.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeListStates(
    mut env: JNIEnv<'_>,
    _engine: JObject<'_>,
    names: JString<'_>,
) -> jintArray {
    let names = text(&mut env, &names);
    let states: Vec<jint> = names
        .split(',')
        .map(|name| {
            if dictionaries::find(name).is_none() {
                return 4;
            }
            match lock(&LISTS).get(name) {
                Some(ListState::Fetching) => 2,
                Some(ListState::Failed) => 3,
                _ => jint::from(list_path(name).exists()),
            }
        })
        .collect();
    let Ok(array) = env.new_int_array(states.len() as jint) else {
        return std::ptr::null_mut();
    };
    let _ = env.set_int_array_region(&array, 0, &states);
    array.into_raw()
}

/// The personal and learned words, a line each: word, shortcut, whether it was added by hand.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeWords(
    env: JNIEnv<'_>,
    _engine: JObject<'_>,
) -> jstring {
    let (answer, words) = std::sync::mpsc::channel();
    post(Op::ListWords(answer));
    let words = words
        .recv_timeout(Duration::from_millis(500))
        .unwrap_or_default();
    env.new_string(words)
        .map_or(std::ptr::null_mut(), JString::into_raw)
}

/// Adds a word with its shortcut, or with `remove` takes it out. No word clears what was learned.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_keyboard_TypingEngine_nativeForget(
    mut env: JNIEnv<'_>,
    _engine: JObject<'_>,
    word: JString<'_>,
) {
    let word = text(&mut env, &word);
    post(if word.is_empty() {
        Op::ForgetWords
    } else {
        Op::RemoveWord(word)
    });
}
