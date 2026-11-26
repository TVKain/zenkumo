//! Draining a Storage Account before it is removed, or forcing it out.

use common::{FULL_BLOB, Fixture, OWNER_MARKER, content, free_space_file};
use zenkumo_core::{Error, FakeKind, Removal, RemovalReport, ReplicationFactor};

mod common;

fn replicas(f: &Fixture, name: &str) -> u64 {
    let accounts = f.drive.storage_accounts().unwrap();
    accounts.iter().find(|a| a.name == name).unwrap().replicas
}

#[test]
fn removing_an_account_that_holds_replicas_drains_it_first() {
    let mut f = Fixture::new(2);
    f.add_local("a");
    f.add_local("b");
    f.add_local("c");
    let data = content(2);
    f.drive.put("/f", &data[..]).unwrap();
    assert_eq!(replicas(&f, "a"), 2);

    let report = f.drive.remove_storage_account("a", Removal::Drain).unwrap();
    assert_eq!(
        report,
        RemovalReport {
            replicas_added: 2,
            under_replicated_files: 0,
            blobs_left: 0,
            owner_marker_left: false,
        }
    );
    assert_eq!(f.drive.storage_accounts().unwrap().len(), 2);
    assert_eq!(replicas(&f, "b") + replicas(&f, "c"), 4);
    assert!(f.blobs("a").is_empty(), "its blobs are deleted");
    assert!(!f.dir("a").join("ze").join(OWNER_MARKER).exists());
    std::fs::remove_dir_all(f.dir("a")).unwrap();
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn a_drain_is_refused_before_anything_moves_if_the_pool_lacks_room() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    let data = content(2);
    f.drive.put("/f", &data[..]).unwrap();
    // Room for one of the two Chunks only.
    f.add_fake("b", FakeKind::Alpha);
    f.set_free_space("b", FULL_BLOB);

    let err = f
        .drive
        .remove_storage_account("a", Removal::Drain)
        .unwrap_err();
    assert!(
        matches!(&err, Error::NoRoomToDrain { chunks: 1, .. }),
        "{err:?}"
    );
    assert!(err.to_string().contains('a'), "{err}");
    assert!(f.blobs("b").is_empty(), "nothing moved");
    assert_eq!(replicas(&f, "a"), 2);
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn a_forced_removal_leaves_chunks_under_replicated_for_repair() {
    let mut f = Fixture::new(2);
    f.add_local("a");
    f.add_local("b");
    f.add_local("c");
    let data = content(2);
    f.drive.put("/f", &data[..]).unwrap();

    let report = f.drive.remove_storage_account("a", Removal::Force).unwrap();
    assert_eq!(
        report,
        RemovalReport {
            replicas_added: 0,
            under_replicated_files: 1,
            blobs_left: 0,
            owner_marker_left: false,
        }
    );
    assert!(f.blobs("a").is_empty(), "its blobs are deleted");
    assert!(!f.dir("a").join("ze").join(OWNER_MARKER).exists());
    assert_eq!(f.drive.repair().unwrap().replicas_added, 2);
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn an_unavailable_account_is_drained_from_other_replicas_then_forced_out() {
    let mut f = Fixture::new(2);
    f.add_local("a");
    f.add_local("b");
    let data = content(2);
    f.drive.put("/f", &data[..]).unwrap();
    f.add_local("c");
    let gone = f.tmp.path().join("a-unmounted");
    std::fs::rename(f.dir("a"), &gone).unwrap();

    // Every Chunk is copied from b onto c, but a's blobs cannot be deleted.
    let err = f
        .drive
        .remove_storage_account("a", Removal::Drain)
        .unwrap_err();
    assert!(
        matches!(&err, Error::StorageAccountHasGarbage { blobs: 2, .. }),
        "{err:?}"
    );
    assert_eq!(replicas(&f, "a"), 0);
    assert_eq!(replicas(&f, "c"), 2);
    assert_eq!(f.drive.under_replicated_files().unwrap(), 0);

    let report = f.drive.remove_storage_account("a", Removal::Force).unwrap();
    assert_eq!(
        report,
        RemovalReport {
            replicas_added: 0,
            under_replicated_files: 0,
            blobs_left: 2,
            owner_marker_left: true,
        }
    );
    std::fs::remove_dir_all(f.dir("b")).unwrap();
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn a_drain_that_fails_midway_keeps_its_progress_and_resumes() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/1", &b"first"[..]).unwrap();
    let first = f.blobs("a");
    f.drive.put("/2", &b"second"[..]).unwrap();
    let second = f
        .blobs("a")
        .into_iter()
        .find(|b| !first.contains(b))
        .unwrap();
    f.add_local("b");
    // The second file's only Replica cannot be read for now.
    let aside = f.tmp.path().join("aside");
    std::fs::rename(f.dir("a").join(&second), &aside).unwrap();

    let err = f
        .drive
        .remove_storage_account("a", Removal::Drain)
        .unwrap_err();
    let Error::DrainInterrupted {
        replicas_added: 1,
        source,
        ..
    } = &err
    else {
        panic!("{err:?}");
    };
    assert!(
        matches!(&**source, Error::ChunkUnavailable { path, index: 0, .. } if path == "/2"),
        "{source:?}"
    );
    assert_eq!((replicas(&f, "a"), replicas(&f, "b")), (1, 1), "/1 moved");

    std::fs::rename(&aside, f.dir("a").join(&second)).unwrap();
    let report = f.drive.remove_storage_account("a", Removal::Drain).unwrap();
    assert_eq!(report.replicas_added, 1);
    assert_eq!(f.get("/1").unwrap(), b"first");
    assert_eq!(f.get("/2").unwrap(), b"second");
}

#[test]
fn a_drain_is_refused_when_the_only_room_is_on_accounts_already_holding_the_chunk() {
    let mut f = Fixture::new(2);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/f", &b"data"[..]).unwrap();

    // b has unlimited Room, but already holds the other Replica.
    let err = f
        .drive
        .remove_storage_account("a", Removal::Drain)
        .unwrap_err();
    assert!(
        matches!(&err, Error::NoRoomToDrain { chunks: 1, .. }),
        "{err:?}"
    );
    assert_eq!(replicas(&f, "a"), 1);
}

#[test]
fn an_extra_replica_is_dropped_without_reading_it() {
    let mut f = Fixture::new(2);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/f", &b"data"[..]).unwrap();
    f.drive
        .set_replication_factor(ReplicationFactor::new(1).unwrap())
        .unwrap();
    // a's own copy is gone and b is unreachable, yet b's Replica still counts.
    std::fs::remove_dir_all(f.dir("a").join(&f.blobs("a")[0]).parent().unwrap()).unwrap();
    let gone = f.tmp.path().join("b-unmounted");
    std::fs::rename(f.dir("b"), &gone).unwrap();

    let report = f.drive.remove_storage_account("a", Removal::Drain).unwrap();
    assert_eq!(report.replicas_added, 0);
    assert_eq!(report.under_replicated_files, 0);
    std::fs::rename(&gone, f.dir("b")).unwrap();
    assert_eq!(f.get("/f").unwrap(), b"data");
}

#[test]
fn forcing_out_the_last_replica_of_a_file_is_refused() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/f", &b"data"[..]).unwrap();
    let holder = if replicas(&f, "a") == 1 { "a" } else { "b" };

    let err = f
        .drive
        .remove_storage_account(holder, Removal::Force)
        .unwrap_err();
    assert!(
        matches!(&err, Error::RemovalWouldLoseFiles { files: 1, .. }),
        "{err:?}"
    );
    assert_eq!(f.drive.storage_accounts().unwrap().len(), 2);
    assert_eq!(f.get("/f").unwrap(), b"data");
}

#[test]
fn an_account_whose_free_space_cannot_be_read_is_reported_not_counted_as_full() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/f", &b"data"[..]).unwrap();
    f.add_fake("b", FakeKind::Alpha);
    std::fs::write(free_space_file(&f.dir("b")), "not a number").unwrap();

    let err = f
        .drive
        .remove_storage_account("a", Removal::Drain)
        .unwrap_err();
    assert!(err.to_string().contains("bad free-space file"), "{err}");
    assert_eq!(replicas(&f, "a"), 1);
}

#[test]
fn a_draining_account_that_cannot_report_its_free_space_is_still_told_it_lacks_room() {
    let mut f = Fixture::new(1);
    f.add_fake("a", FakeKind::Alpha);
    f.drive.put("/f", &b"data"[..]).unwrap();
    std::fs::write(free_space_file(&f.dir("a")), "not a number").unwrap();

    let err = f
        .drive
        .remove_storage_account("a", Removal::Drain)
        .unwrap_err();
    assert!(
        matches!(&err, Error::NoRoomToDrain { chunks: 1, .. }),
        "{err:?}"
    );
}

#[test]
fn a_drain_brings_an_under_replicated_chunk_up_to_the_replication_factor() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/f", &b"data"[..]).unwrap();
    f.drive
        .set_replication_factor(ReplicationFactor::new(2).unwrap())
        .unwrap();
    f.add_local("b");
    f.add_local("c");

    let report = f.drive.remove_storage_account("a", Removal::Drain).unwrap();
    assert_eq!(report.replicas_added, 2);
    assert_eq!(report.under_replicated_files, 0);
}
