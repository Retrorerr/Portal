//! How far first setup is, as the share of its time that has gone by.
//!
//! Setup's steps are nothing alike: a download of a gigabyte, then a dozen
//! steps of a few milliseconds, then minutes of package installs. A bar that
//! gives each a fixed slice races, jumps and stands still. This one keeps an
//! estimate of the time left, from what is measured where there is something
//! to measure, and closes the rest of the way at the speed that would arrive
//! just then. A wrong estimate bends the speed; it never moves the bar in a
//! leap, and never back.

/// Where the bar waits for setup to be done.
const ALMOST: f64 = 0.99;
/// How long the bar takes to follow a change of speed, in seconds.
const EASE: f64 = 2.5;
/// A resumed setup finds its earlier work in the first moments, and the bar
/// goes there at once.
const CATCH_UP: f64 = 3.0;
/// Bytes per second, until there is a measurement.
const FIRST_GUESS: f64 = 10.0e6;
/// Seconds of transfer that a speed is measured over.
const SPEED_WINDOW: f64 = 12.0;
/// The same for noticing that a transfer has all but stopped.
const STALL_WINDOW: f64 = 2.0;

/// Bytes that arrive, or get unpacked, over time.
#[derive(Clone, Copy, Debug, Default)]
struct Meter {
    done: f64,
    /// What an earlier run left behind: the first count there was.
    found: Option<f64>,
    seen: f64,
    speed: f64,
    recent: f64,
    measured: f64,
}

impl Meter {
    fn count(&mut self, done: u64) {
        self.done = done as f64;
        if self.found.is_none() {
            self.found = Some(self.done);
            self.seen = self.done;
        }
    }

    fn advance(&mut self, seconds: f64) {
        self.measured += seconds;
        let window = self.measured.min(SPEED_WINDOW);
        let speed = (self.done - self.seen).max(0.0) / seconds;
        self.speed += (speed - self.speed) * (seconds / window).min(1.0);
        self.recent += (speed - self.recent) * (seconds / self.measured.min(STALL_WINDOW)).min(1.0);
        self.seen = self.done;
    }

    fn speed(&self) -> f64 {
        // An even speed makes an even bar, but not through a stall.
        let speed = self.speed.min(self.recent * 2.0);
        // A guess that the measurement replaces over its first seconds.
        let trust = (self.measured / 3.0).min(1.0);
        (FIRST_GUESS * (1.0 - trust) + speed * trust).max(1.0)
    }
}

#[derive(Clone, Debug)]
struct Step {
    name: String,
    /// Seconds it takes on a current device.
    estimate: f64,
}

#[derive(Clone, Debug)]
pub struct SetupPace {
    steps: Vec<Step>,
    current: usize,
    /// Seconds spent in the current step and in all of them.
    elapsed: f64,
    running: f64,
    /// Seconds the finished steps were estimated at.
    behind: f64,
    /// The part of the current step that is done, where it says so.
    share: f64,
    total_bytes: f64,
    downloaded: Meter,
    unpacked: Meter,
    held: bool,
    speed: f64,
    shown: f64,
}

impl SetupPace {
    /// `steps` in order, with the seconds each is expected to take. `from` is
    /// where an earlier run of the same setup left the bar.
    pub fn new(steps: impl IntoIterator<Item = (String, f64)>, from: f64) -> Self {
        Self {
            steps: steps
                .into_iter()
                .map(|(name, estimate)| Step {
                    name,
                    estimate: estimate.max(0.05),
                })
                .collect(),
            current: 0,
            elapsed: 0.0,
            running: 0.0,
            behind: 0.0,
            share: 0.0,
            total_bytes: 0.0,
            downloaded: Meter::default(),
            unpacked: Meter::default(),
            held: false,
            speed: 0.0,
            shown: from.clamp(0.0, ALMOST),
        }
    }

    pub fn shown(&self) -> f64 {
        self.shown
    }

    /// Setup got to this step; the ones before it are done.
    pub fn begin(&mut self, name: &str) {
        let Some(index) = self.steps.iter().position(|step| step.name == name) else {
            return;
        };
        if index == self.current {
            return;
        }
        self.current = index;
        self.elapsed = 0.0;
        self.share = 0.0;
        self.total_bytes = 0.0;
        self.behind = self.steps[..index].iter().map(|step| step.estimate).sum();
    }

    /// How much of the current step is done, 0 to 1. Never goes back.
    pub fn share(&mut self, name: &str, share: f64) {
        if self
            .steps
            .get(self.current)
            .is_some_and(|step| step.name == name)
        {
            self.share = self.share.max(share.clamp(0.0, 1.0));
        }
    }

    /// The current step is a download that is unpacked as it arrives.
    pub fn transfer(&mut self, downloaded: u64, unpacked: u64, total: u64) {
        self.downloaded.count(downloaded);
        self.unpacked.count(unpacked);
        self.total_bytes = total as f64;
    }

    /// Paused, or waiting for a connection: no time goes by.
    pub fn hold(&mut self, held: bool) {
        self.held = held;
    }

    /// Seconds the current step still needs.
    fn left_in_step(&self) -> f64 {
        let Some(step) = self.steps.get(self.current) else {
            return 0.0;
        };
        if self.total_bytes > 0.0 {
            let download =
                (self.total_bytes - self.downloaded.done).max(0.0) / self.downloaded.speed();
            // Unpacking keeps up with most connections. Its own speed only
            // shows, and only counts, while it is behind.
            let backlog = (self.downloaded.done - self.unpacked.done).max(0.0);
            let unpack = if backlog > self.total_bytes * 0.02 {
                (self.total_bytes - self.unpacked.done).max(0.0) / self.unpacked.speed()
            } else {
                0.0
            };
            // The estimate is for what comes after the last byte.
            return download.max(unpack) + step.estimate;
        }
        // Longer than expected most likely means longer still.
        let guess = (step.estimate - self.elapsed).max(self.elapsed * 0.5);
        if self.share <= 0.0 {
            return guess;
        }
        // The step's own count takes over from the estimate as it grows.
        let left = 1.0 - self.share;
        let trust = (self.share * 2.5).min(1.0);
        let measured = self.elapsed / self.share * left;
        step.estimate * left * (1.0 - trust) + measured * trust
    }

    fn left(&self) -> f64 {
        let later: f64 = self
            .steps
            .iter()
            .skip(self.current + 1)
            .map(|step| step.estimate)
            .sum();
        self.left_in_step() + later
    }

    /// Lets `seconds` go by and says how far the bar is, 0 to 1.
    pub fn advance(&mut self, seconds: f64) -> f64 {
        if seconds <= 0.0 {
            return self.shown;
        }
        // The device slept: no work was done, and none of it was missed.
        let seconds = seconds.min(2.0);
        if self.held {
            self.speed = 0.0;
            return self.shown;
        }
        self.elapsed += seconds;
        self.running += seconds;
        if self.total_bytes > 0.0 {
            self.downloaded.advance(seconds);
            self.unpacked.advance(seconds);
        }
        let left = self.left().max(0.5);
        if self.running <= CATCH_UP {
            let found = self.downloaded.found.unwrap_or(0.0) / self.downloaded.speed();
            let behind = self.behind + if self.total_bytes > 0.0 { found } else { 0.0 };
            self.shown = self.shown.max(ALMOST * behind / (behind + left));
        }
        let wanted = (ALMOST - self.shown).max(0.0) / left;
        self.speed += (wanted - self.speed) * (seconds / EASE).min(1.0);
        self.shown = (self.shown + self.speed * seconds).min(ALMOST);
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: f64 = 0.5;

    fn steps(list: &[(&str, f64)]) -> Vec<(String, f64)> {
        list.iter()
            .map(|(name, seconds)| ((*name).to_owned(), *seconds))
            .collect()
    }

    /// How many ticks `amount` takes at `speed` a second.
    fn ticks(amount: f64, speed: f64) -> u32 {
        (amount / (speed * TICK)).ceil() as u32
    }

    /// Runs a download of `total` bytes at `speed`, checking every tick.
    fn download(pace: &mut SetupPace, from: f64, total: f64, speed: f64) -> Vec<f64> {
        let mut shown = Vec::new();
        for tick in 0..ticks(total - from, speed) {
            let done = from + f64::from(tick) * speed * TICK;
            pace.transfer(done as u64, done as u64, total as u64);
            shown.push(pace.advance(TICK));
        }
        pace.transfer(total as u64, total as u64, total as u64);
        shown
    }

    fn largest_step(shown: &[f64]) -> f64 {
        shown
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .fold(0.0, f64::max)
    }

    #[test]
    fn a_setup_that_is_mostly_download_is_mostly_download_on_the_bar() {
        let mut pace = SetupPace::new(steps(&[("runtime", 4.0), ("rest", 20.0)]), 0.0);
        let shown = download(&mut pace, 0.0, 2.2e9, 15e6);
        let end = *shown.last().unwrap();
        // 147 s of about 171 s.
        assert!((0.80..0.92).contains(&end), "{end}");
        // Halfway through the time is halfway along, and evenly.
        let middle = shown[shown.len() / 2];
        assert!((0.36..0.50).contains(&middle), "{middle}");
        assert!(largest_step(&shown) < 0.008, "{}", largest_step(&shown));
    }

    #[test]
    fn it_never_goes_back_or_leaps_whatever_the_estimates_were() {
        for speed in [2e6, 20e6, 200e6] {
            for rest in [2.0, 20.0, 300.0] {
                let mut pace = SetupPace::new(
                    steps(&[("runtime", 4.0), ("quick", 1.0), ("rest", 20.0)]),
                    0.0,
                );
                let mut shown = download(&mut pace, 0.0, 9e8, speed);
                pace.begin("quick");
                pace.begin("rest");
                for _ in 0..ticks(rest, 1.0) {
                    shown.push(pace.advance(TICK));
                }
                assert!(shown.windows(2).all(|pair| pair[1] >= pair[0]));
                assert!(*shown.last().unwrap() <= ALMOST);
                assert!(largest_step(&shown) < 0.09, "{speed} {rest}");
            }
        }
    }

    #[test]
    fn a_step_that_counts_corrects_its_estimate() {
        // Expected at 60 s, takes 240.
        let mut pace = SetupPace::new(steps(&[("apps", 60.0), ("desktop", 10.0)]), 0.0);
        let mut shown = Vec::new();
        for tick in 0..480 {
            pace.share("apps", f64::from(tick) / 480.0);
            shown.push(pace.advance(TICK));
        }
        assert!(shown[240] < 0.80, "{}", shown[240]);
        assert!(shown[479] < 0.985);
        assert!(shown[479] - shown[400] > 0.02);
    }

    #[test]
    fn it_stands_still_while_setup_waits() {
        let mut pace = SetupPace::new(steps(&[("runtime", 4.0), ("rest", 20.0)]), 0.0);
        download(&mut pace, 0.0, 1e8, 1e7);
        let before = pace.shown();
        pace.hold(true);
        for _ in 0..100 {
            assert!((pace.advance(TICK) - before).abs() < 1e-9);
        }
        pace.hold(false);
        pace.advance(TICK);
        assert!(pace.shown() > before);
    }

    #[test]
    fn it_all_but_stops_when_the_download_does() {
        let mut pace = SetupPace::new(steps(&[("runtime", 4.0), ("rest", 20.0)]), 0.0);
        download(&mut pace, 0.0, 4e8, 14e6);
        pace.transfer(400_000_000, 400_000_000, 900_000_000);
        let before = pace.shown();
        let mut done = 4e8;
        for _ in 0..60 {
            done += 1e5;
            pace.transfer(done as u64, done as u64, 900_000_000);
            pace.advance(TICK);
        }
        assert!(pace.shown() - before < 0.08, "{}", pace.shown() - before);
    }

    #[test]
    fn a_resumed_setup_starts_where_its_work_is() {
        // 80% of the download is there already.
        let mut pace = SetupPace::new(steps(&[("runtime", 4.0), ("rest", 20.0)]), 0.0);
        let shown = download(&mut pace, 1.76e9, 2.2e9, 15e6);
        assert!(shown[8] > 0.6, "{}", shown[8]);
        // An earlier bar is never undercut.
        let mut pace = SetupPace::new(steps(&[("runtime", 4.0), ("rest", 20.0)]), 0.7);
        pace.transfer(0, 0, 100);
        assert!(pace.advance(TICK) >= 0.7);
    }

    #[test]
    fn unpacking_that_falls_behind_counts() {
        // A fast connection: the download ends long before the unpacking.
        let total: f64 = 9e8;
        let mut pace = SetupPace::new(steps(&[("runtime", 3.0), ("rest", 5.0)]), 0.0);
        let mut shown = Vec::new();
        for tick in 0..ticks(total, 30e6) {
            let time = f64::from(tick) * TICK;
            let (downloaded, unpacked) = ((150e6 * time).min(total), 30e6 * time);
            pace.transfer(downloaded as u64, unpacked as u64, total as u64);
            shown.push(pace.advance(TICK));
        }
        let end = *shown.last().unwrap();
        assert!((0.55..0.95).contains(&end), "{end}");
        assert!(largest_step(&shown) < 0.05, "{shown:?}");
    }
}
