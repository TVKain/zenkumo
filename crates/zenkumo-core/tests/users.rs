//! Users and their Sign-ins (ADR 0013): the Owner is made with the Setup
//! Code, and anyone signs in from any machine with their name and Password.

use common::Fixture;
use zenkumo_core::{Error, LockedDrive, Role, SetupCode, Weakness};

mod common;

const PASSWORD: &str = "correct horse battery";

fn locked() -> (Fixture, LockedDrive) {
    let f = Fixture::new(1);
    let home = f.dir("home");
    let locked = LockedDrive::open(&home).unwrap();
    (f, locked)
}

#[test]
fn a_setup_code_is_four_groups_of_four_and_matches_however_it_is_typed() {
    let code = SetupCode::generate();
    let shown = code.expose();

    let groups: Vec<&str> = shown.split('-').collect();
    assert_eq!(groups.len(), 4, "{shown}");
    assert!(groups.iter().all(|g| g.len() == 4), "{shown}");
    assert!(code.matches(shown));
    assert!(code.matches(&shown.to_lowercase().replace('-', " ")));
    assert!(code.matches(&shown.replace('0', "O").replace('1', "l")));
    assert!(!code.matches(SetupCode::generate().expose()));
    assert!(!code.matches(""));
}

#[test]
fn the_owner_is_made_once_while_locked_and_goes_into_the_next_snapshot() {
    let (f, mut locked) = locked();
    drop(f.drive);
    assert!(!locked.has_users().unwrap());

    let secret = locked.make_owner("Khanh", PASSWORD, "laptop").unwrap();

    assert!(locked.has_users().unwrap());
    let signed_in = locked.signed_in(&secret).unwrap().unwrap();
    assert_eq!(signed_in.user, "Khanh");
    assert_eq!(signed_in.role, Role::Owner);
    assert!(matches!(
        locked.make_owner("Ana", PASSWORD, "phone"),
        Err(Error::AlreadySetUp)
    ));

    let mut drive = locked.unlock("correct horse").unwrap();
    drive.defer_snapshots();
    assert!(drive.snapshot_pending(), "the new Owner is owed a Snapshot");
    assert_eq!(drive.signed_in(&secret).unwrap().unwrap().user, "Khanh");
}

#[test]
fn a_user_signs_in_from_any_machine_and_each_sign_in_is_signed_out_alone() {
    let (_f, mut locked) = locked();
    let laptop = locked.make_owner("Khanh", PASSWORD, "laptop").unwrap();

    let phone = locked.sign_in("KHANH", PASSWORD, "phone").unwrap();
    let me = locked.signed_in(&laptop).unwrap().unwrap();

    let sign_ins = locked.sign_ins(&me, "khanh").unwrap();
    let machines: Vec<_> = sign_ins.iter().map(|s| s.machine.as_str()).collect();
    assert_eq!(machines.len(), 2);
    assert!(machines.contains(&"laptop") && machines.contains(&"phone"));
    let phone_id = locked.signed_in(&phone).unwrap().unwrap().sign_in;
    locked.sign_out(&me, "Khanh", &phone_id).unwrap();
    assert!(locked.signed_in(&phone).unwrap().is_none());
    assert!(locked.signed_in(&laptop).unwrap().is_some());
    assert!(matches!(
        locked.sign_out(&me, "Khanh", &phone_id),
        Err(Error::UnknownSignIn(_))
    ));
}

#[test]
fn a_wrong_password_and_an_unknown_name_are_refused_alike() {
    let (_f, mut locked) = locked();
    locked.make_owner("Khanh", PASSWORD, "laptop").unwrap();

    assert!(matches!(
        locked.sign_in("Khanh", "not the password", "phone"),
        Err(Error::WrongPassword)
    ));
    assert!(matches!(
        locked.sign_in("Nobody", PASSWORD, "phone"),
        Err(Error::WrongPassword)
    ));
}

#[test]
fn changing_the_password_signs_out_every_other_sign_in() {
    let (f, locked) = locked();
    let mut locked = locked;
    let laptop = locked.make_owner("Khanh", PASSWORD, "laptop").unwrap();
    let phone = locked.sign_in("Khanh", PASSWORD, "phone").unwrap();
    drop(locked);
    let mut drive = f.drive;
    let new = "a new password, long enough";

    assert!(matches!(
        drive.change_password(&laptop, "not the password", new),
        Err(Error::WrongPassword)
    ));
    drive.change_password(&laptop, PASSWORD, new).unwrap();

    assert!(drive.signed_in(&laptop).unwrap().is_some());
    assert!(drive.signed_in(&phone).unwrap().is_none());
    assert!(matches!(
        drive.sign_in("Khanh", PASSWORD, "phone"),
        Err(Error::WrongPassword)
    ));
    drive.sign_in("Khanh", new, "phone").unwrap();
}

#[test]
fn signing_out_everywhere_signs_out_this_machine_too() {
    let (_f, mut locked) = locked();
    let laptop = locked.make_owner("Khanh", PASSWORD, "laptop").unwrap();
    let phone = locked.sign_in("Khanh", PASSWORD, "phone").unwrap();

    let me = locked.signed_in(&laptop).unwrap().unwrap();
    locked.sign_out_everywhere(&me, "Khanh").unwrap();

    assert!(locked.signed_in(&laptop).unwrap().is_none());
    assert!(locked.signed_in(&phone).unwrap().is_none());
}

#[test]
fn resetting_a_password_on_the_box_signs_the_user_out_everywhere() {
    let (_f, mut locked) = locked();
    let laptop = locked.make_owner("Khanh", PASSWORD, "laptop").unwrap();
    let new = "reset on the box itself";

    locked.reset_password("khanh", new).unwrap();

    assert!(locked.signed_in(&laptop).unwrap().is_none());
    locked.sign_in("Khanh", new, "laptop").unwrap();
    assert!(matches!(
        locked.reset_password("Nobody", new),
        Err(Error::UnknownUser(_))
    ));
}

#[test]
fn a_password_needs_twelve_characters_and_a_name_needs_some() {
    let (_f, mut locked) = locked();

    assert!(matches!(
        locked.make_owner("Khanh", "passwordpassword", "laptop"),
        Err(Error::WeakPassword(Weakness::Repeated))
    ));
    assert!(matches!(
        locked.make_owner("Khanh", "1qaz2wsx3edc", "laptop"),
        Err(Error::WeakPassword(Weakness::Common))
    ));

    assert!(matches!(
        locked.make_owner("Khanh", "elevenchars", "laptop"),
        Err(Error::WeakPassword(Weakness::TooShort { .. }))
    ));
    // Counted in characters, not bytes.
    assert!(matches!(
        locked.make_owner("Khanh", "ééééééééééé", "laptop"),
        Err(Error::WeakPassword(Weakness::TooShort { .. }))
    ));
    assert!(matches!(
        locked.make_owner("  ", PASSWORD, "laptop"),
        Err(Error::InvalidName(_))
    ));
    assert!(matches!(
        locked.make_owner("Khanh", PASSWORD, " "),
        Err(Error::InvalidName(_))
    ));
    locked
        .make_owner("Khanh", "ééééééééééé1", "laptop")
        .unwrap();
}

#[test]
fn a_name_is_the_same_name_however_its_accents_were_typed() {
    let (_f, mut locked) = locked();
    // "Ané" with a combining accent, then with the precomposed é.
    let secret = locked.make_owner("Ane\u{301}", PASSWORD, "laptop").unwrap();

    assert_eq!(locked.signed_in(&secret).unwrap().unwrap().user, "Ané");
    locked.sign_in("ANÉ", PASSWORD, "phone").unwrap();
}
