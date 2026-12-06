//! Storage Accounts added from a signed-in computer (#185).

use std::net::TcpListener;
use std::path::Path;
use std::sync::mpsc;
use std::thread;

use zenkumo_core::{Drive, InitOptions, KdfCost, ReplicationFactor, SignInSecret};
use zenkumo_instance::admin::{Admin, Done};
use zenkumo_instance::{Client, Options, serve};

fn instance(home: &Path) -> Client {
    let mut drive = Drive::init(
        home,
        &InitOptions {
            passphrase: "pw".into(),
            kdf: KdfCost::Testing,
            replication_factor: ReplicationFactor::new(1).unwrap(),
        },
    )
    .unwrap();
    let token = drive
        .make_owner("Khanh", "correct horse battery", "laptop")
        .unwrap()
        .expose()
        .to_owned();
    // Served unlocked from the start.
    drive.unlock_itself(Some("pw")).unwrap();
    drop(drive);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (ready, started) = mpsc::channel();
    let home = home.to_path_buf();
    thread::spawn(move || {
        let options = Options::default();
        serve(&home, listener, &options, move || {
            let _ = ready.send(());
            Ok(())
        })
    });
    started.recv().unwrap();
    Client::new(&url, SignInSecret::new(token), false).unwrap()
}

#[test]
fn a_folder_account_added_from_a_device_is_kept_where_the_instance_chooses() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let client = instance(&home);

    let added = client.admin(&Admin::AddAccount {
        name: "disk".into(),
        login: None,
        cap: None,
        reserve: 0,
        take_over: false,
        purge: false,
    });
    assert!(matches!(added, Ok(Done::Changed)), "{added:?}");

    let Ok(Done::Accounts { accounts }) = client.admin(&Admin::Accounts) else {
        panic!("the accounts");
    };
    let folder = accounts[0].folder.clone().expect("where it keeps Replicas");
    assert!(folder.starts_with(std::path::absolute(home.join("storage")).unwrap()));
    assert!(folder.is_dir());
    assert!(accounts[0].reserve >= 2 << 30, "the automatic Reserve");
}

#[test]
fn a_device_from_before_says_which_login_it_means() {
    // As 1.2.0's desktop app sends it.
    let admin: Admin = serde_json::from_str(
        r#"{"command":"add-account","name":"disk","login":{"provider":"local-dir","path":"/srv/disk"},"cap":null,"reserve":0,"take_over":false}"#,
    )
    .unwrap();
    assert!(matches!(admin, Admin::AddAccount { login: Some(_), .. }));
}
