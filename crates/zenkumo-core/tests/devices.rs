//! The first Device of a new Instance, signed in with a one-time Setup Code
//! (#177) while the drive is still locked.

use common::Fixture;
use zenkumo_core::{LockedDrive, SetupCode};

mod common;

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
fn a_device_added_while_locked_signs_in_and_goes_into_the_next_snapshot() {
    let f = Fixture::new(1);
    let home = f.dir("home");
    drop(f.drive);

    let mut locked = LockedDrive::open(&home).unwrap();
    assert_eq!(locked.devices().unwrap(), Vec::<String>::new());
    let token = locked.add_device("laptop").unwrap();

    assert_eq!(locked.devices().unwrap(), ["laptop"]);
    assert_eq!(locked.device(&token).unwrap().as_deref(), Some("laptop"));
    let mut drive = locked.unlock("correct horse").unwrap();
    drive.defer_snapshots();
    assert!(
        drive.snapshot_pending(),
        "the new Device is owed a Snapshot"
    );
}
