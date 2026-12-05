//! The Settings screen's work, done against a real Instance.

mod common;

use common::{PASSPHRASE, instance};
use zenkumo_desktop::settings::{
    PassphraseField, PassphraseForm, change_passphrase, set_replication_factor,
};

fn form(current: &str, new: &str, repeat: &str) -> PassphraseForm {
    PassphraseForm {
        current: current.into(),
        new: new.into(),
        repeat: repeat.into(),
    }
}

#[test]
fn the_replication_factor_is_set_on_the_instance() {
    let instance = instance(true);
    let client = instance.client();

    set_replication_factor(&client, 3).unwrap();

    assert_eq!(client.status().unwrap().replication_factor, 3);
}

#[test]
fn a_replication_factor_of_zero_is_refused() {
    let instance = instance(true);
    assert!(set_replication_factor(&instance.client(), 0).is_err());
}

const NEW: &str = "a new passphrase";
const NEWER: &str = "a newer passphrase";

#[test]
fn the_new_passphrase_unlocks_the_instance_after_a_change() {
    let instance = instance(true);
    let client = instance.client();

    change_passphrase(&client, &form(PASSPHRASE, NEW, NEW)).unwrap();

    // Only the new one is the current Passphrase now.
    let old = change_passphrase(&client, &form(PASSPHRASE, NEWER, NEWER)).unwrap_err();
    assert_eq!(old.field, Some(PassphraseField::Current));
    change_passphrase(&client, &form(NEW, NEWER, NEWER)).unwrap();
}

#[test]
fn a_wrong_current_passphrase_is_said_next_to_it() {
    let instance = instance(true);
    let e = change_passphrase(&instance.client(), &form("guess", NEW, NEW)).unwrap_err();
    assert_eq!(e.field, Some(PassphraseField::Current));
}

#[test]
fn the_new_passphrase_must_be_given_twice_alike_and_not_empty() {
    let instance = instance(true);
    let client = instance.client();
    let empty = change_passphrase(&client, &form(PASSPHRASE, "", "")).unwrap_err();
    assert_eq!(empty.field, Some(PassphraseField::New));
    let differ = change_passphrase(&client, &form(PASSPHRASE, NEW, NEWER)).unwrap_err();
    assert_eq!(differ.field, Some(PassphraseField::Repeat));
    let weak = change_passphrase(&client, &form(PASSPHRASE, "short", "short")).unwrap_err();
    assert_eq!(weak.field, Some(PassphraseField::New));
    assert_eq!(weak.message, "5 of 12 characters");
    // None reached the Instance: the old Passphrase is still current.
    change_passphrase(&client, &form(PASSPHRASE, NEW, NEW)).unwrap();
}
