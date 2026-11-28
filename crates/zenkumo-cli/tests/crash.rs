//! The drive survives a crash at any point (#72): a process killed with
//! SIGKILL partway through a put, a drain, a Repair or a Catalog Snapshot
//! leaves the drive consistent, and running again finishes what it did.
//!
//! The fake Discord holds a chosen upload unanswered, so the process is
//! killed at a known point rather than at whatever moment a timer hits.

mod common;

#[cfg(unix)]
use std::path::Path;
use std::process::{Command as Process, Stdio};

#[cfg(unix)]
use base64::Engine;
#[cfg(unix)]
use common::Instance;
use common::zenkumo_bin;
use predicates::str::contains;
use tempfile::TempDir;
use zenkumo_core::testing::{CHANNEL, FakeDiscord, TOKEN};

/// A file of three Chunks.
const BIG: usize = 20 * 1024 * 1024;

/// The CLI on the box, its Discord Storage Accounts at `discord`.
fn on_the_box(tmp: &TempDir, discord: &FakeDiscord) -> assert_cmd::Command {
    let mut cmd = common::zenkumo();
    cmd.env("ZENKUMO_HOME", tmp.path().join("home"))
        .env("ZENKUMO_PASSPHRASE", "pw")
        .env("ZENKUMO_DISCORD_TOKEN", TOKEN)
        .env("ZENKUMO_DISCORD_API", discord.api())
        .current_dir(tmp.path());
    cmd
}

fn ok(tmp: &TempDir, discord: &FakeDiscord, args: &[&str]) -> String {
    let out = on_the_box(tmp, discord).args(args).assert().success();
    String::from_utf8(out.get_output().stdout.clone()).unwrap()
}

/// Runs `zenkumo args` on the box, and kills it with SIGKILL once it
/// reaches the upload `discord` holds.
fn killed_at_held_upload(
    tmp: &TempDir,
    discord: &FakeDiscord,
    held: zenkumo_core::testing::HeldUpload,
    args: &[&str],
) {
    let mut child = Process::new(zenkumo_bin())
        .env("ZENKUMO_HOME", tmp.path().join("home"))
        .env("ZENKUMO_PASSPHRASE", "pw")
        .env("ZENKUMO_DISCORD_API", discord.api())
        .current_dir(tmp.path())
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    held.wait_until_reached();
    child.kill().unwrap();
    child.wait().unwrap();
    // Discord takes the held upload once released, though the process that
    // sent it is gone: as when it dies before Discord's reply arrives.
    drop(held);
}

/// The Chunk blobs on the fake Discord: every upload but Zenkumo's own
/// Owner Marker and Catalog Snapshots, and the notices of pins.
fn chunk_messages(discord: &FakeDiscord) -> usize {
    discord
        .messages()
        .iter()
        .filter(|m| !m.notice && !m.filename.starts_with("zenkumo-"))
        .count()
}

fn write_big(tmp: &TempDir) {
    let data: Vec<u8> = (0..=250u8).cycle().take(BIG).collect();
    std::fs::write(tmp.path().join("big.bin"), data).unwrap();
}

fn reads_back_big(tmp: &TempDir, discord: &FakeDiscord) {
    ok(tmp, discord, &["get", "/big.bin", "got.bin"]);
    assert!(
        std::fs::read(tmp.path().join("got.bin")).unwrap()
            == std::fs::read(tmp.path().join("big.bin")).unwrap(),
        "big.bin read back other bytes"
    );
    std::fs::remove_file(tmp.path().join("got.bin")).unwrap();
}

fn skipped(name: &str) -> bool {
    common::needs_test_providers(name)
}

#[test]
fn killed_during_a_put_the_file_is_absent_and_its_chunks_are_deleted_later() {
    if skipped("killed_during_a_put_the_file_is_absent_and_its_chunks_are_deleted_later") {
        return;
    }
    let discord = FakeDiscord::start();
    let tmp = TempDir::new().unwrap();
    ok(&tmp, &discord, &["init", "--replication-factor", "1"]);
    ok(
        &tmp,
        &discord,
        &["account", "add", "d", "discord", "--channel", CHANNEL],
    );
    write_big(&tmp);

    // Killed uploading the second of its three Chunks.
    let held = discord.hold_upload("", 2);
    killed_at_held_upload(&tmp, &discord, held, &["put", "big.bin", "/big.bin"]);

    assert_eq!(ok(&tmp, &discord, &["ls", "/"]), "");
    on_the_box(&tmp, &discord)
        .args(["get", "/big.bin", "-"])
        .assert()
        .failure();
    // The next change deletes what the killed put had uploaded.
    std::fs::write(tmp.path().join("small.txt"), "small").unwrap();
    ok(&tmp, &discord, &["put", "small.txt", "/small.txt"]);
    assert_eq!(chunk_messages(&discord), 1, "{:#?}", discord.messages());
}

#[test]
fn killed_during_a_drain_the_drain_finishes_when_run_again() {
    if skipped("killed_during_a_drain_the_drain_finishes_when_run_again") {
        return;
    }
    let discord = FakeDiscord::start();
    let tmp = TempDir::new().unwrap();
    ok(&tmp, &discord, &["init", "--replication-factor", "1"]);
    ok(
        &tmp,
        &discord,
        &["account", "add", "disk", "local-dir", "--path", "disk"],
    );
    write_big(&tmp);
    ok(&tmp, &discord, &["put", "big.bin", "/big.bin"]);
    ok(
        &tmp,
        &discord,
        &["account", "add", "d", "discord", "--channel", CHANNEL],
    );

    // Killed moving the second of the three Chunks off the disk.
    let held = discord.hold_upload("", 2);
    killed_at_held_upload(&tmp, &discord, held, &["account", "rm", "disk"]);

    reads_back_big(&tmp, &discord);
    ok(&tmp, &discord, &["account", "rm", "disk"]);
    assert!(!ok(&tmp, &discord, &["account", "ls"]).contains("disk"));
    std::fs::remove_dir_all(tmp.path().join("disk")).unwrap();
    reads_back_big(&tmp, &discord);
    assert_eq!(chunk_messages(&discord), 3, "{:#?}", discord.messages());
}

#[test]
fn killed_during_a_repair_the_repair_finishes_when_run_again() {
    if skipped("killed_during_a_repair_the_repair_finishes_when_run_again") {
        return;
    }
    let discord = FakeDiscord::start();
    let tmp = TempDir::new().unwrap();
    ok(&tmp, &discord, &["init", "--replication-factor", "1"]);
    ok(
        &tmp,
        &discord,
        &["account", "add", "disk", "local-dir", "--path", "disk"],
    );
    write_big(&tmp);
    ok(&tmp, &discord, &["put", "big.bin", "/big.bin"]);
    ok(
        &tmp,
        &discord,
        &["account", "add", "d", "discord", "--channel", CHANNEL],
    );
    ok(&tmp, &discord, &["config", "replication-factor", "2"]);

    // Killed adding the second of the three new Replicas.
    let held = discord.hold_upload("", 2);
    killed_at_held_upload(&tmp, &discord, held, &["repair"]);

    reads_back_big(&tmp, &discord);
    ok(&tmp, &discord, &["repair"]);
    on_the_box(&tmp, &discord)
        .arg("status")
        .assert()
        .success()
        .stdout(contains("Under-replicated files: 0"));
    // The Replicas are all on Discord now: the disk alone no longer holds the file.
    std::fs::remove_dir_all(tmp.path().join("disk")).unwrap();
    reads_back_big(&tmp, &discord);
    assert_eq!(chunk_messages(&discord), 3, "{:#?}", discord.messages());
}

#[test]
fn killed_while_storing_a_snapshot_restore_finds_the_last_whole_one() {
    if skipped("killed_while_storing_a_snapshot_restore_finds_the_last_whole_one") {
        return;
    }
    let discord = FakeDiscord::start();
    let tmp = TempDir::new().unwrap();
    ok(&tmp, &discord, &["init", "--replication-factor", "1"]);
    ok(
        &tmp,
        &discord,
        &["account", "add", "d", "discord", "--channel", CHANNEL],
    );
    std::fs::write(tmp.path().join("a.txt"), "first").unwrap();
    ok(&tmp, &discord, &["put", "a.txt", "/a.txt"]);

    // The put is in the Catalog; the snapshot after it is cut off.
    std::fs::write(tmp.path().join("b.txt"), "second").unwrap();
    let held = discord.hold_upload("zenkumo-snapshot-", 1);
    killed_at_held_upload(&tmp, &discord, held, &["put", "b.txt", "/b.txt"]);

    std::fs::remove_dir_all(tmp.path().join("home")).unwrap();
    ok(
        &tmp,
        &discord,
        &["restore", "discord", "--channel", CHANNEL],
    );
    assert_eq!(ok(&tmp, &discord, &["get", "/a.txt", "-"]), "first");
}

// Stopping cleanly needs SIGTERM; a test cannot send Windows' Ctrl-C to
// a child process alone.
#[cfg(unix)]
#[test]
fn changes_made_before_an_unclean_stop_reach_a_snapshot_once_running_again() {
    if skipped("changes_made_before_an_unclean_stop_reach_a_snapshot_once_running_again") {
        return;
    }
    let discord = FakeDiscord::start();
    let tmp = TempDir::new().unwrap();
    let token = common::drive_with_a_device(&tmp);
    ok(
        &tmp,
        &discord,
        &["account", "add", "d", "discord", "--channel", CHANNEL],
    );
    let api = discord.api();
    let serve = || {
        let instance = Instance::start_with_env(
            &tmp,
            &["--listen", "127.0.0.1:0"],
            &[("ZENKUMO_DISCORD_API", Path::new(&api))],
        );
        common::on_a_device(&tmp, &instance.url, &token, "pw")
            .arg("unlock")
            .assert()
            .success();
        instance
    };

    // Put well within the quiet time, so no snapshot is taken yet; then
    // the Instance dies with SIGKILL, as on a power cut.
    let instance = serve();
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("laptop:{token}"));
    let put = ureq::put(format!("{}/dav/notes.txt", instance.url))
        .header("Authorization", format!("Basic {auth}"))
        .send("remember the milk")
        .unwrap();
    assert_eq!(put.status(), 201);
    drop(instance);

    // Running again, and stopped cleanly this time.
    assert!(serve().terminate().success());

    std::fs::remove_dir_all(tmp.path().join("home")).unwrap();
    ok(
        &tmp,
        &discord,
        &["restore", "discord", "--channel", CHANNEL],
    );
    assert_eq!(
        ok(&tmp, &discord, &["get", "/notes.txt", "-"]),
        "remember the milk"
    );
}
