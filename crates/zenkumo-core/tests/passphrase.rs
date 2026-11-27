//! Changing the Passphrase: the Master Key is relocked, nothing else is
//! re-encrypted.

use common::Fixture;
use zenkumo_core::{Drive, Error};

mod common;

const OLD: &str = "correct horse";
const NEW: &str = "battery staple";

fn home(f: &Fixture) -> std::path::PathBuf {
    f.dir("home")
}

#[test]
fn only_the_new_passphrase_opens_the_drive_after_a_change() {
    let mut f = Fixture::new(1);

    f.drive.change_passphrase(NEW).unwrap();
    let home = home(&f);
    let Fixture { tmp: _tmp, drive } = f;
    drop(drive);

    assert!(matches!(
        Drive::open(&home, OLD),
        Err(Error::WrongPassphrase)
    ));
    Drive::open(&home, NEW).unwrap();
}

fn restore(f: &Fixture, home: &str, passphrase: &str) -> zenkumo_core::Result<Drive> {
    Drive::restore(
        &f.dir(home),
        &zenkumo_core::RestoreOptions {
            passphrase: passphrase.into(),
            login: zenkumo_core::Login::LocalDir { path: f.dir("a") },
        },
    )
    .map(|(drive, _)| drive)
}

#[test]
fn the_drive_restores_with_the_new_passphrase() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/file", &b"data"[..]).unwrap();

    f.drive.change_passphrase(NEW).unwrap();

    let drive = restore(&f, "restored", NEW).unwrap();
    let mut out = Vec::new();
    drive.get("/file", &mut out).unwrap();
    assert_eq!(out, b"data");
}

#[test]
fn no_kept_snapshot_opens_with_the_old_passphrase() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.put("/file", &b"data"[..]).unwrap();

    f.drive.change_passphrase(NEW).unwrap();

    assert!(
        matches!(restore(&f, "restored", OLD), Err(Error::WrongPassphrase)),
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

    f.drive.change_passphrase(NEW).unwrap();

    assert_eq!(before.len(), 2);
    assert_eq!(chunk_blobs(&f, "a"), before);
}

#[test]
fn an_empty_passphrase_is_refused_and_the_old_one_still_works() {
    let mut f = Fixture::new(1);

    let changed = f.drive.change_passphrase("");

    assert!(matches!(changed, Err(Error::EmptyPassphrase)));
    let home = home(&f);
    let Fixture { tmp: _tmp, drive } = f;
    drop(drive);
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
    f.drive.change_passphrase(NEW).unwrap();
    assert!(f.drive.snapshot_problem().is_some());
    std::fs::rename(away, f.dir("b")).unwrap();

    f.drive.snapshot().unwrap();

    let from_b = |home: &str, passphrase: &str| {
        Drive::restore(
            &f.dir(home),
            &zenkumo_core::RestoreOptions {
                passphrase: passphrase.into(),
                login: zenkumo_core::Login::LocalDir { path: f.dir("b") },
            },
        )
    };
    assert!(matches!(from_b("old", OLD), Err(Error::WrongPassphrase)));
    from_b("new", NEW).unwrap();
}
