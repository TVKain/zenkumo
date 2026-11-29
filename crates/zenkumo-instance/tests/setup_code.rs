//! A new Instance's first Device signs in with a one-time Setup Code from
//! the Instance's log, with no `zenkumo device add` on its machine (#177).

use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use zenkumo_core::{Drive, InitOptions, KdfCost, ReplicationFactor};
use zenkumo_instance::{Client, ClientError, Options, serve};

/// Serves a new drive in `home`, locked, with `devices` already added.
/// Returns its URL and the Setup Code it logged, if it logged one.
fn instance(home: &Path, devices: &[&str]) -> (String, Option<String>) {
    let mut drive = Drive::init(
        home,
        &InitOptions {
            passphrase: "pw".into(),
            kdf: KdfCost::Testing,
            replication_factor: ReplicationFactor::new(1).unwrap(),
        },
    )
    .unwrap();
    for name in devices {
        drive.add_device(name).unwrap();
    }
    drop(drive);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let logged = Arc::new(Mutex::new(None));
    let (ready, started) = mpsc::channel();
    let home = home.to_path_buf();
    let log = Arc::clone(&logged);
    thread::spawn(move || {
        let options = Options {
            setup_code: Box::new(move |code: &str| *log.lock().unwrap() = Some(code.to_owned())),
            ..Options::default()
        };
        serve(&home, listener, &options, move || {
            let _ = ready.send(());
            Ok(())
        })
    });
    started.recv().unwrap();
    let code = logged.lock().unwrap().clone();
    (url, code)
}

#[test]
fn the_first_device_signs_in_with_the_setup_code_and_the_code_then_stops_working() {
    let dir = tempfile::tempdir().unwrap();
    let (url, code) = instance(&dir.path().join("home"), &[]);
    let code = code.expect("a new Instance logs a Setup Code");

    let token = Client::sign_in_with_setup_code(&url, false, &code, "laptop").unwrap();

    let laptop = Client::new(&url, token, false).unwrap();
    laptop.unlock("pw").unwrap();
    assert_eq!(laptop.devices().unwrap(), ["laptop"]);
    let again = Client::sign_in_with_setup_code(&url, false, &code, "thief");
    assert!(
        matches!(&again, Err(ClientError::Refused(why)) if why.contains("Device Token")),
        "{again:?}"
    );
    assert_eq!(laptop.devices().unwrap(), ["laptop"]);
}

#[test]
fn a_wrong_setup_code_is_refused_and_slows_the_next_try() {
    let dir = tempfile::tempdir().unwrap();
    let (url, code) = instance(&dir.path().join("home"), &[]);
    let code = code.unwrap();

    let wrong = Client::sign_in_with_setup_code(&url, false, "AAAA-AAAA-AAAA-AAAA", "laptop");
    assert!(
        matches!(wrong, Err(ClientError::WrongSetupCode(_))),
        "{wrong:?}"
    );
    let too_soon = Client::sign_in_with_setup_code(&url, false, &code, "laptop");
    assert!(
        matches!(&too_soon, Err(ClientError::Refused(why)) if why.contains("try again")),
        "{too_soon:?}"
    );

    thread::sleep(Duration::from_millis(1100));
    Client::sign_in_with_setup_code(&url, false, &code, "laptop").unwrap();
}

#[test]
fn an_instance_with_devices_logs_no_setup_code_and_takes_none() {
    let dir = tempfile::tempdir().unwrap();
    let (url, code) = instance(&dir.path().join("home"), &["desktop"]);

    assert_eq!(code, None);
    let signed_in = Client::sign_in_with_setup_code(&url, false, "AAAA-AAAA-AAAA-AAAA", "laptop");
    assert!(
        matches!(&signed_in, Err(ClientError::Refused(why)) if why.contains("Device Token")),
        "{signed_in:?}"
    );
}
