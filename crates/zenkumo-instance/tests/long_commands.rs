//! A long command, such as a Scrub on a slow Provider, takes the drive a
//! Chunk at a time, so the Instance answers other requests meanwhile (#143).

use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use zenkumo_core::{
    Drive, FakeKind, InitOptions, KdfCost, Login, NewStorageAccount, Progress, ReplicationFactor,
    SignInSecret, Takeover,
};
use zenkumo_instance::admin::{Admin, Done};
use zenkumo_instance::{Client, Options, Upkeep, UpkeepJob, serve};

/// How long the slow Provider takes over each read.
const READ: Duration = Duration::from_millis(800);

/// An Instance on one slow Provider holding three one-Chunk files, and a
/// way to make a signed-in client for it. Keep the folder while it runs.
fn slow_instance() -> (tempfile::TempDir, impl Fn() -> Client) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let account = dir.path().join("slow");
    let mut drive = Drive::init(
        &home,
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
    // Served unlocked from the start.
    drive.unlock_itself(Some("pw")).unwrap();
    drop(drive);
    let mut delay = account.into_os_string();
    delay.push(".read-delay");
    std::fs::write(delay, READ.as_millis().to_string()).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (ready, started) = mpsc::channel();
    thread::spawn(move || {
        let options = Options::default();
        serve(&home, listener, &options, move || {
            let _ = ready.send(());
            Ok(())
        })
    });
    started.recv().unwrap();
    let client = move || Client::new(&url, SignInSecret::new(token.clone()), false).unwrap();
    (dir, client)
}

#[test]
fn the_instance_answers_while_a_scrub_runs_on_a_slow_provider() {
    let (_dir, client) = slow_instance();

    let scrubbing = {
        let client = client();
        thread::spawn(move || client.admin(&Admin::Scrub))
    };
    // Asked again and again until the Scrub ends: the Instance's own Scrub,
    // due at start, runs first, and then the one asked for.
    // Several computers ask at once, so a step that took the drive straight
    // back, ahead of a request already waiting for it, would show.
    let askers: Vec<_> = (0..4)
        .map(|_| {
            let client = client();
            thread::spawn(move || {
                let mut slowest = Duration::ZERO;
                let until = Instant::now() + READ * 12;
                while Instant::now() < until {
                    let asked = Instant::now();
                    client.status().unwrap();
                    slowest = slowest.max(asked.elapsed());
                    thread::sleep(READ / 8);
                }
                slowest
            })
        })
        .collect();
    let slowest = askers.into_iter().map(|a| a.join().unwrap()).max().unwrap();
    while !scrubbing.is_finished() {
        thread::sleep(READ / 4);
    }

    assert!(
        slowest < READ + READ / 2,
        "a status took {slowest:?}, as long as a Scrub of three Chunks"
    );
    match scrubbing.join().unwrap().unwrap() {
        Done::Scrubbed { report } => assert_eq!(report.checked, 3),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_status_says_how_far_a_running_scrub_has_got() {
    let (_dir, client) = slow_instance();

    let scrubbing = {
        let client = client();
        thread::spawn(move || client.admin(&Admin::Scrub))
    };
    let mut seen = Vec::new();
    while !scrubbing.is_finished() {
        if let Some(upkeep) = client().status().unwrap().upkeep
            && seen.last() != Some(&upkeep)
        {
            seen.push(upkeep);
        }
        thread::sleep(READ / 8);
    }
    scrubbing.join().unwrap().unwrap();

    // The Instance's own Scrub, due at start, and then the one asked for.
    let scrub = |done| Upkeep {
        job: UpkeepJob::Scrub,
        progress: Progress { done, of: 3 },
    };
    assert!(seen.ends_with(&[scrub(0), scrub(1), scrub(2)]), "{seen:?}");
    assert_eq!(client().status().unwrap().upkeep, None);
}
