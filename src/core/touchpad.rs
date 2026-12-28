//! How every trackpad moves the pointer and scrolls: fingers on a captured
//! touchpad or on this device's own screen (Touch pointer, the touchpad page),
//! and scrolling as Android's own recognizer reports it.
//!
//! Finger travel is in millimetres and speeds in mm/s, so a pad's resolution
//! never matters. Pointer travel is in points, [`POINTS_ACROSS`] of them along
//! the longer side of the desktop's screen, so its pixel density does not
//! either.

use std::collections::VecDeque;

/// Points along a `MacBook`'s screen, which its pointer speed is made for.
const POINTS_ACROSS: f64 = 1512.0;

/// Desktop pixels in one point on a screen this size.
pub fn pixels_per_point(width: u32, height: u32) -> f64 {
    f64::from(width.max(height)).max(1.0) / POINTS_ACROSS
}

/// Finger speed (mm/s) and the points the pointer then moves per millimetre:
/// macOS's trackpad curve at its default tracking speed. The formula is in
/// Apple's `IOHIDFamily` (`IOHIDParametricAcceleration`), with the numbers a
/// `MacBook` Pro reports. Linear between these points it is within 3% of it.
/// A slow finger moves the pointer less than its own travel on the screen, a
/// flick nearly ten times as much per millimetre.
const POINTER_GAIN: [(f64, f64); 7] = [
    (0.0, 3.62),
    (150.0, 12.04),
    (400.0, 25.69),
    (500.0, 28.87),
    (600.0, 30.99),
    (800.0, 33.64),
    (1000.0, 34.6),
];

/// The same for two fingers that scroll, close to what Android makes of a
/// touchpad's at its default speed: even at first, then further with speed.
const SCROLL_GAIN: [(f64, f64); 4] = [(0.0, 7.0), (30.0, 7.5), (150.0, 17.0), (400.0, 28.0)];

/// Points per millimetre at a finger speed in mm/s.
pub fn pointer_gain(speed: f64) -> f64 {
    gain(&POINTER_GAIN, speed)
}

/// Points a page scrolls per millimetre at a speed in mm/s.
pub fn scroll_gain(speed: f64) -> f64 {
    gain(&SCROLL_GAIN, speed)
}

fn gain(curve: &[(f64, f64)], speed: f64) -> f64 {
    let (mut low, mut low_gain) = curve[0];
    for &(high, high_gain) in curve {
        if speed < high {
            let along = (speed - low) / (high - low);
            return low_gain + (high_gain - low_gain) * along.clamp(0.0, 1.0);
        }
        (low, low_gain) = (high, high_gain);
    }
    low_gain
}

/// The finger's speed is its net travel over this long: enough to see past
/// one sample's jitter, short enough that a flick speeds up at once.
const SPEED_WINDOW_NS: i64 = 24_000_000;
/// A longer pause starts a new stroke, which begins at the slowest gain.
const STROKE_GAP_NS: i64 = 80_000_000;

/// Turns finger travel into pointer or scroll travel.
#[derive(Debug)]
pub struct FingerMotion {
    gain: fn(f64) -> f64,
    /// Sample times and where the finger was then, along this stroke.
    path: VecDeque<(i64, f64, f64)>,
}

impl FingerMotion {
    pub const fn pointer() -> Self {
        Self {
            gain: pointer_gain,
            path: VecDeque::new(),
        }
    }

    pub const fn scroll() -> Self {
        Self {
            gain: scroll_gain,
            path: VecDeque::new(),
        }
    }

    /// One sample of finger travel in millimetres, in points.
    /// Nothing is rounded: slow movement adds up from fractions of a pixel.
    pub fn feed(&mut self, dx: f64, dy: f64, time_ns: i64) -> (f64, f64) {
        if self
            .path
            .back()
            .is_some_and(|&(last, ..)| !(0..=STROKE_GAP_NS).contains(&(time_ns - last)))
        {
            self.path.clear();
        }
        let (x, y) = self.path.back().map_or((0.0, 0.0), |&(_, x, y)| (x, y));
        let (x, y) = (x + dx, y + dy);
        self.path.push_back((time_ns, x, y));
        // Keep one sample at or before the start of the window.
        while self
            .path
            .get(1)
            .is_some_and(|&(time, ..)| time_ns - time >= SPEED_WINDOW_NS)
        {
            self.path.pop_front();
        }
        let speed = self.path.front().map_or(0.0, |&(from, x0, y0)| {
            if time_ns > from {
                (x - x0).hypot(y - y0) / ((time_ns - from) as f64 / 1e9)
            } else {
                0.0
            }
        });
        let gain = (self.gain)(speed);
        (dx * gain, dy * gain)
    }
}

/// Direction of the scroll so far fades over this long.
const DIRECTION_FADE_NS: f64 = 250e6;
/// Travel in points that shows the fingers' direction well enough to leave an axis.
const DIRECTION_POINTS: f64 = 14.0;
/// Speed at the lift is measured over this long.
const LIFT_WINDOW_NS: i64 = 80_000_000;
/// Fingers that rested this long before lifting leave no momentum.
const LIFT_REST_NS: i64 = 45_000_000;
/// Points per second at the lift below which the scroll simply ends.
const GLIDE_FROM: f64 = 100.0;
/// Points per second at which momentum ends.
const GLIDE_UNTIL: f64 = 15.0;
/// Points per second, far beyond any real flick: a bad sample must not run away.
const GLIDE_FASTEST: f64 = 12_000.0;
/// Time for momentum to fall to 1/e: Apple's normal deceleration rate, 0.998 per ms.
const GLIDE_FADE_NS: f64 = 500e6;
/// Pointer travel in points that ends momentum.
const GLIDE_POINTER: f64 = 3.0;
/// The tangent of 30°, how far a scroll may lean before it leaves its axis.
const LEAN: f64 = 0.577;
/// Toolkits start a fling of their own from the speed just before the end of
/// a scroll. Momentum that is stopped ends only after they have seen it rest.
const SETTLE_NS: i64 = 200_000_000;
/// A tap comes this soon after its finger landed.
const TAP_NS: i64 = 250_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Direction {
    #[default]
    Undecided,
    Horizontal,
    Vertical,
    Free,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum ScrollState {
    #[default]
    Idle,
    /// Fingers are scrolling.
    Fingers,
    /// They lifted, and the scroll runs on at this speed (pixels per second).
    Glide { x: f64, y: f64, time_ns: i64 },
    /// Momentum was stopped; the scroll ends at this time.
    Settle { until_ns: i64 },
}

/// What a moment without finger movement adds to the scroll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollStep {
    None,
    Move(f64, f64),
    End,
}

/// A two-finger scroll from the first movement to the end of its momentum:
/// keeps to one axis unless the fingers clearly go diagonally, and carries on
/// after they lift. Every app sees one continuous finger scroll, so momentum
/// is the same in toolkits that have none (Qt), and those that make their own
/// do not add to it. A sideways scroll ends with the lift instead, because a
/// browser goes back or forward once a sideways swipe ends. Distances are
/// desktop pixels.
#[derive(Debug, Default)]
pub struct Scrolling {
    state: ScrollState,
    direction: Direction,
    /// Where the fingers have lately been going.
    heading: (f64, f64),
    /// Recent movement, for the speed at the lift.
    recent: VecDeque<(i64, f64, f64)>,
    last_ns: i64,
    /// The pointer, and where it was when momentum began.
    pointer: Option<(f64, f64)>,
    anchor: Option<(f64, f64)>,
    /// When a finger landed and stopped a page that was still moving.
    stopped_ns: Option<i64>,
    pixels_per_point: f64,
}

impl Scrolling {
    pub fn new() -> Self {
        Self {
            pixels_per_point: 1.0,
            ..Self::default()
        }
    }

    /// Momentum or its end is due: call [`Self::step`] with each frame.
    pub const fn needs_steps(&self) -> bool {
        matches!(
            self.state,
            ScrollState::Glide { .. } | ScrollState::Settle { .. }
        )
    }

    /// The fingers moved; returns the scroll that makes.
    pub fn feed(&mut self, dx: f64, dy: f64, time_ns: i64, pixels_per_point: f64) -> (f64, f64) {
        if self.state != ScrollState::Fingers {
            self.state = ScrollState::Fingers;
            self.direction = Direction::Undecided;
            self.heading = (0.0, 0.0);
            self.recent.clear();
            self.last_ns = time_ns;
        }
        self.stopped_ns = None;
        self.pixels_per_point = pixels_per_point;
        let fade = (-((time_ns - self.last_ns).max(0) as f64) / DIRECTION_FADE_NS).exp();
        self.last_ns = time_ns;
        self.heading = (self.heading.0 * fade + dx, self.heading.1 * fade + dy);
        self.steer();
        let (dx, dy) = match self.direction {
            Direction::Horizontal => (dx, 0.0),
            Direction::Vertical => (0.0, dy),
            Direction::Undecided | Direction::Free => (dx, dy),
        };
        self.recent.push_back((time_ns, dx, dy));
        while self
            .recent
            .front()
            .is_some_and(|&(time, ..)| time_ns - time > LIFT_WINDOW_NS)
        {
            self.recent.pop_front();
        }
        (dx, dy)
    }

    /// The first movement picks an axis. Fingers going more than 30° off it
    /// free the scroll for good; more than 60° off, they are on the other axis.
    fn steer(&mut self) {
        let (x, y) = (self.heading.0.abs(), self.heading.1.abs());
        let (along, across, other) = match self.direction {
            Direction::Free => return,
            Direction::Undecided => {
                if x > y {
                    self.direction = Direction::Horizontal;
                } else if y > x {
                    self.direction = Direction::Vertical;
                }
                return;
            }
            Direction::Horizontal => (x, y, Direction::Vertical),
            Direction::Vertical => (y, x, Direction::Horizontal),
        };
        if x.hypot(y) < DIRECTION_POINTS * self.pixels_per_point || across <= along * LEAN {
            return;
        }
        self.direction = if along <= across * LEAN {
            other
        } else {
            Direction::Free
        };
    }

    /// The fingers lifted. Returns true when the scroll ends now, false when
    /// there was none or [`Self::step`] will end it.
    pub fn lift(&mut self, time_ns: i64) -> bool {
        if self.state != ScrollState::Fingers {
            return false;
        }
        let (x, y) = self.lift_speed(time_ns);
        let speed = x.hypot(y);
        if speed == 0.0 || self.direction == Direction::Horizontal {
            self.state = ScrollState::Idle;
            return true;
        }
        if speed < GLIDE_FROM * self.pixels_per_point {
            self.settle();
        } else {
            self.anchor = self.pointer;
            self.state = ScrollState::Glide { x, y, time_ns };
        }
        false
    }

    fn lift_speed(&self, time_ns: i64) -> (f64, f64) {
        let (Some(&(first, ..)), Some(&(last, ..))) = (self.recent.front(), self.recent.back())
        else {
            return (0.0, 0.0);
        };
        if last <= first || time_ns - last > LIFT_REST_NS {
            return (0.0, 0.0);
        }
        // The oldest instant only marks the start of what came after it.
        let (x, y) = self
            .recent
            .iter()
            .filter(|&&(time, ..)| time > first)
            .fold((0.0, 0.0), |(x, y), &(_, dx, dy)| (x + dx, y + dy));
        let seconds = (last - first) as f64 / 1e9;
        let (x, y) = (x / seconds, y / seconds);
        let slower = (GLIDE_FASTEST * self.pixels_per_point / x.hypot(y).max(1.0)).min(1.0);
        (x * slower, y * slower)
    }

    /// A finger landed on the pad, which stops momentum.
    pub fn land(&mut self, time_ns: i64) {
        if self.is_moving() {
            self.stopped_ns = Some(time_ns);
        }
        self.stop_glide();
    }

    /// The pad that scrolled reports a click, which stops momentum. True when
    /// that is all the click is for: a tap on a page that moves stops the page
    /// and must not open whatever happens to pass under the pointer.
    pub fn click(&mut self, time_ns: i64) -> bool {
        let stops = self.is_moving()
            || self
                .stopped_ns
                .is_some_and(|landed| time_ns - landed <= TAP_NS);
        self.stopped_ns = None;
        self.stop_glide();
        stops
    }

    /// Momentum still runs fast enough to see.
    fn is_moving(&self) -> bool {
        matches!(self.state, ScrollState::Glide { x, y, .. }
            if x.hypot(y) >= GLIDE_FROM * self.pixels_per_point)
    }

    /// Stops momentum: a button or key was pressed, or the pointer moved.
    pub fn stop_glide(&mut self) {
        if matches!(self.state, ScrollState::Glide { .. }) {
            self.settle();
        }
    }

    fn settle(&mut self) {
        self.state = ScrollState::Settle {
            until_ns: self.last_ns + SETTLE_NS,
        };
    }

    /// The pointer is here now. Only a finger moves it, so that stops momentum.
    pub fn pointer_at(&mut self, x: f64, y: f64) {
        self.pointer = Some((x, y));
        let (from_x, from_y) = *self.anchor.get_or_insert((x, y));
        if (x - from_x).hypot(y - from_y) > GLIDE_POINTER * self.pixels_per_point {
            self.stop_glide();
        }
    }

    /// Ends whatever is going on at once. Returns true when a scroll was open.
    pub fn cancel(&mut self) -> bool {
        std::mem::take(&mut self.state) != ScrollState::Idle
    }

    /// Momentum up to this frame.
    pub fn step(&mut self, now_ns: i64) -> ScrollStep {
        match self.state {
            ScrollState::Idle | ScrollState::Fingers => ScrollStep::None,
            ScrollState::Settle { until_ns } => {
                if now_ns < until_ns {
                    return ScrollStep::None;
                }
                self.state = ScrollState::Idle;
                ScrollStep::End
            }
            ScrollState::Glide { x, y, time_ns } => {
                if now_ns <= time_ns {
                    return ScrollStep::None;
                }
                if x.hypot(y) < GLIDE_UNTIL * self.pixels_per_point {
                    self.state = ScrollState::Idle;
                    return ScrollStep::End;
                }
                let left = (-((now_ns - time_ns) as f64) / GLIDE_FADE_NS).exp();
                let travel = GLIDE_FADE_NS / 1e9 * (1.0 - left);
                self.last_ns = now_ns;
                self.state = ScrollState::Glide {
                    x: x * left,
                    y: y * left,
                    time_ns: now_ns,
                };
                ScrollStep::Move(x * travel, y * travel)
            }
        }
    }
}

/// How much further apart (or closer) the fingers must get before a pinch
/// zooms, as a natural logarithm: about 16%. Two fingers that scroll drift by
/// less.
const PINCH_FROM: f64 = 0.15;
/// The same right after a scroll, about 35%: Android at times takes the rest
/// of a scroll for a pinch.
const PINCH_FROM_SCROLL: f64 = 0.3;
/// How much of it must follow the first sample, about 7%. Fingers that settle
/// apart as they land and then scroll make Android start at up to 125%, but
/// they stop there.
const PINCH_GOES_ON: f64 = 0.07;
/// The change must come within this time; fingers drift slowly on a long scroll.
const PINCH_WITHIN_NS: i64 = 500_000_000;
/// A scroll this recent makes a pinch doubtful.
const PINCH_AFTER_SCROLL_NS: i64 = 400_000_000;

/// Keeps a pinch back until the fingers clearly pinch. Android reports one from
/// its first sample, also for two fingers that scroll and drift a little.
#[derive(Default)]
pub struct PinchGate {
    from: f64,
    /// Logarithm of the first sample's scale.
    first: Option<f64>,
    /// Time and logarithm of the scale, back to [`PINCH_WITHIN_NS`] ago.
    recent: VecDeque<(i64, f64)>,
    /// The scale at which zooming began, once it has.
    base: Option<f64>,
}

impl PinchGate {
    /// A pinch was reported. `last_scroll_ns` is when the page last scrolled.
    pub fn start(&mut self, time_ns: i64, last_scroll_ns: Option<i64>) {
        let doubtful = last_scroll_ns.is_some_and(|last| time_ns - last < PINCH_AFTER_SCROLL_NS);
        self.from = if doubtful {
            PINCH_FROM_SCROLL
        } else {
            PINCH_FROM
        };
        self.first = None;
        self.base = None;
        self.recent.clear();
        // The first sample already carries some of the change.
        self.recent.push_back((time_ns, 0.0));
    }

    /// The zoom at `scale` and whether it begins here, or `None` while it is
    /// not clear yet. It begins at 1, without a jump over the threshold.
    pub fn feed(&mut self, scale: f64, time_ns: i64) -> Option<(f64, bool)> {
        if let Some(base) = self.base {
            return Some((scale / base, false));
        }
        let now = scale.ln();
        if !now.is_finite() {
            return None;
        }
        let first = *self.first.get_or_insert(now);
        while self.recent.len() > 1
            && self
                .recent
                .front()
                .is_some_and(|(time, _)| time_ns - time > PINCH_WITHIN_NS)
        {
            self.recent.pop_front();
        }
        let clear = (now - first).abs() >= PINCH_GOES_ON
            && self
                .recent
                .iter()
                .any(|(_, before)| (now - before).abs() >= self.from);
        self.recent.push_back((time_ns, now));
        clear.then(|| {
            self.base = Some(scale);
            (1.0, true)
        })
    }

    /// The fingers lifted at `scale`: the last zoom, or `None` when there was none.
    pub fn end(&mut self, scale: f64) -> Option<f64> {
        self.recent.clear();
        self.base.take().map(|base| scale / base)
    }
}
