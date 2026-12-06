//! A running Instance, and the CLI on the box and on a signed-in machine,
//! for tests of `zenkumo serve`.

#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};

use assert_cmd::Command;
use assert_cmd::cargo::cargo_bin;
use tempfile::TempDir;

/// The `zenkumo` binary under test: the one in `ZENKUMO_TEST_BIN`, such as
/// a release build about to be shipped, or else this build's.
pub fn zenkumo_bin() -> PathBuf {
    std::env::var_os("ZENKUMO_TEST_BIN").map_or_else(|| cargo_bin("zenkumo"), PathBuf::from)
}

/// Whether `name` cannot run on the binary under test, because it needs the
/// fake Providers only test builds have; says so, for the test to return.
pub fn needs_test_providers(name: &str) -> bool {
    let shipped = std::env::var_os("ZENKUMO_TEST_BIN").is_some();
    if shipped {
        eprintln!("skipped {name}: ZENKUMO_TEST_BIN has no test Providers built in");
    }
    shipped
}

/// The CLI under test.
pub fn zenkumo() -> Command {
    Command::new(zenkumo_bin())
}

/// A running `zenkumo serve`, stopped when dropped.
pub struct Instance {
    child: Child,
    pub url: String,
}

impl Instance {
    pub fn start(tmp: &TempDir) -> Instance {
        Instance::start_with(tmp, &["--listen", "127.0.0.1:0"])
    }

    /// Starts `zenkumo serve` with these arguments.
    pub fn start_with(tmp: &TempDir, args: &[&str]) -> Instance {
        Instance::start_with_env(tmp, args, &[])
    }

    /// Starts `zenkumo serve` with these arguments and environment variables.
    pub fn start_with_env(tmp: &TempDir, args: &[&str], env: &[(&str, &Path)]) -> Instance {
        let child = Process::new(zenkumo_bin())
            .envs(env.iter().copied())
            .env("ZENKUMO_HOME", tmp.path().join("home"))
            .env_remove("ZENKUMO_PASSPHRASE")
            .current_dir(tmp.path())
            .arg("serve")
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Instance::listening(child)
    }

    /// Starts serving a drive with no Users yet; returns the Setup Code
    /// the Instance logs (#212).
    pub fn start_new(tmp: &TempDir) -> (Instance, String) {
        let mut child = Process::new(zenkumo_bin())
            .env("ZENKUMO_HOME", tmp.path().join("home"))
            .env_remove("ZENKUMO_PASSPHRASE")
            .current_dir(tmp.path())
            .args(["serve", "--listen", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let log = BufReader::new(child.stderr.take().unwrap());
        let (code_tx, code_rx) = std::sync::mpsc::channel();
        // Read for as long as the Instance runs: it would fail writing to
        // a closed pipe.
        std::thread::spawn(move || {
            for line in log.lines().map_while(Result::ok) {
                if let Some((_, code)) = line.split_once("Setup Code: ") {
                    let _ = code_tx.send(code.trim().to_owned());
                }
            }
        });
        let instance = Instance::listening(child);
        let code = code_rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the Instance logs a Setup Code");
        (instance, code)
    }

    fn listening(mut child: Child) -> Instance {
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

impl Instance {
    /// Asks the Instance to stop, as systemd or Docker would, and waits.
    #[cfg(unix)]
    pub fn terminate(mut self) -> std::process::ExitStatus {
        let stopped = Process::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(stopped.success());
        self.child.wait().unwrap()
    }
}

impl Drop for Instance {
    /// Stops the Instance cleanly where it can, so that what it ran is
    /// counted in coverage (#83): a killed process writes no profile.
    fn drop(&mut self) {
        #[cfg(unix)]
        if Process::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .is_ok_and(|s| s.success())
        {
            for _ in 0..100 {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The CLI on this machine, working on the box's home directly.
pub fn on_the_box(tmp: &TempDir) -> Command {
    let mut cmd = zenkumo();
    cmd.env("ZENKUMO_HOME", tmp.path().join("home"))
        .env("ZENKUMO_PASSPHRASE", "pw for the tests")
        .current_dir(tmp.path());
    cmd
}

/// The CLI on a signed-in machine, talking to the Instance at `url`; it
/// has no home.
pub fn signed_in(tmp: &TempDir, url: &str, secret: &str, passphrase: &str) -> Command {
    let mut cmd = zenkumo();
    cmd.env("ZENKUMO_HOME", tmp.path().join("no-home-here"))
        .env("ZENKUMO_INSTANCE", url)
        .env("ZENKUMO_TOKEN", secret)
        .env("ZENKUMO_PASSPHRASE", passphrase)
        .current_dir(tmp.path());
    cmd
}

/// The CLI on a machine that has not signed in: `ZENKUMO_INSTANCE` is
/// set, but no `ZENKUMO_TOKEN`, and Sign-ins are kept in a file of the
/// test's own.
pub fn not_signed_in(tmp: &TempDir, url: &str) -> Command {
    let mut cmd = zenkumo();
    cmd.env("ZENKUMO_HOME", tmp.path().join("no-home-here"))
        .env("ZENKUMO_INSTANCE", url)
        .env_remove("ZENKUMO_TOKEN")
        // Never this computer's keychain, nor its own file.
        .env("ZENKUMO_SIGN_INS_FILE", tmp.path().join("sign-ins.json"))
        .env("ZENKUMO_PASSPHRASE", "pw for the tests")
        .current_dir(tmp.path());
    cmd
}

/// The Owner's name and Password in a drive from [`drive_with_an_owner`].
pub const OWNER: &str = "Khanh";
pub const OWNER_PASSWORD: &str = "correct horse battery";

/// A drive whose Owner is signed in on "laptop"; returns that Sign-in's
/// secret. The Owner is made as the Setup Code makes one, without serving.
pub fn drive_with_an_owner(tmp: &TempDir) -> String {
    on_the_box(tmp)
        .args(["init", "--replication-factor", "1"])
        .assert()
        .success();
    zenkumo_core::LockedDrive::open(&tmp.path().join("home"))
        .unwrap()
        .make_owner(OWNER, OWNER_PASSWORD, "laptop")
        .unwrap()
        .expose()
        .to_owned()
}

/// Makes the Owner of the drive in `tmp`, which isn't served yet, an App
/// Password for a file manager, and returns its secret (#210).
pub fn app_password(tmp: &TempDir) -> String {
    zenkumo_core::LockedDrive::open(&tmp.path().join("home"))
        .unwrap()
        .make_app_password(OWNER, "file manager")
        .unwrap()
        .secret
        .expose()
        .to_owned()
}

/// The Basic auth a WebDAV client presents: the Owner's name and an App
/// Password.
pub fn dav_auth(app_password: &str) -> String {
    use base64::Engine;
    let pair = format!("{OWNER}:{app_password}");
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(pair)
    )
}
