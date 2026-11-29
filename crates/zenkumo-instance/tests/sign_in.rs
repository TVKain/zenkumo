//! Users sign in with a name and Password from any machine (ADR 0013). A new
//! Instance's Owner is made with the one-time Setup Code from its log
//! (#177).

use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use zenkumo_core::{Drive, InitOptions, KdfCost, ReplicationFactor, SignInSecret};
use zenkumo_instance::{Client, ClientError, Options, SignInDetails, serve};

const PASSWORD: &str = "correct horse battery";

fn khanh_on(machine: &str) -> SignInDetails<'_> {
    SignInDetails {
        user: "Khanh",
        password: PASSWORD,
        machine,
    }
}

/// Serves a new drive in `home`, locked, with its Owner already made if
/// `owner`. Returns its URL and the Setup Code it logged, if it logged one.
fn instance(home: &Path, owner: bool) -> (String, Option<String>) {
    let mut drive = Drive::init(
        home,
        &InitOptions {
            passphrase: "pw".into(),
            kdf: KdfCost::Testing,
            replication_factor: ReplicationFactor::new(1).unwrap(),
        },
    )
    .unwrap();
    if owner {
        drive.make_owner("Khanh", PASSWORD, "desktop").unwrap();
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
fn the_owner_is_made_with_the_setup_code_and_the_code_then_stops_working() {
    let dir = tempfile::tempdir().unwrap();
    let (url, code) = instance(&dir.path().join("home"), false);
    let code = code.expect("a new Instance logs a Setup Code");

    let secret = Client::make_owner(&url, false, &code, &khanh_on("laptop")).unwrap();

    let laptop = Client::new(&url, secret, false).unwrap();
    laptop.unlock("pw").unwrap();
    let listed = laptop.sign_ins().unwrap();
    assert_eq!(listed.user, "Khanh");
    assert_eq!(listed.sign_ins.len(), 1);
    assert_eq!(listed.sign_ins[0].machine, "laptop");
    assert_eq!(listed.sign_ins[0].id, listed.this_sign_in);
    let again = Client::make_owner(
        &url,
        false,
        &code,
        &SignInDetails {
            user: "Thief",
            password: PASSWORD,
            machine: "elsewhere",
        },
    );
    assert!(
        matches!(&again, Err(ClientError::Refused(why)) if why.contains("Owner already")),
        "{again:?}"
    );
}

#[test]
fn a_wrong_setup_code_is_refused_and_slows_the_next_try() {
    let dir = tempfile::tempdir().unwrap();
    let (url, code) = instance(&dir.path().join("home"), false);
    let code = code.unwrap();

    let wrong = Client::make_owner(&url, false, "AAAA-AAAA-AAAA-AAAA", &khanh_on("laptop"));
    assert!(
        matches!(wrong, Err(ClientError::WrongSetupCode(_))),
        "{wrong:?}"
    );
    let too_soon = Client::make_owner(&url, false, &code, &khanh_on("laptop"));
    assert!(
        matches!(&too_soon, Err(ClientError::Refused(why)) if why.contains("try again")),
        "{too_soon:?}"
    );

    thread::sleep(Duration::from_millis(1100));
    Client::make_owner(&url, false, &code, &khanh_on("laptop")).unwrap();
}

#[test]
fn an_instance_with_its_owner_logs_no_setup_code_and_takes_none() {
    let dir = tempfile::tempdir().unwrap();
    let (url, code) = instance(&dir.path().join("home"), true);

    assert_eq!(code, None);
    let made = Client::make_owner(&url, false, "AAAA-AAAA-AAAA-AAAA", &khanh_on("laptop"));
    assert!(
        matches!(&made, Err(ClientError::Refused(why)) if why.contains("sign in")),
        "{made:?}"
    );
}

#[test]
fn a_user_signs_in_on_another_machine_while_locked_and_signs_it_out_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);

    let laptop = Client::new(
        &url,
        Client::sign_in(&url, false, &khanh_on("laptop")).unwrap(),
        false,
    )
    .unwrap();
    let phone = Client::new(
        &url,
        Client::sign_in(&url, false, &khanh_on("phone")).unwrap(),
        false,
    )
    .unwrap();

    let listed = laptop.sign_ins().unwrap();
    assert_eq!(listed.sign_ins.len(), 3, "desktop, laptop and phone");
    let phone_id = phone.sign_ins().unwrap().this_sign_in;
    laptop.sign_out(&phone_id).unwrap();
    let after = phone.sign_ins();
    assert!(
        matches!(after, Err(ClientError::NotSignedIn(_))),
        "{after:?}"
    );
    assert_eq!(laptop.sign_ins().unwrap().sign_ins.len(), 2);
}

#[test]
fn a_wrong_password_is_refused_and_slows_the_next_try() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);

    let wrong = Client::sign_in(
        &url,
        false,
        &SignInDetails {
            user: "Khanh",
            password: "not the password",
            machine: "laptop",
        },
    );
    assert!(
        matches!(wrong, Err(ClientError::WrongPassword(_))),
        "{wrong:?}"
    );
    let too_soon = Client::sign_in(&url, false, &khanh_on("laptop"));
    assert!(
        matches!(&too_soon, Err(ClientError::Refused(why)) if why.contains("try again")),
        "{too_soon:?}"
    );

    thread::sleep(Duration::from_millis(1100));
    Client::sign_in(&url, false, &khanh_on("laptop")).unwrap();
}

#[test]
fn changing_the_password_signs_out_the_other_machines_and_everywhere_signs_out_all() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);
    let sign_in = |machine| {
        Client::new(
            &url,
            Client::sign_in(&url, false, &khanh_on(machine)).unwrap(),
            false,
        )
        .unwrap()
    };
    let laptop = sign_in("laptop");
    let phone = sign_in("phone");
    let new = "a new password, long enough";

    laptop.change_password(PASSWORD, new).unwrap();

    assert!(matches!(phone.sign_ins(), Err(ClientError::NotSignedIn(_))));
    assert_eq!(laptop.sign_ins().unwrap().sign_ins.len(), 1);
    let tablet = Client::new(
        &url,
        Client::sign_in(
            &url,
            false,
            &SignInDetails {
                user: "khanh",
                password: new,
                machine: "tablet",
            },
        )
        .unwrap(),
        false,
    )
    .unwrap();
    tablet.sign_out_everywhere().unwrap();
    assert!(matches!(
        laptop.sign_ins(),
        Err(ClientError::NotSignedIn(_))
    ));
    assert!(matches!(
        tablet.sign_ins(),
        Err(ClientError::NotSignedIn(_))
    ));
}

#[test]
fn a_machine_that_never_signed_in_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);

    let stranger = Client::new(&url, SignInSecret::new("made up"), false).unwrap();

    let refused = stranger.unlock("pw");
    assert!(
        matches!(refused, Err(ClientError::NotSignedIn(_))),
        "{refused:?}"
    );
}
