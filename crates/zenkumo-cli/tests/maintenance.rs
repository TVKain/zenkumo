//! The Instance looking after the drive on its own while unlocked: Scrub on
//! a schedule, Repair when anything is Under-replicated, and Storage
//! Accounts that come back used again (#54).

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{Instance, drive_with_an_owner, on_the_box, signed_in};
use tempfile::TempDir;

/// The blobs of Chunks in a local-dir Storage Account, which keeps them in
/// subfolders: everything but Zenkumo's own Owner Marker and Catalog
/// Snapshots.
fn chunk_blobs(dir: &Path) -> Vec<PathBuf> {
    let mut blobs: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .flat_map(|sub| std::fs::read_dir(sub).unwrap().map(|e| e.unwrap().path()))
        .filter(|p| {
            !p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("zenkumo-")
        })
        .collect();
    blobs.sort();
    blobs
}

/// `zenkumo status` from the signed-in machine, once `done` holds for it; panics
/// after a while.
fn status_once(
    tmp: &TempDir,
    instance: &Instance,
    token: &str,
    done: impl Fn(&str) -> bool,
) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let out = signed_in(tmp, &instance.url, token, "pw for the tests")
            .arg("status")
            .assert()
            .success();
        let status = String::from_utf8(out.get_output().stdout.clone()).unwrap();
        if done(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "gave up waiting: {status}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn serve_unlocked(tmp: &TempDir, token: &str) -> Instance {
    let instance = Instance::start_with(tmp, &["--listen", "127.0.0.1:0", "--check-every", "1s"]);
    signed_in(tmp, &instance.url, token, "pw for the tests")
        .arg("unlock")
        .assert()
        .success();
    instance
}

#[test]
fn a_scheduled_scrub_shows_in_status_and_repair_follows() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_an_owner(&tmp);
    for name in ["a", "b", "c"] {
        on_the_box(&tmp)
            .args(["account", "add", name, "local-dir", "--path", name])
            .assert()
            .success();
    }
    on_the_box(&tmp)
        .args(["config", "replication-factor", "2"])
        .assert()
        .success();
    on_the_box(&tmp)
        .args(["put", "-", "/notes.txt"])
        .write_stdin("remember the milk")
        .assert()
        .success();
    // Someone deletes one of its two Replicas.
    let holder = ["a", "b", "c"]
        .into_iter()
        .map(|name| tmp.path().join(name))
        .find(|dir| !chunk_blobs(dir).is_empty())
        .unwrap();
    std::fs::remove_file(&chunk_blobs(&holder)[0]).unwrap();

    let instance = serve_unlocked(&tmp, &token);

    // This drive was never scrubbed, so the first Scrub is due at once.
    let status = status_once(&tmp, &instance, &token, |s| {
        !s.contains("Last Scrub: never") && s.contains("Under-replicated files: 0")
    });
    assert!(
        status.contains("1 missing, 0 corrupt, 0 skipped"),
        "{status}"
    );
    let replicas: usize = ["a", "b", "c"]
        .into_iter()
        .map(|name| chunk_blobs(&tmp.path().join(name)).len())
        .sum();
    assert_eq!(replicas, 2, "Repair made a new Replica");
}

#[test]
fn a_storage_account_that_comes_back_is_used_again_without_a_restart() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_an_owner(&tmp);
    on_the_box(&tmp)
        .args(["account", "add", "disk", "local-dir", "--path", "disk"])
        .assert()
        .success();
    let away = tmp.path().join("disk-away");
    std::fs::rename(tmp.path().join("disk"), &away).unwrap();

    let instance = serve_unlocked(&tmp, &token);
    let ls = || {
        let out = signed_in(&tmp, &instance.url, &token, "pw for the tests")
            .args(["account", "ls"])
            .assert()
            .success();
        String::from_utf8(out.get_output().stdout.clone()).unwrap()
    };
    assert!(ls().contains("unavailable"), "{}", ls());

    std::fs::rename(&away, tmp.path().join("disk")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while ls().contains("unavailable") {
        assert!(Instant::now() < deadline, "still Unavailable: {}", ls());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ls().contains("available"), "{}", ls());
}

#[test]
fn status_on_the_box_shows_the_last_scrub_too() {
    let tmp = TempDir::new().unwrap();
    drive_with_an_owner(&tmp);
    on_the_box(&tmp)
        .arg("status")
        .assert()
        .success()
        .stdout(predicates::str::contains("Last Scrub: never"));
    on_the_box(&tmp).arg("scrub").assert().success();
    on_the_box(&tmp)
        .arg("status")
        .assert()
        .success()
        .stdout(predicates::str::contains(
            "Last Scrub: just now: checked 0 Replica(s): 0 missing, 0 corrupt, 0 skipped.",
        ));
}

#[test]
fn the_schedule_takes_durations_like_7d_and_refuses_nonsense() {
    let tmp = TempDir::new().unwrap();
    for bad in ["0d", "7", "1 fortnight"] {
        on_the_box(&tmp)
            .args(["serve", "--scrub-every", bad])
            .assert()
            .failure()
            .stderr(predicates::str::contains("--scrub-every"));
    }
}
