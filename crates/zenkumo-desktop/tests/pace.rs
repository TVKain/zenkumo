//! How fast a transfer goes and how long it has left (#203), from samples
//! of how far it has got.

use std::time::{Duration, Instant};

use zenkumo_desktop::transfers::{Rate, Transfers, pace};

/// How often the transfer panel looks at its transfers.
const TICK: Duration = Duration::from_millis(100);
const MB: u64 = 1_000_000;

/// Feeds `rate` `per_second` bytes a second for `seconds`, a sample a
/// tick, carrying on from `at` and `done`.
fn steady(rate: &mut Rate, at: &mut Duration, done: &mut u64, per_second: u64, seconds: u64) {
    for _ in 0..seconds * 10 {
        *at += TICK;
        *done += per_second / 10;
        rate.sample(*at, *done);
    }
}

#[test]
fn a_steady_rate_gives_its_speed_and_time_left() {
    let (mut rate, mut at, mut done) = (Rate::default(), Duration::ZERO, 0);
    rate.sample(at, done);

    steady(&mut rate, &mut at, &mut done, 2 * MB, 6);

    let speed = rate.speed().unwrap();
    assert!((speed - 2e6).abs() < 1.0, "{speed}");
    assert_eq!(
        pace(rate.speed(), 120 * MB),
        "2.0 MB/s \u{b7} about 1 min left"
    );
    assert_eq!(
        pace(rate.speed(), 20 * MB),
        "2.0 MB/s \u{b7} about 10 s left"
    );
    assert_eq!(
        pace(rate.speed(), 3600 * MB),
        "2.0 MB/s \u{b7} about 30 min left"
    );
}

#[test]
fn time_left_is_worked_out_until_there_is_enough_to_go_on() {
    let (mut rate, mut at, mut done) = (Rate::default(), Duration::ZERO, 0);
    rate.sample(at, done);
    assert_eq!(pace(rate.speed(), 10 * MB), "Working out time left\u{2026}");

    steady(&mut rate, &mut at, &mut done, MB, 1);

    assert_eq!(rate.speed(), None);
    assert_eq!(pace(rate.speed(), 10 * MB), "Working out time left\u{2026}");
}

#[test]
fn a_stall_never_says_no_time_is_left() {
    let (mut rate, mut at, mut done) = (Rate::default(), Duration::ZERO, 0);
    rate.sample(at, done);
    steady(&mut rate, &mut at, &mut done, MB, 6);

    steady(&mut rate, &mut at, &mut done, 0, 5);

    assert_eq!(pace(rate.speed(), 10 * MB), "Working out time left\u{2026}");
    // Nearly done at a great speed still has a moment left.
    assert_eq!(pace(Some(1e9), 1), "1.0 GB/s \u{b7} about 1 s left");
}

#[test]
fn a_brief_spike_does_not_swing_the_estimate() {
    let (mut rate, mut at, mut done) = (Rate::default(), Duration::ZERO, 0);
    rate.sample(at, done);
    steady(&mut rate, &mut at, &mut done, MB, 6);

    // A tenth of a second that moves five seconds' worth.
    at += TICK;
    done += 5 * MB;
    rate.sample(at, done);
    steady(&mut rate, &mut at, &mut done, MB, 1);

    assert_eq!(
        pace(rate.speed(), 60 * MB),
        "1.0 MB/s \u{b7} about 1 min left"
    );
}

#[test]
fn several_transfers_show_their_combined_speed_and_time_left() {
    let mut transfers = Transfers::default();
    let (_, a) = transfers.add("a.bin");
    let (_, b) = transfers.add("b.bin");
    a.expect(100 * MB);
    b.expect(140 * MB);
    let start = Instant::now();
    assert_eq!(transfers.pace(), None, "nothing sampled yet");

    for tick in 0..=60 {
        if tick > 0 {
            a.moved(MB / 10);
            b.moved(MB / 10);
        }
        transfers.sample(start + TICK * tick);
    }

    // 2 MB/s between them, with 228 MB left.
    assert_eq!(
        transfers.pace().as_deref(),
        Some("2.0 MB/s \u{b7} about 2 min left")
    );
}
