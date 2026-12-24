//! Deciding which of a hidden desktop's apps to put to sleep, and reading what
//! `/proc` says about them (`android::utils::hibernate` acts).
//!
//! Phone makers end an app in the background once its processes together hold
//! more memory than the maker allows one app: OxygenOS after a few minutes
//! above 28 % of a 12 GB phone's memory, even with a foreground service
//! running. Memory in Android's compressed swap counts in full.

/// One process of the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Process {
    pub pid: i32,
    /// What it alone holds, in memory or swapped out, in KiB.
    pub held: u64,
    /// It did next to nothing since the desktop left the screen.
    pub idle: bool,
}

/// A smaller process is not worth stopping.
const WORTHWHILE_KIB: u64 = 64 * 1024;

const GIB: u64 = 1024 * 1024;

/// What a hidden desktop may hold. The makers' limits start at 26 % of the
/// memory and end at 4 GiB, however much there is, and count graphics memory,
/// which no process may look up, on top.
fn allowed(total: u64) -> u64 {
    (total / 5).min(3 * GIB)
}

/// The processes to put to sleep until the others hold less than is allowed:
/// idle ones first, and large before small. Empty while there is no need.
/// `more`: some fell asleep just now, and kept a part that cannot be moved.
pub fn choose(mut processes: Vec<Process>, total: u64, more: bool) -> Vec<Process> {
    let mut held: u64 = processes.iter().map(|process| process.held).sum();
    // Room to grow before the next look.
    let goal = allowed(total) * 7 / 8;
    if total == 0 || held <= if more { goal } else { allowed(total) } {
        return Vec::new();
    }
    processes.sort_by_key(|process| (!process.idle, std::cmp::Reverse(process.held)));
    processes.retain(|process| {
        let wanted = held > goal && process.held >= WORTHWHILE_KIB;
        if wanted {
            held -= process.held;
        }
        wanted
    });
    processes
}

/// KiB of `/proc/<pid>/status` that count as the process's own.
pub fn held(status: &str) -> Option<u64> {
    ["RssAnon", "RssShmem", "VmSwap"]
        .into_iter()
        .map(|name| field(status, name))
        .sum()
}

/// Whether a process that ran for `ran` of `time` milliseconds, and wrote so
/// many bytes to storage, did next to nothing. A download shows in the latter.
pub fn idle(time: u64, ran: u64, wrote: u64) -> bool {
    const PERCENT: u64 = 2;
    const BYTES_A_SECOND: u64 = 64 << 10;
    ran * 100 <= time * PERCENT && wrote * 1000 <= time * BYTES_A_SECOND
}

/// Clock ticks a process ran for, from `/proc/<pid>/stat`.
pub fn ran(stat: &str) -> Option<u64> {
    // The name before the last parenthesis may hold anything.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace().skip(11);
    let user: u64 = fields.next()?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    Some(user + system)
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
/// for memory that starts at `start`.
pub fn runs(start: u64, page: u64, entries: &[u64]) -> Vec<(u64, u64)> {
    const PRESENT_OR_SWAPPED: u64 = 3 << 62;
    let mut found: Vec<(u64, u64)> = Vec::new();
    for (at, entry) in (start..).step_by(page as usize).zip(entries) {
        if entry & PRESENT_OR_SWAPPED == 0 {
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
        Process { pid, held, idle }
    }

    fn chosen(processes: &[Process], total: u64) -> Vec<i32> {
        let chosen = choose(processes.to_vec(), total, false);
        chosen.iter().map(|process| process.pid).collect()
    }

    #[test]
    fn only_a_large_desktop_is_put_to_sleep() {
        let desktop = [
            process(1, GIB / 2, true),
            process(2, 2 * GIB, true),
            process(3, GIB, true),
        ];
        assert!(chosen(&desktop[1..2], 12 * GIB).is_empty());
        assert!(chosen(&desktop, 0).is_empty());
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
    fn goes_on_until_there_is_room_to_grow() {
        let desktop = vec![process(1, GIB * 23 / 10, true)];
        assert!(choose(desktop.clone(), 12 * GIB, false).is_empty());
        assert_eq!(choose(desktop, 12 * GIB, true).len(), 1);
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
        assert_eq!(field(status, "TracerPid"), Some(0));
        assert_eq!(field(status, "Vm"), None);
    }

    #[test]
    fn reads_the_blocked_call() {
        let call = "22 0x4 0x7f 0x10 0xffffffff 0x0 0x8 0x7fdf3f9640 0x433a60\n";
        let read = blocked(call).unwrap();
        assert_eq!((read.number, read.first_argument), (22, 4));
        assert_eq!((read.stack, read.next), (0x7fdf3f9640, 0x433a60));
        assert_eq!(blocked("running\n"), None);
        assert_eq!(blocked("-1 0x7fdf3f9640 0x433a60\n"), None);
    }

    #[test]
    fn downloads_count_as_work() {
        assert!(idle(15_000, 100, 200 << 10));
        assert!(!idle(15_000, 400, 0));
        assert!(!idle(15_000, 100, 20 << 20));
    }

    #[test]
    fn reads_the_time_a_process_ran_for() {
        let stat = "7 (a) b (c) S 1 7 7 0 -1 4 10 0 0 0 120 34 5 6 20 0 9 0 1";
        assert_eq!(ran(stat), Some(154));
        assert_eq!(ran("7"), None);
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
    fn joins_pages_in_use() {
        let (present, swapped) = (1 << 63, 1 << 62);
        let entries = [0, present, swapped | 5, 0, 7, present];
        assert_eq!(
            runs(0x10000, 0x1000, &entries),
            [(0x11000, 0x13000), (0x15000, 0x16000)]
        );
    }
}
