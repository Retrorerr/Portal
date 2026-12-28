//! Deciding which of a hidden desktop's apps to put to sleep and where their
//! memory goes, and reading what `/proc` says (`android::utils::hibernate`
//! acts).
//!
//! Three things end an app in the background, foreground service or not:
//!
//! - Phone makers have a limit on what its processes together hold, graphics
//!   memory included. Memory in Android's compressed swap counts in full.
//!   `OxygenOS` looks every two minutes. The time on screen counts as well: an
//!   app that was over the limit for a while is ended at the first look after
//!   it left, so there may be only seconds.
//! - Android 17 can limit everything the app ever asked for, so also memory
//!   that belongs to no process. Its limits, with swap, start at half of the
//!   device's memory. Only what is in storage does not count.
//! - When the device runs out of memory, Android ends apps, the user's others
//!   first.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// One process of the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Process {
    pub pid: i32,
    /// What it alone holds, in memory or swapped out, in KiB.
    pub held: u64,
    /// It did next to nothing since the desktop left the screen.
    pub idle: bool,
    /// It has to stay awake.
    pub fixed: bool,
    pub asleep: bool,
    /// The first process of the app it is part of.
    pub app: i32,
    /// The app sleeps as a whole. Were only some of it to sleep, the rest
    /// could take that for hung and end it, as Steam does within a minute.
    pub whole: bool,
}

/// The kernel's rating of whom to end first, from -1000 to 1000, for an app.
/// Everything on the desktop starts with the same, so a compositor could go
/// before a small app. Browsers rate their tabs higher still, at 300.
const APP_ENDS_FIRST: i32 = 200;

/// The rating to give a process that holds so many KiB, unless its own will do.
pub fn end_first(held: u64, rating: &str) -> Option<i32> {
    let rating: i32 = rating.trim().parse().ok()?;
    (held >= WORTHWHILE_KIB && rating < APP_ENDS_FIRST).then_some(APP_ENDS_FIRST)
}

/// A smaller process is not worth stopping.
const WORTHWHILE_KIB: u64 = 64 * 1024;

const GIB: u64 = 1024 * 1024;

/// The device's memory, in KiB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub total: u64,
    pub available: u64,
    pub swap: u64,
    pub swap_free: u64,
    /// What all apps have in graphics memory and in buffers shared with it, on
    /// kernels that tell. It is in none of the apps' own figures.
    pub graphics: Option<u64>,
}

impl Device {
    /// From `/proc/meminfo`.
    pub fn read(meminfo: &str) -> Self {
        let amount = |name| field(meminfo, name).unwrap_or(0);
        Self {
            total: amount("MemTotal"),
            available: amount("MemAvailable"),
            swap: amount("SwapTotal"),
            swap_free: amount("SwapFree"),
            graphics: field(meminfo, "GPUTotalUsed")
                .map(|used| used + field(meminfo, "IonTotalUsed").unwrap_or(0)),
        }
    }

    /// Little is left for the app the user is in. Swap stays in use long after
    /// a shortage, so it counts only along with memory.
    pub fn short(&self) -> bool {
        self.available < self.total / 8
            || (self.available < self.total / 5 && self.swap > 0 && !self.can_swap(0))
    }

    /// Whether so much more may go to swap. Android takes a fifth left for a
    /// shortage and starts to end apps.
    pub fn can_swap(&self, amount: u64) -> bool {
        const LEAST: u64 = 256 * 1024;
        self.swap_free > (self.swap / 4).max(LEAST) + amount
    }

    /// What a desktop may keep in memory and swap, asleep or not, before the
    /// sleeping part has to go to storage.
    pub fn keeps(&self) -> u64 {
        self.total / 8 * 3
    }
}

/// What a hidden desktop may hold before some of it has to sleep, in KiB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    /// While apps that do nothing are among it.
    idle: u64,
    /// Before apps that work are stopped as well.
    pub working: u64,
}

impl Room {
    /// The makers' limits start at 26 % of the memory and end at 4 GiB,
    /// however much there is. Graphics memory counts, and an app that sleeps
    /// keeps its own. `stock`: the maker is known to have none.
    pub fn new(device: &Device, stock: bool) -> Self {
        let limit = (device.total / 4).min(GIB * 7 / 2);
        let graphics = device.graphics.unwrap_or(device.total / 10);
        Self {
            idle: if device.short() {
                0
            } else {
                limit.saturating_sub(graphics)
            },
            // Much of the graphics memory may be another app's, such as a game
            // the user plays while Portal builds something.
            working: if stock {
                device.keeps()
            } else {
                limit - graphics.min(limit / 2)
            },
        }
    }

    /// Music plays, and whatever has to do with it must go on.
    pub fn with_music(self) -> Self {
        Self {
            working: u64::MAX,
            ..self
        }
    }
}

/// The processes to put to sleep until the others hold less than there is room
/// for: idle ones first, and large before small. Empty while there is no need.
/// `more`: some fell asleep just now, and kept a part that cannot be moved.
pub fn choose(processes: Vec<Process>, room: Room, more: bool) -> Vec<Process> {
    let mut fit: Vec<_> = processes
        .iter()
        .filter(|process| !process.fixed && !process.asleep)
        .collect();
    // Of an app, first those that watch what they started, which has higher numbers.
    fit.sort_by_key(|process| process.pid);
    // What was left awake of an app because it had work, which is done now.
    let half: HashSet<i32> = processes
        .iter()
        .filter(|process| process.asleep)
        .map(|process| process.app)
        .collect();
    let mut chosen: Vec<Process> = Vec::new();
    let mut held: u64 = processes.iter().map(|process| process.held).sum();
    let mut take = |held: &mut u64, wanted: &dyn Fn(&Process) -> bool| {
        for process in &fit {
            if wanted(process) && !chosen.contains(process) {
                *held -= process.held;
                chosen.push(**process);
            }
        }
    };
    take(&mut held, &|one| one.whole && half.contains(&one.app));
    for (idle, room, more) in [(true, room.idle, more), (false, room.working, false)] {
        // Room to grow before the next look.
        let goal = room / 8 * 7;
        if held <= if more { goal } else { room } {
            continue;
        }
        let mut candidates: Vec<_> = fit
            .iter()
            .filter(|one| one.idle == idle && one.held >= WORTHWHILE_KIB)
            .collect();
        candidates.sort_by_key(|process| std::cmp::Reverse(process.held));
        for next in candidates {
            if held > goal {
                take(&mut held, &|one| {
                    one.pid == next.pid || (next.whole && one.app == next.app)
                });
            }
        }
    }
    chosen
}

/// The first process of the app that `pid` is part of. `command` gives what is
/// in `/proc/<pid>/cmdline`.
pub fn app(pid: i32, parents: &HashMap<i32, i32>, command: impl Fn(i32) -> String) -> i32 {
    let (mut first, mut program) = (pid, command(pid));
    for parent in line(pid, parents).skip(1) {
        let above = command(parent);
        if !same_app(&program, &above) {
            break;
        }
        (first, program) = (parent, above);
    }
    first
}

/// A process and all above it. Numbers are used again while they are read, so
/// that could go in circles.
pub fn line(pid: i32, parents: &HashMap<i32, i32>) -> impl Iterator<Item = i32> + '_ {
    std::iter::successors(Some(pid), |pid| parents.get(pid).copied()).take(64)
}

/// Whether a program belongs to the app of the one that started it: both come
/// from the app's own folder, or are the same.
fn same_app(command: &str, parent: &str) -> bool {
    let program = |command: &str| {
        let end = command.find(['\0', ' ']).unwrap_or(command.len());
        command[..end].to_owned()
    };
    let (command, parent) = (program(command), program(parent));
    let folder = |path: &str| path.rsplit_once('/').map(|(folder, _)| folder.to_owned());
    let shared = [
        "/bin",
        "/usr/bin",
        "/usr/local/bin",
        "/usr/lib",
        "/sbin",
        "/usr/sbin",
    ];
    let own = |folder: &String| folder.starts_with('/') && !shared.contains(&folder.as_str());
    !parent.is_empty()
        && (command == parent
            || command == "/proc/self/exe"
            || folder(&command)
                .filter(own)
                .is_some_and(|own| folder(&parent) == Some(own)))
}

/// What the user worked with of late, told from the time each process ran while
/// the desktop was on screen: whoever is typed into or scrolled has work to do.
#[derive(Debug, Default)]
pub struct Recent {
    /// Seconds on any clock.
    at: f64,
    /// By process: clock ticks it ran for ever, and of late.
    ran: HashMap<i32, (u64, f64)>,
}

impl Recent {
    /// Half as much counts after so many seconds.
    const HALF: f64 = 45.0;
    /// This part of the work was in what the user worked with.
    const MOST: f64 = 0.9;

    /// Tell of all processes and the clock ticks they ran for.
    pub fn note(&mut self, now: f64, processes: impl Iterator<Item = (i32, u64)>) {
        let fade = 0.5f64.powf((now - self.at).max(0.0) / Self::HALF);
        self.at = now;
        let before = std::mem::take(&mut self.ran);
        self.ran = processes
            .map(|(pid, ran)| {
                let (then, recent) = before.get(&pid).copied().unwrap_or((ran, 0.0));
                (pid, (ran, recent * fade + ran.saturating_sub(then) as f64))
            })
            .collect();
    }

    fn of(&self, pid: i32) -> f64 {
        self.ran.get(&pid).map_or(0.0, |(_, recent)| *recent)
    }

    /// Put the processes the user is most likely back for at the front, and say
    /// how many they are. The rest follows with the smallest first.
    pub fn sort<T>(
        &self,
        sleeping: &mut [T],
        pid: impl Fn(&T) -> i32,
        size: impl Fn(&T) -> u64,
    ) -> usize {
        let mut wanted = self.of_all(sleeping, &pid) * Self::MOST;
        sleeping.sort_by(|a, b| self.of(pid(b)).total_cmp(&self.of(pid(a))));
        let mut first = 0;
        while wanted > 0.0 && first < sleeping.len() {
            wanted -= self.of(pid(&sleeping[first]));
            first += 1;
        }
        // Nothing is known of them.
        if first == 0 {
            first = sleeping.len();
        }
        sleeping[first..].sort_by_key(|sleeper| size(sleeper));
        first
    }

    fn of_all<T>(&self, sleeping: &[T], pid: &impl Fn(&T) -> i32) -> f64 {
        sleeping.iter().map(|sleeper| self.of(pid(sleeper))).sum()
    }
}

/// How fast this device puts memory back, learned from each return.
#[derive(Debug)]
pub struct Pace {
    /// Bytes a millisecond.
    speed: u64,
}

impl Pace {
    /// What a tablet of 2025 does, for the first return.
    pub const FIRST: Self = Self { speed: 1_600_000 };

    /// Starting and letting go take up too much of a return with less.
    const TELLING: u64 = 256 << 20;

    pub fn note(&mut self, bytes: u64, time: Duration) {
        if bytes >= Self::TELLING {
            let speed = bytes / (time.as_millis() as u64).max(1);
            // One slow return, with the device busy, is not the rule.
            self.speed = u64::midpoint(self.speed, speed).max(1);
        }
    }

    /// How long so many bytes will take.
    pub fn time(&self, bytes: u64) -> Duration {
        Duration::from_millis(bytes / self.speed)
    }
}

/// What went to storage within a day. Storage wears out with what is written.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Wear {
    /// Unix time.
    since: u64,
    written: u64,
}

impl Wear {
    const DAY: u64 = 24 * 60 * 60;

    /// The most to write in a day. A sixteenth of what storage holds fills it
    /// 23 times a year, and the cheapest lasts for hundreds of times.
    pub fn most(capacity: u64) -> u64 {
        (capacity / 16).min(24 << 30)
    }

    /// Bytes that may go to storage now. Half is kept for when it is `needed`.
    pub fn left(&self, now: u64, capacity: u64, needed: bool) -> u64 {
        let most = Self::most(capacity) / if needed { 1 } else { 2 };
        most.saturating_sub(self.written(now))
    }

    pub fn written(&self, now: u64) -> u64 {
        let over = now
            .checked_sub(self.since)
            .is_none_or(|time| time >= Self::DAY);
        if over {
            0
        } else {
            self.written
        }
    }

    pub fn add(&mut self, now: u64, bytes: u64) {
        let written = self.written(now);
        if written == 0 {
            self.since = now;
        }
        self.written = written + bytes;
    }

    pub fn read(text: &str) -> Option<Self> {
        let (since, written) = text.trim().split_once(' ')?;
        Some(Self {
            since: since.parse().ok()?,
            written: written.parse().ok()?,
        })
    }
}

impl std::fmt::Display for Wear {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(to, "{} {}", self.since, self.written)
    }
}

/// What takes up memory in the end, from what is there as it is and what is
/// compressed. Android gets the latter down to about a third, and lets no app
/// ask for more than that.
pub fn taken(plain: u64, compressed: u64) -> u64 {
    plain + compressed / 3
}

/// What the user lets Portal do with idle apps: `<files>/hibernation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allowed {
    pub sleep: bool,
    pub storage: bool,
}

impl Allowed {
    pub fn read(setting: &str) -> Self {
        Self {
            sleep: setting.trim() != "off",
            storage: setting.trim().is_empty(),
        }
    }
}

/// KiB of `/proc/<pid>/status` that count as the process's own. Before Linux
/// 4.5 it does not tell them from mapped files.
pub fn held(status: &str) -> Option<u64> {
    let own = field(status, "RssAnon")
        .map(|own| own + field(status, "RssShmem").unwrap_or(0))
        .or_else(|| field(status, "VmRSS"))?;
    Some(own + field(status, "VmSwap").unwrap_or(0))
}

/// Whether a process that ran for `ran` of `time` milliseconds, and wrote so
/// many bytes to storage, did next to nothing. A download shows in the latter.
/// With `music`, a player's little work counts as well.
pub fn idle(time: u64, ran: u64, wrote: u64, music: bool) -> bool {
    const BYTES_A_SECOND: u64 = 64 << 10;
    let in_thousand = if music { 2 } else { 20 };
    ran * 1000 <= time * in_thousand && wrote * 1000 <= time * BYTES_A_SECOND
}

/// Whether an app whose processes together ran for `ran` of `time`
/// milliseconds, and wrote so many bytes, may stop as a whole although it is
/// not idle: much of what apps do unseen is animation. Not a download, nor a
/// player with `music`.
pub fn stoppable(time: u64, ran: u64, wrote: u64, music: bool) -> bool {
    const CORES: u64 = 2;
    const BYTES_A_SECOND: u64 = 256 << 10;
    !music && ran <= time * CORES && wrote * 1000 <= time * BYTES_A_SECOND
}

/// The apps that other programs work for, such as a build in a terminal.
/// `apps`: the one each process is part of.
pub fn employers(
    working: &[i32],
    apps: &HashMap<i32, i32>,
    parents: &HashMap<i32, i32>,
) -> HashSet<i32> {
    let app = |pid: i32| apps.get(&pid).copied();
    let mut found = HashSet::new();
    for own in working.iter().filter_map(|&pid| app(pid)) {
        found.extend(line(own, parents).filter_map(app).filter(|&app| app != own));
    }
    found
}

/// The parent of a process and the clock ticks it ran for, from
/// `/proc/<pid>/stat`.
pub fn parent_and_ran(stat: &str) -> Option<(i32, u64)> {
    // The name before the last parenthesis may hold anything.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace().skip(1);
    let parent = fields.next()?.parse().ok()?;
    let mut fields = fields.skip(9);
    let user: u64 = fields.next()?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    Some((parent, user + system))
}

/// Those that work, and all they are part of: an app is not idle while one of
/// its processes works.
pub fn working(working: &[i32], parents: &HashMap<i32, i32>) -> HashSet<i32> {
    let mut found = HashSet::new();
    for &pid in working {
        let mut next = Some(pid);
        while let Some(pid) = next.filter(|&pid| found.insert(pid)) {
            next = parents.get(&pid).copied();
        }
    }
    found
}

/// A line of `/proc/<pid>/status` or `/proc/meminfo`, such as `VmSwap:`.
pub fn field(text: &str, name: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// A graphics buffer that processes share, from `/proc/<pid>/fdinfo/<fd>`: its
/// inode, which older kernels leave out, and its bytes. `None` for other files.
pub fn buffer(fdinfo: &str) -> Option<(Option<u64>, u64)> {
    let shared = fdinfo.lines().any(|line| line.starts_with("exp_name:"));
    shared.then_some((field(fdinfo, "ino"), field(fdinfo, "size")?))
}

/// The system call a thread sleeps in, from `/proc/<pid>/task/<tid>/syscall`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blocked {
    pub number: i64,
    pub first_argument: u64,
    pub stack: u64,
    /// The instruction after the call.
    pub next: u64,
}

/// `None` for a thread that is running or not in a system call.
pub fn blocked(text: &str) -> Option<Blocked> {
    let mut fields = text.split_whitespace();
    let number = fields.next()?.parse().ok().filter(|&number| number >= 0)?;
    let hex = |text: &str| u64::from_str_radix(text.strip_prefix("0x")?, 16).ok();
    let values: Vec<u64> = fields.map(hex).collect::<Option<_>>()?;
    let [first_argument, _, _, _, _, _, stack, next] = values[..] else {
        return None;
    };
    Some(Blocked {
        number,
        first_argument,
        stack,
        next,
    })
}

/// Ranges of `/proc/<pid>/smaps` worth storing: ordinary memory that nothing
/// else, such as a device, may be working with, and that the process does not
/// share with one it was forked from, since each would get a copy of its own.
pub fn regions(smaps: &str) -> Vec<(u64, u64)> {
    const WORTHWHILE: u64 = 256;
    const SPECIAL: [&str; 7] = ["io", "pf", "lo", "dc", "um", "uw", "ht"];
    let mut found = Vec::new();
    let mut region = None;
    let (mut size, mut shared) = (0, 0);
    for line in smaps.lines() {
        let mut fields = line.split_whitespace();
        let Some(first) = fields.next() else {
            continue;
        };
        if !first.ends_with(':') {
            let access = fields.next();
            // Skips the offset and the device.
            let file = fields.nth(2) != Some("0");
            let name = fields.next().unwrap_or("");
            let ordinary = access == Some("rw-p") && !file && !name.starts_with("[stack");
            region = span(first).filter(|_| ordinary);
            (size, shared) = (0, 0);
            continue;
        }
        if first == "VmFlags:" {
            let special = fields.any(|flag| SPECIAL.contains(&flag));
            if size >= WORTHWHILE && shared <= size / 4 && !special {
                found.extend(region);
            }
            continue;
        }
        let amount: u64 = fields
            .next()
            .and_then(|size| size.parse().ok())
            .unwrap_or(0);
        match first {
            "Anonymous:" => size += amount,
            "Shared_Clean:" | "Shared_Dirty:" => shared += amount,
            "Swap:" => {
                size += amount;
                shared += amount;
            }
            // Its part of what several have swapped out.
            "SwapPss:" => shared = shared.saturating_sub(amount),
            _ => {}
        }
    }
    found
}

/// Runs of pages with something in them, from `/proc/<pid>/pagemap` entries
/// for memory that starts at `start`. Without guard pages, such as those below
/// the stacks of threads: they read as in use, but nobody may touch them.
pub fn runs(start: u64, page: u64, entries: &[u64]) -> Vec<(u64, u64)> {
    const PRESENT_OR_SWAPPED: u64 = 3 << 62;
    const GUARD: u64 = 1 << 58;
    let mut found: Vec<(u64, u64)> = Vec::new();
    for (at, entry) in (start..).step_by(page as usize).zip(entries) {
        if entry & PRESENT_OR_SWAPPED == 0 || entry & GUARD != 0 {
            continue;
        }
        match found.last_mut() {
            Some((_, end)) if *end == at => *end += page,
            _ => found.push((at, at + page)),
        }
    }
    found
}

/// Where the kernel's own code page (`[vdso]`) is.
pub fn vdso(maps: &str) -> Option<(u64, u64)> {
    let line = maps.lines().find(|line| line.ends_with("[vdso]"))?;
    span(line.split_whitespace().next()?)
}

fn span(range: &str) -> Option<(u64, u64)> {
    let (start, end) = range.split_once('-')?;
    let start = u64::from_str_radix(start, 16).ok()?;
    let end = u64::from_str_radix(end, 16).ok()?;
    (start < end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: i32, held: u64, idle: bool) -> Process {
        Process {
            pid,
            held,
            idle,
            fixed: false,
            asleep: false,
            app: pid,
            whole: true,
        }
    }

    fn chosen(processes: &[Process], total: u64) -> Vec<i32> {
        chosen_in(processes, Room::new(&device(total), false))
    }

    fn chosen_in(processes: &[Process], room: Room) -> Vec<i32> {
        let chosen = choose(processes.to_vec(), room, false);
        chosen.iter().map(|process| process.pid).collect()
    }

    /// With half of its memory and all of its swap free.
    fn device(total: u64) -> Device {
        Device {
            total,
            available: total / 2,
            swap: total,
            swap_free: total,
            graphics: Some(total / 20),
        }
    }

    #[test]
    fn only_a_large_desktop_is_put_to_sleep() {
        let desktop = [
            process(1, GIB / 2, true),
            process(2, 2 * GIB, true),
            process(3, GIB, true),
        ];
        assert!(chosen(&desktop[1..2], 12 * GIB).is_empty());
        // 3.5 GiB on a 12 GiB phone, down to 1.5 GiB, largest first.
        assert_eq!(chosen(&desktop, 12 * GIB), [2]);
    }

    #[test]
    fn working_apps_stay_awake_where_idle_ones_are_enough() {
        let desktop = [
            process(1, 2 * GIB, false),
            process(2, GIB, true),
            process(3, GIB / 2, true),
        ];
        assert_eq!(chosen(&desktop, 12 * GIB), [2, 3]);
        assert_eq!(chosen(&desktop, 8 * GIB), [2, 3, 1]);
    }

    #[test]
    fn the_limit_stops_growing_with_the_memory() {
        assert_eq!(chosen(&[process(1, 4 * GIB, true)], 24 * GIB), [1]);
    }

    #[test]
    fn an_app_sleeps_as_a_whole_unless_it_works() {
        let mut desktop = [
            process(9, 3 * GIB, true),
            process(5, GIB / 4, false),
            process(7, GIB / 4, false),
            process(6, GIB / 4, false),
        ];
        // However small the one that watches is.
        desktop[1].held = 1024;
        (desktop[0].app, desktop[2].app) = (5, 5);
        assert_eq!(chosen(&desktop, 12 * GIB), [5, 7, 9]);
        // While it downloads only the idle part sleeps, and then the rest.
        for one in &mut desktop[..3] {
            one.whole = false;
        }
        assert_eq!(chosen(&desktop, 12 * GIB), [9]);
        (desktop[0].asleep, desktop[0].held) = (true, 0);
        assert!(chosen(&desktop, 12 * GIB).is_empty());
        for one in &mut desktop[..3] {
            one.whole = true;
        }
        assert_eq!(chosen(&desktop, 12 * GIB), [5, 7]);
    }

    #[test]
    fn tells_apps_apart_by_what_started_them() {
        let commands = HashMap::from([
            (1, "/usr/bin/Hyprland\0-c\0x"),
            (2, "/bin/sh\0/usr/local/bin/steam"),
            (3, "/home/a/Steam/arm64/steam"),
            (4, "/home/a/Steam/arm64/steamwebhelper\0-lang"),
            (5, "/home/a/Steam/arm64/steamwebhelper --type=zygote"),
            (6, "/proc/self/exe\0--type=utility"),
            (7, "/home/a/Steam/common/game/game.x86"),
            (8, "/usr/bin/konsole"),
            (9, "/usr/bin/konsole"),
            (10, "srv"),
        ]);
        let parents = HashMap::from([
            (2, 1),
            (3, 2),
            (4, 3),
            (5, 4),
            (6, 5),
            (7, 3),
            (8, 1),
            (9, 8),
            (10, 0),
        ]);
        let app = |pid| {
            app(pid, &parents, |pid| {
                commands.get(&pid).copied().unwrap_or("").into()
            })
        };
        assert_eq!(
            [3, 4, 5, 6, 7, 8, 9, 10].map(app),
            [3, 3, 3, 3, 7, 8, 8, 10]
        );
    }

    #[test]
    fn builds_and_downloads_keep_their_app_awake() {
        // Steam's shop with its animations.
        assert!(stoppable(15_000, 14_000, 700 << 10, false));
        assert!(!stoppable(15_000, 40_000, 0, false));
        assert!(!stoppable(15_000, 100, 20 << 20, false));
        assert!(!stoppable(15_000, 100, 0, true));
        // A terminal with a shell and a compiler, and a browser with a tab.
        let parents = HashMap::from([(2, 1), (3, 2), (4, 3), (6, 5), (5, 1)]);
        let apps = HashMap::from([(1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 5)]);
        assert_eq!(employers(&[4], &apps, &parents), HashSet::from([1, 2, 3]));
        assert_eq!(employers(&[6], &apps, &parents), HashSet::from([1]));
    }

    #[test]
    fn others_sleep_for_one_that_cannot() {
        let mut desktop = [process(1, 2 * GIB, true), process(2, GIB, true)];
        desktop[0].fixed = true;
        assert_eq!(chosen(&desktop, 12 * GIB), [2]);
    }

    #[test]
    fn goes_on_until_there_is_room_to_grow() {
        let desktop = vec![process(1, GIB * 23 / 10, true)];
        let room = Room::new(&device(12 * GIB), false);
        assert!(choose(desktop.clone(), room, false).is_empty());
        assert_eq!(choose(desktop, room, true).len(), 1);
    }

    #[test]
    fn what_was_used_last_wakes_first() {
        let mut recent = Recent::default();
        recent.note(0.0, [(1, 5000), (2, 100), (3, 0), (4, 0)].into_iter());
        // An app that was busy long ago, and the one in use now with a helper.
        recent.note(5.0, [(1, 5400), (2, 100), (3, 0), (4, 0)].into_iter());
        recent.note(600.0, [(1, 5400), (2, 400), (3, 100), (4, 2)].into_iter());
        let mut sleeping = [(4, 50), (1, 900), (3, 10), (2, 700)];
        let first = recent.sort(&mut sleeping, |of| of.0, |of| of.1);
        assert_eq!(first, 2);
        assert_eq!(sleeping, [(2, 700), (3, 10), (4, 50), (1, 900)]);
    }

    #[test]
    fn all_wake_first_when_nothing_is_known_of_them() {
        let mut sleeping = [(1, 900), (2, 700)];
        let first = Recent::default().sort(&mut sleeping, |of| of.0, |of| of.1);
        assert_eq!(first, 2);
    }

    #[test]
    fn makes_room_when_the_device_is_short_of_memory() {
        let desktop = [process(1, GIB, true), process(2, GIB, false)];
        let mut phone = device(12 * GIB);
        assert!(!phone.short());
        assert!(chosen_in(&desktop, Room::new(&phone, false)).is_empty());
        phone.available = GIB;
        assert!(phone.short());
        assert_eq!(chosen_in(&desktop, Room::new(&phone, false)), [1]);
        // Used swap alone is no shortage.
        (phone.available, phone.swap_free) = (4 * GIB, GIB);
        assert!(!phone.short() && !phone.can_swap(0));
        phone.available = 2 * GIB;
        assert!(phone.short());
        // Nor is having none.
        (phone.swap, phone.swap_free) = (0, 0);
        assert!(!phone.short());
    }

    #[test]
    fn graphics_memory_leaves_less_room() {
        // A tablet that was ended with half of this asleep.
        let desktop = [
            process(1, 2 * GIB, true),
            process(2, GIB, false),
            process(3, GIB / 2, true),
        ];
        let mut tablet = device(15 * GIB);
        tablet.graphics = Some(GIB / 2);
        assert_eq!(chosen_in(&desktop, Room::new(&tablet, false)), [1]);
        tablet.graphics = Some(GIB * 9 / 4);
        assert_eq!(chosen_in(&desktop, Room::new(&tablet, false)), [1, 3]);
        // However much another app has, a small build goes on.
        tablet.graphics = Some(5 * GIB);
        assert_eq!(chosen_in(&desktop, Room::new(&tablet, false)), [1, 3]);
        let meminfo = "MemTotal: 100 kB\nIonTotalUsed: 7 kB\nGPUTotalUsed: 5 kB\n";
        assert_eq!(Device::read(meminfo).graphics, Some(12));
        assert_eq!(Device::read("MemTotal: 100 kB\n").graphics, None);
    }

    #[test]
    fn working_apps_have_more_room_where_the_maker_has_no_limit() {
        let desktop = [process(1, 4 * GIB, false), process(2, GIB, true)];
        assert_eq!(chosen(&desktop, 12 * GIB), [2, 1]);
        let room = Room::new(&device(12 * GIB), true);
        assert_eq!(chosen_in(&desktop, room), [2]);
        let room = Room::new(&device(8 * GIB), true);
        assert_eq!(chosen_in(&desktop, room), [2, 1]);
    }

    #[test]
    fn music_goes_on() {
        let desktop = [process(1, 4 * GIB, false), process(2, GIB, true)];
        let room = Room::new(&device(12 * GIB), false).with_music();
        assert_eq!(chosen_in(&desktop, room), [2]);
        assert!(idle(15_000, 100, 0, false) && !idle(15_000, 100, 0, true));
    }

    #[test]
    fn storage_is_worn_only_so_much_a_day() {
        const PHONE: u64 = 128 << 30;
        let mut wear = Wear::default();
        assert_eq!(wear.left(1_000_000, PHONE, true), 8 << 30);
        wear.add(1_000_000, 3 << 30);
        assert_eq!(wear.left(1_000_100, PHONE, false), 1 << 30);
        wear.add(1_000_100, 2 << 30);
        assert_eq!(wear.left(1_000_200, PHONE, false), 0);
        assert_eq!(wear.left(1_000_200, PHONE, true), 3 << 30);
        assert_eq!(Wear::read(&wear.to_string()).as_ref(), Some(&wear));
        // It counts from the first bytes, and a clock set back starts over.
        assert_eq!(wear.written(1_000_000 + Wear::DAY), 0);
        assert_eq!(wear.written(900_000), 0);
        assert_eq!(Wear::most(1 << 40), 24 << 30);
        assert_eq!(Wear::read("nonsense"), None);
    }

    #[test]
    fn the_user_decides_what_is_allowed() {
        let allowed = |sleep, storage| Allowed { sleep, storage };
        assert_eq!(Allowed::read(""), allowed(true, true));
        assert_eq!(Allowed::read("memory\n"), allowed(true, false));
        assert_eq!(Allowed::read("off\n"), allowed(false, false));
    }

    #[test]
    fn a_working_process_keeps_its_app_awake() {
        let parents = [(2, 1), (3, 2), (4, 2), (5, 1)].into();
        assert_eq!(working(&[3], &parents), [1, 2, 3].into());
        assert!(working(&[], &parents).is_empty());
    }

    #[test]
    fn small_processes_are_left_alone() {
        let mut desktop = vec![process(1, 2 * GIB, true)];
        desktop.extend((2..200).map(|pid| process(pid, 16 * 1024, true)));
        assert_eq!(chosen(&desktop, 8 * GIB), [1]);
    }

    #[test]
    fn reads_status_lines() {
        let status = "Name:\tbrave\nVmRSS:\t  562 kB\nRssAnon:\t 400 kB\n\
                      RssShmem:\t 30 kB\nVmSwap:\t 12 kB\nTracerPid:\t0\n";
        assert_eq!(held(status), Some(442));
        assert_eq!(held("Name:\tkthreadd\n"), None);
        assert_eq!(held("VmRSS:\t 562 kB\nVmSwap:\t 12 kB\n"), Some(574));
        assert_eq!(field(status, "TracerPid"), Some(0));
        assert_eq!(field(status, "Vm"), None);
    }

    #[test]
    fn reads_graphics_buffers() {
        let buffer_of = "pos:\t0\nflags:\t02400002\nmnt_id:\t11\nino:\t733\n\
                         size:\t5529600\ncount:\t22\nexp_name:\tqcom,system\n";
        assert_eq!(buffer(buffer_of), Some((Some(733), 5_529_600)));
        let older = "pos:\t0\nsize:\t4096\ncount:\t2\nexp_name:\tsystem\n";
        assert_eq!(buffer(older), Some((None, 4096)));
        assert_eq!(buffer("pos:\t0\nflags:\t02\nmnt_id:\t11\nino:\t9\n"), None);
    }

    #[test]
    fn reads_the_blocked_call() {
        let call = "22 0x4 0x7f 0x10 0xffffffff 0x0 0x8 0x7fdf3f9640 0x433a60\n";
        let read = blocked(call).unwrap();
        assert_eq!((read.number, read.first_argument), (22, 4));
        assert_eq!((read.stack, read.next), (0x007f_df3f_9640, 0x0043_3a60));
        assert_eq!(blocked("running\n"), None);
        assert_eq!(blocked("-1 0x7fdf3f9640 0x433a60\n"), None);
    }

    #[test]
    fn downloads_count_as_work() {
        assert!(idle(15_000, 100, 200 << 10, false));
        assert!(!idle(15_000, 400, 0, false));
        assert!(!idle(15_000, 100, 20 << 20, false));
    }

    #[test]
    fn reads_the_time_a_process_ran_for() {
        let stat = "7 (a) b (c) S 1 7 7 0 -1 4 10 0 0 0 120 34 5 6 20 0 9 0 1";
        assert_eq!(parent_and_ran(stat), Some((1, 154)));
        assert_eq!(parent_and_ran("7"), None);
    }

    #[test]
    fn finds_the_vdso() {
        let maps = "7000-8000 r--p 00000000 00:00 0 [vvar]\n\
                    8000-9000 r-xp 00000000 00:00 0 [vdso]\n";
        assert_eq!(vdso(maps), Some((0x8000, 0x9000)));
    }

    #[test]
    fn stores_only_ordinary_memory() {
        let region = |head: &str, anonymous: u64, swap: u64, flags: &str| {
            let shared = if flags.contains("fork") { anonymous } else { 0 };
            format!(
                "{head}\nSize: 9999 kB\nShared_Dirty: {shared} kB\n\
                 Anonymous: {anonymous} kB\nSwap: {swap} kB\nSwapPss: {swap} kB\n\
                 VmFlags: {flags}\n"
            )
        };
        let smaps = [
            region(
                "1000-2000 rw-p 00000000 00:00 0 [heap]",
                200,
                100,
                "rd wr ac",
            ),
            region("2000-3000 rw-p 00000000 00:00 0", 100, 100, "rd wr ac"),
            region(
                "3000-4000 rw-p 00001000 fe:10 77 /usr/lib/libc.so",
                900,
                0,
                "rd wr",
            ),
            region(
                "4000-5000 rw-s 00000000 00:01 9 /memfd:pool",
                900,
                0,
                "rd wr sh",
            ),
            region("5000-6000 rw-p 00000000 00:00 0", 900, 0, "rd wr dc"),
            region(
                "6000-7000 rw-p 00000000 00:00 0 [stack]",
                900,
                0,
                "rd wr gd",
            ),
            region(
                "7000-8000 rw-p 00000000 00:00 0 [anon:malloc]",
                0,
                900,
                "rd wr",
            ),
            region("8000-9000 rw-p 00000000 00:00 0", 900, 0, "rd wr fork"),
        ]
        .concat();
        assert_eq!(regions(&smaps), [(0x1000, 0x2000), (0x7000, 0x8000)]);
    }

    #[test]
    fn large_apps_are_ended_before_the_desktop() {
        assert_eq!(end_first(WORTHWHILE_KIB, "50\n"), Some(APP_ENDS_FIRST));
        assert_eq!(end_first(WORTHWHILE_KIB - 1, "50\n"), None);
        assert_eq!(end_first(WORTHWHILE_KIB, "300\n"), None);
        assert_eq!(end_first(WORTHWHILE_KIB, ""), None);
    }

    #[test]
    fn joins_pages_in_use() {
        let (present, swapped) = (1 << 63, 1 << 62);
        let guard = swapped | 1 << 58;
        let entries = [guard, present, swapped | 5, 0, 7, present];
        assert_eq!(
            runs(0x10000, 0x1000, &entries),
            [(0x11000, 0x13000), (0x15000, 0x16000)]
        );
    }

    #[test]
    fn the_wait_follows_what_this_device_does() {
        let mut pace = Pace::FIRST;
        assert!(pace.time(1 << 30) < Duration::from_secs(1));
        assert!(pace.time(4 << 30) > Duration::from_secs(2));
        // Too little to tell.
        pace.note(8 << 20, Duration::from_secs(1));
        assert!(pace.time(1 << 30) < Duration::from_secs(1));
        for _ in 0..4 {
            pace.note(1 << 30, Duration::from_secs(4));
        }
        assert!(pace.time(1 << 30) > Duration::from_secs(2));
        pace.note(1 << 30, Duration::ZERO);
        assert_eq!(pace.time(0), Duration::ZERO);
    }
}
