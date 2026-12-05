//! `zenkumo serve`: the Instance serving signed-in machines over the
//! network (#47).

mod common;

use common::{
    Instance, OWNER, OWNER_PASSWORD, drive_with_an_owner, not_signed_in, on_the_box, signed_in,
};
use std::path::Path;

use predicates::str::contains;
use tempfile::TempDir;

#[test]
fn a_locked_instance_serves_nothing_until_a_user_unlocks_it() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_an_owner(&tmp);
    let instance = Instance::start(&tmp);
    let device = |passphrase| signed_in(&tmp, &instance.url, &token, passphrase);

    device("pw for the tests")
        .arg("status")
        .assert()
        .failure()
        .stderr(contains("the Instance is locked"));

    device("pw for the tests")
        .arg("unlock")
        .assert()
        .success()
        .stdout(contains("Unlocked"));

    device("pw for the tests")
        .arg("status")
        .assert()
        .success()
        .stdout(contains("Replication Factor: 1"))
        .stdout(contains("Under-replicated files: 0"));
}

#[test]
fn unlocking_needs_the_right_passphrase_and_repeated_guesses_are_slowed() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_an_owner(&tmp);
    let instance = Instance::start(&tmp);
    let device = |passphrase| signed_in(&tmp, &instance.url, &token, passphrase);

    device("wrong")
        .arg("unlock")
        .assert()
        .failure()
        .stderr(contains("wrong Passphrase"));
    // Even the right Passphrase must wait out the delay a wrong guess earned.
    device("pw for the tests")
        .arg("unlock")
        .assert()
        .failure()
        .stderr(contains("too many unlock attempts"));
    device("pw for the tests")
        .arg("status")
        .assert()
        .failure()
        .stderr(contains("the Instance is locked"));
}

#[test]
fn a_machine_that_never_signed_in_is_refused_even_with_the_passphrase() {
    let tmp = TempDir::new().unwrap();
    let _token = drive_with_an_owner(&tmp);
    let instance = Instance::start(&tmp);
    let stranger = |cmd: &str| {
        signed_in(&tmp, &instance.url, "made-up", "pw for the tests")
            .arg(cmd)
            .assert()
            .failure()
            .stderr(contains("isn't signed in to this Instance"))
    };

    stranger("unlock");
    stranger("status");
}

#[test]
fn a_restarted_instance_is_locked_again() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_an_owner(&tmp);
    let first = Instance::start(&tmp);
    signed_in(&tmp, &first.url, &token, "pw for the tests")
        .arg("unlock")
        .assert()
        .success();
    drop(first);

    let second = Instance::start(&tmp);
    signed_in(&tmp, &second.url, &token, "pw for the tests")
        .arg("status")
        .assert()
        .failure()
        .stderr(contains("the Instance is locked"));
}

#[test]
fn a_password_reset_on_the_box_signs_the_user_out_everywhere() {
    let tmp = TempDir::new().unwrap();
    let laptop = drive_with_an_owner(&tmp);
    assert!(laptop.len() >= 32, "secret too short to be secret");
    let new = "reset on the box itself";

    on_the_box(&tmp)
        .args(["user", "reset-password", "khanh"])
        .env("ZENKUMO_NEW_PASSWORD", new)
        .assert()
        .success()
        .stdout(contains("signed them out everywhere"));
    on_the_box(&tmp)
        .args(["user", "reset-password", "nobody"])
        .env("ZENKUMO_NEW_PASSWORD", new)
        .assert()
        .failure()
        .stderr(contains("nobody"));
    on_the_box(&tmp)
        .args(["user", "reset-password", "khanh"])
        .env("ZENKUMO_NEW_PASSWORD", "too short")
        .assert()
        .failure()
        .stderr(contains("at least 12 characters"));

    let instance = Instance::start(&tmp);
    signed_in(&tmp, &instance.url, &laptop, "pw for the tests")
        .arg("unlock")
        .assert()
        .failure()
        .stderr(contains("isn't signed in to this Instance"));
    let fresh = zenkumo_instance::Client::sign_in(
        &instance.url,
        false,
        &zenkumo_instance::SignInDetails {
            user: OWNER,
            password: new,
            machine: "laptop",
        },
    )
    .unwrap();
    signed_in(&tmp, &instance.url, fresh.expose(), "pw for the tests")
        .arg("unlock")
        .assert()
        .success();
}

#[test]
fn a_served_home_refuses_local_writes_until_the_instance_stops() {
    let tmp = TempDir::new().unwrap();
    drive_with_an_owner(&tmp);
    on_the_box(&tmp)
        .args(["account", "add", "disk", "local-dir", "--path", "blobs"])
        .assert()
        .success();
    std::fs::write(tmp.path().join("note.txt"), "hi").unwrap();
    let instance = Instance::start(&tmp);

    on_the_box(&tmp)
        .args(["put", "note.txt", "/note.txt"])
        .assert()
        .failure()
        .stderr(contains(format!("the Instance at {}", instance.url)));
    on_the_box(&tmp)
        .args(["user", "reset-password", "khanh"])
        .env("ZENKUMO_NEW_PASSWORD", "reset on the box itself")
        .assert()
        .failure()
        .stderr(contains("stop it, reset the Password, then start it again"));
    // Reading does not get in the Instance's way.
    on_the_box(&tmp).args(["ls", "/"]).assert().success();

    // Killed, as in a crash: the OS lets go of the home with the process.
    drop(instance);
    on_the_box(&tmp)
        .args(["put", "note.txt", "/note.txt"])
        .assert()
        .success();
}

#[test]
fn the_instance_serves_plain_http_beyond_localhost_only_when_told_to() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_an_owner(&tmp);
    on_the_box(&tmp)
        .args(["serve", "--listen", "0.0.0.0:0"])
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .failure()
        .stderr(contains("--allow-plain-http"));

    let instance = Instance::start_with(&tmp, &["--listen", "0.0.0.0:0", "--allow-plain-http"]);
    let port = instance.url.rsplit(':').next().unwrap();
    signed_in(
        &tmp,
        &format!("http://127.0.0.1:{port}"),
        &token,
        "pw for the tests",
    )
    .arg("unlock")
    .assert()
    .success();
}

#[test]
fn plain_http_is_allowed_from_the_environment_as_a_yes_or_no_is_usually_written() {
    let tmp = TempDir::new().unwrap();
    drive_with_an_owner(&tmp);
    for no in ["0", "no", "off", "false"] {
        on_the_box(&tmp)
            .args(["serve", "--listen", "0.0.0.0:0"])
            .env("ZENKUMO_ALLOW_PLAIN_HTTP", no)
            .timeout(std::time::Duration::from_secs(10))
            .assert()
            .failure()
            .stderr(contains("--allow-plain-http"));
    }
    for yes in ["1", "yes", "on", "true"] {
        let instance = Instance::start_with_env(
            &tmp,
            &["--listen", "0.0.0.0:0"],
            &[("ZENKUMO_ALLOW_PLAIN_HTTP", Path::new(yes))],
        );
        assert!(instance.url.starts_with("http://"), "{yes}");
    }
}

#[test]
fn an_instance_set_up_to_unlock_itself_does_so_at_every_start_until_told_not_to() {
    let tmp = TempDir::new().unwrap();
    let (first, code) = Instance::start_new(&tmp);
    let made = not_signed_in(&tmp, &first.url)
        .args([
            "setup",
            "--user",
            OWNER,
            "--unlock-automatically",
            "--print-token",
        ])
        .env("ZENKUMO_SETUP_CODE", &code)
        .env("ZENKUMO_NEW_PASSWORD", OWNER_PASSWORD)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let token = String::from_utf8(made.stdout).unwrap().trim().to_owned();
    drop(first);

    let second = Instance::start(&tmp);
    let device = |url: &str| signed_in(&tmp, url, &token, "unused");
    device(&second.url)
        .arg("status")
        .assert()
        .success()
        .stdout(contains("Unlocks itself at every start: yes"));
    device(&second.url)
        .args(["passphrase", "unlock-automatically", "off"])
        .assert()
        .success()
        .stdout(contains("starts locked"));
    assert!(!tmp.path().join("home/unlock-passphrase").exists());
    drop(second);

    let third = Instance::start(&tmp);
    device(&third.url)
        .arg("status")
        .assert()
        .failure()
        .stderr(contains("the Instance is locked"));
}
