//! Several Instances on one computer (#201): how they are kept, named, and
//! summed up in the tray.

use std::time::Instant;

use zenkumo_core::StorageAccountState;
use zenkumo_desktop::background::{Notice, Seen, Snapshot, Watch, of_instance, summary};
use zenkumo_desktop::remember::{Remembered, Settings, host_name};
use zenkumo_desktop::sign_in::InstanceAddress;
use zenkumo_desktop::tray::{Line, TrayAction, TrayMenu};

fn at(url: &str) -> InstanceAddress {
    InstanceAddress {
        url: url.into(),
        allow_plain_http: false,
    }
}

#[test]
fn each_instance_is_kept_with_its_user_and_its_own_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("desktop.json");
    let r = Remembered::for_this_run(Settings::at(file.clone()), None);

    let home = r
        .signed_in(None, "Khanh", &at("https://zenkumo.home"), "home secret")
        .unwrap();
    let work = r
        .signed_in(
            None,
            "khanh.t",
            &at("https://drive.work.example"),
            "work secret",
        )
        .unwrap();

    assert_ne!(home, work);
    assert_eq!(r.sign_in(home).get().as_deref(), Some("home secret"));
    assert_eq!(r.sign_in(work).get().as_deref(), Some("work secret"));
    let read_again = Settings::at(file);
    let labels: Vec<String> = read_again
        .instances()
        .iter()
        .map(zenkumo_desktop::remember::KeptInstance::label)
        .collect();
    assert_eq!(labels, ["Khanh @ zenkumo", "khanh.t @ drive"]);
}

#[test]
fn signing_out_of_one_forgets_only_it() {
    let dir = tempfile::tempdir().unwrap();
    let r = Remembered::for_this_run(Settings::at(dir.path().join("desktop.json")), None);
    let home = r
        .signed_in(None, "Khanh", &at("https://zenkumo.home"), "a")
        .unwrap();
    let work = r
        .signed_in(None, "Khanh", &at("https://work.example"), "b")
        .unwrap();
    r.app_password(home).set("kept").unwrap();
    r.settings.show(home).unwrap();

    r.forget(home);

    assert_eq!(r.settings.instance(home), None);
    assert_eq!(r.sign_in(home).get(), None);
    assert_eq!(r.app_password(home).get(), None);
    assert_eq!(r.settings.shown(), None, "the one shown was forgotten");
    assert_eq!(r.sign_in(work).get().as_deref(), Some("b"));
}

#[test]
fn signing_in_again_to_a_kept_instance_keeps_its_id() {
    let dir = tempfile::tempdir().unwrap();
    let r = Remembered::for_this_run(Settings::at(dir.path().join("desktop.json")), None);
    let id = r
        .signed_in(None, "Khanh", &at("https://zenkumo.home"), "old")
        .unwrap();

    let again = r
        .signed_in(Some(id), "Khanh", &at("https://zenkumo.home"), "new")
        .unwrap();

    assert_eq!(again, id);
    assert_eq!(r.settings.instances().len(), 1);
    assert_eq!(r.sign_in(id).get().as_deref(), Some("new"));
}

#[test]
fn the_instance_shown_last_is_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("desktop.json");
    let settings = Settings::at(file.clone());
    settings
        .remember(None, "Khanh", &at("https://a.example"))
        .unwrap();
    let b = settings
        .remember(None, "Khanh", &at("https://b.example"))
        .unwrap();

    settings.show(b).unwrap();

    assert_eq!(Settings::at(file).shown(), Some(b));
}

#[test]
fn hosts_are_named_short() {
    assert_eq!(host_name("https://zenkumo.home"), "zenkumo");
    assert_eq!(host_name("https://zenkumo.home:7878/"), "zenkumo:7878");
    assert_eq!(host_name("http://100.64.0.7:7878"), "100.64.0.7:7878");
    assert_eq!(host_name("http://[fd7a::1]:7878"), "[fd7a::1]:7878");
    assert_eq!(host_name("http://[fd7a::1]"), "fd7a::1");
    assert_eq!(host_name("https://me@nas.lan/drive"), "nas");
}

fn seen(unavailable: bool) -> Seen {
    let state = if unavailable {
        StorageAccountState::Unavailable
    } else {
        StorageAccountState::Available
    };
    Seen::Ready(Snapshot {
        accounts: vec![("a".into(), state)],
        ..Snapshot::default()
    })
}

fn watch(unavailable: bool) -> Watch {
    let mut w = Watch::default();
    w.saw(seen(unavailable), Instant::now());
    w
}

#[test]
fn the_tray_names_the_one_instance_that_needs_attention() {
    let (home, work) = (watch(false), watch(true));

    let said = summary(&[
        ("Khanh @ home".into(), &home),
        ("Khanh @ work".into(), &work),
    ]);

    assert_eq!(
        said,
        ("Khanh @ work: 1 Storage Account Unavailable".into(), true)
    );
}

#[test]
fn the_tray_counts_instances_needing_attention_or_says_all_is_well() {
    let (a, b) = (watch(true), watch(true));
    assert_eq!(
        summary(&[("a".into(), &a), ("b".into(), &b)]),
        ("2 Instances need attention".into(), true)
    );
    let (a, b) = (watch(false), watch(false));
    assert_eq!(
        summary(&[("a".into(), &a), ("b".into(), &b)]),
        ("All Storage Accounts Available".into(), false)
    );
}

#[test]
fn with_one_instance_the_tray_says_what_it_did_before() {
    let w = watch(true);
    assert_eq!(
        summary(&[("Khanh @ home".into(), &w)]),
        ("1 Storage Account Unavailable".into(), true)
    );
    assert_eq!(summary(&[]), ("Zenkumo".into(), false));
}

#[test]
fn a_notice_names_its_instance() {
    let notice = Notice {
        title: "Scrub found problems".into(),
        body: "b".into(),
    };
    assert_eq!(
        of_instance(notice, "Khanh @ home").title,
        "Khanh @ home: Scrub found problems"
    );
}

fn choices(menu: &TrayMenu) -> Vec<(String, TrayAction)> {
    menu.lines()
        .into_iter()
        .filter_map(|l| match l {
            Line::Choice(label, action) => Some((label, action)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_tray_menu_lists_several_instances_and_their_drives() {
    let menu = TrayMenu {
        status_line: "All Storage Accounts Available".into(),
        needs_attention: false,
        instances: vec![
            (1, "Khanh @ home: All Storage Accounts Available".into()),
            (4, "Khanh @ work: The drive is locked".into()),
        ],
        drives: vec![(1, "Khanh @ home".into()), (4, "Khanh @ work".into())],
    };

    assert_eq!(
        choices(&menu),
        [
            ("Open Zenkumo".into(), TrayAction::Open),
            (
                "Khanh @ home: All Storage Accounts Available".into(),
                TrayAction::OpenInstance(1)
            ),
            (
                "Khanh @ work: The drive is locked".into(),
                TrayAction::OpenInstance(4)
            ),
            (
                "Open the drive of Khanh @ home".into(),
                TrayAction::OpenDrive(Some(1))
            ),
            (
                "Open the drive of Khanh @ work".into(),
                TrayAction::OpenDrive(Some(4))
            ),
            ("Quit Zenkumo".into(), TrayAction::Quit),
        ]
    );
    assert_eq!(
        menu.lines().first(),
        Some(&Line::Said("All Storage Accounts Available".into()))
    );
}

#[test]
fn with_one_instance_the_tray_menu_is_as_before() {
    let menu = TrayMenu {
        instances: vec![(1, "Khanh @ home: Zenkumo".into())],
        drives: vec![(1, "Khanh @ home".into())],
        ..TrayMenu::default()
    };

    assert_eq!(
        choices(&menu),
        [
            ("Open Zenkumo".into(), TrayAction::Open),
            ("Open the drive".into(), TrayAction::OpenDrive(Some(1))),
            ("Quit Zenkumo".into(), TrayAction::Quit),
        ]
    );
}

#[test]
fn with_no_keychain_the_secrets_outlast_the_launch_in_a_file_only_the_user_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let launch = || {
        Remembered::in_file(
            Settings::at(dir.path().join("desktop.json")),
            dir.path().join("desktop-sign-ins.json"),
            "no Secret Service".into(),
        )
    };
    let first = launch();
    let home = first
        .signed_in(None, "Khanh", &at("https://zenkumo.home"), "home secret")
        .unwrap();
    first.app_password(home).set("app password").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = dir.path().join("desktop-sign-ins.json");
        let mode = std::fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let next = launch();
    assert_eq!(next.sign_in(home).get().as_deref(), Some("home secret"));
    assert_eq!(
        next.app_password(home).get().as_deref(),
        Some("app password")
    );
    next.forget(home);
    assert_eq!(launch().sign_in(home).get(), None);
    assert!(!dir.path().join("desktop-sign-ins.json").exists());
}
