//! Account health, Scrub and Repair: Lost Storage Accounts, finding
//! missing or corrupt Replicas, and making new ones until every Chunk meets
//! the Replication Factor.

use common::{Fixture, content};
use zenkumo_core::{Error, FakeKind, Removal, ReplicationFactor, ScrubReport, StorageAccountState};

mod common;

#[test]
fn repair_restores_the_replication_factor_after_an_account_is_lost() {
    let mut f = Fixture::new(2);
    f.add_local("a");
    f.add_local("b");
    f.add_local("c");
    let data = content(2);
    f.drive.put("/f", &data[..]).unwrap();
    let on_a = f.blobs("a").len();
    assert_eq!(on_a, 2, "first two accounts take the Replicas");

    f.drive.mark_storage_account_lost("a").unwrap();
    assert_eq!(f.state("a"), StorageAccountState::Lost);
    assert_eq!(f.drive.under_replicated_files().unwrap(), 1);

    let report = f.drive.repair().unwrap();
    assert_eq!(report.replicas_added, 2);
    assert_eq!(report.under_replicated_files, 0);
    assert_eq!(f.blobs("b").len(), 2);
    assert_eq!(f.blobs("c").len(), 2);
    assert_eq!(f.drive.under_replicated_files().unwrap(), 0);

    // The data on b and c is enough, without a.
    std::fs::remove_dir_all(f.dir("a")).unwrap();
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn scrub_drops_a_deleted_and_a_corrupted_replica_and_repair_replaces_them() {
    let mut f = Fixture::new(2);
    f.add_local("a");
    f.add_local("b");
    let data = content(2);
    f.drive.put("/f", &data[..]).unwrap();
    let blobs = f.blobs("a");
    // Someone deletes one blob on a and damages the other Chunk's blob on b.
    std::fs::remove_file(f.dir("a").join(&blobs[0])).unwrap();
    let damaged = f.dir("b").join(&blobs[1]);
    let mut bytes = std::fs::read(&damaged).unwrap();
    bytes[100] ^= 0xff;
    std::fs::write(&damaged, bytes).unwrap();

    let report = f.drive.scrub().unwrap();
    assert_eq!(
        report,
        ScrubReport {
            checked: 4,
            missing: 1,
            corrupt: 1,
            skipped: 0,
            under_replicated_files: 1,
        }
    );
    assert_eq!(f.blobs("b"), vec![blobs[0].clone()], "corrupt blob deleted");

    let report = f.drive.repair().unwrap();
    assert_eq!(report.replicas_added, 2);
    assert_eq!(f.blobs("a"), blobs);
    assert_eq!(f.blobs("b"), blobs);
    assert_eq!(f.drive.scrub().unwrap().corrupt, 0);
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn an_unavailable_account_is_skipped_by_scrub_and_never_becomes_lost() {
    let mut f = Fixture::new(2);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/f", &content(1)[..]).unwrap();
    let away = f.dir("a-away");
    std::fs::rename(f.dir("a"), &away).unwrap();

    let report = f.drive.scrub().unwrap();
    assert_eq!((report.checked, report.skipped), (1, 1));
    assert_eq!(report.missing + report.corrupt, 0);
    assert_eq!(report.under_replicated_files, 0, "its Replica still counts");
    assert_eq!(f.drive.repair().unwrap().replicas_added, 0);
    assert_eq!(f.state("a"), StorageAccountState::Unavailable);
    assert!(f.drive.put("/g", &content(1)[..]).is_err());
    assert!(!f.dir("a").exists(), "a Put must not recreate it empty");

    // It comes back with its Replica intact.
    std::fs::rename(&away, f.dir("a")).unwrap();
    assert_eq!(f.state("a"), StorageAccountState::Available);
    assert_eq!(f.drive.scrub().unwrap().checked, 2);
}

#[test]
fn an_account_unreachable_when_the_drive_opened_is_used_again_once_reconnected() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    let away = f.dir("a-away");
    std::fs::rename(f.dir("a"), &away).unwrap();
    f.reopen();
    assert_eq!(f.state("a"), StorageAccountState::Unavailable);

    std::fs::rename(&away, f.dir("a")).unwrap();
    // Opening never retried it on its own.
    assert_eq!(f.state("a"), StorageAccountState::Unavailable);
    assert_eq!(f.drive.reconnect_unavailable(), 1);
    assert_eq!(f.state("a"), StorageAccountState::Available);
    f.drive.put("/f", &content(1)[..]).unwrap();
    assert_eq!(f.drive.reconnect_unavailable(), 0, "nothing left to retry");
}

#[test]
fn the_last_scrub_is_remembered_with_its_report() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/f", &content(1)[..]).unwrap();
    assert!(f.drive.last_scrub().unwrap().is_none());

    let before = std::time::SystemTime::now();
    let report = f.drive.scrub().unwrap();
    f.reopen();

    let last = f.drive.last_scrub().unwrap().unwrap();
    assert_eq!(last.report, report);
    assert!(last.at >= before - std::time::Duration::from_secs(1));
    assert!(last.at <= std::time::SystemTime::now());
}

#[test]
fn lowering_the_replication_factor_then_repairing_removes_extra_replicas() {
    let mut f = Fixture::new(3);
    f.add_local("a");
    f.add_local("b");
    f.add_fake("x", FakeKind::Alpha);
    let data = content(2);
    f.drive.put("/f", &data[..]).unwrap();

    f.drive
        .set_replication_factor(ReplicationFactor::new(2).unwrap())
        .unwrap();
    let report = f.drive.repair().unwrap();
    assert_eq!(report.replicas_removed, 2);
    assert_eq!(report.replicas_added, 0);
    // What stays is spread over both Providers.
    assert_eq!(f.blobs("x").len(), 2);
    assert_eq!(f.blobs("a").len() + f.blobs("b").len(), 2);
    let used: u64 = f
        .drive
        .storage_accounts()
        .unwrap()
        .iter()
        .map(|a| a.replicas)
        .sum();
    assert_eq!(used, 4);
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn a_chunk_whose_only_replica_was_lost_cannot_be_read_or_repaired() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/f", &content(1)[..]).unwrap();
    f.drive.mark_storage_account_lost("a").unwrap();
    f.add_local("b");

    let report = f.drive.repair().unwrap();
    assert_eq!(report.replicas_added, 0);
    assert_eq!(report.under_replicated_files, 1);
    let err = f.get("/f").unwrap_err();
    assert!(
        matches!(err, Error::ChunkHasNoReplicas { index: 0, .. }),
        "{err:?}"
    );

    // Once Lost it holds nothing, so it can be removed; its folder is left
    // alone.
    f.drive.remove_storage_account("a", Removal::Drain).unwrap();
    assert_eq!(f.blobs("a").len(), 1);
    assert!(f.dir("a").join("ze").join(common::OWNER_MARKER).exists());
}

#[test]
fn repair_adds_what_replicas_it_can_even_when_the_factor_stays_out_of_reach() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    let data = content(2);
    f.drive.put("/f", &data[..]).unwrap();
    f.drive
        .set_replication_factor(ReplicationFactor::new(3).unwrap())
        .unwrap();
    f.add_local("b");

    let report = f.drive.repair().unwrap();
    assert_eq!(report.replicas_added, 2);
    assert_eq!(report.under_replicated_files, 1);
    assert_eq!(f.blobs("b").len(), 2);
    assert_eq!(replicas(&f, "b"), 2);
    std::fs::remove_dir_all(f.dir("a")).unwrap();
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn removing_extra_replicas_keeps_the_ones_on_reachable_accounts() {
    let mut f = Fixture::new(3);
    f.add_local("a");
    f.add_local("b");
    f.add_fake("x", FakeKind::Alpha);
    let data = content(1);
    f.drive.put("/f", &data[..]).unwrap();
    std::fs::rename(f.dir("x"), f.tmp.path().join("x-away")).unwrap();

    f.drive
        .set_replication_factor(ReplicationFactor::new(2).unwrap())
        .unwrap();
    let report = f.drive.repair().unwrap();
    assert_eq!(report.replicas_removed, 1);
    assert_eq!(replicas(&f, "x"), 0);
    assert_eq!(replicas(&f, "a") + replicas(&f, "b"), 2);

    // Its blob is deleted once it is back.
    std::fs::rename(f.tmp.path().join("x-away"), f.dir("x")).unwrap();
    f.drive.repair().unwrap();
    assert_eq!(f.blobs("x"), Vec::<std::path::PathBuf>::new());
}

fn replicas(f: &Fixture, name: &str) -> u64 {
    let accounts = f.drive.storage_accounts().unwrap();
    accounts.iter().find(|a| a.name == name).unwrap().replicas
}

#[test]
fn a_corrupt_replica_on_a_taken_over_account_is_dropped_but_its_blob_left_alone() {
    let mut f = Fixture::new(2);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/f", &content(1)[..]).unwrap();
    let blob = f.dir("b").join(&f.blobs("b")[0]);
    let mut bytes = std::fs::read(&blob).unwrap();
    bytes[100] ^= 0xff;
    std::fs::write(&blob, bytes).unwrap();
    std::fs::write(
        f.dir("b").join("ze").join(common::OWNER_MARKER),
        "another instance",
    )
    .unwrap();

    let report = f.drive.scrub().unwrap();
    assert_eq!(report.corrupt, 1);
    assert_eq!(replicas(&f, "b"), 0);
    assert_eq!(f.blobs("b").len(), 1, "not ours to delete");

    // Removing it forgets the blob without touching it.
    f.drive.remove_storage_account("b", Removal::Drain).unwrap();
    assert_eq!(f.blobs("b").len(), 1);
}
