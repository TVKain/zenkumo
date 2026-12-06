//! A real Instance on a temp folder, for the app to reach, its Owner
//! signed in on "laptop".
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use tempfile::TempDir;
use zenkumo_core::{
    Drive, FakeKind, InitOptions, KdfCost, Login, NewStorageAccount, ReplicationFactor, Takeover,
};
use zenkumo_desktop::sign_in::InstanceAddress;
use zenkumo_instance::admin::Admin;
use zenkumo_instance::{Client, Options, serve};

pub const PASSPHRASE: &str = "pw";
/// What a new Instance's Owner chooses: held to the rule, unlike [`PASSPHRASE`].
pub const NEW_PASSPHRASE: &str = "a passphrase for the drive";
pub const OWNER: &str = "Khanh";
pub const PASSWORD: &str = "correct horse battery";

pub struct Instance {
    pub address: InstanceAddress,
    pub token: String,
    pub dir: TempDir,
}

/// An Instance with its Owner signed in on "laptop", serving until the
/// test ends.
pub fn instance(unlocked: bool) -> Instance {
    let dir = tempfile::tempdir().unwrap();
    let (home, token) = init(&dir);
    let url = serve_at(home, unlocked);
    Instance {
        address: InstanceAddress {
            url,
            allow_plain_http: false,
        },
        token,
        dir,
    }
}

/// An unlocked Instance holding three files on one Storage Account whose
/// every read takes `read`: its own Scrub, due at start, takes three.
pub fn slow_instance(read: Duration) -> Instance {
    let dir = tempfile::tempdir().unwrap();
    let (home, token) = init(&dir);
    let account = dir.path().join("slow");
    let mut drive = Drive::open(&home, PASSPHRASE).unwrap();
    let login = Login::Fake {
        path: account.clone(),
        kind: FakeKind::Alpha,
    };
    drive
        .add_storage_account(NewStorageAccount::new("slow", login), Takeover::Refuse)
        .unwrap();
    for name in ["/one", "/two", "/three"] {
        drive.put(name, name.as_bytes()).unwrap();
    }
    drop(drive);
    let mut delay = account.into_os_string();
    delay.push(".read-delay");
    std::fs::write(delay, read.as_millis().to_string()).unwrap();
    let url = serve_at(home, true);
    Instance {
        address: InstanceAddress {
            url,
            allow_plain_http: false,
        },
        token,
        dir,
    }
}

/// A new Instance, with no drive and no Owner yet; and the Setup Code it
/// logged to make one with (ADR 0014). Its `token` is empty.
pub fn new_instance() -> (Instance, String) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let logged = Arc::new(Mutex::new(None));
    let log = Arc::clone(&logged);
    let (ready, started) = mpsc::channel();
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
    started.recv().expect("the Instance started");
    let code = logged.lock().unwrap().clone().expect("a Setup Code");
    let instance = Instance {
        address: InstanceAddress {
            url,
            allow_plain_http: false,
        },
        token: String::new(),
        dir,
    };
    (instance, code)
}

/// An Instance whose drive has `folders` made and `files` Put, with a
/// local-dir Storage Account to hold them.
pub fn instance_with_files(unlocked: bool, folders: &[&str], files: &[(&str, &[u8])]) -> Instance {
    let dir = tempfile::tempdir().unwrap();
    let (home, token) = init(&dir);
    let mut drive = Drive::open(&home, PASSPHRASE).unwrap();
    let path = dir.path().join("account");
    std::fs::create_dir_all(&path).unwrap();
    drive
        .add_storage_account(
            NewStorageAccount::new("a", Login::LocalDir { path }),
            Takeover::Refuse,
        )
        .unwrap();
    for folder in folders {
        drive.mkdir(folder).unwrap();
    }
    for (path, content) in files {
        drive.put(path, *content).unwrap();
    }
    drop(drive);
    let url = serve_at(home, unlocked);
    Instance {
        address: InstanceAddress {
            url,
            allow_plain_http: false,
        },
        token,
        dir,
    }
}

/// The same drive served twice, from two copies of its home: unlocked at
/// the first address, locked at the second, as if the Instance restarted.
pub fn unlocked_then_restarted() -> (Instance, String) {
    let dir = tempfile::tempdir().unwrap();
    let (home, token) = init(&dir);
    let copy = dir.path().join("home-after-restart");
    copy_dir(&home, &copy);
    let unlocked = serve_at(home, true);
    let locked = serve_at(copy, false);
    let instance = Instance {
        address: InstanceAddress {
            url: unlocked,
            allow_plain_http: false,
        },
        token,
        dir,
    };
    (instance, locked)
}

/// A new drive in `dir`, its Owner signed in on "laptop"; its home and
/// that Sign-in's secret.
fn init(dir: &TempDir) -> (PathBuf, String) {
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
    let token = drive
        .make_owner(OWNER, PASSWORD, "laptop")
        .unwrap()
        .expose()
        .to_owned();
    (home, token)
}

/// Serves `home` until the test ends; its URL.
fn serve_at(home: PathBuf, unlocked: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    if unlocked {
        let drive = Drive::open(&home, PASSPHRASE).unwrap();
        drive.unlock_itself(Some(PASSPHRASE)).unwrap();
    }
    let (ready, started) = mpsc::channel();
    thread::spawn(move || {
        serve(&home, listener, &Options::default(), move || {
            let _ = ready.send(());
            Ok(())
        })
    });
    started.recv().expect("the Instance started");
    url
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Stands between the app and an Instance, so a test can cut the line or
/// switch it to another Instance.
pub struct Relay {
    pub url: String,
    to: Arc<Mutex<Option<String>>>,
    open: Arc<Mutex<Vec<TcpStream>>>,
    /// Connections that got through to the Instance, and that were cut.
    passed: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
    paused: Arc<AtomicBool>,
}

impl Relay {
    pub fn to(url: &str) -> Relay {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let relay = Relay {
            url: format!("http://{}", listener.local_addr().unwrap()),
            to: Arc::new(Mutex::new(Some(host(url)))),
            open: Arc::default(),
            passed: Arc::default(),
            dropped: Arc::default(),
            paused: Arc::default(),
        };
        let (to, open, held) = (relay.to.clone(), relay.open.clone(), relay.paused.clone());
        let (passed, dropped) = (relay.passed.clone(), relay.dropped.clone());
        thread::spawn(move || {
            for app in listener.incoming() {
                let Ok(app) = app else { continue };
                let target = to.lock().unwrap().clone();
                // Cut: the app's connection closes at once.
                let Some(target) = target else {
                    dropped.fetch_add(1, Ordering::SeqCst);
                    continue;
                };
                let Ok(instance) = TcpStream::connect(target) else {
                    dropped.fetch_add(1, Ordering::SeqCst);
                    continue;
                };
                passed.fetch_add(1, Ordering::SeqCst);
                let mut streams = open.lock().unwrap();
                streams.push(app.try_clone().unwrap());
                streams.push(instance.try_clone().unwrap());
                pump(
                    app.try_clone().unwrap(),
                    instance.try_clone().unwrap(),
                    held.clone(),
                );
                pump(instance, app, held.clone());
            }
        });
        relay
    }

    /// Nothing gets through until `switch`.
    pub fn cut(&self) {
        *self.to.lock().unwrap() = None;
        self.close_open();
    }

    /// From now on, everything goes to `url`.
    pub fn switch(&self, url: &str) {
        *self.to.lock().unwrap() = Some(host(url));
        self.close_open();
    }

    /// How many connections got through, and how many were cut.
    pub fn counts(&self) -> (usize, usize) {
        (
            self.passed.load(Ordering::SeqCst),
            self.dropped.load(Ordering::SeqCst),
        )
    }

    /// Holds everything sent either way until `resume`, the line still
    /// open.
    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }

    fn close_open(&self) {
        for stream in self.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

fn host(url: &str) -> String {
    url.trim_start_matches("http://").to_owned()
}

fn pump(mut from: TcpStream, mut to: TcpStream, paused: Arc<AtomicBool>) {
    thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        loop {
            while paused.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(10));
            }
            match from.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    while paused.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(10));
                    }
                    if to.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = to.shutdown(Shutdown::Write);
    });
}

impl Instance {
    /// The Owner, signed in on another machine: still signed in when the
    /// app signs out.
    pub fn elsewhere(&self) -> Client {
        let secret = Client::sign_in(
            &self.address.url,
            false,
            &zenkumo_instance::SignInDetails {
                user: OWNER,
                password: PASSWORD,
                machine: "phone",
            },
        )
        .unwrap();
        Client::new(&self.address.url, secret, false).unwrap()
    }

    pub fn client(&self) -> Client {
        Client::new(
            &self.address.url,
            zenkumo_core::SignInSecret::new(self.token.clone()),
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
                login: Some(zenkumo_core::Login::LocalDir { path }),
                cap,
                reserve: 0,
                take_over: false,
                purge: false,
            })
            .unwrap();
    }
}
