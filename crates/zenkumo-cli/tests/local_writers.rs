//! Two local commands writing to one home at once (#88): one waits for the
//! other, so neither deletes what the other is still uploading.

mod common;

use std::process::{Command as Process, Stdio};
use std::time::Duration;

use tempfile::TempDir;
use zenkumo_core::testing::{CHANNEL, FakeDiscord, TOKEN};

/// A file of three Chunks.
const BIG: usize = 20 * 1024 * 1024;

fn on_the_box(tmp: &TempDir, discord: &FakeDiscord) -> Process {
    let mut cmd = Process::new(common::zenkumo_bin());
    cmd.env("ZENKUMO_HOME", tmp.path().join("home"))
        .env("ZENKUMO_PASSPHRASE", "pw for the tests")
        .env("ZENKUMO_DISCORD_TOKEN", TOKEN)
        .env("ZENKUMO_DISCORD_API", discord.api())
        .current_dir(tmp.path());
    cmd
}

fn ok(tmp: &TempDir, discord: &FakeDiscord, args: &[&str]) -> Vec<u8> {
    let out = on_the_box(tmp, discord).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "zenkumo {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
fn a_second_local_writer_waits_for_the_first_and_both_files_read_back() {
    if common::needs_test_providers(
        "a_second_local_writer_waits_for_the_first_and_both_files_read_back",
    ) {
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
    let big: Vec<u8> = (0..=250u8).cycle().take(BIG).collect();
    std::fs::write(tmp.path().join("big.bin"), &big).unwrap();
    std::fs::write(tmp.path().join("small.txt"), "small").unwrap();

    // The first put is partway: one Chunk up, the second still arriving.
    let held = discord.hold_upload("", 2);
    let first = on_the_box(&tmp, &discord)
        .args(["put", "big.bin", "/big.bin"])
        .spawn()
        .unwrap();
    held.wait_until_reached();
    let second = on_the_box(&tmp, &discord)
        .args(["put", "small.txt", "/small.txt"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    drop(held);

    let first = first.wait_with_output().unwrap();
    let second = second.wait_with_output().unwrap();
    assert!(first.status.success() && second.status.success());
    assert!(
        ok(&tmp, &discord, &["get", "/big.bin", "-"]) == big,
        "big.bin read back other bytes"
    );
    assert_eq!(ok(&tmp, &discord, &["get", "/small.txt", "-"]), b"small");
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("waiting for another zenkumo command"),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
}
