//! App Passwords (ADR 0013): a User's revocable secrets for file managers,
//! which reach the files over WebDAV and nothing else.

use common::Fixture;
use zenkumo_core::{AppPasswordSecret, Error, SignInSecret};

mod common;

const PASSWORD: &str = "correct horse battery";

fn with_owner() -> (Fixture, SignInSecret) {
    let mut f = Fixture::new(1);
    let laptop = f.drive.make_owner("Khanh", PASSWORD, "laptop").unwrap();
    (f, laptop)
}

#[test]
fn an_app_password_is_listed_by_its_name_and_reaches_its_user_alone() {
    let (mut f, laptop) = with_owner();
    let me = f.drive.signed_in(&laptop).unwrap().unwrap();

    let made = f
        .drive
        .make_app_password("khanh", " Finder on the laptop ")
        .unwrap();

    let listed = f.drive.app_passwords(&me, "Khanh").unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, made.id);
    assert_eq!(listed[0].name, "Finder on the laptop");
    let using = f
        .drive
        .app_password_user("KHANH", &made.secret)
        .unwrap()
        .unwrap();
    assert_eq!(using.user, "Khanh");
    assert_eq!(using.app_password, made.id);
    assert!(
        f.drive
            .app_password_user("Ana", &made.secret)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_revoked_app_password_is_refused_and_the_rest_keep_working() {
    let (mut f, laptop) = with_owner();
    let me = f.drive.signed_in(&laptop).unwrap().unwrap();
    let finder = f.drive.make_app_password("Khanh", "Finder").unwrap();
    let phone = f
        .drive
        .make_app_password("Khanh", "Files on the phone")
        .unwrap();

    f.drive
        .revoke_app_password(&me, "Khanh", &finder.id)
        .unwrap();

    assert!(
        f.drive
            .app_password_user("Khanh", &finder.secret)
            .unwrap()
            .is_none()
    );
    assert!(
        f.drive
            .app_password_user("Khanh", &phone.secret)
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        f.drive.revoke_app_password(&me, "Khanh", &finder.id),
        Err(Error::UnknownAppPassword(_))
    ));
}

#[test]
fn neither_the_password_nor_a_sign_in_secret_is_an_app_password() {
    let (mut f, laptop) = with_owner();
    let made = f.drive.make_app_password("Khanh", "Finder").unwrap();

    let password = AppPasswordSecret::new(PASSWORD);
    assert!(
        f.drive
            .app_password_user("Khanh", &password)
            .unwrap()
            .is_none()
    );
    let sign_in = AppPasswordSecret::new(laptop.expose());
    assert!(
        f.drive
            .app_password_user("Khanh", &sign_in)
            .unwrap()
            .is_none()
    );
    let app = SignInSecret::new(made.secret.expose());
    assert!(f.drive.signed_in(&app).unwrap().is_none());
}

#[test]
fn changing_or_resetting_the_password_keeps_the_app_passwords() {
    let (mut f, laptop) = with_owner();
    let made = f.drive.make_app_password("Khanh", "Finder").unwrap();

    f.drive
        .change_password(&laptop, PASSWORD, "a new password, long enough")
        .unwrap();
    f.drive
        .reset_password("Khanh", "reset on the box itself")
        .unwrap();

    assert!(
        f.drive
            .app_password_user("Khanh", &made.secret)
            .unwrap()
            .is_some()
    );
}

#[test]
fn an_app_password_needs_a_name_and_a_known_user() {
    let (mut f, _) = with_owner();
    assert!(matches!(
        f.drive.make_app_password("Khanh", "  "),
        Err(Error::InvalidName(_))
    ));
    assert!(matches!(
        f.drive.make_app_password("Nobody", "Finder"),
        Err(Error::UnknownUser(_))
    ));
}

#[test]
fn making_an_app_password_goes_into_the_next_snapshot() {
    let (mut f, _) = with_owner();
    f.drive.defer_snapshots();
    // The Owner's own Snapshot, taken now.
    f.drive.snapshot_pending();

    f.drive.make_app_password("Khanh", "Finder").unwrap();

    assert!(
        f.drive.snapshot_pending(),
        "the App Password is owed a Snapshot"
    );
}
