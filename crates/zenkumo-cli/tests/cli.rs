mod common;

use assert_cmd::Command;
use predicates::prelude::*;
use predicates::str::contains;
use tempfile::TempDir;

fn zenkumo(tmp: &TempDir, passphrase: &str) -> Command {
    let mut cmd = common::zenkumo();
    cmd.env("ZENKUMO_HOME", tmp.path().join("home"))
        .env("ZENKUMO_PASSPHRASE", passphrase)
        .current_dir(tmp.path());
    cmd
}

#[test]
fn init_put_ls_get_mv_rm_end_to_end() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), "hello from disk").unwrap();
    let ok = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .args(args)
            .assert()
            .success()
    };

    ok(&["init", "--replication-factor", "1"]);
    ok(&["account", "add", "disk", "local-dir", "--path", "blobs"]);
    ok(&["put", "hello.txt", "/docs/hello.txt"]);
    ok(&["ls", "/"]).stdout(contains("docs/"));
    ok(&["ls", "/docs"]).stdout(contains("hello.txt"));
    ok(&["get", "/docs/hello.txt", "out.txt"]);
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("out.txt")).unwrap(),
        "hello from disk"
    );
    ok(&["mv", "/docs/hello.txt", "/hi.txt"]);
    ok(&["get", "/hi.txt", "-"]).stdout("hello from disk");
    ok(&["rm", "/hi.txt"]);
    ok(&["ls", "/"]).stdout("docs/\n");
}

#[test]
fn a_folder_account_given_no_path_is_kept_in_the_instances_home() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), "hello").unwrap();
    let ok = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .args(args)
            .assert()
            .success()
    };

    ok(&["init", "--replication-factor", "1"]);
    ok(&["account", "add", "disk", "local-dir"]);
    ok(&["put", "hello.txt", "/hello.txt"]);

    let storage = tmp.path().join("home").join("storage");
    let folders: Vec<_> = std::fs::read_dir(&storage).unwrap().collect();
    assert_eq!(folders.len(), 1, "one folder, for the one account");
    ok(&["get", "/hello.txt", "-"]).stdout("hello");
}

#[test]
fn wrong_passphrase_fails_with_a_clear_message() {
    let tmp = TempDir::new().unwrap();
    zenkumo(&tmp, "the right passphrase")
        .args(["init", "--replication-factor", "1"])
        .assert()
        .success();

    zenkumo(&tmp, "wrong")
        .args(["ls", "/"])
        .assert()
        .failure()
        .stderr(contains("wrong Passphrase"));
}

#[test]
fn getting_a_missing_file_fails_without_creating_the_output() {
    let tmp = TempDir::new().unwrap();
    zenkumo(&tmp, "pw for the tests")
        .args(["init", "--replication-factor", "1"])
        .assert()
        .success();

    zenkumo(&tmp, "pw for the tests")
        .args(["get", "/nope", "out.txt"])
        .assert()
        .failure()
        .stderr(contains("no such file or folder: /nope"));
    assert!(!tmp.path().join("out.txt").exists());
}

#[test]
fn storage_accounts_can_be_added_listed_edited_and_removed() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), "hello").unwrap();
    let ok = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .args(args)
            .assert()
            .success()
    };
    let fails = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .args(args)
            .assert()
            .failure()
    };

    ok(&["init", "--replication-factor", "1"]);
    fails(&["put", "hello.txt", "/hello.txt"])
        .stderr(contains("only 0 Storage Account(s) can take one"));
    ok(&[
        "account",
        "add",
        "disk",
        "local-dir",
        "--path",
        "blobs",
        "--cap",
        "20MiB",
        "--reserve",
        "1.5MB",
    ]);
    ok(&["put", "hello.txt", "/hello.txt"]);

    // 5 bytes of content plus 41 bytes of encryption overhead.
    let ls = ok(&["account", "ls"]).get_output().stdout.clone();
    let ls = String::from_utf8(ls).unwrap();
    let row: Vec<&str> = ls.lines().nth(1).unwrap().split_whitespace().collect();
    assert_eq!(
        row,
        [
            "disk",
            "local-dir",
            "available",
            "46",
            "B",
            "20.9",
            "MB",
            "1.5",
            "MB",
            "1"
        ],
        "{ls}"
    );

    fails(&["account", "rm", "disk"])
        .stderr(contains("lack the Room for 1 of its Chunk(s)").and(contains("--force")));
    fails(&["account", "rm", "disk", "--force"])
        .stderr(contains("would destroy the last Replica of 1 file(s)"));
    ok(&[
        "account",
        "edit",
        "disk",
        "--name",
        "main",
        "--no-cap",
        "--reserve",
        "0",
    ]);
    // No cap: the folder's Room is its disk's, less the automatic Reserve.
    ok(&["account", "ls"]).stdout(contains("main").and(contains("unlimited").not()));
    ok(&["rm", "/hello.txt"]);
    ok(&["account", "rm", "main"]);
    assert_eq!(
        String::from_utf8(ok(&["account", "ls"]).get_output().stdout.clone())
            .unwrap()
            .lines()
            .count(),
        1,
        "only the header is left"
    );
}

#[test]
fn a_second_instance_needs_take_over_and_then_the_first_stops_writing() {
    let tmp = TempDir::new().unwrap();
    let as_home = |home: &str| {
        let mut cmd = zenkumo(&tmp, "pw for the tests");
        cmd.env("ZENKUMO_HOME", tmp.path().join(home));
        cmd
    };
    let add = ["account", "add", "disk", "local-dir", "--path", "shared"];
    as_home("one")
        .args(["init", "--replication-factor", "1"])
        .assert()
        .success();
    as_home("one").args(add).assert().success();
    as_home("two")
        .args(["init", "--replication-factor", "1"])
        .assert()
        .success();

    as_home("two")
        .args(add)
        .assert()
        .failure()
        .stderr(contains("another Zenkumo Instance").and(contains("--take-over")));
    // It holds the first drive's Catalog Snapshot: taking it over is
    // confirmed first, and with no terminal to ask on, only by --yes.
    as_home("two")
        .args(add)
        .arg("--take-over")
        .assert()
        .failure()
        .stderr(contains("holds another drive's files").and(contains("pass --yes")));
    as_home("two")
        .args(["account", "ls"])
        .assert()
        .success()
        .stdout(contains("disk").not());
    // A Purge of another drive's files is confirmed only by typing the
    // account's name: --yes does not do it.
    as_home("two")
        .args(add)
        .args(["--take-over", "--purge", "--yes"])
        .assert()
        .failure()
        .stderr(contains("typing its name"));
    as_home("two")
        .args(add)
        .args(["--take-over", "--yes"])
        .assert()
        .success();

    as_home("one")
        .args(["account", "ls"])
        .assert()
        .success()
        .stdout(contains("taken over"));
}

#[test]
fn the_replication_factor_defaults_to_two_and_can_be_changed() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("f.txt"), "replicated").unwrap();
    let ok = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .args(args)
            .assert()
            .success()
    };
    let fails = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .args(args)
            .assert()
            .failure()
    };

    ok(&["init"]);
    ok(&["config", "replication-factor"]).stdout("2\n");
    ok(&["account", "add", "a", "local-dir", "--path", "a"]);
    fails(&["put", "f.txt", "/f"]).stderr(contains("only 1 Storage Account(s) can take one"));
    fails(&["config", "replication-factor", "0"]).stderr(contains("at least 1"));

    ok(&["config", "replication-factor", "1"]);
    ok(&["config", "replication-factor"]).stdout("1\n");
    ok(&["put", "f.txt", "/f"]);
    ok(&["get", "/f", "-"]).stdout("replicated");
}

#[test]
fn a_full_account_shows_as_full_and_gets_no_new_replicas() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("f.txt"), "hello").unwrap();
    let ok = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .args(args)
            .assert()
            .success()
    };

    ok(&["init", "--replication-factor", "1"]);
    // A cap smaller than one Chunk: Full from the start.
    ok(&[
        "account",
        "add",
        "small",
        "local-dir",
        "--path",
        "small",
        "--cap",
        "1MB",
    ]);
    ok(&["account", "add", "big", "local-dir", "--path", "big"]);
    ok(&["account", "ls"]).stdout(contains("small\tlocal-dir\tfull\t"));
    ok(&["put", "f.txt", "/f"]);
    ok(&["account", "ls"])
        .stdout(contains("small\tlocal-dir\tfull\t0 B\t"))
        .stdout(contains("big\tlocal-dir\tavailable\t46 B\t"));
}

#[test]
fn lost_accounts_scrub_and_repair_report_under_replicated_files() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("f.txt"), "hello").unwrap();
    let ok = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .args(args)
            .assert()
            .success()
    };
    let fails = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .args(args)
            .assert()
            .failure()
    };

    ok(&["init"]);
    for name in ["a", "b", "c"] {
        ok(&["account", "add", name, "local-dir", "--path", name]);
    }
    ok(&["put", "f.txt", "/f"]);

    fails(&["account", "lost", "a"]).stderr(contains("cannot be undone; pass --yes"));
    ok(&["account", "lost", "a", "--yes"])
        .stdout(contains("1 file(s) Under-replicated; run `zenkumo repair`"));
    ok(&["account", "ls"]).stdout(contains("a\tlocal-dir\tlost\t"));
    ok(&["status"]).stdout("Replication Factor: 2\nUnder-replicated files: 1\nLast Scrub: never\n");
    ok(&["repair"]).stdout(contains(
        "Added 1 Replica(s), removed 0.\nEvery file meets the Replication Factor.",
    ));
    ok(&["status"]).stdout(contains("Under-replicated files: 0\n"));
    ok(&["scrub"]).stdout(contains(
        "Checked 2 Replica(s): 0 missing, 0 corrupt, 0 skipped (Storage Account Unavailable).",
    ));

    // Only one account left: Repair cannot reach factor 2.
    ok(&["account", "lost", "b", "--yes"]);
    fails(&["repair"])
        .stdout(contains("Added 0 Replica(s), removed 0."))
        .stderr(contains("1 file(s) still Under-replicated"));
    std::fs::remove_dir_all(tmp.path().join("c")).unwrap();
    ok(&["scrub"]).stdout(contains("1 skipped"));
}

#[test]
fn removing_an_account_drains_it_unless_forced() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("f.txt"), "hello").unwrap();
    let ok = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .args(args)
            .assert()
            .success()
    };

    ok(&["init"]);
    for name in ["a", "b", "c"] {
        ok(&["account", "add", name, "local-dir", "--path", name]);
    }
    ok(&["put", "f.txt", "/f"]);
    // Placement fills a and b first.
    ok(&["account", "rm", "a"]).stdout("Moved 1 Replica(s) off a.\nStorage Account a removed.\n");
    ok(&["account", "rm", "b", "--force"])
        .stdout("Storage Account b removed.\n1 file(s) Under-replicated; run `zenkumo repair`.\n");
    ok(&["status"]).stdout(contains("Under-replicated files: 1\n"));
    ok(&["get", "/f", "-"]).stdout("hello");
}

#[test]
fn a_lost_catalog_is_restored_from_one_storage_account() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), "hello").unwrap();
    let ok = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .args(args)
            .assert()
            .success()
    };

    ok(&["init", "--replication-factor", "1"]);
    ok(&["account", "add", "a", "local-dir", "--path", "a"]);
    ok(&["account", "add", "b", "local-dir", "--path", "b"]);
    ok(&["put", "hello.txt", "/docs/hello.txt"]);
    std::fs::rename(tmp.path().join("b"), tmp.path().join("b-away")).unwrap();
    ok(&["mv", "/docs/hello.txt", "/hello.txt"]).stderr(contains(
        "warning: the Catalog Snapshot could not be stored on Storage Account(s) b",
    ));
    std::fs::rename(tmp.path().join("b-away"), tmp.path().join("b")).unwrap();
    ok(&["snapshot"]).stderr("");
    std::fs::remove_dir_all(tmp.path().join("home")).unwrap();

    zenkumo(&tmp, "wrong")
        .args(["restore", "local-dir", "--path", "b"])
        .assert()
        .failure()
        .stderr(contains("wrong Passphrase"));
    ok(&["restore", "local-dir", "--path", "b"]).stdout(contains("Restored the Virtual Drive"));
    ok(&["get", "/hello.txt", "-"]).stdout("hello");
    ok(&["account", "ls"]).stdout(contains("a").and(contains("b")));
}

#[test]
fn passphrase_change_relocks_the_drive_and_its_snapshots() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), "hello").unwrap();
    let ok = |args: &[&str]| {
        zenkumo(&tmp, "the old passphrase")
            .args(args)
            .assert()
            .success()
    };
    ok(&["init", "--replication-factor", "1"]);
    ok(&["account", "add", "a", "local-dir", "--path", "a"]);
    ok(&["put", "hello.txt", "/hello.txt"]);

    zenkumo(&tmp, "the old passphrase")
        .env("ZENKUMO_NEW_PASSPHRASE", "the new passphrase")
        .args(["passphrase", "change"])
        .assert()
        .success()
        .stdout(contains("Changed the Passphrase"));

    zenkumo(&tmp, "the old passphrase")
        .args(["ls", "/"])
        .assert()
        .failure()
        .stderr(contains("wrong Passphrase"));
    zenkumo(&tmp, "the new passphrase")
        .args(["get", "/hello.txt", "-"])
        .assert()
        .success()
        .stdout("hello");
    std::fs::remove_dir_all(tmp.path().join("home")).unwrap();
    zenkumo(&tmp, "the new passphrase")
        .args(["restore", "local-dir", "--path", "a"])
        .assert()
        .success();
}

#[test]
fn a_discord_storage_account_stores_files_and_restores_the_drive() {
    use zenkumo_core::testing::{CHANNEL, FakeDiscord, TOKEN};
    // It points the binary at a fake Discord.
    if common::needs_test_providers("a_discord_storage_account_stores_files_and_restores_the_drive")
    {
        return;
    }
    let discord = FakeDiscord::start();
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), "hello").unwrap();
    let ok = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .env("ZENKUMO_DISCORD_TOKEN", TOKEN)
            .env("ZENKUMO_DISCORD_API", discord.api())
            .args(args)
            .assert()
            .success()
    };

    ok(&["init", "--replication-factor", "1"]);
    ok(&["account", "add", "d", "discord", "--channel", CHANNEL]);
    ok(&["put", "hello.txt", "/hello.txt"]);
    ok(&["account", "ls"]).stdout(contains("discord").and(contains("unlimited")));
    discord.expire_links();
    ok(&["get", "/hello.txt", "-"]).stdout("hello");
    std::fs::remove_dir_all(tmp.path().join("home")).unwrap();
    ok(&["restore", "discord", "--channel", CHANNEL]);
    ok(&["get", "/hello.txt", "-"]).stdout("hello");
}

#[test]
fn a_discord_account_needs_a_server_or_a_channel() {
    let tmp = TempDir::new().unwrap();
    zenkumo(&tmp, "pw for the tests")
        .args(["init"])
        .assert()
        .success();

    zenkumo(&tmp, "pw for the tests")
        .env("ZENKUMO_DISCORD_TOKEN", "t")
        .args(["account", "add", "d", "discord"])
        .assert()
        .failure()
        .stderr(contains("discord needs --server or --channel"));
}

#[test]
fn a_discord_account_can_be_a_category_the_bot_makes() {
    use zenkumo_core::testing::{FakeDiscord, GUILD, TOKEN};
    if common::needs_test_providers("a_discord_account_can_be_a_category_the_bot_makes") {
        return;
    }
    let discord = FakeDiscord::start();
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), "hello").unwrap();
    let ok = |args: &[&str]| {
        zenkumo(&tmp, "pw for the tests")
            .env("ZENKUMO_DISCORD_TOKEN", TOKEN)
            .env("ZENKUMO_DISCORD_API", discord.api())
            .args(args)
            .assert()
            .success()
    };

    ok(&["init", "--replication-factor", "1"]);
    ok(&[
        "account",
        "add",
        "d",
        "discord",
        "--server",
        GUILD,
        "--channels",
        "3",
    ]);
    ok(&["put", "hello.txt", "/hello.txt"]);
    ok(&["get", "/hello.txt", "-"]).stdout("hello");

    assert_eq!(discord.channels_in("d").len(), 3);
}

#[test]
fn a_weak_passphrase_is_refused_before_a_drive_is_made() {
    let tmp = TempDir::new().unwrap();
    for (passphrase, said) in [
        ("short", "at least 12 characters"),
        ("passwordpassword", "repeats itself"),
        ("1qaz2wsx3edc", "too common"),
    ] {
        zenkumo(&tmp, passphrase)
            .args(["init", "--replication-factor", "1"])
            .assert()
            .failure()
            .stderr(contains(said));
    }
    assert!(!tmp.path().join("home").exists(), "no drive was made");
}
