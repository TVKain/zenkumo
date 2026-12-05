//! Changing the Passphrase: the Master Key is relocked, nothing else is
//! re-encrypted.

use common::Fixture;
use zenkumo_core::{Drive, Error, Weakness};

mod common;

const OLD: &str = "correct horse";
const NEW: &str = "battery staple";

/// Closes the drive, keeping its folder, and gives the path to open it
/// again from.
fn close(f: Fixture) -> (tempfile::TempDir, std::path::PathBuf) {
    let home = f.dir("home");
    let Fixture { tmp, drive } = f;
    drop(drive);
    (tmp, home)
}

#[test]
fn only_the_new_passphrase_opens_the_drive_after_a_change() {
    let mut f = Fixture::new(1);

    f.drive.change_passphrase(OLD, NEW).unwrap();
    let (_tmp, home) = close(f);

    assert!(matches!(
        Drive::open(&home, OLD),
        Err(Error::WrongPassphrase)
    ));
    Drive::open(&home, NEW).unwrap();
}

/// Restores into `home` from the snapshot on account `from`.
fn restore(f: &Fixture, home: &str, from: &str, passphrase: &str) -> zenkumo_core::Result<Drive> {
    Drive::restore(
        &f.dir(home),
        &zenkumo_core::RestoreOptions {
            passphrase: passphrase.into(),
            login: zenkumo_core::Login::LocalDir { path: f.dir(from) },
        },
    )
    .map(|(drive, _)| drive)
}

#[test]
fn the_drive_restores_with_the_new_passphrase() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/file", &b"data"[..]).unwrap();

    f.drive.change_passphrase(OLD, NEW).unwrap();

    let drive = restore(&f, "restored", "a", NEW).unwrap();
    let mut out = Vec::new();
    drive.get("/file", &mut out).unwrap();
    assert_eq!(out, b"data");
}

#[test]
fn no_kept_snapshot_opens_with_the_old_passphrase() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/file", &b"data"[..]).unwrap();

    f.drive.change_passphrase(OLD, NEW).unwrap();

    assert!(
        matches!(
            restore(&f, "restored", "a", OLD),
            Err(Error::WrongPassphrase)
        ),
        "an older snapshot still opens with the old Passphrase"
    );
}

fn chunk_blobs(
    f: &Fixture,
    account: &str,
) -> Vec<(std::path::PathBuf, Vec<u8>, std::time::SystemTime)> {
    f.blobs(account)
        .into_iter()
        .map(|path| {
            let path = f.dir(account).join(path);
            let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
            (path.clone(), std::fs::read(&path).unwrap(), modified)
        })
        .collect()
}

#[test]
fn changing_the_passphrase_reuploads_no_chunk() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/big", &common::content(2)[..]).unwrap();
    let before = chunk_blobs(&f, "a");

    f.drive.change_passphrase(OLD, NEW).unwrap();

    assert_eq!(before.len(), 2);
    assert_eq!(chunk_blobs(&f, "a"), before);
}

#[test]
fn a_wrong_current_passphrase_is_refused_and_changes_nothing() {
    let mut f = Fixture::new(1);

    let changed = f.drive.change_passphrase("guessed", NEW);

    assert!(matches!(changed, Err(Error::WrongPassphrase)));
    let (_tmp, home) = close(f);
    Drive::open(&home, OLD).unwrap();
}

#[test]
fn an_empty_passphrase_is_refused_and_the_old_one_still_works() {
    let mut f = Fixture::new(1);

    let changed = f.drive.change_passphrase(OLD, "");

    assert!(matches!(
        changed,
        Err(Error::WeakPassphrase(Weakness::TooShort { chars: 0 }))
    ));
    let (_tmp, home) = close(f);
    Drive::open(&home, OLD).unwrap();
}

#[test]
fn an_account_unreachable_during_the_change_is_relocked_once_reachable() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/file", &b"data"[..]).unwrap();
    let away = f.dir("b-away");
    std::fs::rename(f.dir("b"), &away).unwrap();
    f.drive.change_passphrase(OLD, NEW).unwrap();
    assert!(f.drive.snapshot_problem().is_some());
    std::fs::rename(away, f.dir("b")).unwrap();

    f.drive.snapshot().unwrap();

    assert!(matches!(
        restore(&f, "old", "b", OLD),
        Err(Error::WrongPassphrase)
    ));
    restore(&f, "new", "b", NEW).unwrap();
}

#[test]
fn the_old_passphrase_cannot_restore_through_an_account_that_missed_the_change() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.add_local("b");
    f.drive.put("/file", &b"data"[..]).unwrap();
    let away = f.dir("b-away");
    std::fs::rename(f.dir("b"), &away).unwrap();
    f.drive.change_passphrase(OLD, NEW).unwrap();
    std::fs::rename(away, f.dir("b")).unwrap();

    let restored = restore(&f, "restored", "b", OLD);

    assert!(
        matches!(restored, Err(Error::PassphraseChanged)),
        "the stale snapshot led to the newer one without its Passphrase"
    );
}

#[test]
fn a_weak_new_passphrase_is_refused_and_the_old_one_still_opens() {
    let mut f = Fixture::new(1);

    assert!(matches!(
        f.drive.change_passphrase(OLD, "short"),
        Err(Error::WeakPassphrase(Weakness::TooShort { chars: 5 }))
    ));
    assert!(matches!(
        f.drive.change_passphrase(OLD, "aaaaaaaaaaaa"),
        Err(Error::WeakPassphrase(Weakness::Repeated))
    ));
    let (_tmp, home) = close(f);
    Drive::open(&home, OLD).unwrap();
}
