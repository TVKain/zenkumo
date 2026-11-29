//! What the screens show, built from a real Instance's answers.

mod common;

use common::{PASSPHRASE, instance};
use std::time::{Duration, SystemTime};

use zenkumo_core::{LastScrub, ScrubReport};
use zenkumo_desktop::overview::{Loaded, Overview, Room, attention, load};
use zenkumo_desktop::sign_in::{
    Field, InstanceAddress, Reached, is_setup_code, sign_in, sign_in_with_setup_code,
};

#[test]
fn signing_in_to_a_locked_instance_reaches_it_locked() {
    let instance = instance(false);
    let (_, reached) = sign_in(&instance.address, &instance.token).unwrap();
    assert_eq!(reached, Reached::Locked);
}

#[test]
fn signing_in_to_an_unlocked_instance_reaches_it_unlocked() {
    let instance = instance(true);
    let (_, reached) = sign_in(&instance.address, &instance.token).unwrap();
    assert_eq!(reached, Reached::Unlocked);
}

#[test]
fn an_unknown_device_token_is_said_next_to_the_token() {
    let instance = instance(true);
    let error = sign_in(&instance.address, "not-a-token").unwrap_err();
    assert_eq!(error.field, Field::DeviceToken);
    assert!(
        error.message.contains("does not know this Device Token"),
        "{error:?}"
    );
}

#[test]
fn an_address_with_nothing_there_is_said_next_to_the_address() {
    let address = InstanceAddress {
        url: "http://127.0.0.1:1".into(),
        allow_plain_http: false,
    };
    let error = sign_in(&address, "token").unwrap_err();
    assert_eq!(error.field, Field::Address);
    assert!(error.message.contains("cannot reach"), "{error:?}");
}

#[test]
fn plain_http_to_another_machine_is_refused_unless_allowed() {
    let mut address = InstanceAddress {
        url: "http://192.0.2.1:7878".into(),
        allow_plain_http: false,
    };
    let error = sign_in(&address, "token").unwrap_err();
    assert_eq!(error.field, Field::Address);
    assert!(error.message.contains("Allow plain HTTP"), "{error:?}");
    address.allow_plain_http = true;
    let error = sign_in(&address, "token").unwrap_err();
    assert!(!error.message.contains("plain HTTP"), "{error:?}");
}

#[test]
fn empty_fields_are_said_before_anything_is_reached() {
    let address = InstanceAddress {
        url: " ".into(),
        allow_plain_http: false,
    };
    assert_eq!(sign_in(&address, "t").unwrap_err().field, Field::Address);
    let address = InstanceAddress {
        url: "http://127.0.0.1:1".into(),
        allow_plain_http: false,
    };
    assert_eq!(sign_in(&address, "").unwrap_err().field, Field::DeviceToken);
}

#[test]
fn the_overview_of_a_locked_instance_is_locked() {
    let instance = instance(false);
    assert!(matches!(load(&instance.client()).unwrap(), Loaded::Locked));
}

#[test]
fn after_unlocking_the_overview_is_ready() {
    let instance = instance(false);
    let client = instance.client();
    client.unlock(PASSPHRASE).unwrap();
    let Loaded::Ready(overview) = load(&client).unwrap() else {
        panic!("still locked")
    };
    assert_eq!(overview.replication_factor, 1);
    assert_eq!(overview.under_replicated_files, 0);
}

#[test]
fn a_wrong_passphrase_is_told_apart() {
    let instance = instance(false);
    let error = instance.client().unlock("wrong").unwrap_err();
    assert!(
        matches!(error, zenkumo_instance::ClientError::WrongPassphrase(_)),
        "{error:?}"
    );
}

#[test]
fn room_is_the_sum_over_available_storage_accounts() {
    const GIB: u64 = 1 << 30;
    let instance = instance(true);
    instance.add_account("a", Some(2 * GIB));
    instance.add_account("b", Some(GIB));
    // Too small to take a blob: Full, so it adds no Room.
    instance.add_account("tiny", Some(1000));
    let Loaded::Ready(overview) = load(&instance.client()).unwrap() else {
        panic!("locked")
    };
    assert_eq!(overview.storage_accounts, 3);
    assert_eq!(overview.room, Room::Bytes(3 * GIB));
}

#[test]
fn an_uncapped_folder_account_adds_its_disks_room_less_the_reserve() {
    let instance = instance(true);
    instance.add_account("a", Some(1 << 30));
    instance.add_account("b", None);
    let Loaded::Ready(overview) = load(&instance.client()).unwrap() else {
        panic!("locked")
    };
    let Room::Bytes(room) = overview.room else {
        panic!(
            "a folder is on a disk, so not unlimited: {:?}",
            overview.room
        )
    };
    assert!(room > 1 << 30, "more than the capped one's: {room}");
}

fn ready(instance: &common::Instance) -> Overview {
    match load(&instance.client()).unwrap() {
        Loaded::Ready(overview) => overview,
        Loaded::Locked => panic!("locked"),
    }
}

#[test]
fn a_healthy_drive_needs_no_attention() {
    let instance = instance(true);
    instance.add_account("a", Some(1 << 30));
    assert_eq!(
        attention(&ready(&instance), SystemTime::now()),
        Vec::<String>::new()
    );
}

#[test]
fn a_full_storage_account_needs_attention() {
    let instance = instance(true);
    instance.add_account("a", Some(1 << 30));
    instance.add_account("tiny", Some(1000));
    assert_eq!(
        attention(&ready(&instance), SystemTime::now()),
        ["1 Storage Account is Full: new Replicas go to the others"]
    );
}

fn scrubbed(at: Option<SystemTime>) -> Overview {
    Overview {
        replication_factor: 1,
        under_replicated_files: 0,
        last_scrub: at.map(|at| LastScrub {
            at,
            report: ScrubReport::default(),
        }),
        storage_accounts: 1,
        available_accounts: 1,
        full_accounts: 0,
        unavailable_accounts: 0,
        taken_over_accounts: 0,
        room: Room::Unlimited,
        accounts: Vec::new(),
        upkeep: None,
    }
}

#[test]
fn a_scrub_more_than_a_week_ago_is_overdue() {
    const DAY: Duration = Duration::from_hours(24);
    let now = SystemTime::now();
    assert_eq!(
        attention(&scrubbed(Some(now - 7 * DAY)), now),
        Vec::<String>::new()
    );
    assert_eq!(
        attention(&scrubbed(Some(now - 9 * DAY)), now),
        [
            "No Scrub for 9 days: the Instance Scrubs weekly, so it may not be looking after the drive"
        ]
    );
    assert_eq!(
        attention(&scrubbed(None), now),
        ["The drive has never been Scrubbed"]
    );
}

#[test]
fn everything_wrong_is_said_at_once() {
    let mut overview = scrubbed(Some(SystemTime::now()));
    overview.under_replicated_files = 3;
    overview.unavailable_accounts = 2;
    overview.taken_over_accounts = 1;
    assert_eq!(
        attention(&overview, SystemTime::now()),
        [
            "3 files are Under-replicated: Repair puts the missing Replicas back",
            "2 Storage Accounts are Unavailable: their Replicas cannot be reached",
            "1 Storage Account is Taken Over by another Instance: nothing more is written to it",
        ]
    );
}

#[test]
fn too_few_storage_accounts_with_room_is_said_first() {
    let instance = instance(true);
    assert_eq!(
        attention(&ready(&instance), SystemTime::now())[0],
        "Uploads will fail: each file needs 1 Storage Account with room; 0 have room"
    );
    instance.add_account("tiny", Some(1000));
    assert_eq!(
        attention(&ready(&instance), SystemTime::now())[0],
        "Uploads will fail: each file needs 1 Storage Account with room; 0 have room"
    );
    instance.add_account("a", Some(1 << 30));
    assert_eq!(
        attention(&ready(&instance), SystemTime::now()),
        ["1 Storage Account is Full: new Replicas go to the others"]
    );
}

#[test]
fn a_setup_code_is_told_from_a_device_token_however_it_is_typed() {
    assert!(is_setup_code("K7QM-3XWD-9FHT-P2RV"));
    assert!(is_setup_code(" k7qm 3xwd 9fht p2rv "));
    assert!(!is_setup_code(&"ab12".repeat(16)), "a Device Token");
    assert!(!is_setup_code("K7QM-3XWD"));
}

#[test]
fn the_first_device_signs_in_with_the_setup_code_and_keeps_a_device_token() {
    let (instance, code) = common::new_instance();

    let (_, reached, token) = sign_in_with_setup_code(&instance.address, &code, "laptop").unwrap();

    assert_eq!(reached, Reached::Locked);
    let (_, again) = sign_in(&instance.address, token.expose()).unwrap();
    assert_eq!(again, Reached::Locked);
}

#[test]
fn a_wrong_setup_code_or_no_name_is_said_next_to_its_field() {
    let (instance, code) = common::new_instance();

    let error = sign_in_with_setup_code(&instance.address, &code, " ").unwrap_err();
    assert_eq!(error.field, Field::DeviceName);
    let error =
        sign_in_with_setup_code(&instance.address, "AAAA-AAAA-AAAA-AAAA", "laptop").unwrap_err();
    assert_eq!(error.field, Field::DeviceToken);
    assert!(error.message.contains("Setup Code"), "{}", error.message);
}
