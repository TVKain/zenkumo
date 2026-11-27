//! Managing Devices from a Device, on the Instance (#48).

mod common;

use common::{Instance, drive_with_a_device, on_a_device};
use predicates::str::contains;
use tempfile::TempDir;

fn token_in(stdout: &[u8]) -> String {
    let stdout = String::from_utf8(stdout.to_vec()).unwrap();
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("Device Token: "))
        .unwrap_or_else(|| panic!("no Device Token in {stdout:?}"))
        .to_owned()
}

#[test]
fn a_device_adds_lists_and_revokes_devices_on_the_instance() {
    let tmp = TempDir::new().unwrap();
    let laptop = drive_with_a_device(&tmp);
    let instance = Instance::start(&tmp);
    let on = |token: &str| on_a_device(&tmp, &instance.url, token, "pw");
    on(&laptop).arg("unlock").assert().success();

    let added = on(&laptop)
        .args(["device", "add", "phone"])
        .assert()
        .success();
    let phone = token_in(&added.get_output().stdout);
    on(&phone).arg("status").assert().success();
    on(&laptop)
        .args(["device", "add", "phone"])
        .assert()
        .failure()
        .stderr(contains("a Device named phone already exists"));

    // Names only: a Device Token is shown once, when it is made.
    let listed = on(&phone).args(["device", "ls"]).assert().success();
    let listed = String::from_utf8(listed.get_output().stdout.clone()).unwrap();
    assert_eq!(listed, "laptop\nphone\n");

    on(&laptop)
        .args(["device", "revoke", "phone"])
        .assert()
        .success()
        .stdout(contains("Revoked Device phone"));
    on(&phone)
        .arg("status")
        .assert()
        .failure()
        .stderr(contains("not a Device Token of this Instance"));
    on(&laptop).arg("status").assert().success();
    on(&laptop)
        .args(["device", "revoke", "phone"])
        .assert()
        .failure()
        .stderr(contains("no Device named phone"));
}

#[test]
fn devices_are_managed_only_once_the_instance_is_unlocked() {
    let tmp = TempDir::new().unwrap();
    let laptop = drive_with_a_device(&tmp);
    let instance = Instance::start(&tmp);
    on_a_device(&tmp, &instance.url, &laptop, "pw")
        .args(["device", "ls"])
        .assert()
        .failure()
        .stderr(contains("the Instance is locked"));
}
