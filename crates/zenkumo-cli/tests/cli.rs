use assert_cmd::Command;
use predicates::str::contains;
use tempfile::TempDir;

fn zenkumo(tmp: &TempDir, passphrase: &str) -> Command {
    let mut cmd = Command::cargo_bin("zenkumo").unwrap();
    cmd.env("ZENKUMO_HOME", tmp.path().join("home"))
        .env("ZENKUMO_PASSPHRASE", passphrase)
        .current_dir(tmp.path());
    cmd
}

#[test]
fn init_put_ls_get_mv_rm_end_to_end() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), "hello from disk").unwrap();
    let ok = |args: &[&str]| zenkumo(&tmp, "pw").args(args).assert().success();

    ok(&["init", "--local-dir", "blobs"]);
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
    ok(&["ls", "/"]).stdout("");
}

#[test]
fn wrong_passphrase_fails_with_a_clear_message() {
    let tmp = TempDir::new().unwrap();
    zenkumo(&tmp, "right")
        .args(["init", "--local-dir", "blobs"])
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
    zenkumo(&tmp, "pw")
        .args(["init", "--local-dir", "blobs"])
        .assert()
        .success();

    zenkumo(&tmp, "pw")
        .args(["get", "/nope", "out.txt"])
        .assert()
        .failure()
        .stderr(contains("no such file or folder: /nope"));
    assert!(!tmp.path().join("out.txt").exists());
}
