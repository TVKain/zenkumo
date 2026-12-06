//! Signing in from the CLI, and looking after Users, Sign-ins and App
//! Passwords on an Instance (#212, ADR 0013). These tests take the
//! Sign-in secret with `--print-token` and give it back in
//! `ZENKUMO_TOKEN`, as a script does, so the OS keychain is never touched.

mod common;

use assert_cmd::Command;
use common::{
    Instance, OWNER, OWNER_PASSWORD, dav_auth, drive_with_an_owner, not_signed_in, signed_in,
};
use tempfile::TempDir;

const PASSWORD: &str = "a long enough password";

fn stdout(command: &mut Command) -> String {
    let output = command.output().unwrap();
    let out = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{out}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    out
}

fn stderr_of_failure(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(!output.status.success(), "it worked");
    String::from_utf8(output.stderr).unwrap()
}

/// Signs `user` in on `machine` and returns the Sign-in secret.
fn log_in(tmp: &TempDir, url: &str, user: &str, password: &str, machine: &str) -> String {
    stdout(
        not_signed_in(tmp, url)
            .args([
                "login",
                "--user",
                user,
                "--machine",
                machine,
                "--print-token",
            ])
            .env("ZENKUMO_PASSWORD", password),
    )
    .trim()
    .to_owned()
}

/// A served drive, its Owner signed in on "laptop".
fn served(tmp: &TempDir) -> (Instance, String) {
    let token = drive_with_an_owner(tmp);
    (Instance::start(tmp), token)
}

fn as_user(tmp: &TempDir, url: &str, token: &str) -> Command {
    signed_in(tmp, url, token, "pw for the tests")
}

/// Whether the Instance still knows `token`.
fn signed_in_still(tmp: &TempDir, url: &str, token: &str) -> bool {
    as_user(tmp, url, token)
        .args(["sign-in", "list"])
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn setup_makes_the_owner_with_the_setup_code_then_login_signs_in_again() {
    let tmp = TempDir::new().unwrap();
    // No drive yet: setting up creates it (ADR 0014).
    let (instance, code) = Instance::start_new(&tmp);
    let url = &instance.url;

    let wrong = stderr_of_failure(
        not_signed_in(&tmp, url)
            .args(["setup", "--user", "Khanh", "--print-token"])
            .env("ZENKUMO_SETUP_CODE", "AAAA-BBBB-CCCC-DDDD")
            .env("ZENKUMO_NEW_PASSWORD", PASSWORD),
    );
    assert!(wrong.contains("Setup Code"), "{wrong}");
    // Wrong Setup Codes are slowed: wait that out.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let token = stdout(
        not_signed_in(&tmp, url)
            .args([
                "setup",
                "--user",
                "Khanh",
                "--machine",
                "laptop",
                "--print-token",
            ])
            .env("ZENKUMO_SETUP_CODE", &code)
            .env("ZENKUMO_NEW_PASSWORD", PASSWORD),
    );

    let listed = stdout(as_user(&tmp, url, token.trim()).args(["sign-in", "list"]));
    assert!(listed.starts_with("laptop\t"), "{listed}");
    assert!(listed.trim_end().ends_with("this machine"), "{listed}");
    let refused = stderr_of_failure(
        not_signed_in(&tmp, url)
            .args(["login", "--user", "khanh", "--print-token"])
            .env("ZENKUMO_PASSWORD", "not the password at all"),
    );
    assert!(refused.contains("Password"), "{refused}");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let phone = log_in(&tmp, url, "khanh", PASSWORD, "phone");
    assert!(signed_in_still(&tmp, url, &phone));
}

#[test]
fn without_a_sign_in_the_cli_says_to_log_in() {
    let tmp = TempDir::new().unwrap();
    let (instance, _) = served(&tmp);

    let said = stderr_of_failure(not_signed_in(&tmp, &instance.url).args(["sign-in", "list"]));

    assert!(said.contains("zenkumo login"), "{said}");
}

#[test]
fn with_no_keychain_the_sign_in_is_kept_in_a_file_only_the_user_can_read() {
    let tmp = TempDir::new().unwrap();
    let (instance, _) = served(&tmp);
    let file = tmp.path().join("sign-ins.json");

    let said = stdout(
        not_signed_in(&tmp, &instance.url)
            .args(["login", "--user", OWNER, "--machine", "server"])
            .env("ZENKUMO_PASSWORD", OWNER_PASSWORD),
    );
    assert!(said.contains("readable only by you"), "{said}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let listed = stdout(not_signed_in(&tmp, &instance.url).args(["sign-in", "list"]));
    assert!(listed.contains("server"), "{listed}");

    stdout(not_signed_in(&tmp, &instance.url).arg("logout"));
    assert!(!file.exists(), "the file goes with its last Sign-in");
}

#[cfg(unix)]
#[test]
fn a_sign_ins_file_others_can_read_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new().unwrap();
    let (instance, _) = served(&tmp);
    stdout(
        not_signed_in(&tmp, &instance.url)
            .args(["login", "--user", OWNER])
            .env("ZENKUMO_PASSWORD", OWNER_PASSWORD),
    );
    let file = tmp.path().join("sign-ins.json");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();

    let said = stderr_of_failure(not_signed_in(&tmp, &instance.url).args(["sign-in", "list"]));

    assert!(said.contains("chmod 600"), "{said}");
}

#[test]
fn an_admin_adds_and_removes_users_but_nothing_they_do_reaches_the_owner() {
    let tmp = TempDir::new().unwrap();
    let (instance, owner) = served(&tmp);
    let url = &instance.url;

    stdout(
        as_user(&tmp, url, &owner)
            .args(["user", "add", "Ana"])
            .env("ZENKUMO_NEW_PASSWORD", PASSWORD),
    );
    let ana = log_in(&tmp, url, "Ana", PASSWORD, "phone");
    assert_eq!(
        stdout(as_user(&tmp, url, &ana).args(["user", "list"])),
        "Ana\tadmin\nKhanh\towner\n"
    );
    for refused in [
        &["user", "remove", OWNER][..],
        &["user", "hand-over", "Ana"],
        &["sign-in", "sign-out", "laptop", "--user", OWNER],
    ] {
        let why = stderr_of_failure(as_user(&tmp, url, &ana).args(refused));
        assert!(why.contains("Owner"), "{refused:?}: {why}");
    }
    assert!(signed_in_still(&tmp, url, &owner));

    stdout(as_user(&tmp, url, &owner).args(["user", "hand-over", "Ana"]));
    assert_eq!(
        stdout(as_user(&tmp, url, &owner).args(["user", "list"])),
        "Ana\towner\nKhanh\tadmin\n"
    );
    stdout(as_user(&tmp, url, &ana).args(["user", "remove", OWNER]));
    assert!(!signed_in_still(&tmp, url, &owner));
}

#[test]
fn changing_or_resetting_a_password_signs_out_and_logout_ends_this_sign_in() {
    let tmp = TempDir::new().unwrap();
    let (instance, laptop) = served(&tmp);
    let url = &instance.url;
    let phone = log_in(&tmp, url, OWNER, OWNER_PASSWORD, "phone");

    stdout(
        as_user(&tmp, url, &phone)
            .args(["password", "change"])
            .env("ZENKUMO_PASSWORD", OWNER_PASSWORD)
            .env("ZENKUMO_NEW_PASSWORD", PASSWORD),
    );
    assert!(!signed_in_still(&tmp, url, &laptop));
    assert!(signed_in_still(&tmp, url, &phone));

    stdout(
        as_user(&tmp, url, &phone)
            .args(["user", "add", "Ana"])
            .env("ZENKUMO_NEW_PASSWORD", PASSWORD),
    );
    let ana = log_in(&tmp, url, "Ana", PASSWORD, "tablet");
    stdout(
        as_user(&tmp, url, &phone)
            .args(["user", "reset-password", "Ana"])
            .env("ZENKUMO_NEW_PASSWORD", "set by the Owner, long enough"),
    );
    assert!(!signed_in_still(&tmp, url, &ana));
    log_in(&tmp, url, "Ana", "set by the Owner, long enough", "tablet");

    stdout(as_user(&tmp, url, &phone).arg("logout"));
    assert!(!signed_in_still(&tmp, url, &phone));
}

#[test]
fn sign_ins_are_listed_and_signed_out_by_machine_or_everywhere() {
    let tmp = TempDir::new().unwrap();
    let (instance, laptop) = served(&tmp);
    let url = &instance.url;
    let phone = log_in(&tmp, url, OWNER, OWNER_PASSWORD, "phone");

    let listed = stdout(as_user(&tmp, url, &laptop).args(["sign-in", "list"]));
    let machines: Vec<&str> = listed
        .lines()
        .map(|l| l.split('\t').next().unwrap())
        .collect();
    assert_eq!(machines.len(), 2, "{listed}");
    assert!(machines.contains(&"laptop") && machines.contains(&"phone"));

    stdout(as_user(&tmp, url, &laptop).args(["sign-in", "sign-out", "phone"]));
    assert!(!signed_in_still(&tmp, url, &phone));
    assert!(signed_in_still(&tmp, url, &laptop));
    stdout(as_user(&tmp, url, &laptop).args(["sign-in", "sign-out", "--everywhere"]));
    assert!(!signed_in_still(&tmp, url, &laptop));
}

#[test]
fn an_app_password_is_shown_once_listed_and_revoked() {
    let tmp = TempDir::new().unwrap();
    let (instance, owner) = served(&tmp);
    let url = &instance.url;

    let secret = stdout(as_user(&tmp, url, &owner).args(["app-password", "add", "Finder"]));
    let secret = secret.trim();
    assert_ne!(dav_status(url, secret), 401);
    let listed = stdout(as_user(&tmp, url, &owner).args(["app-password", "list"]));
    assert!(listed.starts_with("Finder\t"), "{listed}");

    stdout(as_user(&tmp, url, &owner).args(["app-password", "revoke", "Finder"]));
    assert_eq!(dav_status(url, secret), 401);
    assert_eq!(
        stdout(as_user(&tmp, url, &owner).args(["app-password", "list"])),
        ""
    );
}

/// What the Instance answers a WebDAV client using the Owner's name and
/// `app_password`.
fn dav_status(url: &str, app_password: &str) -> u16 {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    agent
        .get(format!("{url}/dav/"))
        .header("Authorization", dav_auth(app_password))
        .call()
        .unwrap()
        .status()
        .as_u16()
}
