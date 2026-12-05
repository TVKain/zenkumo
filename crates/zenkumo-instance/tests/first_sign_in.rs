//! A new Instance starts with no drive: its Owner's first sign-in, with
//! the Setup Code, chooses the Passphrase that creates it, and may have the
//! Instance unlock itself from then on (ADR 0014).

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use zenkumo_core::{Drive, InitOptions, KdfCost, ReplicationFactor};
use zenkumo_instance::admin::{Admin, Done};
use zenkumo_instance::{
    Client, ClientError, InstanceState, Options, SetupDetails, SignInDetails, serve,
};

const PASSWORD: &str = "correct horse battery";
const PASSPHRASE: &str = "a passphrase for the drive";

const OWNER: SignInDetails<'static> = SignInDetails {
    user: "Khanh",
    password: PASSWORD,
    machine: "laptop",
};

/// Serves `home`, which may hold no drive yet. Returns the URL and the
/// Setup Code it logged.
fn instance(home: &Path) -> (String, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let logged = Arc::new(Mutex::new(None));
    let (ready, started) = mpsc::channel();
    let home = home.to_path_buf();
    let log = Arc::clone(&logged);
    thread::spawn(move || {
        let options = Options {
            kdf: KdfCost::Testing,
            setup_code: Box::new(move |code: &str| *log.lock().unwrap() = Some(code.to_owned())),
            ..Options::default()
        };
        serve(&home, listener, &options, move || {
            let _ = ready.send(());
            Ok(())
        })
    });
    started.recv().unwrap();
    let code = logged
        .lock()
        .unwrap()
        .clone()
        .expect("no Setup Code logged");
    (url, code)
}

fn setup<'a>(code: &'a str, passphrase: &'a str, unlock_itself: bool) -> SetupDetails<'a> {
    SetupDetails {
        code,
        passphrase,
        unlock_itself,
    }
}

fn kept(home: &Path) -> PathBuf {
    home.join("unlock-passphrase")
}

#[test]
fn the_first_sign_in_creates_the_drive_and_leaves_it_unlocked() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let (url, code) = instance(&home);

    let before = Client::sign_in(&url, false, &OWNER);
    assert!(
        matches!(&before, Err(ClientError::Refused(why)) if why.contains("no Owner yet")),
        "{before:?}"
    );

    let secret = Client::make_owner(&url, false, &setup(&code, PASSPHRASE, false), &OWNER).unwrap();

    let laptop = Client::new(&url, secret, false).unwrap();
    let status = laptop.status().unwrap();
    assert!(!status.unlocks_itself);
    assert!(!kept(&home).exists());
    drop(laptop);
    // The drive is there, under the Passphrase chosen.
    drop(Drive::open(&home, PASSPHRASE).unwrap());
}

#[test]
fn a_first_sign_in_that_wont_do_creates_nothing_and_the_code_still_works() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let (url, code) = instance(&home);

    let weak = Client::make_owner(&url, false, &setup(&code, "short", false), &OWNER);
    assert!(
        matches!(&weak, Err(ClientError::Refused(why)) if why.contains("Passphrase needs at least 12")),
        "{weak:?}"
    );
    assert!(!home.join("catalog.db").exists());

    Client::make_owner(&url, false, &setup(&code, PASSPHRASE, false), &OWNER).unwrap();
}

#[test]
fn the_owner_may_have_the_instance_unlock_itself_and_stop_it_later() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let (url, code) = instance(&home);

    let secret = Client::make_owner(&url, false, &setup(&code, PASSPHRASE, true), &OWNER).unwrap();
    let laptop = Client::new(&url, secret, false).unwrap();
    assert!(laptop.status().unwrap().unlocks_itself);
    assert_eq!(std::fs::read_to_string(kept(&home)).unwrap(), PASSPHRASE);

    let wrong = laptop.admin(&Admin::UnlockItself {
        passphrase: Some("not the passphrase".into()),
    });
    assert!(
        matches!(wrong, Err(ClientError::WrongPassphrase(_))),
        "{wrong:?}"
    );

    let off = laptop.admin(&Admin::UnlockItself { passphrase: None });
    assert!(
        matches!(
            off,
            Ok(Done::UnlocksItself {
                unlocks_itself: false
            })
        ),
        "{off:?}"
    );
    assert!(!laptop.status().unwrap().unlocks_itself);
    assert!(!kept(&home).exists(), "turning it off removes the file");

    laptop
        .admin(&Admin::UnlockItself {
            passphrase: Some(PASSPHRASE.into()),
        })
        .unwrap();
    assert!(laptop.status().unwrap().unlocks_itself);
}

#[test]
fn a_drive_made_with_init_is_unlocked_by_its_owners_first_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    drop(
        Drive::init(
            &home,
            &InitOptions {
                passphrase: PASSPHRASE.into(),
                kdf: KdfCost::Testing,
                replication_factor: ReplicationFactor::new(1).unwrap(),
            },
        )
        .unwrap(),
    );
    let (url, code) = instance(&home);

    let wrong = Client::make_owner(
        &url,
        false,
        &setup(&code, "not the passphrase", false),
        &OWNER,
    );
    assert!(
        matches!(wrong, Err(ClientError::WrongPassphrase(_))),
        "{wrong:?}"
    );
    thread::sleep(std::time::Duration::from_millis(1100));

    let secret = Client::make_owner(&url, false, &setup(&code, PASSPHRASE, false), &OWNER).unwrap();
    Client::new(&url, secret, false).unwrap().status().unwrap();
}

#[test]
fn anyone_may_ask_its_version_and_whether_it_has_its_owner_yet() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let (url, code) = instance(&home);

    let about = Client::about(&url, false).unwrap();
    assert_eq!(about.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(about.state, InstanceState::NoOwner);

    Client::make_owner(&url, false, &setup(&code, PASSPHRASE, false), &OWNER).unwrap();
    assert_eq!(
        Client::about(&url, false).unwrap().state,
        InstanceState::Unlocked
    );
}
