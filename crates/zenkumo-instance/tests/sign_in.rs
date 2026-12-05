//! Users sign in with a name and Password from any machine (ADR 0013). A new
//! Instance's Owner is made with the one-time Setup Code from its log
//! (#177). File managers reach the files with App Passwords (#210). Admins
//! look after Users, and nothing they do reaches the Owner (#211).

use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use base64::Engine;
use zenkumo_core::{Drive, InitOptions, KdfCost, ReplicationFactor, Role, SignInSecret};
use zenkumo_instance::{Client, ClientError, Options, SetupDetails, SignInDetails, serve};

const PASSWORD: &str = "correct horse battery";

/// The Setup Code given, with the Passphrase of the drive made below.
fn setup(code: &str) -> SetupDetails<'_> {
    SetupDetails {
        code,
        passphrase: "pw",
        unlock_itself: false,
    }
}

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

    let secret = Client::make_owner(&url, false, &setup(&code), &khanh_on("laptop")).unwrap();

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
        &setup(&code),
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

    let wrong = Client::make_owner(
        &url,
        false,
        &setup("AAAA-AAAA-AAAA-AAAA"),
        &khanh_on("laptop"),
    );
    assert!(
        matches!(wrong, Err(ClientError::WrongSetupCode(_))),
        "{wrong:?}"
    );
    let too_soon = Client::make_owner(&url, false, &setup(&code), &khanh_on("laptop"));
    assert!(
        matches!(&too_soon, Err(ClientError::Refused(why)) if why.contains("try again")),
        "{too_soon:?}"
    );

    thread::sleep(Duration::from_millis(1100));
    Client::make_owner(&url, false, &setup(&code), &khanh_on("laptop")).unwrap();
}

#[test]
fn an_instance_with_its_owner_logs_no_setup_code_and_takes_none() {
    let dir = tempfile::tempdir().unwrap();
    let (url, code) = instance(&dir.path().join("home"), true);

    assert_eq!(code, None);
    let made = Client::make_owner(
        &url,
        false,
        &setup("AAAA-AAAA-AAAA-AAAA"),
        &khanh_on("laptop"),
    );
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

/// What `/dav/` answers a file manager presenting `user` and `password`.
fn dav_status(url: &str, user: &str, password: &str) -> u16 {
    let pair = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .allow_non_standard_methods(true)
        .build()
        .into();
    agent
        .run(
            ureq::http::Request::builder()
                .method("PROPFIND")
                .uri(format!("{url}/dav/"))
                .header("Authorization", format!("Basic {pair}"))
                .header("Depth", "0")
                .body(Vec::new())
                .unwrap(),
        )
        .unwrap()
        .status()
        .as_u16()
}

fn signed_in_unlocked(url: &str) -> (Client, SignInSecret) {
    let secret = Client::sign_in(url, false, &khanh_on("laptop")).unwrap();
    let laptop = Client::new(url, secret.clone(), false).unwrap();
    laptop.unlock("pw").unwrap();
    (laptop, secret)
}

#[test]
fn a_file_manager_reaches_the_files_with_an_app_password_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);
    let (laptop, sign_in) = signed_in_unlocked(&url);

    let made = laptop.make_app_password("Finder").unwrap();
    let app = made.secret.expose();

    assert_eq!(dav_status(&url, "khanh", app), 207);
    assert_eq!(
        dav_status(&url, "Khanh", sign_in.expose()),
        401,
        "a Sign-in secret"
    );
    assert_eq!(dav_status(&url, "Khanh", PASSWORD), 401, "the Password");
    assert_eq!(dav_status(&url, "Ana", app), 401, "another name");
    let as_api = Client::new(&url, SignInSecret::new(app), false).unwrap();
    assert!(
        matches!(as_api.sign_ins(), Err(ClientError::NotSignedIn(_))),
        "an App Password reaches no more than the files"
    );
}

#[test]
fn the_desktop_apps_files_page_reaches_the_files_with_its_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);
    let (laptop, sign_in) = signed_in_unlocked(&url);

    assert!(laptop.list("/").unwrap().is_empty(), "a new drive");

    laptop.sign_out_everywhere().unwrap();
    let signed_out = Client::new(&url, sign_in, false).unwrap();
    assert!(
        signed_out.list("/").is_err(),
        "an ended Sign-in reaches nothing"
    );
}

#[test]
fn a_revoked_app_password_stops_working_and_the_list_shows_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);
    let (laptop, _) = signed_in_unlocked(&url);
    let finder = laptop.make_app_password("Finder").unwrap();
    let phone = laptop.make_app_password("Files on the phone").unwrap();

    laptop.revoke_app_password(&finder.id).unwrap();

    assert_eq!(dav_status(&url, "Khanh", finder.secret.expose()), 401);
    assert_eq!(dav_status(&url, "Khanh", phone.secret.expose()), 207);
    let names: Vec<String> = laptop
        .app_passwords()
        .unwrap()
        .into_iter()
        .map(|a| a.name)
        .collect();
    assert_eq!(names, ["Files on the phone"]);
}

#[test]
fn a_file_manager_is_told_the_instance_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);
    let laptop = Client::new(
        &url,
        Client::sign_in(&url, false, &khanh_on("laptop")).unwrap(),
        false,
    )
    .unwrap();

    let made = laptop.make_app_password("Finder").unwrap();

    assert_eq!(dav_status(&url, "Khanh", made.secret.expose()), 423);
}

/// The Owner, Khanh, signed in and unlocked, and an Admin, Ana, whom
/// Khanh added.
fn owner_and_admin(url: &str) -> (Client, Client) {
    let (owner, _) = signed_in_unlocked(url);
    owner.add_user("Ana", PASSWORD).unwrap();
    let ana = SignInDetails {
        user: "Ana",
        password: PASSWORD,
        machine: "phone",
    };
    let admin = Client::new(url, Client::sign_in(url, false, &ana).unwrap(), false).unwrap();
    (owner, admin)
}

fn roles(client: &Client) -> Vec<(String, Role)> {
    client
        .users()
        .unwrap()
        .into_iter()
        .map(|u| (u.name, u.role))
        .collect()
}

#[test]
fn an_admin_adds_users_who_are_admins_and_removing_one_signs_them_out() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);
    let (owner, admin) = owner_and_admin(&url);

    admin.add_user("Bảo", PASSWORD).unwrap();
    let bao = SignInDetails {
        user: "bảo",
        password: PASSWORD,
        machine: "desktop",
    };
    let bao = Client::new(&url, Client::sign_in(&url, false, &bao).unwrap(), false).unwrap();
    let finder = bao.make_app_password("Finder").unwrap();

    assert_eq!(
        roles(&admin),
        [
            ("Ana".to_owned(), Role::Admin),
            ("Bảo".to_owned(), Role::Admin),
            ("Khanh".to_owned(), Role::Owner),
        ]
    );
    owner.remove_user("Bảo").unwrap();
    assert!(matches!(bao.sign_ins(), Err(ClientError::NotSignedIn(_))));
    assert_eq!(dav_status(&url, "Bảo", finder.secret.expose()), 401);
}

#[test]
fn an_admin_resets_a_password_and_ends_anyones_sign_ins_and_app_passwords() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);
    let (owner, admin) = owner_and_admin(&url);
    let finder = admin.make_app_password("Finder").unwrap();

    let ana = owner.sign_ins_of("ana").unwrap();
    assert_eq!(ana.len(), 1);
    assert_eq!(owner.app_passwords_of("Ana").unwrap().len(), 1);
    owner.revoke_app_password_of("Ana", &finder.id).unwrap();
    assert_eq!(dav_status(&url, "Ana", finder.secret.expose()), 401);
    owner.sign_out_of("Ana", &ana[0].id).unwrap();
    assert!(matches!(admin.sign_ins(), Err(ClientError::NotSignedIn(_))));

    let new = "set by the Owner, long enough";
    owner.reset_password_of("Ana", new).unwrap();
    let ana = SignInDetails {
        user: "Ana",
        password: new,
        machine: "phone",
    };
    Client::sign_in(&url, false, &ana).unwrap();
}

#[test]
fn nothing_an_admin_does_reaches_the_owner_and_the_instance_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);
    let (owner, admin) = owner_and_admin(&url);
    let laptop = owner.sign_ins().unwrap().this_sign_in;
    let finder = owner.make_app_password("Finder").unwrap();

    let refusals = [
        admin.remove_user("Khanh").unwrap_err(),
        admin
            .reset_password_of("Khanh", "taken over, long enough")
            .unwrap_err(),
        admin.sign_out_of("Khanh", &laptop).unwrap_err(),
        admin.sign_out_everywhere_of("Khanh").unwrap_err(),
        admin
            .revoke_app_password_of("Khanh", &finder.id)
            .unwrap_err(),
        admin.hand_over("Ana").unwrap_err(),
    ];

    for refused in &refusals {
        assert!(
            matches!(refused, ClientError::NotAllowed(why) if why.contains("Owner")),
            "{refused:?}"
        );
    }
    owner.sign_ins().unwrap();
    assert_eq!(dav_status(&url, "Khanh", finder.secret.expose()), 207);
}

#[test]
fn the_owner_hands_ownership_over_and_becomes_an_admin() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = instance(&dir.path().join("home"), true);
    let (owner, admin) = owner_and_admin(&url);
    assert!(matches!(
        owner.remove_user("Khanh"),
        Err(ClientError::NotAllowed(_))
    ));

    owner.hand_over("Ana").unwrap();

    assert_eq!(
        roles(&owner),
        [
            ("Ana".to_owned(), Role::Owner),
            ("Khanh".to_owned(), Role::Admin)
        ]
    );
    assert!(matches!(
        owner.remove_user("Ana"),
        Err(ClientError::NotAllowed(_))
    ));
    admin.remove_user("Khanh").unwrap();
}
