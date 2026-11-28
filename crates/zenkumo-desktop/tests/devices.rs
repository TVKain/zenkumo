//! The Devices screen's work, done against a real Instance.

mod common;

use common::instance;
use zenkumo_desktop::devices::{add, list, revoke};
use zenkumo_desktop::sign_in::{Reached, sign_in};

#[test]
fn the_list_says_which_device_this_is() {
    let instance = instance(true);
    let devices = list(&instance.client()).unwrap();
    assert_eq!(devices.names, ["laptop"]);
    assert_eq!(devices.this_device.as_deref(), Some("laptop"));
}

#[test]
fn an_added_device_is_listed_and_its_token_signs_in() {
    let instance = instance(true);
    let client = instance.client();

    let token = add(&client, " phone ").unwrap();

    assert_eq!(list(&client).unwrap().names, ["laptop", "phone"]);
    let (_, reached) = sign_in(&instance.address, token.expose()).unwrap();
    assert_eq!(reached, Reached::Unlocked);
}

#[test]
fn a_device_needs_a_new_name() {
    let instance = instance(true);
    let client = instance.client();
    assert!(add(&client, "  ").unwrap_err().contains("name"));
    let taken = add(&client, "laptop").unwrap_err();
    assert!(taken.contains("laptop"), "{taken}");
}

#[test]
fn a_revoked_device_is_shut_out_and_the_rest_keep_working() {
    let instance = instance(true);
    let client = instance.client();
    let token = add(&client, "phone").unwrap();

    revoke(&client, "phone").unwrap();

    assert_eq!(list(&client).unwrap().names, ["laptop"]);
    assert!(sign_in(&instance.address, token.expose()).is_err());
}
