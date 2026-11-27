//! A running Instance, and the CLI on the box and on a Device, for tests
//! of `zenkumo serve`.

#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command as Process, Stdio};

use assert_cmd::Command;
use assert_cmd::cargo::cargo_bin;
use tempfile::TempDir;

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
        let mut child = Process::new(cargo_bin("zenkumo"))
            .env("ZENKUMO_HOME", tmp.path().join("home"))
            .env_remove("ZENKUMO_PASSPHRASE")
            .current_dir(tmp.path())
            .arg("serve")
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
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
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The CLI on this machine, working on the box's home directly.
pub fn on_the_box(tmp: &TempDir) -> Command {
    let mut cmd = Command::cargo_bin("zenkumo").unwrap();
    cmd.env("ZENKUMO_HOME", tmp.path().join("home"))
        .env("ZENKUMO_PASSPHRASE", "pw")
        .current_dir(tmp.path());
    cmd
}

/// The CLI on a Device, talking to the Instance at `url`; it has no home.
pub fn on_a_device(tmp: &TempDir, url: &str, token: &str, passphrase: &str) -> Command {
    let mut cmd = Command::cargo_bin("zenkumo").unwrap();
    cmd.env("ZENKUMO_HOME", tmp.path().join("no-home-here"))
        .env("ZENKUMO_INSTANCE", url)
        .env("ZENKUMO_DEVICE_TOKEN", token)
        .env("ZENKUMO_PASSPHRASE", passphrase)
        .current_dir(tmp.path());
    cmd
}

/// A drive with one Device, "laptop"; returns its Device Token.
pub fn drive_with_a_device(tmp: &TempDir) -> String {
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
