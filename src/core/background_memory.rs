//! Deciding how much of a hidden desktop to move out of memory, and reading
//! what `/proc` says about its processes (`android::utils::page_out` acts).
//!
//! Phone makers end an app in the background once its processes together keep
//! more in memory than the maker allows one app: OxygenOS after a few minutes
//! above 28 % of a 12 GB phone's memory, even with a foreground service
//! running. Only what is resident counts, and a hidden desktop hardly touches
//! what it holds.

/// Resident memory of one process, in KiB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Process {
    pub pid: i32,
    pub resident: u64,
}

/// A smaller process is not worth stopping.
const WORTHWHILE_KIB: u64 = 24 * 1024;

const GIB: u64 = 1024 * 1024;

/// What a hidden desktop may keep resident before it is squeezed. The makers'
/// limits start at 26 % of the memory and end at 4 GiB, however much there is.
fn allowed(total: u64, again: bool) -> u64 {
    if again {
        // What came back is in use, so moving it out again costs more.
        (total / 4).min(GIB * 7 / 2)
    } else {
        (total / 5).min(3 * GIB)
    }
}

/// The processes to squeeze, largest first, until the rest is well inside
/// what is allowed. Empty while there is no need. `again`: it was squeezed
/// since it was last on screen.
pub fn choose(mut processes: Vec<Process>, total: u64, again: bool) -> Vec<Process> {
    let mut resident: u64 = processes.iter().map(|process| process.resident).sum();
    if total == 0 || resident <= allowed(total, again) {
        return Vec::new();
    }
    let goal = allowed(total, false) * 3 / 4;
    processes.sort_by_key(|process| std::cmp::Reverse(process.resident));
    processes.retain(|process| {
        let wanted = resident > goal && process.resident >= WORTHWHILE_KIB;
        if wanted {
            resident -= process.resident;
        }
        wanted
    });
    processes
}

/// A line of `/proc/<pid>/status` or `/proc/meminfo`, such as `VmRSS:`.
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

/// Address ranges of `/proc/<pid>/maps` that can hold pages to move out, in
/// steps of at most `step` bytes, so the caller can stop between them.
pub fn ranges(maps: &str, step: u64) -> Vec<(u64, u64)> {
    let mut found = Vec::new();
    for line in maps.lines() {
        let mut fields = line.split_whitespace();
        let (Some(range), Some(access)) = (fields.next(), fields.next()) else {
            continue;
        };
        if !access.starts_with('r') || line.contains("[v") {
            continue;
        }
        let Some((start, end)) = span(range) else {
            continue;
        };
        let mut at = start;
        while at < end {
            let next = end.min(at + step);
            found.push((at, next));
            at = next;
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

    fn processes(sizes: &[u64]) -> Vec<Process> {
        sizes
            .iter()
            .zip(1..)
            .map(|(&resident, pid)| Process { pid, resident })
            .collect()
    }

    #[test]
    fn only_a_large_desktop_is_squeezed() {
        assert!(choose(processes(&[GIB, GIB]), 12 * GIB, false).is_empty());
        assert!(choose(processes(&[GIB]), 0, false).is_empty());
        // 3.5 GiB on a 12 GiB phone, down to 1.8 GiB, largest first.
        let chosen = choose(processes(&[GIB / 2, 2 * GIB, GIB]), 12 * GIB, false);
        assert_eq!(chosen, vec![processes(&[0, 2 * GIB])[1]]);
    }

    #[test]
    fn the_limit_stops_growing_with_the_memory() {
        let desktop = || processes(&[4 * GIB]);
        assert_eq!(choose(desktop(), 24 * GIB, false).len(), 1);
        assert_eq!(choose(desktop(), 24 * GIB, true).len(), 1);
    }

    #[test]
    fn what_came_back_may_stay_a_little_larger() {
        let desktop = || processes(&[GIB * 11 / 4]);
        assert_eq!(choose(desktop(), 12 * GIB, false).len(), 1);
        assert!(choose(desktop(), 12 * GIB, true).is_empty());
    }

    #[test]
    fn small_processes_are_left_alone() {
        let sizes = [vec![2 * GIB], vec![8 * 1024; 400]].concat();
        assert_eq!(choose(processes(&sizes), 8 * GIB, false).len(), 1);
    }

    #[test]
    fn reads_status_lines() {
        let status = "Name:\tbrave\nVmRSS:\t  562 kB\nVmSwap:\t 12 kB\nTracerPid:\t0\n";
        assert_eq!(field(status, "VmRSS"), Some(562));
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
    fn splits_readable_ranges() {
        let maps = "1000-4000 rw-p 00000000 00:00 0 [heap]\n\
                    5000-6000 ---p 00000000 00:00 0\n\
                    7000-8000 r--p 00000000 00:00 0 [vvar]\n\
                    8000-9000 r-xp 00000000 00:00 0 [vdso]\n";
        assert_eq!(ranges(maps, 0x2000), [(0x1000, 0x3000), (0x3000, 0x4000)]);
        assert_eq!(vdso(maps), Some((0x8000, 0x9000)));
    }
}
