//! Scrub and Repair from the app, against a real Instance.

mod common;

use common::instance;
use zenkumo_desktop::upkeep::{Upkeep, run};

#[test]
fn a_scrub_says_what_it_checked_and_is_the_last_scrub_after() {
    let instance = instance(true);
    instance.add_account("a", None);
    let client = instance.client();

    let said = run(&client, Upkeep::Scrub).unwrap();

    assert!(said.contains("checked"), "{said}");
    assert!(client.status().unwrap().last_scrub.is_some());
}

#[test]
fn a_repair_says_what_it_did() {
    let instance = instance(true);
    instance.add_account("a", None);
    let said = run(&instance.client(), Upkeep::Repair).unwrap();
    assert!(said.contains("Replica"), "{said}");
}
