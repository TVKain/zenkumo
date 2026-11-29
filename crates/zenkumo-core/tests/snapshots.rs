//! Catalog Snapshots on the Storage Accounts, and restoring the Virtual
//! Drive from them after the local Catalog is lost.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use common::{Fixture, content};
use zenkumo_core::{Drive, Error, Login, RestoreOptions, StorageAccountState};

mod common;

const PASSPHRASE: &str = "correct horse";

fn restore_with_report(
    f: &Fixture,
    home: &str,
    from: &str,
    passphrase: &str,
) -> zenkumo_core::Result<(Drive, zenkumo_core::RestoreReport)> {
    Drive::restore(
        &f.dir(home),
        &RestoreOptions {
            passphrase: passphrase.into(),
            login: Login::LocalDir { path: f.dir(from) },
        },
    )
}

fn restore(f: &Fixture, home: &str, from: &str, passphrase: &str) -> zenkumo_core::Result<Drive> {
    restore_with_report(f, home, from, passphrase).map(|(drive, _)| drive)
}

/// The Catalog Snapshot files on an account and their contents.
fn snapshot_files(dir: &Path) -> HashMap<PathBuf, Vec<u8>> {
    fs::read_dir(dir.join("ze"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| common::file_name_starts_with(p, "zenkumo-snapshot"))
        .map(|p| {
            let bytes = fs::read(&p).unwrap();
            (p, bytes)
        })
        .collect()
}

/// Runs `change`, then flips a byte in every snapshot file it wrote, so the
/// snapshot it made is corrupt.
fn corrupting_its_snapshot(f: &mut Fixture, account: &str, change: impl FnOnce(&mut Drive)) {
    let before = snapshot_files(&f.dir(account));
    change(&mut f.drive);
    for (path, mut bytes) in snapshot_files(&f.dir(account)) {
        if before.get(&path) != Some(&bytes) {
            let last = bytes.len() - 1;
            bytes[last] ^= 1;
            fs::write(path, bytes).unwrap();
        }
    }
}

fn names(drive: &Drive) -> Vec<String> {
    drive
        .list("/")
        .unwrap()
        .into_iter()
        .map(|e| match e {
            zenkumo_core::Entry::File { name, .. } | zenkumo_core::Entry::Folder { name } => name,
        })
        .collect()
}

fn get(drive: &Drive, path: &str) -> Vec<u8> {
    let mut out = Vec::new();
    drive.get(path, &mut out).unwrap();
    out
}

#[test]
fn a_drive_restored_from_a_folder_that_has_moved_reads_from_where_it_is_now() {
    let mut f = Fixture::new(1);
    f.add_local("disk");
    f.drive.put("/file", &b"data"[..]).unwrap();
    // As when the disk is mounted somewhere else on a new machine.
    fs::rename(f.dir("disk"), f.dir("moved")).unwrap();

    let drive = restore(&f, "restored", "moved", PASSPHRASE).unwrap();

    assert_eq!(get(&drive, "/file"), b"data");
    drop(drive);
    let reopened = Drive::open(&f.dir("restored"), PASSPHRASE).unwrap();
    assert_eq!(get(&reopened, "/file"), b"data");
}

#[test]
fn the_drive_is_restored_from_any_one_storage_account() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    let big = content(2);
    f.drive.put("/big", &big[..]).unwrap();
    f.drive.put("/docs/small", &b"small"[..]).unwrap();

    // Each restore makes a fresh home from one account alone; the original
    // stays open, to see it taken over (Windows would not delete it open).
    for from in ["a", "b"] {
        let home = format!("home-from-{from}");
        let drive = restore(&f, &home, from, PASSPHRASE).unwrap();
        assert_eq!(get(&drive, "/big"), big);
        assert_eq!(get(&drive, "/docs/small"), b"small");
        let names: Vec<String> = drive
            .storage_accounts()
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["a", "b"]);
    }
    // The last restore took both accounts over, from the first restore as
    // well as from the original; neither can write any more.
    let first_restore = Drive::open(&f.dir("home-from-a"), PASSPHRASE).unwrap();
    for drive in [&f.drive, &first_restore] {
        assert_eq!(states(drive), [StorageAccountState::TakenOver; 2]);
    }
}

fn states(drive: &Drive) -> Vec<StorageAccountState> {
    drive
        .storage_accounts()
        .unwrap()
        .into_iter()
        .map(|a| a.state)
        .collect()
}

#[test]
fn every_kind_of_change_reaches_the_snapshot() {
    type Change = fn(&mut Drive);
    type Check = fn(&Drive);
    let cases: [(&str, Change, Check); 6] = [
        (
            "move",
            |d| d.mv("/file", "/moved").unwrap(),
            |d| {
                assert_eq!(get(d, "/moved"), b"data");
            },
        ),
        (
            "delete",
            |d| d.rm("/file").unwrap(),
            |d| {
                assert_eq!(names(d), Vec::<String>::new());
            },
        ),
        (
            "replication factor",
            |d| {
                d.set_replication_factor(zenkumo_core::ReplicationFactor::new(2).unwrap())
                    .unwrap();
            },
            |d| assert_eq!(d.replication_factor().unwrap().get(), 2),
        ),
        (
            "account edit",
            |d| {
                d.edit_storage_account(
                    "b",
                    zenkumo_core::StorageAccountEdit::default().rename("c"),
                )
                .unwrap();
            },
            |d| assert_eq!(d.storage_accounts().unwrap()[1].name, "c"),
        ),
        (
            "account lost",
            |d| d.mark_storage_account_lost("b").unwrap(),
            |d| {
                assert_eq!(
                    d.storage_accounts().unwrap()[1].state,
                    StorageAccountState::Lost
                );
            },
        ),
        (
            "account removed",
            |d| {
                d.remove_storage_account("b", zenkumo_core::Removal::Drain)
                    .unwrap();
            },
            |d| assert_eq!(d.storage_accounts().unwrap().len(), 1),
        ),
    ];
    for (what, change, check) in cases {
        let mut f = Fixture::new(1);
        f.add_local("a");
        f.add_local("b");
        f.drive.put("/file", &b"data"[..]).unwrap();
        change(&mut f.drive);
        let restored = restore(&f, "restored", "a", PASSPHRASE).unwrap();
        println!("{what}");
        check(&restored);
    }
}

#[test]
fn a_removed_account_keeps_no_snapshots() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/file", &b"data"[..]).unwrap();

    f.drive
        .remove_storage_account("b", zenkumo_core::Removal::Drain)
        .unwrap();

    assert!(snapshot_files(&f.dir("b")).is_empty());
}

#[test]
fn an_account_taken_over_from_another_instance_restores_only_this_drive() {
    let mut previous = Fixture::new(1);
    previous.add_local("shared");
    for i in 0..5 {
        previous
            .drive
            .put(&format!("/theirs-{i}"), &b"x"[..])
            .unwrap();
    }
    let mut f = Fixture::new(1);
    f.drive
        .add_storage_account(
            zenkumo_core::NewStorageAccount::new(
                "a",
                Login::LocalDir {
                    path: previous.dir("shared"),
                },
            ),
            zenkumo_core::Takeover::Allow,
        )
        .unwrap();
    f.drive.put("/mine", &b"y"[..]).unwrap();

    let restored = restore(&previous, "restored", "shared", PASSPHRASE).unwrap();

    assert_eq!(names(&restored), ["mine"]);
}

#[test]
fn an_account_another_instance_took_meanwhile_is_not_taken_back() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/file", &b"data"[..]).unwrap();
    fs::rename(f.dir("b"), f.dir("b-away")).unwrap();
    drop(restore(&f, "restored", "a", PASSPHRASE).unwrap());
    fs::rename(f.dir("b-away"), f.dir("b")).unwrap();
    let mut other = Fixture::new(1);
    other
        .drive
        .add_storage_account(
            zenkumo_core::NewStorageAccount::new("b", Login::LocalDir { path: f.dir("b") }),
            zenkumo_core::Takeover::Allow,
        )
        .unwrap();

    let drive = Drive::open(&f.dir("restored"), PASSPHRASE).unwrap();

    assert_eq!(
        states(&drive),
        [
            StorageAccountState::Available,
            StorageAccountState::TakenOver
        ]
    );
}

#[test]
fn restore_skips_a_corrupt_snapshot_for_the_newest_readable_one() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/one", &b"1"[..]).unwrap();
    corrupting_its_snapshot(&mut f, "a", |d| d.put("/two", &b"2"[..]).unwrap());

    let (drive, report) = restore_with_report(&f, "restored", "a", PASSPHRASE).unwrap();

    assert_eq!(names(&drive), ["one"]);
    assert_eq!(get(&drive, "/one"), b"1");
    assert_eq!(report.snapshots_skipped, 1);
}

/// Ten files, then one file deleted per corrupt snapshot.
fn with_corrupt_snapshots(corrupt: usize) -> Fixture {
    let mut f = Fixture::new(1);
    f.add_local("a");
    for i in 0..10 {
        f.drive.put(&format!("/{i}"), &b"x"[..]).unwrap();
    }
    for i in 0..corrupt {
        corrupting_its_snapshot(&mut f, "a", |d| d.rm(&format!("/{i}")).unwrap());
    }
    f
}

#[test]
fn the_last_three_snapshots_are_kept() {
    let f = with_corrupt_snapshots(2);

    let (drive, report) = restore_with_report(&f, "restored", "a", PASSPHRASE).unwrap();

    assert_eq!(names(&drive).len(), 10, "restored from before both deletes");
    assert_eq!(report.snapshots_skipped, 2);
}

#[test]
fn restore_fails_clearly_when_every_kept_snapshot_is_corrupt() {
    let f = with_corrupt_snapshots(3);

    assert!(matches!(
        restore(&f, "restored", "a", PASSPHRASE),
        Err(Error::NoCatalogSnapshot)
    ));
    assert!(!f.dir("restored").join("catalog.db").exists());
}

#[test]
fn snapshots_are_unreadable_without_the_passphrase() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/tax-return-2026.pdf", &b"x"[..]).unwrap();

    for bytes in snapshot_files(&f.dir("a")).values() {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("tax-return"), "a file name leaked");
        assert!(
            !text.contains(&*f.dir("a").to_string_lossy()),
            "a login leaked"
        );
    }
    assert!(matches!(
        restore(&f, "restored", "a", "wrong horse"),
        Err(Error::WrongPassphrase)
    ));
    assert!(!f.dir("restored").join("catalog.db").exists());
}

#[test]
fn a_change_stands_when_its_snapshot_cannot_be_stored_everywhere() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    fs::rename(f.dir("b"), f.dir("b-away")).unwrap();

    f.drive.put("/file", &b"data"[..]).unwrap();

    assert!(
        matches!(f.drive.snapshot_problem(), Some(Error::SnapshotNotStored { accounts }) if accounts == &["b"]),
        "{:?}",
        f.drive.snapshot_problem()
    );
    assert_eq!(get(&f.drive, "/file"), b"data");
    fs::rename(f.dir("b-away"), f.dir("b")).unwrap();
    f.drive.snapshot().unwrap();
    let restored = restore(&f, "restored", "b", PASSPHRASE).unwrap();
    assert_eq!(get(&restored, "/file"), b"data");
}

#[test]
fn an_account_unreachable_during_restore_is_taken_over_once_reachable() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/file", &b"data"[..]).unwrap();
    fs::rename(f.dir("b"), f.dir("b-away")).unwrap();

    let (drive, report) = restore_with_report(&f, "restored", "a", PASSPHRASE).unwrap();
    assert_eq!(report.not_taken_over, ["b"]);
    drop(drive);
    fs::rename(f.dir("b-away"), f.dir("b")).unwrap();

    let drive = Drive::open(&f.dir("restored"), PASSPHRASE).unwrap();
    let states: Vec<_> = drive
        .storage_accounts()
        .unwrap()
        .into_iter()
        .map(|a| a.state)
        .collect();
    assert_eq!(
        states,
        [
            StorageAccountState::Available,
            StorageAccountState::Available
        ]
    );
    let old: Vec<_> = f
        .drive
        .storage_accounts()
        .unwrap()
        .into_iter()
        .map(|a| a.state)
        .collect();
    assert_eq!(
        old,
        [
            StorageAccountState::TakenOver,
            StorageAccountState::TakenOver
        ]
    );
}

#[test]
fn a_snapshot_missing_a_part_is_skipped() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/one", &b"1"[..]).unwrap();
    let before = snapshot_files(&f.dir("a"));
    f.drive.put("/two", &b"2"[..]).unwrap();
    for (path, bytes) in snapshot_files(&f.dir("a")) {
        let is_part = path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .matches('-')
            .count()
            == 3;
        if is_part && before.get(&path) != Some(&bytes) {
            fs::remove_file(path).unwrap();
        }
    }

    let (drive, report) = restore_with_report(&f, "restored", "a", PASSPHRASE).unwrap();

    assert_eq!(names(&drive), ["one"]);
    assert_eq!(report.snapshots_skipped, 1);
}

#[test]
fn lost_and_taken_over_accounts_need_no_snapshot() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("lost");
    f.add_local("taken");
    f.drive.mark_storage_account_lost("lost").unwrap();
    let mut other = Fixture::new(1);
    other
        .drive
        .add_storage_account(
            zenkumo_core::NewStorageAccount::new(
                "taken",
                Login::LocalDir {
                    path: f.dir("taken"),
                },
            ),
            zenkumo_core::Takeover::Allow,
        )
        .unwrap();

    f.drive.put("/file", &b"data"[..]).unwrap();

    assert!(
        f.drive.snapshot_problem().is_none(),
        "{:?}",
        f.drive.snapshot_problem()
    );
}

#[test]
fn restore_reports_only_reachable_accounts_it_could_not_yet_take_over() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("lost");
    f.add_local("taken");
    f.drive.put("/file", &b"data"[..]).unwrap();
    f.drive.mark_storage_account_lost("lost").unwrap();
    let mut other = Fixture::new(1);
    other
        .drive
        .add_storage_account(
            zenkumo_core::NewStorageAccount::new(
                "taken",
                Login::LocalDir {
                    path: f.dir("taken"),
                },
            ),
            zenkumo_core::Takeover::Allow,
        )
        .unwrap();

    let marker = f.dir("lost").join("ze").join(common::OWNER_MARKER);
    let lost_marker = fs::read(&marker).unwrap();

    let (drive, report) = restore_with_report(&f, "restored", "a", PASSPHRASE).unwrap();

    assert_eq!(
        fs::read(&marker).unwrap(),
        lost_marker,
        "a Lost account was written to"
    );
    assert!(
        report.not_taken_over.is_empty(),
        "{:?}",
        report.not_taken_over
    );
    assert_eq!(
        states(&drive),
        [
            StorageAccountState::Available,
            StorageAccountState::Lost,
            StorageAccountState::TakenOver
        ]
    );
}

#[test]
fn an_account_declared_lost_after_a_restore_is_never_written_to() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/file", &b"data"[..]).unwrap();
    fs::rename(f.dir("b"), f.dir("b-away")).unwrap();
    let (mut drive, _) = restore_with_report(&f, "restored", "a", PASSPHRASE).unwrap();
    drive.mark_storage_account_lost("b").unwrap();
    drop(drive);
    fs::rename(f.dir("b-away"), f.dir("b")).unwrap();

    drop(Drive::open(&f.dir("restored"), PASSPHRASE).unwrap());

    assert_eq!(
        states(&f.drive),
        [
            StorageAccountState::TakenOver,
            StorageAccountState::Available
        ],
        "the old Instance still owns b"
    );
}

#[test]
fn a_scrub_reaches_the_snapshot() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/file", &b"data"[..]).unwrap();
    for blob in f.blobs("a") {
        fs::remove_file(f.dir("a").join(blob)).unwrap();
    }
    f.drive.scrub().unwrap();

    let restored = restore(&f, "restored", "a", PASSPHRASE).unwrap();

    assert_eq!(restored.under_replicated_files().unwrap(), 1);
}

/// Runs `change` while `account` is unreachable.
fn without(f: &mut Fixture, account: &str, change: impl FnOnce(&mut Drive)) {
    let away = f.dir(&format!("{account}-away"));
    fs::rename(f.dir(account), &away).unwrap();
    change(&mut f.drive);
    fs::rename(away, f.dir(account)).unwrap();
}

#[test]
fn restoring_from_an_account_that_missed_changes_finds_them_on_another() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/one", &b"1"[..]).unwrap();
    without(&mut f, "a", |d| d.put("/two", &b"2"[..]).unwrap());

    let drive = restore(&f, "restored", "a", PASSPHRASE).unwrap();

    assert_eq!(names(&drive), ["one", "two"]);
    assert_eq!(get(&drive, "/two"), b"2");
}

#[test]
fn an_account_taken_over_late_keeps_no_snapshots_of_the_old_instance() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/one", &b"1"[..]).unwrap();
    without(&mut f, "a", |d| {
        for name in ["/two", "/three", "/four", "/five"] {
            d.put(name, &b"old"[..]).unwrap();
        }
    });
    let away = f.dir("b-away");
    fs::rename(f.dir("b"), &away).unwrap();
    let mut restored = restore(&f, "restored", "a", PASSPHRASE).unwrap();
    restored.put("/six", &b"6"[..]).unwrap();
    drop(restored);
    fs::rename(away, f.dir("b")).unwrap();
    drop(Drive::open(&f.dir("restored"), PASSPHRASE).unwrap());

    for from in ["a", "b"] {
        let drive = restore(&f, &format!("again-from-{from}"), from, PASSPHRASE).unwrap();
        assert_eq!(names(&drive), ["one", "six"], "restored from {from}");
    }
}

#[test]
fn a_snapshot_whose_locked_master_key_is_corrupt_is_skipped() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/one", &b"1"[..]).unwrap();
    let before = snapshot_files(&f.dir("a"));
    f.drive.put("/two", &b"2"[..]).unwrap();
    for (path, bytes) in snapshot_files(&f.dir("a")) {
        let header = String::from_utf8_lossy(&bytes).into_owned();
        if before.get(&path) != Some(&bytes) && header.contains("\"memory_kib\":") {
            let start = header.find("\"memory_kib\":").unwrap() + "\"memory_kib\":".len();
            let end = start + header[start..].find(',').unwrap();
            let corrupt = format!("{}{}{}", &header[..start], u32::MAX, &header[end..]);
            fs::write(path, corrupt).unwrap();
        }
    }

    let (drive, report) = restore_with_report(&f, "restored", "a", PASSPHRASE).unwrap();

    assert_eq!(names(&drive), ["one"]);
    assert_eq!(report.snapshots_skipped, 1);
}

#[test]
fn an_account_taken_over_late_gets_the_restored_drives_snapshot() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/one", &b"1"[..]).unwrap();
    let away = f.dir("b-away");
    fs::rename(f.dir("b"), &away).unwrap();
    drop(restore(&f, "restored", "a", PASSPHRASE).unwrap());
    fs::rename(away, f.dir("b")).unwrap();

    drop(Drive::open(&f.dir("restored"), PASSPHRASE).unwrap());

    let drive = restore(&f, "again", "b", PASSPHRASE).unwrap();
    assert_eq!(names(&drive), ["one"]);
}

#[test]
fn a_snapshot_that_will_not_download_is_skipped() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/one", &b"1"[..]).unwrap();
    let before = snapshot_files(&f.dir("a"));
    f.drive.put("/two", &b"2"[..]).unwrap();
    for (path, bytes) in snapshot_files(&f.dir("a")) {
        let is_header = path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .matches('-')
            .count()
            == 2;
        if is_header && before.get(&path) != Some(&bytes) {
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
        }
    }

    let (drive, report) = restore_with_report(&f, "restored", "a", PASSPHRASE).unwrap();

    assert_eq!(names(&drive), ["one"]);
    assert_eq!(report.snapshots_skipped, 1);
}

#[test]
fn an_account_whose_snapshots_will_not_download_reports_why() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/one", &b"1"[..]).unwrap();
    for path in snapshot_files(&f.dir("a")).into_keys() {
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
    }

    let restored = restore(&f, "restored", "a", PASSPHRASE);

    assert!(
        matches!(restored, Err(Error::Provider(_))),
        "{:?}",
        restored.err()
    );
}

#[test]
fn a_put_under_way_when_the_snapshot_was_taken_is_not_restored() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/kept", &b"kept"[..]).unwrap();
    let mut put = f.drive.begin_put("/unfinished").unwrap();
    put = f.drive.put_chunk(put, &content(1)).unwrap();
    // A change mid-Put takes a Catalog Snapshot with the Put in it.
    f.drive.mkdir("/made-mid-put").unwrap();

    let drive = restore(&f, "restored", "a", PASSPHRASE).unwrap();
    assert_eq!(names(&drive), ["kept", "made-mid-put"]);
    let accounts = drive.storage_accounts().unwrap();
    assert_eq!(accounts[0].replicas, 1, "only /kept's Chunk counts");
    drop(put);
}
