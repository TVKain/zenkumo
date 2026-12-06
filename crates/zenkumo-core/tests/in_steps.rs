//! Scrub, Repair and Drain made a Chunk at a time, so an Instance can serve
//! other requests between Chunks instead of waiting for the whole run
//! (#143).

use common::{Fixture, content};
use zenkumo_core::{Prepared, Progress, Removal, ReplicationFactor, ScrubReport};

mod common;

/// Deletes every Chunk blob `name` holds, as a Provider losing them would.
fn lose_blobs(f: &Fixture, name: &str) {
    for blob in f.blobs(name) {
        std::fs::remove_file(f.dir(name).join(blob)).unwrap();
    }
}

#[test]
fn a_scrub_in_steps_finds_what_it_would_whole_though_files_change_between_steps() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/kept", &content(2)[..]).unwrap();
    f.drive.put("/removed", &content(1)[..]).unwrap();
    lose_blobs(&f, "a");

    let mut scrub = f.drive.begin_scrub().unwrap();
    assert!(
        f.drive.scrub_step(&mut scrub).unwrap(),
        "more Chunks are left"
    );
    // Changes between steps: a file the Scrub has yet to reach goes, and
    // one it never knew of comes.
    f.drive.rm("/removed").unwrap();
    f.drive.put("/new", &b"x"[..]).unwrap();
    while f.drive.scrub_step(&mut scrub).unwrap() {}
    let report = f.drive.finish_scrub(scrub).unwrap();

    assert_eq!(
        report,
        ScrubReport {
            checked: 2,
            missing: 2,
            corrupt: 0,
            skipped: 0,
            under_replicated_files: 1,
        }
    );
    assert_eq!(f.drive.last_scrub().unwrap().unwrap().report, report);
}

#[test]
fn a_repair_in_steps_meets_the_replication_factor_though_files_change_between_steps() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/one", &content(2)[..]).unwrap();
    f.drive.put("/two", &content(1)[..]).unwrap();
    f.add_local("b");
    f.drive
        .set_replication_factor(ReplicationFactor::new(2).unwrap())
        .unwrap();
    assert_eq!(f.drive.under_replicated_files().unwrap(), 2);

    let mut repair = f.drive.begin_repair().unwrap();
    assert!(f.drive.repair_step(&mut repair).unwrap());
    f.drive.rm("/two").unwrap();
    f.drive.put("/new", &b"x"[..]).unwrap();
    while f.drive.repair_step(&mut repair).unwrap() {}
    let report = f.drive.finish_repair(repair).unwrap();

    assert_eq!(report.replicas_added, 2, "{report:?}");
    assert_eq!(report.under_replicated_files, 0);
    assert_eq!(f.blobs("b").len(), 3, "/one's two Chunks and /new's");
}

#[test]
fn nothing_new_lands_on_an_account_being_drained() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/old", &content(2)[..]).unwrap();
    f.add_local("b");

    let mut removal = f.drive.begin_removal("a", Removal::Drain).unwrap();
    assert!(f.drive.drain_step(&mut removal).unwrap());
    // A Put between steps goes elsewhere, though "a" has the most room.
    let before = f.blobs("a");
    f.drive.put("/new", &content(1)[..]).unwrap();
    assert!(
        f.blobs("a").iter().all(|blob| before.contains(blob)),
        "no new blob on the account being drained"
    );
    while f.drive.drain_step(&mut removal).unwrap() {}
    let report = f.drive.finish_removal(removal).unwrap();

    assert_eq!(report.replicas_added, 2, "{report:?}");
    assert_eq!(f.drive.storage_accounts().unwrap().len(), 1);
    assert_eq!(f.get("/old").unwrap(), content(2));
    assert_eq!(f.get("/new").unwrap(), content(1));
}

#[test]
fn a_scrub_reaches_the_providers_while_files_are_renamed_and_deleted() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.mkdir("/Photos").unwrap();
    f.drive.put("/Photos/cat.jpg", &content(1)[..]).unwrap();
    f.drive.put("/gone", &content(1)[..]).unwrap();

    let mut scrub = f.drive.begin_scrub().unwrap();
    let mut turns = 0;
    loop {
        let Prepared::Reach(turn) = f.drive.prepare_scrub_step(&mut scrub).unwrap() else {
            break;
        };
        // Made while the Chunk is read, without the Drive.
        if turns == 0 {
            f.drive.mv("/Photos", "/Pictures").unwrap();
            f.drive.rm("/gone").unwrap();
        }
        let done = turn.run();
        turns += 1;
        if !f.drive.record_scrub_step(&mut scrub, done).unwrap() {
            break;
        }
    }
    let report = f.drive.finish_scrub(scrub).unwrap();

    assert_eq!(turns, 2);
    assert_eq!(report.missing + report.corrupt, 0, "{report:?}");
    assert_eq!(f.get("/Pictures/cat.jpg").unwrap(), content(1));
}

#[test]
fn a_drain_moves_a_replica_while_its_file_is_renamed_or_deleted() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.mkdir("/Photos").unwrap();
    f.drive.put("/Photos/cat.jpg", &content(1)[..]).unwrap();
    f.drive.put("/gone", &content(1)[..]).unwrap();
    f.add_local("b");

    let mut removal = f.drive.begin_removal("a", Removal::Drain).unwrap();
    let mut first = true;
    loop {
        let Prepared::Reach(turn) = f.drive.prepare_drain_step(&mut removal).unwrap() else {
            break;
        };
        if first {
            f.drive.mv("/Photos", "/Pictures").unwrap();
            f.drive.rm("/gone").unwrap();
            first = false;
        }
        let done = turn.run();
        if !f.drive.record_drain_step(&mut removal, done).unwrap() {
            break;
        }
    }
    f.drive.finish_removal(removal).unwrap();

    assert_eq!(f.drive.storage_accounts().unwrap().len(), 1);
    assert_eq!(f.get("/Pictures/cat.jpg").unwrap(), content(1));
    assert!(f.blobs("a").is_empty(), "{:?}", f.blobs("a"));
}

#[test]
fn a_drain_dropped_unfinished_leaves_the_account_taking_replicas_again() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/old", &content(2)[..]).unwrap();
    f.add_local("b");

    let removal = f.drive.begin_removal("a", Removal::Drain).unwrap();
    drop(removal);

    assert_eq!(f.drive.storage_accounts().unwrap().len(), 2);
    // "a", added first, takes a Put when the two have equal Room.
    let before = f.blobs("a").len();
    f.drive.put("/new", &b"x"[..]).unwrap();
    assert_eq!(f.blobs("a").len(), before + 1);
}

#[test]
fn scrub_repair_and_drain_say_how_far_they_have_got() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/one", &content(2)[..]).unwrap();
    f.drive.put("/two", &content(1)[..]).unwrap();

    let mut scrub = f.drive.begin_scrub().unwrap();
    assert_eq!(scrub.progress(), Progress { done: 0, of: 3 });
    f.drive.scrub_step(&mut scrub).unwrap();
    assert_eq!(scrub.progress(), Progress { done: 1, of: 3 });
    while f.drive.scrub_step(&mut scrub).unwrap() {}
    assert_eq!(scrub.progress(), Progress { done: 3, of: 3 });

    f.add_local("b");
    f.drive
        .set_replication_factor(ReplicationFactor::new(2).unwrap())
        .unwrap();
    let mut repair = f.drive.begin_repair().unwrap();
    assert_eq!(repair.progress(), Progress { done: 0, of: 3 });
    f.drive.repair_step(&mut repair).unwrap();
    assert_eq!(repair.progress(), Progress { done: 1, of: 3 });
    while f.drive.repair_step(&mut repair).unwrap() {}
    f.drive.finish_repair(repair).unwrap();

    f.drive
        .set_replication_factor(ReplicationFactor::new(1).unwrap())
        .unwrap();
    f.add_local("c");
    let mut drain = f.drive.begin_removal("a", Removal::Drain).unwrap();
    assert_eq!(drain.progress(), Progress { done: 0, of: 3 });
    f.drive.drain_step(&mut drain).unwrap();
    assert_eq!(drain.progress(), Progress { done: 1, of: 3 });
}
