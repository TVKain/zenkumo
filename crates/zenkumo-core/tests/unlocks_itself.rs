//! A new Instance's first sign-in creates the drive, and its Owner may
//! have it unlock itself at every start (ADR 0014).

use common::Fixture;
use zenkumo_core::{
    Drive, Error, InitOptions, KdfCost, LockedDrive, ReplicationFactor, Role, Weakness,
};

mod common;

const PASSPHRASE: &str = "correct horse";
const NEW: &str = "a passphrase for the drive";
const PASSWORD: &str = "correct horse battery";

fn options(passphrase: &str) -> InitOptions {
    InitOptions {
        passphrase: passphrase.into(),
        kdf: KdfCost::Testing,
        replication_factor: ReplicationFactor::DEFAULT,
    }
}

#[test]
fn the_first_sign_in_creates_the_drive_with_its_owner_signed_in() {
    let tmp = tempfile::TempDir::new().unwrap();
    let home = tmp.path().join("home");

    let (drive, secret) =
        Drive::create_with_owner(&home, &options(NEW), "Khanh", PASSWORD, "laptop").unwrap();

    let me = drive.signed_in(&secret).unwrap().unwrap();
    assert_eq!((me.user.as_str(), me.role), ("Khanh", Role::Owner));
    assert!(!drive.unlocks_itself(), "off unless chosen");
    drop(drive);
    Drive::open(&home, NEW).unwrap();
}

#[test]
fn a_refused_first_sign_in_leaves_no_drive_behind() {
    let tmp = tempfile::TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let create = |passphrase, user, password| {
        Drive::create_with_owner(&home, &options(passphrase), user, password, "laptop").map(|_| ())
    };

    assert!(matches!(
        create("short", "Khanh", PASSWORD),
        Err(Error::WeakPassphrase(Weakness::TooShort { chars: 5 }))
    ));
    assert!(matches!(
        create(NEW, "Khanh", "passwordpassword"),
        Err(Error::WeakPassword(Weakness::Repeated))
    ));
    assert!(matches!(
        create(NEW, " ", PASSWORD),
        Err(Error::InvalidName(_))
    ));
    assert!(matches!(
        LockedDrive::open(&home),
        Err(Error::NotInitialised(_))
    ));
}

#[test]
fn a_drive_that_unlocks_itself_keeps_the_passphrase_for_it_alone() {
    let f = Fixture::new(1);
    let home = f.dir("home");
    let kept = || LockedDrive::open(&home).unwrap().kept_passphrase().unwrap();
    assert_eq!(kept(), None);

    assert!(matches!(
        f.drive.unlock_itself(Some("not the passphrase")),
        Err(Error::WrongPassphrase)
    ));
    assert!(!f.drive.unlocks_itself());

    f.drive.unlock_itself(Some(PASSPHRASE)).unwrap();
    assert!(f.drive.unlocks_itself());
    assert_eq!(kept().as_deref(), Some(PASSPHRASE));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(home.join("unlock-passphrase"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    f.drive.unlock_itself(None).unwrap();
    assert!(!f.drive.unlocks_itself());
    assert_eq!(kept(), None);
    f.drive.unlock_itself(None).unwrap();
}

#[test]
fn changing_the_passphrase_changes_the_kept_one() {
    let mut f = Fixture::new(1);
    let home = f.dir("home");
    f.drive.change_passphrase(PASSPHRASE, NEW).unwrap();
    assert!(!home.join("unlock-passphrase").exists(), "not kept unasked");

    f.drive.unlock_itself(Some(NEW)).unwrap();
    f.drive
        .change_passphrase(NEW, "yet another passphrase")
        .unwrap();

    let kept = LockedDrive::open(&home)
        .unwrap()
        .kept_passphrase()
        .unwrap()
        .unwrap();
    assert_eq!(kept, "yet another passphrase");
}
