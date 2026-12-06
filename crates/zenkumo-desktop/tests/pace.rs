//! How fast a transfer goes and how long it has left (#203, #263), from
//! samples of how far it has got.

use std::time::{Duration, Instant};

use zenkumo_desktop::transfers::{Rate, Speed, Transfers, pace};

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

    let Speed::Moving(speed) = rate.speed() else {
        panic!("{:?}", rate.speed());
    };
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
fn time_left_is_worked_out_only_until_anything_moves() {
    let (mut rate, mut at, mut done) = (Rate::default(), Duration::ZERO, 0);
    rate.sample(at, done);
    assert_eq!(pace(rate.speed(), 10 * MB), "Working out time left\u{2026}");
    steady(&mut rate, &mut at, &mut done, 0, 5);
    assert_eq!(pace(rate.speed(), 10 * MB), "Working out time left\u{2026}");

    // A first 8 MB Chunk taken after 6 s: 8 MB over 6 s.
    at += TICK * 10;
    done += 8 * MB;
    rate.sample(at, done);

    assert_eq!(
        pace(rate.speed(), 40 * MB),
        "1.3 MB/s \u{b7} about 30 s left"
    );
}

#[test]
fn a_bursty_upload_gives_its_average_speed() {
    // As to Discord: a Chunk of 8 MB taken at once, then nothing while it
    // uploads, every 4 s.
    let (mut rate, mut at, mut done) = (Rate::default(), Duration::ZERO, 0);
    rate.sample(at, done);
    for _ in 0..15 {
        at += TICK;
        done += 8 * MB;
        rate.sample(at, done);
        for _ in 0..39 {
            at += TICK;
            rate.sample(at, done);
        }
    }

    // 2 MB/s, give or take a burst at the window's edge.
    let Speed::Moving(speed) = rate.speed() else {
        panic!("{:?}", rate.speed());
    };
    assert!((1.7e6..=2.1e6).contains(&speed), "{speed}");
    assert!(pace(rate.speed(), 120 * MB).ends_with("about 1 min left"));
}

#[test]
fn nothing_moving_for_30_seconds_is_stalled() {
    let (mut rate, mut at, mut done) = (Rate::default(), Duration::ZERO, 0);
    rate.sample(at, done);
    steady(&mut rate, &mut at, &mut done, MB, 6);

    steady(&mut rate, &mut at, &mut done, 0, 29);
    assert!(
        matches!(rate.speed(), Speed::Moving(_)),
        "{:?}",
        rate.speed()
    );

    steady(&mut rate, &mut at, &mut done, 0, 1);
    assert_eq!(rate.speed(), Speed::Stalled);
    assert_eq!(pace(rate.speed(), 10 * MB), "Stalled");

    steady(&mut rate, &mut at, &mut done, MB, 1);
    assert!(
        matches!(rate.speed(), Speed::Moving(_)),
        "{:?}",
        rate.speed()
    );
}

#[test]
fn nothing_moving_from_the_start_is_stalled_after_30_seconds() {
    let (mut rate, mut at, mut done) = (Rate::default(), Duration::ZERO, 0);
    rate.sample(at, done);
    steady(&mut rate, &mut at, &mut done, 0, 30);

    assert_eq!(pace(rate.speed(), 10 * MB), "Stalled");
}

#[test]
fn nearly_done_at_a_great_speed_still_has_a_moment_left() {
    assert_eq!(
        pace(Speed::Moving(1e9), 1),
        "1.0 GB/s \u{b7} about 1 s left"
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
