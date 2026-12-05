//! `zenkumo install`: sets up this box's Instance as a systemd service, or
//! notices the one already there and reports, upgrades or refuses (ADR 0015).
//!
//! It looks first ([`look`]), decides from what it found ([`decide`]), and
//! acts only through a [`Machine`], which the tests fake.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use zenkumo_instance::{About, InstanceState};

pub mod machine;
mod uninstall;

pub use uninstall::uninstall;

/// The port an Instance listens on unless told otherwise.
const PORT: u16 = 7878;
/// How long a new or upgraded Instance has to answer before it is taken
/// to have failed.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(30);
/// The unit shipped in `packaging/`, which a system install writes.
const SYSTEM_UNIT: &str = include_str!("../../../packaging/zenkumo.service");
const SYSTEM_HOME: &str = "/var/lib/zenkumo";
const SYSTEM_EXEC: &str = "ExecStart=/usr/local/bin/zenkumo serve --listen 127.0.0.1:7878";
const SYSTEM_ENV: &str = "Environment=ZENKUMO_HOME=/var/lib/zenkumo";
const SYSTEM_STATE: &str = "StateDirectory=zenkumo\nStateDirectoryMode=0700";

/// A Zenkumo release's version, like 1.5.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    /// Reads `1.5.0`, or what `zenkumo --version` prints: `zenkumo 1.5.0`.
    pub fn parse(text: &str) -> Option<Version> {
        let word = text.split_whitespace().last()?;
        let mut parts = word.trim_start_matches('v').splitn(3, '.');
        let mut next = || -> Option<u64> {
            let part = parts.next()?;
            let digits = part.split(|c: char| !c.is_ascii_digit()).next()?;
            digits.parse().ok()
        };
        Some(Version(next()?, next()?, next()?))
    }

    /// This binary's own version.
    pub fn ours() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("a valid package version")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// A service for the whole box, or for the one user running the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    System,
    User,
}

/// Where a service of one [`Scope`] keeps its binary, unit and Instance folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub scope: Scope,
    pub binary: PathBuf,
    pub unit_file: PathBuf,
    pub home: PathBuf,
}

impl Layout {
    pub fn system() -> Layout {
        Layout {
            scope: Scope::System,
            binary: PathBuf::from("/usr/local/bin/zenkumo"),
            unit_file: PathBuf::from("/etc/systemd/system/zenkumo.service"),
            home: PathBuf::from(SYSTEM_HOME),
        }
    }

    /// In the user's own folders, like `~/.local/bin` and `~/.local/share`.
    pub fn user() -> Result<Layout> {
        let (Some(home_dir), Some(config), Some(data)) =
            (dirs::home_dir(), dirs::config_dir(), dirs::data_dir())
        else {
            bail!("cannot find your home folder");
        };
        Ok(Layout {
            scope: Scope::User,
            binary: dirs::executable_dir()
                .unwrap_or_else(|| home_dir.join(".local/bin"))
                .join("zenkumo"),
            unit_file: config.join("systemd/user/zenkumo.service"),
            home: data.join("zenkumo"),
        })
    }

    /// `systemctl`, with `--user` for a user's service.
    fn systemctl(&self, args: &[&str]) -> Step {
        let mut all = Vec::new();
        if self.scope == Scope::User {
            all.push("--user".to_owned());
        }
        all.extend(args.iter().map(|&a| a.to_owned()));
        Step::Systemctl(all)
    }
}

/// What the service's unit says: which binary runs, where, and serving which folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub binary: PathBuf,
    pub listen: SocketAddr,
    pub home: PathBuf,
}

impl Unit {
    /// Reads a unit `zenkumo install` wrote, or one made from the sample.
    pub fn parse(text: &str, layout: &Layout) -> Option<Unit> {
        let exec = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("ExecStart="))?;
        let mut words = exec.split_whitespace();
        let binary = PathBuf::from(words.next()?);
        let words: Vec<&str> = words.collect();
        let listen = words
            .iter()
            .position(|&w| w == "--listen")
            .and_then(|i| words.get(i + 1))
            .and_then(|a| a.parse().ok())
            .unwrap_or_else(|| local(PORT));
        let home = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("Environment=ZENKUMO_HOME="))
            .map_or_else(|| layout.home.clone(), PathBuf::from);
        Some(Unit {
            binary,
            listen,
            home,
        })
    }

    /// The unit file for this service.
    pub fn render(&self, scope: Scope) -> String {
        let exec = format!(
            "ExecStart={} serve --listen {}{}",
            self.binary.display(),
            self.listen,
            if self.listen.ip().is_loopback() {
                ""
            } else {
                // Only ever a Tailscale address, which WireGuard encrypts.
                " --allow-plain-http"
            }
        );
        match scope {
            Scope::System => {
                let mut unit = SYSTEM_UNIT
                    .split_once("\n[Unit]")
                    .map_or(SYSTEM_UNIT.to_owned(), |(_, rest)| format!("[Unit]{rest}"))
                    .replace(SYSTEM_EXEC, &exec);
                if self.home != Path::new(SYSTEM_HOME) {
                    unit = unit
                        .replace(
                            SYSTEM_ENV,
                            &format!("Environment=ZENKUMO_HOME={}", self.home.display()),
                        )
                        .replace(
                            SYSTEM_STATE,
                            &format!("ReadWritePaths={}", self.home.display()),
                        );
                }
                format!("# Written by `zenkumo install`.\n{unit}")
            }
            Scope::User => format!(
                "# Written by `zenkumo install --user`.\n\
                 [Unit]\n\
                 Description=Zenkumo Instance\n\
                 \n\
                 [Service]\n\
                 Environment=ZENKUMO_HOME={home}\n\
                 {exec}\n\
                 Restart=on-failure\n\
                 RestartSec=5\n\
                 NoNewPrivileges=yes\n\
                 \n\
                 [Install]\n\
                 WantedBy=default.target\n",
                home = self.home.display()
            ),
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.listen)
    }
}

fn local(port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
}

/// What answers on the port the Instance would listen on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnPort {
    Nothing,
    Zenkumo(About),
    /// Something that isn't a Zenkumo from 1.5 on.
    Other,
}

/// One change `zenkumo install` makes to the box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// The system user the system service runs as.
    AddUser,
    /// Copies a file into place, replacing what is there all at once.
    Copy {
        from: PathBuf,
        to: PathBuf,
    },
    CopyFolder {
        from: PathBuf,
        to: PathBuf,
    },
    Move {
        from: PathBuf,
        to: PathBuf,
    },
    Write {
        path: PathBuf,
        text: String,
    },
    /// Gives a folder to the system service's user.
    Own {
        folder: PathBuf,
    },
    Systemctl(Vec<String>),
    /// Removes a file, for `zenkumo uninstall`.
    Remove {
        path: PathBuf,
    },
    /// Removes a folder and everything in it: only the Instance folder,
    /// for `zenkumo uninstall --purge`, once the user typed its path.
    RemoveFolder {
        folder: PathBuf,
    },
}

/// The box `zenkumo install` looks at and changes.
pub trait Machine {
    fn has_systemd(&self) -> bool;
    fn read(&self, path: &Path) -> Option<String>;
    fn exists(&self, path: &Path) -> bool;
    /// Whether `folder` holds an Instance's drive.
    fn holds_instance(&self, folder: &Path) -> bool;
    /// What `<binary> --version` says.
    fn version_of(&self, binary: &Path) -> Option<Version>;
    /// The name of a running Docker container with a Zenkumo image.
    fn docker_zenkumo(&self) -> Option<String>;
    fn on_port(&self, listen: SocketAddr) -> OnPort;
    fn tailscale_ip(&self) -> Option<IpAddr>;
    /// `ZENKUMO_HOME`, if set.
    fn env_home(&self) -> Option<PathBuf>;
    /// The running binary.
    fn this_binary(&self) -> Result<PathBuf>;
    /// Whether this binary reads the Instance folder `home`: why not, if not.
    fn check_format(&self, home: &Path) -> Result<(), String>;
    /// Asks the user to pick one of `choices`; `None` with no one to ask.
    fn ask(&self, question: &str, choices: &[String]) -> Option<usize>;
    /// Asks the user to type something; `None` with no one to ask.
    fn type_in(&self, prompt: &str) -> Option<String>;
    fn run(&self, step: &Step) -> Result<()>;
    /// Waits for the Instance at `listen` to answer as `version`.
    fn wait_for(&self, listen: SocketAddr, version: Version, within: Duration) -> Option<About>;
    /// The latest Setup Code the service logged.
    fn setup_code(&self, scope: Scope) -> Option<String>;
    fn say(&self, line: &str);
}

/// What is on the box already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub systemd: bool,
    pub unit: Option<Unit>,
    /// The version the service runs: as it answers, else its binary's.
    pub running: Option<Version>,
    pub docker: Option<String>,
    pub on_port: OnPort,
}

pub fn look(machine: &dyn Machine, layout: &Layout, listen: SocketAddr) -> Found {
    let unit = machine
        .read(&layout.unit_file)
        .and_then(|text| Unit::parse(&text, layout));
    let on_port = machine.on_port(unit.as_ref().map_or(listen, |u| u.listen));
    let running = match (&unit, &on_port) {
        (None, _) => None,
        (Some(_), OnPort::Zenkumo(about)) => Version::parse(&about.version),
        (Some(unit), _) => machine.version_of(&unit.binary),
    };
    Found {
        systemd: machine.has_systemd(),
        unit,
        running,
        docker: machine.docker_zenkumo(),
        on_port,
    }
}

/// What to do about what was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Run by Docker: upgraded with Compose, not here.
    Docker(String),
    NoSystemd,
    /// Something not run by this service listens where it would.
    PortTaken(String),
    Fresh,
    Installed(Version),
    /// The service runs an older version, or one whose binary is gone.
    Upgrade(Option<Version>),
    Newer(Version),
}

pub fn decide(found: &Found, ours: Version) -> Verdict {
    if let (Some(container), None) = (&found.docker, &found.unit) {
        return Verdict::Docker(container.clone());
    }
    if !found.systemd {
        return Verdict::NoSystemd;
    }
    if found.unit.is_some() {
        return match found.running {
            Some(theirs) if theirs == ours => Verdict::Installed(theirs),
            Some(theirs) if theirs > ours => Verdict::Newer(theirs),
            theirs => Verdict::Upgrade(theirs),
        };
    }
    match &found.on_port {
        OnPort::Nothing => Verdict::Fresh,
        OnPort::Zenkumo(about) => Verdict::PortTaken(format!(
            "a Zenkumo {} this command didn't set up",
            about.version
        )),
        OnPort::Other => Verdict::PortTaken("something else".to_owned()),
    }
}

/// What the user asked of `zenkumo install`.
#[derive(Debug, Clone, Default)]
pub struct Asked {
    pub listen: Option<SocketAddr>,
    /// The Instance folder, chosen up front.
    pub home: Option<PathBuf>,
    /// Upgrade without asking, and keep the defaults otherwise.
    pub yes: bool,
}

/// Sets up, upgrades, or reports on this box's Instance service.
pub fn install(machine: &dyn Machine, layout: &Layout, asked: &Asked, ours: Version) -> Result<()> {
    let listen = asked.listen.unwrap_or_else(|| local(PORT));
    let found = look(machine, layout, listen);
    match decide(&found, ours) {
        Verdict::Docker(container) => {
            machine.say(&format!(
                "Zenkumo runs here in Docker, in the container {container}. Upgrade it with Docker Compose: `docker compose pull && docker compose up -d`. Nothing was changed."
            ));
            Ok(())
        }
        Verdict::NoSystemd => bail!(
            "this box has no systemd to run the Instance as a service; run it with Docker Compose instead, see packaging/compose.yaml"
        ),
        Verdict::PortTaken(what) => bail!(
            "{what} already listens on {listen}; stop it, or pass --listen with another address"
        ),
        Verdict::Newer(theirs) => {
            bail!("the service runs Zenkumo {theirs}, newer than this {ours}; nothing was changed")
        }
        Verdict::Fresh => {
            let home = choose_home(machine, layout, asked, None)?;
            let listen = asked
                .listen
                .unwrap_or_else(|| offer_tailscale(machine, asked));
            let unit = Unit {
                binary: layout.binary.clone(),
                listen,
                home,
            };
            set_up(machine, layout, &unit, ours)?;
            report(machine, layout.scope, &unit, ours);
            Ok(())
        }
        Verdict::Installed(version) => {
            let unit = found.unit.expect("an installed unit");
            let home = choose_home(machine, layout, asked, Some(&unit))?;
            if home == unit.home {
                machine.say(&format!("Zenkumo {version} is installed."));
            } else {
                let unit = Unit { home, ..unit };
                restart_with(machine, layout, &unit, ours)?;
                machine.say(&format!(
                    "Zenkumo {version} now serves {}.",
                    unit.home.display()
                ));
                report(machine, layout.scope, &unit, ours);
                return Ok(());
            }
            report(machine, layout.scope, &unit, ours);
            Ok(())
        }
        Verdict::Upgrade(theirs) => {
            let unit = found.unit.expect("an installed unit");
            let home = choose_home(machine, layout, asked, Some(&unit))?;
            let unit = Unit { home, ..unit };
            let from = theirs.map_or_else(|| "an unknown version".to_owned(), |v| v.to_string());
            if !asked.yes {
                let choices = [format!("Upgrade to {ours}"), "Leave it as it is".to_owned()];
                let question = format!("The service runs Zenkumo {from}.");
                if machine.ask(&question, &choices) != Some(0) {
                    machine.say("Nothing was changed.");
                    return Ok(());
                }
            }
            upgrade(machine, layout, &unit, theirs, ours)?;
            machine.say(&format!("Upgraded from {from} to {ours}."));
            report(machine, layout.scope, &unit, ours);
            Ok(())
        }
    }
}

/// The Instance folder the service is to keep: asks when there are several.
fn choose_home(
    machine: &dyn Machine,
    layout: &Layout,
    asked: &Asked,
    unit: Option<&Unit>,
) -> Result<PathBuf> {
    if let Some(home) = &asked.home {
        return Ok(home.clone());
    }
    let current = unit.map_or_else(|| layout.home.clone(), |u| u.home.clone());
    let mut others: Vec<PathBuf> = Vec::new();
    for folder in [machine.env_home(), Some(layout.home.clone())]
        .into_iter()
        .flatten()
    {
        if folder != current && !others.contains(&folder) && machine.holds_instance(&folder) {
            others.push(folder);
        }
    }
    // A system service can't reach into people's home folders.
    let (usable, unreachable): (Vec<_>, Vec<_>) = others.into_iter().partition(|f| {
        layout.scope == Scope::User || !(f.starts_with("/home") || f.starts_with("/root"))
    });
    for folder in &unreachable {
        machine.say(&format!(
            "Left the Instance folder {} as it is: a system service can't use a folder there. `zenkumo install --user` can.",
            folder.display()
        ));
    }
    if usable.is_empty() {
        return Ok(current);
    }
    let mut candidates = vec![current];
    candidates.extend(usable);
    let choices: Vec<String> = candidates
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let what = match (i, unit.is_some(), machine.holds_instance(f)) {
                (0, true, _) => "the one the service uses now",
                (_, _, false) => "new and empty",
                _ => "found here",
            };
            format!("{} ({what})", f.display())
        })
        .collect();
    let question = "There is more than one Instance folder. Which one should the service keep? The others are left as they are.";
    let picked = if asked.yes {
        None
    } else {
        machine.ask(question, &choices)
    };
    let Some(picked) = picked else {
        bail!(
            "there is more than one Instance folder: {}; pass --home with the one to keep",
            choices.join(", ")
        );
    };
    Ok(candidates.swap_remove(picked))
}

/// The address to listen on: the box's Tailscale address, if it has one
/// and the user agrees, else this machine only.
fn offer_tailscale(machine: &dyn Machine, asked: &Asked) -> SocketAddr {
    let Some(ip) = machine.tailscale_ip() else {
        return local(PORT);
    };
    if asked.yes {
        return local(PORT);
    }
    let choices = [
        format!("Yes, listen on {ip}, for my other devices on Tailscale"),
        "No, this machine only".to_owned(),
    ];
    match machine.ask(
        "This box is on Tailscale. Listen on its Tailscale address?",
        &choices,
    ) {
        Some(0) => SocketAddr::new(ip, PORT),
        _ => local(PORT),
    }
}

fn put_binary(machine: &dyn Machine, layout: &Layout) -> Result<()> {
    let this = machine.this_binary()?;
    if this != layout.binary {
        machine.run(&Step::Copy {
            from: this,
            to: layout.binary.clone(),
        })?;
    }
    Ok(())
}

fn write_unit(machine: &dyn Machine, layout: &Layout, unit: &Unit) -> Result<()> {
    if layout.scope == Scope::System && unit.home != Path::new(SYSTEM_HOME) {
        machine.run(&Step::Own {
            folder: unit.home.clone(),
        })?;
    }
    machine.run(&Step::Write {
        path: layout.unit_file.clone(),
        text: unit.render(layout.scope),
    })?;
    machine.run(&layout.systemctl(&["daemon-reload"]))
}

fn set_up(machine: &dyn Machine, layout: &Layout, unit: &Unit, ours: Version) -> Result<()> {
    if layout.scope == Scope::System {
        machine.run(&Step::AddUser)?;
    }
    put_binary(machine, layout)?;
    write_unit(machine, layout, unit)?;
    machine.run(&layout.systemctl(&["enable", "--now", "zenkumo"]))?;
    if machine.wait_for(unit.listen, ours, ANSWER_WITHIN).is_none() {
        bail!(
            "the Instance did not answer on {} within {}s; see `{}`",
            unit.listen,
            ANSWER_WITHIN.as_secs(),
            journal(layout.scope)
        );
    }
    Ok(())
}

fn restart_with(machine: &dyn Machine, layout: &Layout, unit: &Unit, ours: Version) -> Result<()> {
    machine.run(&layout.systemctl(&["stop", "zenkumo"]))?;
    write_unit(machine, layout, unit)?;
    machine.run(&layout.systemctl(&["start", "zenkumo"]))?;
    if machine.wait_for(unit.listen, ours, ANSWER_WITHIN).is_none() {
        bail!(
            "the Instance did not answer on {} within {}s; see `{}`",
            unit.listen,
            ANSWER_WITHIN.as_secs(),
            journal(layout.scope)
        );
    }
    Ok(())
}

/// Replaces the binary only. Keeps the old binary and a copy of the
/// Instance folder, and puts both back if the new version doesn't answer.
fn upgrade(
    machine: &dyn Machine,
    layout: &Layout,
    unit: &Unit,
    theirs: Option<Version>,
    ours: Version,
) -> Result<()> {
    if let Err(why) = machine.check_format(&unit.home) {
        bail!(
            "Zenkumo {ours} can't read the Instance folder {}: {why}. Upgrading would need its data converted, which Zenkumo doesn't do yet; nothing was changed",
            unit.home.display()
        );
    }
    let tag = theirs.map_or_else(|| "old".to_owned(), |v| v.to_string());
    let old_binary = with_suffix(&unit.binary, &format!("-{tag}"));
    let backup = unused(
        machine,
        &with_suffix(&unit.home, &format!(".before-{ours}")),
    );
    machine.run(&layout.systemctl(&["stop", "zenkumo"]))?;
    let kept_binary = machine.exists(&unit.binary);
    if kept_binary {
        machine.run(&Step::Copy {
            from: unit.binary.clone(),
            to: old_binary.clone(),
        })?;
    }
    let kept_home = machine.exists(&unit.home);
    if kept_home {
        machine.run(&Step::CopyFolder {
            from: unit.home.clone(),
            to: backup.clone(),
        })?;
    }
    let new_unit = Unit {
        binary: layout.binary.clone(),
        ..unit.clone()
    };
    put_binary(machine, layout)?;
    write_unit(machine, layout, &new_unit)?;
    machine.run(&layout.systemctl(&["start", "zenkumo"]))?;
    if machine.wait_for(unit.listen, ours, ANSWER_WITHIN).is_some() {
        if kept_home {
            machine.say(&format!(
                "Kept the Instance folder as it was in {}, and the old binary as {}.",
                backup.display(),
                old_binary.display()
            ));
        }
        return Ok(());
    }
    // Back as it was, keeping what the new version left for a look.
    machine.run(&layout.systemctl(&["stop", "zenkumo"]))?;
    if kept_binary {
        machine.run(&Step::Copy {
            from: old_binary,
            to: unit.binary.clone(),
        })?;
    }
    let failed = unused(
        machine,
        &with_suffix(&unit.home, &format!(".failed-{ours}")),
    );
    if kept_home {
        machine.run(&Step::Move {
            from: unit.home.clone(),
            to: failed.clone(),
        })?;
        machine.run(&Step::CopyFolder {
            from: backup,
            to: unit.home.clone(),
        })?;
    }
    write_unit(machine, layout, unit)?;
    machine.run(&layout.systemctl(&["start", "zenkumo"]))?;
    bail!(
        "Zenkumo {ours} did not answer within {}s, so {tag} is back, with its Instance folder as it was. The folder as {ours} left it is in {}; see `{}`",
        ANSWER_WITHIN.as_secs(),
        failed.display(),
        journal(layout.scope)
    )
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// `path`, or `path-2`, `path-3`… whichever isn't taken.
fn unused(machine: &dyn Machine, path: &Path) -> PathBuf {
    let mut n = 1;
    let mut candidate = path.to_owned();
    while machine.exists(&candidate) {
        n += 1;
        candidate = with_suffix(path, &format!("-{n}"));
    }
    candidate
}

fn journal(scope: Scope) -> &'static str {
    match scope {
        Scope::System => "journalctl -u zenkumo",
        Scope::User => "journalctl --user -u zenkumo",
    }
}

/// Says where the Instance is, how far it is set up, and what to do next.
pub fn report(machine: &dyn Machine, scope: Scope, unit: &Unit, ours: Version) {
    let url = unit.url();
    let about = match machine.on_port(unit.listen) {
        OnPort::Zenkumo(about) => Some(about),
        _ => None,
    };
    let version = about
        .as_ref()
        .map_or_else(|| ours.to_string(), |a| a.version.clone());
    let service = match scope {
        Scope::System => "a system service",
        Scope::User => "your own service",
    };
    machine.say(&format!("Zenkumo {version}, as {service}"));
    machine.say(&format!("Address: {url}"));
    machine.say(&format!("Instance folder: {}", unit.home.display()));
    match about.map(|a| a.state) {
        None => machine.say(&format!("State: not answering; see `{}`", journal(scope))),
        Some(InstanceState::NoOwner) => {
            machine.say("State: waiting for its Owner");
            match machine.setup_code(scope) {
                Some(code) => machine.say(&format!("Setup Code: {code}")),
                None => machine.say(&format!(
                    "Setup Code: in `{}`{}",
                    journal(scope),
                    if scope == Scope::System {
                        ", or run this with sudo"
                    } else {
                        ""
                    }
                )),
            }
            machine.say(&format!("Next: Open the desktop app and sign in to {url}"));
        }
        Some(InstanceState::Locked) => {
            machine.say("State: locked");
            machine.say(&format!(
                "Next: Open the desktop app and sign in to {url} to unlock it"
            ));
        }
        Some(InstanceState::Unlocked) => machine.say("State: unlocked"),
    }
}

/// The service installed here, if any: the system one, else the user's.
pub fn installed(machine: &dyn Machine) -> Option<(Layout, Unit)> {
    let layouts = [Some(Layout::system()), Layout::user().ok()];
    layouts.into_iter().flatten().find_map(|layout| {
        let unit = Unit::parse(&machine.read(&layout.unit_file)?, &layout)?;
        Some((layout, unit))
    })
}

#[cfg(test)]
mod tests;
