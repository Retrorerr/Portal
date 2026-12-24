#[path = "../src/core/startup.rs"]
#[allow(dead_code)]
mod startup;

use startup::{FrameTimestamp, FrameTimestamps, KwinPresentation};
use std::time::{Duration, Instant};

#[test]
fn idle_kwin_gets_a_follow_up_poll_without_another_swap() {
    let mut frames = FrameTimestamps::default();
    let now = Instant::now();
    frames.submitted(Some(4), 100, Some(1), true, now);
    let first = frames.next_poll().unwrap();
    assert!(first > now);
    assert_eq!(
        frames.poll(first, Some(1), |_| FrameTimestamp::Pending, |_| panic!()),
        None
    );
    let second = frames.next_poll().unwrap();
    assert!(second > first);
    let proof = frames.poll(
        second,
        Some(1),
        |id| {
            assert_eq!(id, 4);
            FrameTimestamp::Presented(160)
        },
        |latency| assert_eq!(latency, 60),
    );
    assert_eq!(
        proof,
        Some(KwinPresentation {
            generation: 1,
            timestamp_ns: Some(160)
        })
    );
    assert_eq!(frames.next_poll(), None);
}

#[test]
fn a_later_kwin_swap_survives_a_lost_first_timestamp() {
    let mut frames = FrameTimestamps::default();
    let now = Instant::now();
    frames.submitted(Some(4), 100, Some(1), true, now);
    frames.submitted(Some(5), 110, None, true, now);
    frames.submitted(Some(6), 120, Some(1), true, now);
    let proof = frames.poll(
        now,
        Some(1),
        |id| match id {
            4 => FrameTimestamp::Unavailable,
            5 => FrameTimestamp::Presented(140),
            6 => FrameTimestamp::Presented(150),
            _ => unreachable!(),
        },
        |_| {},
    );
    assert_eq!(proof.unwrap().timestamp_ns, Some(150));
    assert_eq!(frames.next_poll(), None);
}

#[test]
fn broken_timestamp_providers_fall_back_once_even_if_the_desktop_stops_drawing() {
    for (id, pending) in [(None, false), (Some(4), false), (Some(4), true)] {
        let mut frames = FrameTimestamps::default();
        let now = Instant::now();
        frames.submitted(id, 100, Some(1), true, now);
        let query = |_| {
            if pending {
                FrameTimestamp::Pending
            } else {
                FrameTimestamp::Unavailable
            }
        };
        assert_eq!(frames.poll(now, Some(1), query, |_| panic!()), None);
        let end = now + Duration::from_secs(1);
        assert_eq!(
            frames.poll(end, Some(1), query, |_| panic!()),
            Some(KwinPresentation {
                generation: 1,
                timestamp_ns: None
            })
        );
        assert_eq!(frames.next_poll(), None);
        assert_eq!(
            frames.poll(end, Some(1), |_| FrameTimestamp::Presented(200), |_| {}),
            None
        );
    }
}

#[test]
fn animation_cannot_postpone_the_deadline_and_history_stays_bounded() {
    let mut frames = FrameTimestamps::default();
    let now = Instant::now();
    for id in 0..100 {
        frames.submitted(
            Some(id),
            100,
            Some(3),
            true,
            now + Duration::from_millis(id * 9),
        );
    }
    let mut queries = 0;
    let proof = frames.poll(
        now + Duration::from_secs(1),
        Some(3),
        |_| {
            queries += 1;
            FrameTimestamp::Pending
        },
        |_| panic!(),
    );
    assert_eq!(queries, 8);
    assert_eq!(proof.unwrap().timestamp_ns, None);
}

#[test]
fn disconnect_or_replacement_invalidates_both_kinds_of_evidence() {
    let now = Instant::now();
    for generation in [None, Some(2)] {
        let mut frames = FrameTimestamps::default();
        frames.submitted(Some(4), 100, Some(1), true, now);
        assert_eq!(
            frames.poll(
                now + Duration::from_secs(2),
                generation,
                |_| FrameTimestamp::Presented(120),
                |_| {}
            ),
            None
        );
        assert_eq!(frames.next_poll(), None);
    }
    let mut frames = FrameTimestamps::default();
    frames.submitted(Some(4), 100, Some(1), true, now);
    frames.submitted(None, 110, Some(2), true, now + Duration::from_secs(2));
    assert_eq!(
        frames.poll(
            now + Duration::from_secs(2),
            Some(2),
            |_| FrameTimestamp::Presented(120),
            |_| {}
        ),
        None
    );
}

#[test]
fn no_timestamp_extension_still_requires_a_qualified_swap() {
    let now = Instant::now();
    let mut frames = FrameTimestamps::default();
    frames.submitted(None, 100, None, false, now);
    assert_eq!(frames.next_poll(), None);
    assert_eq!(frames.poll(now, Some(1), |_| panic!(), |_| panic!()), None);
    frames.submitted(None, 110, Some(1), false, now);
    assert_eq!(frames.next_poll(), Some(now));
    assert_eq!(
        frames.poll(now, Some(1), |_| panic!(), |_| panic!()),
        Some(KwinPresentation {
            generation: 1,
            timestamp_ns: None
        })
    );
}
