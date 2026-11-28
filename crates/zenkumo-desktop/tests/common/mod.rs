//! A real Instance on a temp folder, for the app to reach as a Device.
#![allow(dead_code)]

use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

use tempfile::TempDir;
use zenkumo_core::{Drive, InitOptions, KdfCost, ReplicationFactor};
use zenkumo_desktop::sign_in::InstanceAddress;
use zenkumo_instance::admin::Admin;
use zenkumo_instance::{Client, Options, serve};

pub const PASSPHRASE: &str = "pw";

pub struct Instance {
    pub address: InstanceAddress,
    pub token: String,
    pub dir: TempDir,
}

/// An Instance with one Device, "laptop", serving until the test ends.
pub fn instance(unlocked: bool) -> Instance {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let mut drive = Drive::init(
        &home,
        &InitOptions {
            passphrase: PASSPHRASE.into(),
            kdf: KdfCost::Testing,
            replication_factor: ReplicationFactor::new(1).unwrap(),
        },
    )
    .unwrap();
    let token = drive.add_device("laptop").unwrap().expose().to_owned();
    drop(drive);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (ready, started) = mpsc::channel();
    thread::spawn(move || {
        let options = Options {
            passphrase: unlocked.then(|| PASSPHRASE.to_owned()),
            ..Options::default()
        };
        serve(&home, listener, &options, move || {
            let _ = ready.send(());
            Ok(())
        })
    });
    started.recv().expect("the Instance started");
    Instance {
        address: InstanceAddress {
            url,
            allow_plain_http: false,
        },
        token,
        dir,
    }
}

impl Instance {
    pub fn client(&self) -> Client {
        Client::new(
            &self.address.url,
            zenkumo_core::DeviceToken::new(self.token.clone()),
            false,
        )
        .unwrap()
    }

    /// Adds a local-dir Storage Account with `cap` bytes, or unlimited.
    pub fn add_account(&self, name: &str, cap: Option<u64>) {
        let path = self.dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        self.client()
            .admin(&Admin::AddAccount {
                name: name.into(),
                login: zenkumo_core::Login::LocalDir { path },
                cap,
                reserve: 0,
                take_over: false,
            })
            .unwrap();
    }
}
