//! The app in the background: what it tells the user, and what its tray
//! says, from what it sees of the Instance (#139).

mod common;

use std::time::{Duration, Instant, SystemTime};

use zenkumo_core::{LastScrub, ScrubReport, StorageAccountState};
use zenkumo_desktop::background::{Notice, Seen, Snapshot, Watch, look};

use StorageAccountState::{Available, Unavailable};

fn ready(accounts: &[(&str, StorageAccountState)]) -> Seen {
    Seen::Ready(Snapshot {
        accounts: accounts
            .iter()
            .map(|(n, s)| ((*n).to_owned(), *s))
            .collect(),
        under_replicated_files: 0,
        last_scrub: None,
    })
}

/// No notice.
const NOTHING: [&str; 0] = [];

fn titles(notices: &[Notice]) -> Vec<&str> {
    notices.iter().map(|n| n.title.as_str()).collect()
}

#[test]
fn a_storage_account_that_becomes_unavailable_and_comes_back_is_told_both_times() {
    let mut watch = Watch::default();
    let now = Instant::now();

    assert_eq!(
        titles(&watch.saw(ready(&[("a", Available), ("b", Available)]), now)),
        NOTHING
    );
    let went = watch.saw(ready(&[("a", Unavailable), ("b", Available)]), now);
    assert_eq!(titles(&went), ["Storage Account a is Unavailable"]);
    assert!(watch.needs_attention());
    assert_eq!(watch.status_line(), "1 Storage Account Unavailable");

    assert_eq!(
        titles(&watch.saw(ready(&[("a", Unavailable), ("b", Available)]), now)),
        NOTHING
    );
    let back = watch.saw(ready(&[("a", Available), ("b", Available)]), now);
    assert_eq!(titles(&back), ["Storage Account a is Available again"]);
    assert!(!watch.needs_attention());
    assert_eq!(watch.status_line(), "All Storage Accounts Available");
}

#[test]
fn what_is_already_so_when_the_app_starts_is_not_told() {
    let mut watch = Watch::default();
    assert_eq!(
        titles(&watch.saw(ready(&[("a", Unavailable)]), Instant::now())),
        NOTHING
    );
    // The tray still shows it.
    assert!(watch.needs_attention());
}

#[test]
fn the_instance_unreachable_for_over_a_minute_is_told_once_then_when_it_is_back() {
    let mut watch = Watch::default();
    let start = Instant::now();
    watch.saw(ready(&[("a", Available)]), start);

    assert_eq!(titles(&watch.saw(Seen::Unreachable, start)), NOTHING);
    assert!(!watch.needs_attention(), "a blip");
    assert_eq!(
        titles(&watch.saw(Seen::Unreachable, start + Duration::from_secs(59))),
        NOTHING
    );
    let gone = watch.saw(Seen::Unreachable, start + Duration::from_secs(61));
    assert_eq!(titles(&gone), ["Can't reach the Instance"]);
    assert!(watch.needs_attention());
    assert_eq!(watch.status_line(), "Can't reach the Instance");
    assert_eq!(
        titles(&watch.saw(Seen::Unreachable, start + Duration::from_secs(300))),
        NOTHING
    );

    let back = watch.saw(ready(&[("a", Available)]), start + Duration::from_secs(301));
    assert_eq!(titles(&back), ["The Instance is reachable again"]);
}

#[test]
fn a_short_outage_is_not_told_at_all() {
    let mut watch = Watch::default();
    let start = Instant::now();
    watch.saw(ready(&[("a", Available)]), start);
    watch.saw(Seen::Unreachable, start);
    let back = watch.saw(ready(&[("a", Available)]), start + Duration::from_secs(30));
    assert_eq!(titles(&back), NOTHING);
}

#[test]
fn a_scrub_that_found_problems_is_told_once() {
    let scrubbed = |secs, missing, corrupt| {
        Seen::Ready(Snapshot {
            accounts: vec![("a".into(), Available)],
            under_replicated_files: missing,
            last_scrub: Some(LastScrub {
                at: SystemTime::UNIX_EPOCH + Duration::from_secs(secs),
                report: ScrubReport {
                    checked: 10,
                    missing,
                    corrupt,
                    skipped: 0,
                    under_replicated_files: missing,
                },
            }),
        })
    };
    let mut watch = Watch::default();
    let now = Instant::now();

    assert_eq!(titles(&watch.saw(scrubbed(1, 0, 0), now)), NOTHING);
    assert_eq!(
        titles(&watch.saw(scrubbed(2, 0, 0), now)),
        NOTHING,
        "a clean Scrub"
    );
    let found = watch.saw(scrubbed(3, 2, 1), now);
    assert_eq!(titles(&found), ["Scrub found problems"]);
    assert_eq!(
        found[0].body,
        "2 Replicas were missing and 1 corrupt. Run a Repair to bring every file back to the Replication Factor."
    );
    assert_eq!(titles(&watch.saw(scrubbed(3, 2, 1), now)), NOTHING);
    assert_eq!(watch.status_line(), "2 files Under-replicated");
}

#[test]
fn a_locked_drive_says_so_in_the_tray() {
    let mut watch = Watch::default();
    assert_eq!(watch.status_line(), "Zenkumo");
    watch.saw(Seen::Locked, Instant::now());
    assert_eq!(watch.status_line(), "The drive is locked");
    assert!(watch.needs_attention());
}

#[test]
fn looking_at_a_real_instance_sees_its_storage_accounts() {
    let instance = common::instance(true);
    instance.add_account("disk", None);

    let Some(Seen::Ready(snapshot)) = look(&instance.client()) else {
        panic!("an unlocked Instance is Ready");
    };
    assert_eq!(snapshot.accounts, [("disk".to_owned(), Available)]);
}

#[test]
fn looking_at_a_locked_or_absent_instance_says_so() {
    let locked = common::instance(false);
    assert!(matches!(look(&locked.client()), Some(Seen::Locked)));

    let nowhere = zenkumo_instance::Client::new(
        "http://127.0.0.1:1",
        zenkumo_core::SignInSecret::new("t"),
        false,
    )
    .unwrap();
    assert!(matches!(look(&nowhere), Some(Seen::Unreachable)));
}
