//! `zenkumo serve`: the Instance serving Devices over the network (#47).

use std::io::{BufRead, BufReader};
use std::process::{Child, Command as Process, Stdio};

use assert_cmd::Command;
use assert_cmd::cargo::cargo_bin;
use predicates::str::contains;
use tempfile::TempDir;

/// A running `zenkumo serve`, stopped when dropped.
struct Instance {
    child: Child,
    url: String,
}

impl Instance {
    fn start(tmp: &TempDir) -> Instance {
        let mut child = Process::new(cargo_bin("zenkumo"))
            .env("ZENKUMO_HOME", tmp.path().join("home"))
            .env_remove("ZENKUMO_PASSPHRASE")
            .args(["serve", "--listen", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let url = line
            .trim()
            .strip_prefix("Listening on ")
            .unwrap_or_else(|| panic!("unexpected first line: {line:?}"))
            .to_owned();
        Instance { child, url }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The CLI on this machine, working on the box's home directly.
fn on_the_box(tmp: &TempDir) -> Command {
    let mut cmd = Command::cargo_bin("zenkumo").unwrap();
    cmd.env("ZENKUMO_HOME", tmp.path().join("home"))
        .env("ZENKUMO_PASSPHRASE", "pw")
        .current_dir(tmp.path());
    cmd
}

/// The CLI on a Device, talking to the Instance at `url`; it has no home.
fn on_a_device(tmp: &TempDir, url: &str, token: &str, passphrase: &str) -> Command {
    let mut cmd = Command::cargo_bin("zenkumo").unwrap();
    cmd.env("ZENKUMO_HOME", tmp.path().join("no-home-here"))
        .env("ZENKUMO_INSTANCE", url)
        .env("ZENKUMO_DEVICE_TOKEN", token)
        .env("ZENKUMO_PASSPHRASE", passphrase)
        .current_dir(tmp.path());
    cmd
}

/// A drive with one Device, "laptop"; returns its Device Token.
fn drive_with_a_device(tmp: &TempDir) -> String {
    on_the_box(tmp)
        .args(["init", "--replication-factor", "1"])
        .assert()
        .success();
    let out = on_the_box(tmp)
        .args(["device", "add", "laptop"])
        .assert()
        .success();
    let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("Device Token: "))
        .unwrap_or_else(|| panic!("no Device Token in {stdout:?}"))
        .to_owned()
}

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
