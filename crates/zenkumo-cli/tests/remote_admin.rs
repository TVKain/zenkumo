//! Administering a served drive from a signed-in machine: every administration command
//! gives the same result on the Instance as on a drive at hand (#52).

mod common;

use common::{Instance, drive_with_an_owner, on_the_box, signed_in};
use tempfile::TempDir;

/// What a command printed, and whether it worked.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    success: bool,
    stdout: String,
    stderr: String,
}

impl Outcome {
    fn of(command: &mut assert_cmd::Command) -> Outcome {
        let output = command.output().unwrap();
        Outcome {
            success: output.status.success(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

/// A drive with its Owner signed in on one machine, two Storage Accounts and a file on it.
fn drive_with_a_file(tmp: &TempDir) -> String {
    let token = drive_with_an_owner(tmp);
    for (name, path) in [("disk", "blobs-a"), ("spare", "blobs-b")] {
        on_the_box(tmp)
            .args(["account", "add", name, "local-dir", "--path", path])
            .assert()
            .success();
    }
    on_the_box(tmp)
        .args(["put", "-", "/notes.txt"])
        .write_stdin("remember the milk")
        .assert()
        .success();
    token
}

/// Each administration command, in order; failures included, since they
/// must fail the same way.
const SCRIPT: &[&[&str]] = &[
    &["config", "replication-factor"],
    &["config", "replication-factor", "2"],
    &["config", "replication-factor"],
    &["repair"],
    &["scrub"],
    &["account", "ls"],
    &["account", "add", "disk", "local-dir", "--path", "blobs-c"],
    &[
        "account",
        "edit",
        "spare",
        "--name",
        "backup",
        "--reserve",
        "1MB",
    ],
    &["account", "edit", "spare", "--cap", "1GB"],
    &["account", "edit", "backup", "--cap", "1GB"],
    &["account", "ls"],
    &["account", "rm", "backup"],
    &["account", "lost", "disk"],
    &["account", "add", "third", "local-dir", "--path", "blobs-c"],
    &["account", "lost", "third", "--yes"],
    &["account", "rm", "backup", "--force"],
    &["account", "ls"],
    &["repair"],
    &["snapshot"],
    &["passphrase", "change"],
];

#[test]
fn every_administration_command_gives_the_same_result_on_the_instance_as_locally() {
    let here = TempDir::new().unwrap();
    drive_with_a_file(&here);
    let served = TempDir::new().unwrap();
    let token = drive_with_a_file(&served);
    let instance = Instance::start(&served);
    signed_in(&served, &instance.url, &token, "pw for the tests")
        .arg("unlock")
        .assert()
        .success();

    for args in SCRIPT {
        let local = Outcome::of(
            on_the_box(&here)
                .env("ZENKUMO_NEW_PASSPHRASE", "new pw for the tests")
                .args(*args),
        );
        let remote = Outcome::of(
            signed_in(&served, &instance.url, &token, "pw for the tests")
                .env("ZENKUMO_NEW_PASSPHRASE", "new pw for the tests")
                .args(*args),
        );
        assert_eq!(remote, local, "zenkumo {}", args.join(" "));
    }

    // The new Passphrase took on the Instance, as it did locally.
    drop(instance);
    on_the_box(&served)
        .env("ZENKUMO_PASSPHRASE", "new pw for the tests")
        .arg("status")
        .assert()
        .success();
}

#[test]
fn a_login_entered_signed_in_is_used_on_the_instance_and_kept_only_there() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_an_owner(&tmp);
    let instance = Instance::start(&tmp);
    signed_in(&tmp, &instance.url, &token, "pw for the tests")
        .arg("unlock")
        .assert()
        .success();

    // The signed-in machine runs somewhere else; the folder is the Instance's.
    let device = tmp.path().join("device");
    std::fs::create_dir(&device).unwrap();
    signed_in(&tmp, &instance.url, &token, "pw for the tests")
        .current_dir(&device)
        .args(["account", "add", "disk", "local-dir", "--path", "blobs"])
        .assert()
        .success();

    assert!(tmp.path().join("blobs").is_dir());
    assert_eq!(std::fs::read_dir(&device).unwrap().count(), 0);
    assert!(!tmp.path().join("no-home-here").exists());
}

#[test]
fn the_instance_refuses_a_passphrase_change_without_the_current_one() {
    let served = TempDir::new().unwrap();
    let token = drive_with_a_file(&served);
    let instance = Instance::start(&served);
    signed_in(&served, &instance.url, &token, "pw for the tests")
        .arg("unlock")
        .assert()
        .success();

    signed_in(&served, &instance.url, &token, "guessed")
        .env("ZENKUMO_NEW_PASSPHRASE", "taken over by a guess")
        .args(["passphrase", "change"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("wrong Passphrase"));

    drop(instance);
    on_the_box(&served)
        .env("ZENKUMO_PASSPHRASE", "pw for the tests")
        .arg("status")
        .assert()
        .success();
}
