//! Snapshots and backups in the running Portal: takes snapshots of the open
//! workspace by itself, brings a desktop that stopped starting back with them,
//! and does what the user asks for in Workspace settings.
//!
//! How snapshots work is [`crate::core::snapshots`]'s business, and which one a
//! broken desktop goes back to is its `policy`'s. This decides when.

use crate::android::utils::{compose_overlay, thread::spawn_named};
use crate::android::{diagnostics, runtime::guest::GuestRuntime, workspace_switch};
use crate::core::snapshots::{
    archive,
    policy::{self, Recovery, Stage, Step},
    restore::{self, Scope},
    store::{self, Reason, Request, Snapshot},
    Cancelled, NoRoom, PackagesChanged, Place, Work,
};
use crate::core::{config, provisioning, runtime::ProcessSpec, signal::Signal, workspaces};
use jni::{
    objects::JClass,
    sys::{jboolean, jint, jlong, jstring},
    JNIEnv,
};
use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex, MutexGuard, PoisonError,
    },
    time::Duration,
};

/// Beside `renderer-mode`: "off" when Portal takes no snapshots by itself.
const SETTING: &str = "automatic-snapshots";
/// In the snapshots folder: a [`Recovery`] that is not over.
const RECOVERY: &str = "recovery.json";

const MINUTE: u64 = 60;
const DAY: u64 = 24 * 60 * MINUTE;
/// A desktop that ran this long works.
const SETTLES: Duration = Duration::from_secs(MINUTE);
/// From then to the first snapshot, so starting apps comes first.
const FIRST_SNAPSHOT: u64 = 2 * MINUTE;
/// From one that was not possible to the next.
const RETRY: u64 = 10 * MINUTE;

const GB: u64 = 1 << 30;
/// Free storage that snapshots nobody asked for leave.
const RESERVE: u64 = 3 * GB;
/// And ones the user or a restore needs.
const LAST_RESERVE: u64 = GB / 2;

/// While the user waits, and while they work.
const THREADS: usize = 4;
const QUIET_THREADS: usize = 2;

/// Something the user waits for. There is one at a time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Job {
    Snapshot,
    /// To the snapshot made at this time, if known.
    GoBack(Option<u64>),
    Delete,
    BackUp,
    OpenBackup,
    /// Finding out what changed since the desktop last started.
    Check,
    /// Apps are being installed or updated.
    Wait,
    /// Going back did not help: the workspace gets its last state again.
    PutBack,
}

impl Job {
    const fn name(self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::GoBack(_) => "go-back",
            Self::Delete => "delete",
            Self::BackUp => "back-up",
            Self::OpenBackup => "open-backup",
            Self::Check => "check",
            Self::Wait => "wait",
            Self::PutBack => "put-back",
        }
    }
}

struct State {
    job: Option<Job>,
    /// Percent.
    progress: u8,
    /// Why the last one failed, until the interface was told.
    error: Option<String>,
}

static STATE: Mutex<State> = Mutex::new(State {
    job: None,
    progress: 0,
    error: None,
});
/// The user cancelled the job.
static CANCELLED: AtomicBool = AtomicBool::new(false);
/// Goes up when something more important than an automatic snapshot begins.
static INTERRUPTIONS: AtomicU64 = AtomicU64::new(0);

/// This session has shown its desktop, and it kept running for a while.
static SHOWN: AtomicBool = AtomicBool::new(false);
static WORKS: AtomicBool = AtomicBool::new(false);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn app_files() -> &'static Path {
    Path::new(config::APP_FILES_ROOT)
}

/// The open workspace.
fn place() -> Place {
    Place::of(&config::workspace_dir())
}

fn is_automatic() -> bool {
    fs::read_to_string(app_files().join(SETTING)).map_or(true, |setting| setting.trim() != "off")
}

/// Whether the user waits for something that needs the workspace to stay as it
/// is.
pub fn busy() -> bool {
    state().job.is_some()
}

/// What failed, in words for the user.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Why `error` happened, for the user. None when they wanted it.
fn explain(error: &anyhow::Error) -> Option<String> {
    let full = error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.raw_os_error() == Some(libc::ENOSPC))
    });
    if error.is::<Cancelled>() {
        None
    } else if let Some(NoRoom { needed, free }) = error.downcast_ref() {
        let missing = needed.saturating_sub(*free) as f64 / GB as f64;
        Some(format!(
            "Free up {:.1} GB of storage first.",
            missing.max(0.1)
        ))
    } else if full {
        Some("Your device ran out of storage.".into())
    } else if error.is::<PackagesChanged>() {
        Some("Apps were being installed or updated. Try again once that is done.".into())
    } else if let Some(unreadable) = error.downcast_ref::<archive::Unreadable>() {
        Some(format!("{unreadable}."))
    } else if let Some(Refused(reason)) = error.downcast_ref() {
        Some(reason.clone())
    } else {
        Some("Something went wrong. A diagnostics export says what.".into())
    }
}

fn begin(job: Job) -> anyhow::Result<()> {
    {
        let mut state = state();
        anyhow::ensure!(
            state.job.is_none(),
            Refused("Portal is still busy with the last one.".into())
        );
        *state = State {
            job: Some(job),
            progress: 0,
            error: None,
        };
        CANCELLED.store(false, Ordering::Release);
        INTERRUPTIONS.fetch_add(1, Ordering::AcqRel);
    }
    diagnostics::host_event("snapshots", &format!("{job:?} starts"));
    publish();
    Ok(())
}

/// Another part of the same job.
fn continue_with(job: Job) {
    {
        let mut state = state();
        state.job = Some(job);
        state.progress = 0;
    }
    diagnostics::host_event("snapshots", &format!("{job:?}"));
    publish();
}

fn end(error: Option<&anyhow::Error>) {
    diagnostics::host_event(
        "snapshots",
        &error.map_or_else(|| "done".into(), |error| format!("failed: {error:#}")),
    );
    {
        let mut state = state();
        state.job = None;
        state.error = error.and_then(explain);
    }
    publish();
    state().error = None;
}

fn report(done: f32) {
    let percent = (done.clamp(0.0, 1.0) * 100.0) as u8;
    {
        let mut state = state();
        if state.progress == percent {
            return;
        }
        state.progress = percent;
    }
    publish();
}

/// How a job runs.
const WORK: Work<'static> = Work {
    threads: THREADS,
    cancelled: &|| CANCELLED.load(Ordering::Acquire),
    progress: &report,
};

/// Runs `work` as the one thing the user waits for. None when it failed, and
/// the state says why.
fn run<T>(job: Job, work: impl FnOnce() -> anyhow::Result<T>) -> Option<T> {
    let outcome = match begin(job) {
        Ok(()) => work(),
        Err(error) => {
            log::warn!("snapshots: {job:?} refused: {error}");
            return None;
        }
    };
    end(outcome.as_ref().err());
    outcome.ok()
}

/// Err with what else has the workspace right now.
fn ensure_free() -> anyhow::Result<()> {
    match workspace_switch::other_work() {
        Some(reason) => Err(Refused(reason.into()).into()),
        None => Ok(()),
    }
}

/// Lets tawcroot finish a hard link it was stopped in the middle of. It does
/// when a guest starts.
fn settle_links(place: &Place) {
    if place.links.join("intent").exists() {
        GuestRuntime::new(&place.rootfs).execute(ProcessSpec::new("true"), None, None);
    }
}

// ---------------------------------------------------------------- automatic

/// A new session starts, and nothing is known about it yet.
pub fn session_starts() {
    SHOWN.store(false, Ordering::Release);
    WORKS.store(false, Ordering::Release);
}

/// The desktop is on screen. Also called when it comes back to it.
pub fn desktop_shows() {
    if SHOWN.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Some(session) = super::launch::session_signal() {
        let place = place();
        spawn_named("snapshots", move || {
            publish();
            look_after(&place, &session);
        });
    }
}

/// Waits until the session ends, at most for `time`. Whether it did.
fn ended_within(session: &Signal, time: Duration) -> bool {
    let until = std::time::Instant::now() + time;
    loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        if session.is_raised() || left.is_zero() {
            return session.is_raised();
        }
        crate::core::signal::wait(&[session], &[], Some(left));
    }
}

/// Stays with a session: notices that it works, then keeps a snapshot of it
/// every day.
fn look_after(place: &Place, session: &Signal) {
    if ended_within(session, SETTLES) {
        return;
    }
    WORKS.store(true, Ordering::Release);
    if let Some(recovery) = read_recovery(place) {
        write_recovery(place, recovery.over().as_ref());
        publish();
    }
    // The desktop goes first.
    // SAFETY: changes the calling thread only, and those it starts from here.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS as _, 0, 10);
    }
    let mut due = workspaces::now_unix() + FIRST_SNAPSHOT;
    loop {
        // In steps: a sleeping device's clock for waits stands still.
        let left = due.saturating_sub(workspaces::now_unix());
        if ended_within(session, Duration::from_secs(left.min(60 * MINUTE))) {
            return;
        }
        if workspaces::now_unix() >= due {
            due = workspaces::now_unix() + take_automatically(place, session);
        }
    }
}

/// Returns how long to wait until the next one.
fn take_automatically(place: &Place, session: &Signal) -> u64 {
    if !is_automatic() {
        return DAY;
    }
    if !provisioning::RuntimeArtifact::is_installed(&place.rootfs)
        || busy()
        || super::system_updates::package_work_busy()
    {
        return RETRY;
    }
    let interruptions = INTERRUPTIONS.load(Ordering::Acquire);
    let work = Work {
        threads: QUIET_THREADS,
        cancelled: &|| {
            session.is_raised() || INTERRUPTIONS.load(Ordering::Acquire) != interruptions
        },
        progress: &|_| {},
    };
    match take_and_tidy(place, Reason::Working, &work) {
        Err(error) if error.is::<PackagesChanged>() || error.is::<Cancelled>() => RETRY,
        _ => DAY,
    }
}

/// Takes a snapshot unless a recent one has the same programs, and deletes
/// those that are no longer worth their storage.
fn take_and_tidy(place: &Place, reason: Reason, work: &Work<'_>) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    let now = workspaces::now_unix();
    let tidy = || -> anyhow::Result<()> {
        let short = provisioning::available_bytes(&place.rootfs)? < RESERVE + GB;
        let mut expired = policy::expired(&store::list(place)?, now, short);
        // The user can still undo that.
        let broken = read_recovery(place).and_then(|recovery| recovery.broken);
        expired.retain(|id| Some(*id) != broken);
        if !expired.is_empty() {
            store::delete(place, &expired)?;
        }
        Ok(())
    };
    let taken = tidy().and_then(|()| {
        let request = Request {
            reason,
            unless_since: Some(now.saturating_sub(DAY)),
            reserve: RESERVE,
        };
        let taken = store::take(place, request, work)?;
        tidy()?;
        Ok(taken)
    });
    let outcome = match &taken {
        Ok(Some(snapshot)) => format!("took {}", snapshot.id),
        Ok(None) => "nothing changed".into(),
        Err(error) => format!("failed: {error:#}"),
    };
    diagnostics::host_event(
        "snapshots",
        &format!("{reason:?} {outcome} ms={}", started.elapsed().as_millis()),
    );
    publish();
    taken.map(|_| ())
}

/// Keeps how the workspace is before Portal changes its system. The change is
/// what the user asked for, so it happens with or without a snapshot.
pub fn before_change(progress: &(dyn Fn(f32) + Sync)) {
    if !is_automatic() {
        return;
    }
    INTERRUPTIONS.fetch_add(1, Ordering::AcqRel);
    let work = Work {
        threads: THREADS,
        cancelled: &|| false,
        progress,
    };
    if let Err(error) = take_and_tidy(&place(), Reason::BeforeUpdate, &work) {
        log::warn!("snapshots: changing the system without one: {error:#}");
    }
}

// ----------------------------------------------------------------- recovery

fn read_recovery(place: &Place) -> Option<Recovery> {
    let text = fs::read(place.snapshots.join(RECOVERY)).ok()?;
    serde_json::from_slice(&text).ok()
}

fn write_recovery(place: &Place, recovery: Option<&Recovery>) {
    let path = place.snapshots.join(RECOVERY);
    let written = match recovery {
        Some(recovery) => serde_json::to_vec(recovery)
            .map_err(anyhow::Error::from)
            .and_then(|text| provisioning::write_atomic(&path, &text)),
        None => match fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        },
    };
    if let Err(error) = written {
        log::error!("snapshots: could not record the recovery: {error:#}");
    }
}

/// Whether Portal can do something by itself about a desktop that did not
/// start because of `reason`. One that ran for a while before is not broken,
/// and one this device can't show at all is not the workspace's doing.
pub fn can_recover(reason: &str) -> bool {
    use crate::android::anland;
    let can_show = anland::is_anland_requested()
        || config::active_distro()
            .unavailable_reason(anland::kgsl_available())
            .is_none();
    let place = place();
    !WORKS.load(Ordering::Acquire)
        && can_show
        && is_automatic()
        && !busy()
        && Recovery::after(read_recovery(&place), reason, workspaces::now_unix()).next()
            != Step::AskUser
        && store::list(&place).is_ok_and(|snapshots| !snapshots.is_empty())
}

/// Brings back a desktop that did not start and whose session is stopped. The
/// result is a workspace switch's: the desktop starts again, or the user is
/// told what is wrong.
pub fn recover(reason: String) {
    spawn_named("snapshots", move || {
        let Ok(workspace) = workspace_switch::begin_in_place_reconfigure("snapshots", "recover")
        else {
            // Whatever has the workspace starts the desktop when it is done.
            return;
        };
        if try_again(&place(), &reason) {
            workspace_switch::finish_in_place_reconfigure(workspace);
        } else {
            workspace_switch::give_up_reconfigure(reason);
        }
    });
}

/// Whether there is another way to try to start the desktop, which is then
/// ready to be tried.
fn try_again(place: &Place, reason: &str) -> bool {
    let now = workspaces::now_unix();
    let mut recovery = Recovery::after(read_recovery(place), reason, now);
    // A new graphics driver gets its chances, and is replaced, on its own. That
    // counts starts, and there is none before an interrupted restore is done.
    if super::mesa_layer::is_on_trial() && !restore::is_interrupted(place) {
        return true;
    }
    let Step::GoBack(times) = recovery.next() else {
        recovery.stage = Stage::StartedAgain;
        recovery.started_again_at = now;
        write_recovery(place, Some(&recovery));
        diagnostics::host_event("snapshots", "starting the desktop again as it is");
        return true;
    };
    // Packages that are half installed may be why. The system must not change
    // under them, and may be fine once they are done.
    if workspace_switch::other_work().is_some() {
        return wait_for_other_work();
    }
    let went = begin(Job::Check).and_then(|()| {
        let went = go_back_to_a_desktop_that_starts(place, &mut recovery, times);
        end(went.as_ref().err());
        went
    });
    if matches!(went, Ok(true)) {
        return true;
    }
    recovery.stage = Stage::LeftToUser;
    write_recovery(place, Some(&recovery));
    false
}

/// Whether apps that are being installed or updated were done in time.
fn wait_for_other_work() -> bool {
    const LONGEST: u64 = 30 * MINUTE;
    if begin(Job::Wait).is_err() {
        return false;
    }
    let until = workspaces::now_unix() + LONGEST;
    let is_over = loop {
        if workspace_switch::other_work().is_none() {
            break true;
        }
        if workspaces::now_unix() >= until {
            break false;
        }
        std::thread::sleep(Duration::from_secs(1));
    };
    end(None);
    is_over
}

fn go_back_to_a_desktop_that_starts(
    place: &Place,
    recovery: &mut Recovery,
    times: usize,
) -> anyhow::Result<bool> {
    settle_links(place);
    let kept = recovery.broken.and_then(|id| find(place, id));
    let broken = match kept {
        Some(broken) => broken,
        None => keep_current(place)?,
    };
    recovery.broken = Some(broken.id);
    let snapshots = store::list(place)?;
    let Some(fallback) = policy::fallback(&snapshots, broken.system, times) else {
        if times > 0 {
            continue_with(Job::PutBack);
            restore_whole(place, broken.id, Scope::SystemAndSettings)?;
        }
        return Ok(false);
    };
    let made = find(place, fallback.snapshot).map(|snapshot| snapshot.created);
    recovery.went_back_to = made;
    recovery.stage = Stage::WentBack(times + 1);
    // First: Portal may be closed before it is done.
    write_recovery(place, Some(recovery));
    continue_with(Job::GoBack(made));
    restore_whole(place, fallback.snapshot, fallback.scope)?;
    Ok(true)
}

/// How something runs that Portal began by itself or can't leave half done.
const UNSTOPPABLE: Work<'static> = Work {
    cancelled: &|| false,
    ..WORK
};

fn restore_whole(place: &Place, id: u64, scope: Scope) -> anyhow::Result<()> {
    restore::restore(place, id, scope, &UNSTOPPABLE)?;
    super::system_updates::system_went_back(&place.rootfs);
    Ok(())
}

fn find(place: &Place, id: u64) -> Option<Snapshot> {
    store::list(place)
        .ok()?
        .into_iter()
        .find(|snapshot| snapshot.id == id)
}

/// A snapshot to undo a restore with.
fn keep_current(place: &Place) -> anyhow::Result<Snapshot> {
    let request = Request {
        reason: Reason::BeforeRestore,
        unless_since: None,
        reserve: LAST_RESERVE,
    };
    store::take(place, request, &UNSTOPPABLE)?
        .ok_or_else(|| anyhow::anyhow!("no snapshot was taken"))
}

/// Finishes going back to a snapshot if Portal was closed in the middle of it.
/// Until then the open workspace must not run.
pub fn finish_interrupted() -> anyhow::Result<()> {
    let place = place();
    if !restore::is_interrupted(&place) {
        return Ok(());
    }
    begin(Job::GoBack(None))?;
    let finished = restore::finish_interrupted(&place, &UNSTOPPABLE);
    if finished.is_ok() {
        super::system_updates::system_went_back(&place.rootfs);
    }
    end(finished.as_ref().err());
    finished
}

// --------------------------------------------------------- what the user does

/// Goes back to a snapshot, behind the veil. The desktop starts again however
/// it ends. `then` is what to remember if it worked.
fn go_back(id: u64, scope: Scope, undo: Option<Recovery>) {
    let place = place();
    let made = find(&place, id).map(|snapshot| snapshot.created);
    run(Job::GoBack(made), || {
        ensure_free()?;
        let workspace = workspace_switch::begin_in_place_reconfigure("snapshots", "go back")
            .map_err(Refused)?;
        settle_links(&place);
        let went = keep_current(&place).and_then(|_| restore_whole(&place, id, scope));
        if went.is_ok() {
            write_recovery(&place, undo.as_ref());
        }
        workspace_switch::finish_in_place_reconfigure(workspace);
        went
    });
}

/// Undoes what [`recover`] did, for a user who would rather repair their
/// desktop. Portal then leaves it to them.
fn undo_recovery() {
    let recovery = read_recovery(&place());
    if let Some((broken, recovery)) = recovery.and_then(|it| Some((it.broken?, it))) {
        let left = Recovery {
            stage: Stage::LeftToUser,
            ..recovery
        };
        go_back(broken, Scope::SystemAndSettings, Some(left));
    }
}

fn take_for_user() {
    run(Job::Snapshot, || {
        ensure_free()?;
        let request = Request {
            reason: Reason::Manual,
            unless_since: None,
            reserve: LAST_RESERVE,
        };
        store::take(&place(), request, &WORK)
    });
}

/// Writes a backup of the open workspace. Whether it is complete.
fn back_up(file: fs::File) -> bool {
    run(Job::BackUp, || {
        ensure_free()?;
        let registry = workspaces::Registry::read(app_files())?;
        let workspace = registry.active();
        let header = archive::Header::new(
            workspace.name.clone(),
            workspace.distro,
            workspaces::now_unix(),
        );
        archive::write(&place(), header, &file, &WORK)?;
        match file.sync_all() {
            // Not every place a document can be in knows how to.
            Err(error) if !matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS)) => {
                Err(error.into())
            }
            _ => Ok(()),
        }
    })
    .is_some()
}

/// Whether there is no more than an unpacked image in `rootfs`, which only a
/// first setup that is not finished leaves, and nothing is working on it.
fn is_blank(rootfs: &Path) -> bool {
    use provisioning::{RuntimeArtifact, RuntimeClassification};
    super::setup::installation_idle_or_failed()
        && matches!(
            RuntimeArtifact::for_active_workspace().classify_runtime(rootfs),
            RuntimeClassification::Absent | RuntimeClassification::ValidatedImageOnly
        )
}

/// Makes a backup a workspace again: a new one, or the open one if that has
/// nothing but the start of its first setup.
fn open_backup(file: fs::File, size: Option<u64>) -> Option<workspaces::Workspace> {
    run(Job::OpenBackup, || {
        let incoming = workspaces::make_incoming(app_files())?;
        let place = Place::of(&incoming);
        let opened = archive::read(file, size, &place, &WORK, |header| {
            match workspace_switch::distro_unavailable(header.distro) {
                Some(reason) => Err(Refused(reason.into()).into()),
                None => Ok(()),
            }
        })
        .and_then(|header| {
            anyhow::ensure!(
                workspaces::system_ready(&place.rootfs),
                archive::Unreadable::Damaged
            );
            workspaces::adopt(
                app_files(),
                &incoming,
                &header.name,
                header.distro,
                workspaces::now_unix(),
                is_blank(&config::rootfs()),
            )
        });
        if opened.is_err() {
            if let Err(error) = workspaces::remove_tree(&incoming) {
                log::warn!("snapshots: a refused backup left files: {error:#}");
            }
        }
        opened
    })
}

// ----------------------------------------------------------------- interface

/// What the Backups page and the veil show.
fn state_json() -> String {
    let place = place();
    let snapshots = store::list(&place).unwrap_or_default();
    // Once there is a desktop to tell it on.
    let recovery = read_recovery(&place).filter(|recovery| match recovery.stage {
        Stage::Recovered => true,
        Stage::WentBack(_) => SHOWN.load(Ordering::Acquire),
        _ => false,
    });
    let state = state();
    serde_json::json!({
        "automatic": is_automatic(),
        "snapshots": snapshots.iter().rev().map(|snapshot| serde_json::json!({
            "id": snapshot.id,
            "created": snapshot.created,
            "reason": snapshot.reason,
        })).collect::<Vec<_>>(),
        "storage": store::storage_used(&place),
        "job": state.job.map(Job::name),
        "to": match state.job {
            Some(Job::GoBack(made)) => made,
            _ => None,
        },
        "progress": state.progress,
        "error": state.error,
        "canUndo": recovery
            .as_ref()
            .and_then(|recovery| recovery.broken)
            .is_some_and(|broken| snapshots.iter().any(|snapshot| snapshot.id == broken)),
        "wentBackTo": recovery.and_then(|recovery| recovery.went_back_to),
    })
    .to_string()
}

fn publish() {
    compose_overlay::publish_snapshots_state(&state_json());
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_Snapshots_nativeState(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jstring {
    new_string(&env, &state_json())
}

fn new_string(env: &JNIEnv<'_>, text: &str) -> jstring {
    env.new_string(text).map_or_else(
        |_| {
            let _ = env.exception_clear();
            std::ptr::null_mut()
        },
        jni::objects::JString::into_raw,
    )
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_Snapshots_nativeSetAutomatic(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    on: jboolean,
) {
    let path = app_files().join(SETTING);
    let setting = if on == 0 { "off\n" } else { "on\n" };
    if let Err(error) = provisioning::write_atomic(&path, setting.as_bytes()) {
        log::error!("snapshots: the setting could not be saved: {error:#}");
    }
    publish();
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_Snapshots_nativeTake(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    spawn_named("snapshots", take_for_user);
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_Snapshots_nativeGoBack(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    id: jlong,
    settings: jboolean,
) {
    let scope = if settings == 0 {
        Scope::System
    } else {
        Scope::SystemAndSettings
    };
    spawn_named("snapshots", move || go_back(id as u64, scope, None));
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_Snapshots_nativeUndoRecovery(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    spawn_named("snapshots", undo_recovery);
}

/// The user has seen that Portal went back.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_Snapshots_nativeForgetRecovery(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    write_recovery(&place(), None);
    publish();
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_Snapshots_nativeDelete(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    id: jlong,
) {
    spawn_named("snapshots", move || {
        run(Job::Delete, || store::delete(&place(), &[id as u64]))
    });
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_Snapshots_nativeCancel(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    CANCELLED.store(true, Ordering::Release);
}

/// Blocking. Whether the document at `fd` is a complete backup now.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_Snapshots_nativeBackUp(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    fd: jint,
) -> jboolean {
    match crate::android::file_transfer::duplicate(fd) {
        Ok(Some(file)) => u8::from(back_up(file)),
        _ => 0,
    }
}

/// Blocking. The workspace made of the document at `fd`, "" if Portal opens
/// it when it restarts, or null when it is not one it can use.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_Snapshots_nativeOpenBackup(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    fd: jint,
    size: jlong,
) -> jstring {
    let Ok(Some(file)) = crate::android::file_transfer::duplicate(fd) else {
        return std::ptr::null_mut();
    };
    let Some(workspace) = open_backup(file, u64::try_from(size).ok().filter(|size| *size > 0))
    else {
        return std::ptr::null_mut();
    };
    if super::launch::session_signal().is_none() {
        // The installer is on screen, not a desktop to leave.
        let next = workspaces::edit(app_files(), |registry| {
            registry.open_next = Some(workspace.id.clone());
            Ok(())
        });
        if let Err(error) = next {
            log::error!("snapshots: the restored workspace is not opened: {error:#}");
        }
        return new_string(&env, "");
    }
    workspace_switch::publish();
    new_string(&env, &workspace.id)
}
