//! The real box, for `zenkumo install`: files, systemd, Docker and Tailscale.

use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use zenkumo_core::Drive;
use zenkumo_instance::{About, Client};

use super::{Machine, OnPort, Scope, Step, Version};

pub struct RealMachine;

/// Runs `program`, giving its output if it ran and succeeded.
fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn must(program: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .status()
        .with_context(|| format!("running {program}"))?;
    if !status.success() {
        bail!("`{program} {}` failed", args.join(" "));
    }
    Ok(())
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap_or_default()
}

/// Whether this process runs as root.
pub fn is_root() -> bool {
    output("id", &["-u"]).is_some_and(|id| id.trim() == "0")
}

impl Machine for RealMachine {
    fn has_systemd(&self) -> bool {
        // As sd_booted(3) checks.
        Path::new("/run/systemd/system").is_dir()
    }

    fn read(&self, path: &Path) -> Option<String> {
        fs::read_to_string(path).ok()
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn holds_instance(&self, folder: &Path) -> bool {
        folder.join("catalog.db").exists()
    }

    fn version_of(&self, binary: &Path) -> Option<Version> {
        Version::parse(&output(text(binary), &["--version"])?)
    }

    fn docker_zenkumo(&self) -> Option<String> {
        let running = output("docker", &["ps", "--format", "{{.Names}}\t{{.Image}}"])?;
        running.lines().find_map(|line| {
            let (name, image) = line.split_once('\t')?;
            image.contains("zenkumo").then(|| name.to_owned())
        })
    }

    fn on_port(&self, listen: SocketAddr) -> OnPort {
        if TcpStream::connect_timeout(&listen, Duration::from_secs(1)).is_err() {
            return OnPort::Nothing;
        }
        match Client::about(&format!("http://{listen}"), true) {
            Ok(about) => OnPort::Zenkumo(about),
            Err(_) => OnPort::Other,
        }
    }

    fn tailscale_ip(&self) -> Option<IpAddr> {
        output("tailscale", &["ip", "-4"])?
            .lines()
            .find_map(|l| l.trim().parse().ok())
    }

    fn env_home(&self) -> Option<PathBuf> {
        std::env::var_os("ZENKUMO_HOME").map(PathBuf::from)
    }

    fn this_binary(&self) -> Result<PathBuf> {
        Ok(std::env::current_exe()?)
    }

    fn check_format(&self, home: &Path) -> Result<(), String> {
        Drive::check_format(home).map_err(|e| e.to_string())
    }

    fn ask(&self, question: &str, choices: &[String]) -> Option<usize> {
        if !io::stdin().is_terminal() {
            return None;
        }
        println!("{question}");
        for (i, choice) in choices.iter().enumerate() {
            println!("  {}. {choice}", i + 1);
        }
        loop {
            print!("Choose 1-{}: ", choices.len());
            io::stdout().flush().ok()?;
            let mut answer = String::new();
            if io::stdin().lock().read_line(&mut answer).ok()? == 0 {
                return None;
            }
            if let Ok(n) = answer.trim().parse::<usize>()
                && (1..=choices.len()).contains(&n)
            {
                return Some(n - 1);
            }
        }
    }

    fn type_in(&self, prompt: &str) -> Option<String> {
        if !io::stdin().is_terminal() {
            return None;
        }
        print!("{prompt}");
        io::stdout().flush().ok()?;
        let mut answer = String::new();
        io::stdin().lock().read_line(&mut answer).ok()?;
        Some(answer.trim_end_matches(['\r', '\n']).to_owned())
    }

    fn run(&self, step: &Step) -> Result<()> {
        match step {
            Step::AddUser => {
                if output("id", &["-u", "zenkumo"]).is_none() {
                    must(
                        "useradd",
                        &[
                            "--system",
                            "--home-dir",
                            super::SYSTEM_HOME,
                            "--shell",
                            "/usr/sbin/nologin",
                            "zenkumo",
                        ],
                    )?;
                }
                Ok(())
            }
            Step::Copy { from, to } => {
                if let Some(parent) = to.parent() {
                    fs::create_dir_all(parent)?;
                }
                // Beside it, then renamed over it: a running binary can't be
                // written to, but can be replaced.
                let fresh = super::with_suffix(to, ".new");
                fs::copy(from, &fresh)
                    .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
                fs::rename(&fresh, to)?;
                Ok(())
            }
            Step::CopyFolder { from, to } => must("cp", &["-a", text(from), text(to)]),
            Step::Move { from, to } => Ok(fs::rename(from, to)?),
            Step::Write { path, text } => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                Ok(fs::write(path, text)?)
            }
            Step::Own { folder } => {
                fs::create_dir_all(folder)?;
                must("chown", &["-R", "zenkumo:zenkumo", text(folder)])
            }
            Step::Remove { path } => Ok(fs::remove_file(path)?),
            Step::RemoveFolder { folder } => Ok(fs::remove_dir_all(folder)?),
            Step::Systemctl(args) => {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                must("systemctl", &args)
            }
        }
    }

    fn wait_for(&self, listen: SocketAddr, version: Version, within: Duration) -> Option<About> {
        let until = Instant::now() + within;
        while Instant::now() < until {
            if let OnPort::Zenkumo(about) = self.on_port(listen)
                && Version::parse(&about.version) == Some(version)
            {
                return Some(about);
            }
            thread::sleep(Duration::from_millis(300));
        }
        None
    }

    fn setup_code(&self, scope: Scope) -> Option<String> {
        let user: &[&str] = match scope {
            Scope::System => &[],
            Scope::User => &["--user"],
        };
        // Only this run's log: an earlier one's Setup Code is spent.
        let show = [user, &["show", "-p", "InvocationID", "--value", "zenkumo"]].concat();
        let invocation = output("systemctl", &show)?.trim().to_owned();
        let only_it = format!("_SYSTEMD_INVOCATION_ID={invocation}");
        let read = [user, &[only_it.as_str(), "-o", "cat", "--no-pager"]].concat();
        // journald may take a moment to have the line.
        for _ in 0..10 {
            let code = output("journalctl", &read)?
                .lines()
                .rev()
                .find_map(|l| l.split_once("Setup Code: "))
                .map(|(_, code)| code.trim().to_owned());
            if code.is_some() {
                return code;
            }
            thread::sleep(Duration::from_millis(300));
        }
        None
    }

    fn say(&self, line: &str) {
        println!("{line}");
    }
}
