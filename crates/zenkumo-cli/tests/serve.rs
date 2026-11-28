//! `zenkumo serve`: the Instance serving Devices over the network (#47).

mod common;

use common::{Instance, drive_with_a_device, on_a_device, on_the_box};
use std::path::Path;

use predicates::str::contains;
use tempfile::TempDir;

#[test]
fn a_locked_instance_serves_nothing_until_a_device_unlocks_it() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_a_device(&tmp);
    let instance = Instance::start(&tmp);
    let device = |passphrase| on_a_device(&tmp, &instance.url, &token, passphrase);

    device("pw")
        .arg("status")
        .assert()
        .failure()
        .stderr(contains("the Instance is locked"));

    device("pw")
        .arg("unlock")
        .assert()
        .success()
        .stdout(contains("Unlocked"));

    device("pw")
        .arg("status")
        .assert()
        .success()
        .stdout(contains("Replication Factor: 1"))
        .stdout(contains("Under-replicated files: 0"));
}

#[test]
fn unlocking_needs_the_right_passphrase_and_repeated_guesses_are_slowed() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_a_device(&tmp);
    let instance = Instance::start(&tmp);
    let device = |passphrase| on_a_device(&tmp, &instance.url, &token, passphrase);

    device("wrong")
        .arg("unlock")
        .assert()
        .failure()
        .stderr(contains("wrong Passphrase"));
    // Even the right Passphrase must wait out the delay a wrong guess earned.
    device("pw")
        .arg("unlock")
        .assert()
        .failure()
        .stderr(contains("too many unlock attempts"));
    device("pw")
        .arg("status")
        .assert()
        .failure()
        .stderr(contains("the Instance is locked"));
}

#[test]
fn an_unknown_device_token_is_refused_even_with_the_passphrase() {
    let tmp = TempDir::new().unwrap();
    let _token = drive_with_a_device(&tmp);
    let instance = Instance::start(&tmp);
    let stranger = |cmd: &str| {
        on_a_device(&tmp, &instance.url, "not-a-device-token", "pw")
            .arg(cmd)
            .assert()
            .failure()
            .stderr(contains("not a Device Token of this Instance"))
    };

    stranger("unlock");
    stranger("status");
}

#[test]
fn a_restarted_instance_is_locked_again() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_a_device(&tmp);
    let first = Instance::start(&tmp);
    on_a_device(&tmp, &first.url, &token, "pw")
        .arg("unlock")
        .assert()
        .success();
    drop(first);

    let second = Instance::start(&tmp);
    on_a_device(&tmp, &second.url, &token, "pw")
        .arg("status")
        .assert()
        .failure()
        .stderr(contains("the Instance is locked"));
}

#[test]
fn a_device_token_is_shown_once_and_names_must_be_unique() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_a_device(&tmp);
    assert!(token.len() >= 32, "token too short to be secret: {token}");

    on_the_box(&tmp)
        .args(["device", "add", "laptop"])
        .assert()
        .failure()
        .stderr(contains("a Device named laptop already exists"));
}

#[test]
fn a_served_home_refuses_local_writes_until_the_instance_stops() {
    let tmp = TempDir::new().unwrap();
    drive_with_a_device(&tmp);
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
        .args(["device", "add", "phone"])
        .assert()
        .failure()
        .stderr(contains("the Instance at"));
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
    let token = drive_with_a_device(&tmp);
    on_the_box(&tmp)
        .args(["serve", "--listen", "0.0.0.0:0"])
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .failure()
        .stderr(contains("--allow-plain-http"));

    let instance = Instance::start_with(&tmp, &["--listen", "0.0.0.0:0", "--allow-plain-http"]);
    let port = instance.url.rsplit(':').next().unwrap();
    on_a_device(&tmp, &format!("http://127.0.0.1:{port}"), &token, "pw")
        .arg("unlock")
        .assert()
        .success();
}

#[test]
fn plain_http_is_allowed_from_the_environment_as_a_yes_or_no_is_usually_written() {
    let tmp = TempDir::new().unwrap();
    drive_with_a_device(&tmp);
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
fn with_a_passphrase_file_the_instance_starts_unlocked_and_warns() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_a_device(&tmp);
    std::fs::write(tmp.path().join("passphrase"), "pw\n").unwrap();
    let instance = Instance::start_with(
        &tmp,
        &["--listen", "127.0.0.1:0", "--passphrase-file", "passphrase"],
    );
    on_a_device(&tmp, &instance.url, &token, "unused")
        .arg("status")
        .assert()
        .success();
    drop(instance);

    // The warning, and a wrong Passphrase stopping it at startup.
    std::fs::write(tmp.path().join("wrong"), "nope").unwrap();
    on_the_box(&tmp)
        .args([
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--passphrase-file",
            "wrong",
        ])
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .failure()
        .stderr(contains("whoever steals this box"))
        .stderr(contains("wrong Passphrase"));
}
