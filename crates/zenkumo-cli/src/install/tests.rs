//! `zenkumo install`'s detection and decisions, on a faked box.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use zenkumo_instance::{About, InstanceState};

use super::{
    Asked, Found, Layout, Machine, OnPort, Scope, Step, Unit, Verdict, Version, decide, install,
    local, uninstall,
};

const OURS: Version = Version(1, 5, 0);
const OLD: Version = Version(1, 4, 0);

#[derive(Default)]
struct FakeMachine {
    no_systemd: bool,
    files: HashMap<PathBuf, String>,
    folders: HashSet<PathBuf>,
    instances: HashSet<PathBuf>,
    versions: HashMap<PathBuf, Version>,
    docker: Option<String>,
    on_port: Option<OnPort>,
    tailscale: Option<IpAddr>,
    env_home: Option<PathBuf>,
    unreadable: Option<String>,
    answers: RefCell<Vec<Option<usize>>>,
    /// What the user types when asked to; `None` with no one to ask.
    typed: Option<String>,
    asked: RefCell<Vec<String>>,
    /// Whether the new version answers once started.
    answers_once_started: Cell<bool>,
    steps: RefCell<Vec<Step>>,
    said: RefCell<Vec<String>>,
}

impl FakeMachine {
    fn new() -> FakeMachine {
        let fake = FakeMachine::default();
        fake.answers_once_started.set(true);
        fake
    }

    /// A system service from `zenkumo install` running `version`.
    fn with_service(mut self, version: Version) -> FakeMachine {
        let layout = Layout::system();
        let unit = Unit {
            binary: layout.binary.clone(),
            listen: local(7878),
            home: layout.home.clone(),
        };
        self.files
            .insert(layout.unit_file.clone(), unit.render(Scope::System));
        self.versions.insert(layout.binary.clone(), version);
        self.folders.insert(layout.binary.clone());
        self.folders.insert(layout.home.clone());
        self.instances.insert(layout.home.clone());
        self.on_port = Some(answering(version, InstanceState::Locked));
        self
    }

    fn answering(self, answers: &[Option<usize>]) -> FakeMachine {
        *self.answers.borrow_mut() = answers.iter().rev().copied().collect();
        self
    }

    fn steps(&self) -> Vec<Step> {
        self.steps.borrow().clone()
    }

    fn said(&self) -> String {
        self.said.borrow().join("\n")
    }
}

fn answering(version: Version, state: InstanceState) -> OnPort {
    OnPort::Zenkumo(About {
        version: version.to_string(),
        state,
    })
}

impl Machine for FakeMachine {
    fn has_systemd(&self) -> bool {
        !self.no_systemd
    }
    fn read(&self, path: &Path) -> Option<String> {
        self.files.get(path).cloned()
    }
    fn exists(&self, path: &Path) -> bool {
        self.folders.contains(path) || self.files.contains_key(path)
    }
    fn holds_instance(&self, folder: &Path) -> bool {
        self.instances.contains(folder)
    }
    fn version_of(&self, binary: &Path) -> Option<Version> {
        self.versions.get(binary).copied()
    }
    fn docker_zenkumo(&self) -> Option<String> {
        self.docker.clone()
    }
    fn on_port(&self, _: SocketAddr) -> OnPort {
        self.on_port.clone().unwrap_or(OnPort::Nothing)
    }
    fn tailscale_ip(&self) -> Option<IpAddr> {
        self.tailscale
    }
    fn env_home(&self) -> Option<PathBuf> {
        self.env_home.clone()
    }
    fn this_binary(&self) -> Result<PathBuf> {
        Ok(PathBuf::from("/tmp/download/zenkumo"))
    }
    fn check_format(&self, _: &Path) -> Result<(), String> {
        self.unreadable.clone().map_or(Ok(()), Err)
    }
    fn ask(&self, question: &str, _: &[String]) -> Option<usize> {
        self.asked.borrow_mut().push(question.to_owned());
        self.answers.borrow_mut().pop().flatten()
    }
    fn type_in(&self, prompt: &str) -> Option<String> {
        self.asked.borrow_mut().push(prompt.to_owned());
        self.typed.clone()
    }
    fn run(&self, step: &Step) -> Result<()> {
        self.steps.borrow_mut().push(step.clone());
        Ok(())
    }
    fn wait_for(&self, _: SocketAddr, version: Version, _: Duration) -> Option<About> {
        self.answers_once_started.get().then(|| About {
            version: version.to_string(),
            state: InstanceState::NoOwner,
        })
    }
    fn setup_code(&self, _: Scope) -> Option<String> {
        Some("ABCD-EFGH-JKLM-NPQR".to_owned())
    }
    fn say(&self, line: &str) {
        self.said.borrow_mut().push(line.to_owned());
    }
}

fn found(fake: &FakeMachine) -> Found {
    super::look(fake, &Layout::system(), local(7878))
}

fn systemctl(args: &[&str]) -> Step {
    Step::Systemctl(args.iter().map(|&a| a.to_owned()).collect())
}

fn yes() -> Asked {
    Asked {
        yes: true,
        ..Asked::default()
    }
}

#[test]
fn versions_are_read_as_zenkumo_prints_them() {
    assert_eq!(Version::parse("zenkumo 1.4.0\n"), Some(OLD));
    assert_eq!(Version::parse("1.10.2"), Some(Version(1, 10, 2)));
    assert_eq!(Version::parse("v2.0.0-rc.1"), Some(Version(2, 0, 0)));
    assert_eq!(Version::parse("zenkumo"), None);
    assert!(Version(1, 10, 0) > Version(1, 9, 9));
}

#[test]
fn the_unit_it_writes_is_the_shipped_one_and_reads_back() {
    let layout = Layout::system();
    let unit = Unit {
        binary: layout.binary.clone(),
        listen: local(7878),
        home: layout.home.clone(),
    };
    let text = unit.render(Scope::System);
    // The shipped sample, as `packaging/zenkumo.service` has it.
    assert!(text.contains(super::SYSTEM_EXEC), "{text}");
    assert!(text.contains(super::SYSTEM_ENV), "{text}");
    assert!(text.contains(super::SYSTEM_STATE), "{text}");
    assert!(text.contains("ProtectSystem=strict"));
    assert_eq!(Unit::parse(&text, &layout), Some(unit.clone()));

    let elsewhere = Unit {
        listen: "100.64.0.7:7878".parse().unwrap(),
        home: PathBuf::from("/srv/zenkumo"),
        ..unit
    };
    let text = elsewhere.render(Scope::System);
    assert!(
        text.contains("--listen 100.64.0.7:7878 --allow-plain-http"),
        "{text}"
    );
    assert!(text.contains("ReadWritePaths=/srv/zenkumo"), "{text}");
    assert!(!text.contains("StateDirectory"), "{text}");
    assert_eq!(Unit::parse(&text, &layout), Some(elsewhere.clone()));

    let user = elsewhere.render(Scope::User);
    assert!(user.contains("WantedBy=default.target"));
    assert!(!user.contains("User=zenkumo"));
    assert_eq!(Unit::parse(&user, &layout), Some(elsewhere));
}

#[test]
fn a_bare_box_gets_a_fresh_install() {
    assert_eq!(decide(&found(&FakeMachine::new()), OURS), Verdict::Fresh);
}

#[test]
fn what_runs_already_decides_what_happens() {
    let same = FakeMachine::new().with_service(OURS);
    assert_eq!(decide(&found(&same), OURS), Verdict::Installed(OURS));

    let older = FakeMachine::new().with_service(OLD);
    assert_eq!(decide(&found(&older), OURS), Verdict::Upgrade(Some(OLD)));

    let newer = FakeMachine::new().with_service(Version(2, 0, 0));
    assert_eq!(
        decide(&found(&newer), OURS),
        Verdict::Newer(Version(2, 0, 0))
    );
}

#[test]
fn an_instance_before_1_5_is_known_by_its_binary() {
    // 1.4 has no /api/about.
    let mut old = FakeMachine::new().with_service(OLD);
    old.on_port = Some(OnPort::Other);
    assert_eq!(decide(&found(&old), OURS), Verdict::Upgrade(Some(OLD)));

    // Its binary gone too: put back, as an upgrade from who knows.
    old.versions.clear();
    old.on_port = None;
    assert_eq!(decide(&found(&old), OURS), Verdict::Upgrade(None));
}

#[test]
fn docker_is_left_to_compose() {
    let mut fake = FakeMachine::new();
    fake.docker = Some("zenkumo-zenkumo-1".into());
    fake.on_port = Some(answering(OLD, InstanceState::Locked));

    install(&fake, &Layout::system(), &yes(), OURS).unwrap();

    assert!(fake.steps().is_empty(), "{:?}", fake.steps());
    assert!(
        fake.said().contains("docker compose pull"),
        "{}",
        fake.said()
    );
}

#[test]
fn without_systemd_it_points_to_compose() {
    let mut fake = FakeMachine::new();
    fake.no_systemd = true;

    let err = install(&fake, &Layout::system(), &yes(), OURS).unwrap_err();

    assert!(err.to_string().contains("Docker Compose"), "{err}");
    assert_eq!(fake.steps(), []);
}

#[test]
fn something_else_on_the_port_is_left_alone() {
    let mut fake = FakeMachine::new();
    fake.on_port = Some(OnPort::Other);
    let err = install(&fake, &Layout::system(), &yes(), OURS).unwrap_err();
    assert!(err.to_string().contains("--listen"), "{err}");

    fake.on_port = Some(answering(OURS, InstanceState::Locked));
    let err = install(&fake, &Layout::system(), &yes(), OURS).unwrap_err();
    assert!(err.to_string().contains("didn't set up"), "{err}");
    assert_eq!(fake.steps(), []);
}

#[test]
fn a_fresh_install_sets_up_the_service_and_says_what_next() {
    let fake = FakeMachine::new();
    let layout = Layout::system();

    install(&fake, &layout, &yes(), OURS).unwrap();

    let unit = Unit {
        binary: layout.binary.clone(),
        listen: local(7878),
        home: layout.home.clone(),
    };
    assert_eq!(
        fake.steps(),
        [
            Step::AddUser,
            Step::Copy {
                from: "/tmp/download/zenkumo".into(),
                to: layout.binary.clone()
            },
            Step::Write {
                path: layout.unit_file.clone(),
                text: unit.render(Scope::System)
            },
            systemctl(&["daemon-reload"]),
            systemctl(&["enable", "--now", "zenkumo"]),
        ]
    );
}

#[test]
fn when_it_finishes_it_gives_the_address_the_setup_code_and_the_next_step() {
    let mut fake = FakeMachine::new();
    fake.on_port = Some(answering(OURS, InstanceState::NoOwner));
    let unit = Unit {
        binary: "/usr/local/bin/zenkumo".into(),
        listen: local(7878),
        home: "/var/lib/zenkumo".into(),
    };

    super::report(&fake, Scope::System, &unit, OURS);

    let said = fake.said();
    assert!(said.contains("Address: http://127.0.0.1:7878"), "{said}");
    assert!(said.contains("Setup Code: ABCD-EFGH-JKLM-NPQR"), "{said}");
    assert!(
        said.contains("Open the desktop app and sign in to http://127.0.0.1:7878"),
        "{said}"
    );

    fake.on_port = Some(answering(OURS, InstanceState::Unlocked));
    fake.said.borrow_mut().clear();
    super::report(&fake, Scope::System, &unit, OURS);
    assert!(!fake.said().contains("Setup Code"), "{}", fake.said());
}

#[test]
fn a_user_install_uses_the_users_own_systemd() {
    let fake = FakeMachine::new();
    let layout = Layout {
        scope: Scope::User,
        binary: "/home/kim/.local/bin/zenkumo".into(),
        unit_file: "/home/kim/.config/systemd/user/zenkumo.service".into(),
        home: "/home/kim/.local/share/zenkumo".into(),
    };

    install(&fake, &layout, &yes(), OURS).unwrap();

    let steps = fake.steps();
    assert!(!steps.contains(&Step::AddUser));
    assert!(steps.contains(&systemctl(&["--user", "enable", "--now", "zenkumo"])));
}

#[test]
fn tailscale_is_offered_and_used_only_if_agreed() {
    let ip: IpAddr = "100.64.0.7".parse().unwrap();
    let mut fake = FakeMachine::new().answering(&[Some(0)]);
    fake.tailscale = Some(ip);
    install(&fake, &Layout::system(), &Asked::default(), OURS).unwrap();
    assert!(
        fake.steps().iter().any(
            |s| matches!(s, Step::Write { text, .. } if text.contains("--listen 100.64.0.7:7878"))
        ),
        "{:?}",
        fake.steps()
    );

    let mut declined = FakeMachine::new().answering(&[Some(1)]);
    declined.tailscale = Some(ip);
    install(&declined, &Layout::system(), &Asked::default(), OURS).unwrap();
    assert!(declined.steps().iter().any(
        |s| matches!(s, Step::Write { text, .. } if text.contains("--listen 127.0.0.1:7878"))
    ));
}

#[test]
fn the_same_version_only_reports() {
    let fake = FakeMachine::new().with_service(OURS);

    install(&fake, &Layout::system(), &yes(), OURS).unwrap();

    assert!(fake.steps().is_empty(), "{:?}", fake.steps());
    assert!(
        fake.said().contains("Zenkumo 1.5.0 is installed"),
        "{}",
        fake.said()
    );
    assert!(fake.said().contains("State: locked"), "{}", fake.said());
}

#[test]
fn a_newer_version_is_refused() {
    let fake = FakeMachine::new().with_service(Version(2, 0, 0));

    let err = install(&fake, &Layout::system(), &yes(), OURS).unwrap_err();

    assert!(err.to_string().contains("newer"), "{err}");
    assert_eq!(fake.steps(), []);
}

#[test]
fn an_upgrade_is_offered_and_can_be_declined() {
    let fake = FakeMachine::new().with_service(OLD).answering(&[Some(1)]);

    install(&fake, &Layout::system(), &Asked::default(), OURS).unwrap();

    assert!(fake.asked.borrow()[0].contains("1.4.0"));
    assert!(fake.steps().is_empty(), "{:?}", fake.steps());
}

#[test]
fn an_upgrade_replaces_the_binary_keeping_the_old_one_and_a_copy_of_the_folder() {
    let fake = FakeMachine::new().with_service(OLD);
    let layout = Layout::system();

    install(&fake, &layout, &yes(), OURS).unwrap();

    let steps = fake.steps();
    assert_eq!(
        steps[..4],
        [
            systemctl(&["stop", "zenkumo"]),
            Step::Copy {
                from: "/usr/local/bin/zenkumo".into(),
                to: "/usr/local/bin/zenkumo-1.4.0".into()
            },
            Step::CopyFolder {
                from: "/var/lib/zenkumo".into(),
                to: "/var/lib/zenkumo.before-1.5.0".into()
            },
            Step::Copy {
                from: "/tmp/download/zenkumo".into(),
                to: "/usr/local/bin/zenkumo".into()
            },
        ]
    );
    assert_eq!(steps.last(), Some(&systemctl(&["start", "zenkumo"])));
    assert!(!steps.contains(&Step::AddUser));
    assert!(
        fake.said().contains("Upgraded from 1.4.0 to 1.5.0"),
        "{}",
        fake.said()
    );
}

#[test]
fn a_folder_the_new_version_cant_read_stops_the_upgrade() {
    let mut fake = FakeMachine::new().with_service(OLD);
    fake.unreadable = Some("this Catalog has schema version 12".into());

    let err = install(&fake, &Layout::system(), &yes(), OURS).unwrap_err();

    assert!(err.to_string().contains("schema version 12"), "{err}");
    assert!(err.to_string().contains("nothing was changed"), "{err}");
    assert!(fake.steps().is_empty(), "{:?}", fake.steps());
}

#[test]
fn an_upgrade_that_doesnt_answer_puts_the_old_binary_and_folder_back() {
    let fake = FakeMachine::new().with_service(OLD);
    fake.answers_once_started.set(false);

    let err = install(&fake, &Layout::system(), &yes(), OURS).unwrap_err();

    assert!(err.to_string().contains("1.4.0 is back"), "{err}");
    let steps = fake.steps();
    let after_start = steps
        .iter()
        .position(|s| *s == systemctl(&["start", "zenkumo"]))
        .unwrap();
    let rollback = &steps[after_start + 1..];
    assert_eq!(rollback[0], systemctl(&["stop", "zenkumo"]));
    assert_eq!(
        rollback[1],
        Step::Copy {
            from: "/usr/local/bin/zenkumo-1.4.0".into(),
            to: "/usr/local/bin/zenkumo".into()
        }
    );
    // The folder as the new version left it is kept, never deleted.
    assert_eq!(
        rollback[2],
        Step::Move {
            from: "/var/lib/zenkumo".into(),
            to: "/var/lib/zenkumo.failed-1.5.0".into()
        }
    );
    assert_eq!(
        rollback[3],
        Step::CopyFolder {
            from: "/var/lib/zenkumo.before-1.5.0".into(),
            to: "/var/lib/zenkumo".into()
        }
    );
    assert_eq!(rollback.last(), Some(&systemctl(&["start", "zenkumo"])));
}

#[test]
fn a_backup_never_overwrites_an_earlier_one() {
    let mut fake = FakeMachine::new().with_service(OLD);
    fake.folders.insert("/var/lib/zenkumo.before-1.5.0".into());

    install(&fake, &Layout::system(), &yes(), OURS).unwrap();

    assert!(fake.steps().contains(&Step::CopyFolder {
        from: "/var/lib/zenkumo".into(),
        to: "/var/lib/zenkumo.before-1.5.0-2".into()
    }));
}

#[test]
fn a_different_instance_folder_is_asked_about_and_never_deleted() {
    let mut fake = FakeMachine::new().with_service(OURS).answering(&[Some(1)]);
    fake.env_home = Some("/srv/zenkumo".into());
    fake.instances.insert("/srv/zenkumo".into());

    install(&fake, &Layout::system(), &Asked::default(), OURS).unwrap();

    assert!(fake.asked.borrow()[0].contains("more than one Instance folder"));
    let steps = fake.steps();
    assert!(steps.contains(&Step::Own {
        folder: "/srv/zenkumo".into()
    }));
    assert!(
        steps.iter().any(
            |s| matches!(s, Step::Write { text, .. } if text.contains("ZENKUMO_HOME=/srv/zenkumo"))
        ),
        "{steps:?}"
    );
    assert!(
        !steps.iter().any(|s| matches!(s, Step::Move { .. })),
        "{steps:?}"
    );
}

#[test]
fn with_no_one_to_ask_about_two_folders_it_wants_home() {
    let mut fake = FakeMachine::new().with_service(OURS);
    fake.env_home = Some("/srv/zenkumo".into());
    fake.instances.insert("/srv/zenkumo".into());

    let err = install(&fake, &Layout::system(), &yes(), OURS).unwrap_err();

    assert!(err.to_string().contains("--home"), "{err}");
    assert_eq!(fake.steps(), []);
}

#[test]
fn a_system_service_leaves_a_folder_in_a_home_folder_alone() {
    let mut fake = FakeMachine::new();
    fake.env_home = Some("/home/kim/.local/share/zenkumo".into());
    fake.instances
        .insert("/home/kim/.local/share/zenkumo".into());

    install(&fake, &Layout::system(), &yes(), OURS).unwrap();

    assert!(fake.said().contains("--user"), "{}", fake.said());
    assert!(fake.asked.borrow().is_empty());
}

#[test]
fn uninstall_removes_the_service_and_binary_and_keeps_the_folder() {
    let fake = FakeMachine::new().with_service(OURS);

    uninstall(&fake, &Layout::system(), false).unwrap();

    assert_eq!(
        fake.steps(),
        [
            systemctl(&["disable", "--now", "zenkumo"]),
            Step::Remove {
                path: "/etc/systemd/system/zenkumo.service".into()
            },
            systemctl(&["daemon-reload"]),
            Step::Remove {
                path: "/usr/local/bin/zenkumo".into()
            },
        ]
    );
    assert!(
        fake.said().contains("kept at /var/lib/zenkumo"),
        "{}",
        fake.said()
    );
}

#[test]
fn uninstall_works_on_a_users_own_service() {
    let layout = Layout {
        scope: Scope::User,
        binary: "/home/kim/.local/bin/zenkumo".into(),
        unit_file: "/home/kim/.config/systemd/user/zenkumo.service".into(),
        home: "/home/kim/.local/share/zenkumo".into(),
    };
    let mut fake = FakeMachine::new();
    let unit = Unit {
        binary: layout.binary.clone(),
        listen: local(7878),
        home: layout.home.clone(),
    };
    fake.files
        .insert(layout.unit_file.clone(), unit.render(Scope::User));
    fake.folders.insert(layout.binary.clone());

    uninstall(&fake, &layout, false).unwrap();

    let steps = fake.steps();
    assert_eq!(
        steps[0],
        systemctl(&["--user", "disable", "--now", "zenkumo"])
    );
    assert!(steps.contains(&Step::Remove {
        path: layout.binary.clone()
    }));
}

#[test]
fn purge_removes_the_folder_once_its_path_is_typed() {
    let mut fake = FakeMachine::new().with_service(OURS);
    fake.typed = Some("/var/lib/zenkumo".into());

    uninstall(&fake, &Layout::system(), true).unwrap();

    assert!(fake.said().contains("zenkumo restore"), "{}", fake.said());
    assert_eq!(
        fake.steps().last(),
        Some(&Step::RemoveFolder {
            folder: "/var/lib/zenkumo".into()
        })
    );
}

#[test]
fn purge_changes_nothing_unless_the_path_is_typed() {
    let mut fake = FakeMachine::new().with_service(OURS);
    fake.typed = Some("yes".into());
    let err = uninstall(&fake, &Layout::system(), true).unwrap_err();
    assert!(err.to_string().contains("Nothing was changed"), "{err}");
    assert_eq!(fake.steps(), []);

    fake.typed = None;
    let err = uninstall(&fake, &Layout::system(), true).unwrap_err();
    assert!(err.to_string().contains("terminal"), "{err}");
    assert_eq!(fake.steps(), []);
}

#[test]
fn uninstall_leaves_docker_and_units_it_didnt_write_alone() {
    let mut fake = FakeMachine::new();
    fake.docker = Some("zenkumo-zenkumo-1".into());
    let err = uninstall(&fake, &Layout::system(), false).unwrap_err();
    assert!(err.to_string().contains("docker compose down"), "{err}");

    let mut theirs = FakeMachine::new();
    theirs.files.insert(
        "/etc/systemd/system/zenkumo.service".into(),
        "[Service]\nExecStart=/opt/something-else --port 7878\n".into(),
    );
    let err = uninstall(&theirs, &Layout::system(), false).unwrap_err();
    assert!(err.to_string().contains("by hand"), "{err}");

    let none = FakeMachine::new();
    let err = uninstall(&none, &Layout::system(), false).unwrap_err();
    assert!(err.to_string().contains("--user"), "{err}");

    for fake in [fake, theirs, none] {
        assert_eq!(fake.steps(), []);
    }
}

#[test]
fn uninstall_keeps_a_binary_it_didnt_put_there() {
    let mut fake = FakeMachine::new().with_service(OURS);
    let unit = Unit {
        binary: "/usr/bin/zenkumo".into(),
        listen: local(7878),
        home: "/var/lib/zenkumo".into(),
    };
    fake.files.insert(
        "/etc/systemd/system/zenkumo.service".into(),
        unit.render(Scope::System),
    );

    uninstall(&fake, &Layout::system(), false).unwrap();

    assert!(
        !fake
            .steps()
            .iter()
            .any(|s| matches!(s, Step::Remove { path } if path.ends_with("bin/zenkumo"))),
        "{:?}",
        fake.steps()
    );
}
