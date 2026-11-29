//! Downloads from the Virtual Drive to this computer (#164) and uploads
//! to it (#165, #180), against a real Instance.

mod common;

use std::fs;
use std::path::Path;

use common::{instance, instance_with_files};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use zenkumo_desktop::transfers::{Progress, Stopped, Transfers, download, free_path, upload};
use zenkumo_instance::Client;
use zenkumo_instance::files::Kind;

/// Every file and folder under `dir`, as `/`-separated paths.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, at: &str, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{at}{}", entry.file_name().to_string_lossy());
            if entry.file_type().unwrap().is_dir() {
                out.push(format!("{name}/"));
                walk(&entry.path(), &format!("{name}/"), out);
            } else {
                out.push(name);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, "", &mut out);
    out.sort();
    out
}

#[test]
fn a_file_comes_down_whole_with_its_progress_counted() {
    let content: Vec<u8> = (0..300_000u32)
        .map(|i| u8::try_from(i % 7).unwrap())
        .collect();
    let instance = instance_with_files(true, &[], &[("/a b.bin", &content)]);
    let here = tempfile::tempdir().unwrap();
    let to = here.path().join("a b.bin");
    let progress = Progress::default();

    download(&instance.client(), "/a b.bin", Kind::File, &to, &progress).unwrap();

    assert!(
        fs::read(&to).unwrap() == content,
        "the file came down different"
    );
    assert_eq!(progress.total(), 300_000);
    assert_eq!(progress.done(), 300_000);
    assert_eq!(tree(here.path()), ["a b.bin"]);
}

#[test]
fn a_folder_comes_down_as_a_folder() {
    let instance = instance_with_files(
        true,
        &["/Photos", "/Photos/Summer", "/Photos/Empty"],
        &[
            ("/Photos/beach.jpg", b"sand"),
            ("/Photos/Summer/sea.jpg", b"waves"),
        ],
    );
    let here = tempfile::tempdir().unwrap();
    let progress = Progress::default();

    download(
        &instance.client(),
        "/Photos",
        Kind::Folder,
        &here.path().join("Photos"),
        &progress,
    )
    .unwrap();

    assert_eq!(
        tree(here.path()),
        [
            "Photos/",
            "Photos/Empty/",
            "Photos/Summer/",
            "Photos/Summer/sea.jpg",
            "Photos/beach.jpg"
        ]
    );
    assert_eq!(
        fs::read(here.path().join("Photos/Summer/sea.jpg")).unwrap(),
        b"waves"
    );
    assert_eq!((progress.done(), progress.total()), (9, 9));
}

#[test]
fn a_cancelled_download_leaves_nothing_behind() {
    let instance = instance_with_files(
        true,
        &["/Photos"],
        &[("/notes.txt", b"hello"), ("/Photos/beach.jpg", b"sand")],
    );
    let here = tempfile::tempdir().unwrap();
    let client = instance.client();

    for (remote, kind, name) in [
        ("/notes.txt", Kind::File, "notes.txt"),
        ("/Photos", Kind::Folder, "Photos"),
    ] {
        let progress = Progress::default();
        progress.cancel();
        let stopped = download(&client, remote, kind, &here.path().join(name), &progress);
        assert!(matches!(stopped, Err(Stopped::Cancelled)), "{stopped:?}");
    }
    assert_eq!(tree(here.path()), Vec::<String>::new());
}

#[test]
fn a_file_saved_over_is_left_as_it_was_when_the_download_fails() {
    let instance = instance_with_files(true, &[], &[]);
    let here = tempfile::tempdir().unwrap();
    let to = here.path().join("notes.txt");
    fs::write(&to, b"mine").unwrap();

    let stopped = download(
        &instance.client(),
        "/notes.txt",
        Kind::File,
        &to,
        &Progress::default(),
    );

    match stopped {
        Err(Stopped::Failed(why)) => assert!(why.contains("/notes.txt"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(fs::read(&to).unwrap(), b"mine");
    assert_eq!(tree(here.path()), ["notes.txt"]);
}

#[test]
fn a_name_already_taken_here_gets_a_number() {
    let here = tempfile::tempdir().unwrap();
    assert_eq!(
        free_path(here.path(), "notes.txt"),
        here.path().join("notes.txt")
    );
    fs::write(here.path().join("notes.txt"), b"").unwrap();
    fs::write(here.path().join("notes (1).txt"), b"").unwrap();
    assert_eq!(
        free_path(here.path(), "notes.txt"),
        here.path().join("notes (2).txt")
    );
    fs::create_dir(here.path().join("Photos")).unwrap();
    assert_eq!(
        free_path(here.path(), "Photos"),
        here.path().join("Photos (1)")
    );
}

#[test]
fn the_transfers_say_how_many_are_done() {
    let mut transfers = Transfers::default();
    assert_eq!(transfers.summary(), None);

    let (a, _) = transfers.add("notes.txt");
    let (b, b_progress) = transfers.add("Photos");
    let (c, _) = transfers.add("big.bin");
    assert_eq!(transfers.running(), 3);
    assert_eq!(
        transfers.summary().as_deref(),
        Some("Transfers: 0 of 3 done")
    );

    transfers.finish(a, Ok(()));
    transfers.cancel(b);
    assert!(b_progress.is_cancelled());
    transfers.finish(b, Err(Stopped::Cancelled));
    transfers.finish(c, Err(Stopped::Failed("the disk is full".into())));
    assert_eq!(transfers.running(), 0);
    assert_eq!(
        transfers.summary().as_deref(),
        Some("Transfers: 3 of 3 done")
    );

    transfers.clear_finished();
    assert_eq!(transfers.summary(), None);
}

/// Everything on the drive under `folder`, as `/`-separated paths.
fn drive_tree(client: &Client, folder: &str) -> Vec<String> {
    fn walk(client: &Client, folder: &str, at: &str, out: &mut Vec<String>) {
        for entry in client.list(folder).unwrap() {
            let name = format!("{at}{}", entry.name);
            if entry.kind == Kind::Folder {
                out.push(format!("{name}/"));
                walk(
                    client,
                    &format!("{folder}/{}", entry.name).replace("//", "/"),
                    &format!("{name}/"),
                    out,
                );
            } else {
                out.push(name);
            }
        }
    }
    let mut out = Vec::new();
    walk(client, folder, "", &mut out);
    out.sort();
    out
}

fn drive_file(client: &Client, path: &str) -> Vec<u8> {
    let mut got = Vec::new();
    std::io::Read::read_to_end(&mut client.read(path).unwrap(), &mut got).unwrap();
    got
}

/// A local folder `Trip` with a nested folder, an empty one and three files.
fn local_trip(dir: &Path) -> std::path::PathBuf {
    let trip = dir.join("Trip");
    fs::create_dir_all(trip.join("Day 1")).unwrap();
    fs::create_dir_all(trip.join("Empty")).unwrap();
    fs::write(trip.join("plan.txt"), b"go").unwrap();
    fs::write(trip.join("Day 1/sea.jpg"), b"waves").unwrap();
    fs::write(trip.join("Day 1/bé.jpg"), b"").unwrap();
    trip
}

#[test]
fn a_file_goes_up_whole_with_its_progress_counted() {
    let content: Vec<u8> = (0..300_000u32)
        .map(|i| u8::try_from(i % 11).unwrap())
        .collect();
    let instance = instance_with_files(true, &["/Photos"], &[]);
    let here = tempfile::tempdir().unwrap();
    let from = here.path().join("a b.bin");
    fs::write(&from, &content).unwrap();
    let progress = Arc::new(Progress::default());
    let client = instance.client();

    upload(&client, &from, "/Photos", "a b.bin", &progress).unwrap();

    assert!(
        drive_file(&client, "/Photos/a b.bin") == content,
        "came up different"
    );
    assert_eq!(progress.total(), 300_000);
    assert_eq!(progress.done(), 300_000);
}

#[test]
fn a_folder_goes_up_as_a_folder_under_the_name_given() {
    let instance = instance_with_files(true, &[], &[]);
    let here = tempfile::tempdir().unwrap();
    let trip = local_trip(here.path());
    let progress = Arc::new(Progress::default());
    let client = instance.client();

    upload(&client, &trip, "/", "Trip (1)", &progress).unwrap();

    assert_eq!(
        drive_tree(&client, "/"),
        [
            "Trip (1)/",
            "Trip (1)/Day 1/",
            "Trip (1)/Day 1/bé.jpg",
            "Trip (1)/Day 1/sea.jpg",
            "Trip (1)/Empty/",
            "Trip (1)/plan.txt",
        ]
    );
    assert_eq!(drive_file(&client, "/Trip (1)/Day 1/sea.jpg"), b"waves");
    assert_eq!(progress.total(), 7);
}

#[test]
fn what_is_already_there_is_replaced() {
    let instance = instance_with_files(
        true,
        &["/Trip", "/Trip/Old"],
        &[("/Trip/Old/x.txt", b"x"), ("/plan.txt", b"old plan")],
    );
    let here = tempfile::tempdir().unwrap();
    let trip = local_trip(here.path());
    let client = instance.client();

    upload(&client, &trip, "/", "Trip", &Arc::new(Progress::default())).unwrap();
    upload(
        &client,
        &trip.join("plan.txt"),
        "/",
        "plan.txt",
        &Arc::new(Progress::default()),
    )
    .unwrap();

    let top = drive_tree(&client, "/");
    assert!(!top.iter().any(|p| p.contains("Old")), "{top:?}");
    assert!(top.contains(&"Trip/Day 1/sea.jpg".to_owned()), "{top:?}");
    assert_eq!(drive_file(&client, "/plan.txt"), b"go");
}

/// Cancels `progress` once some of it has gone.
fn cancel_partway(progress: &Arc<Progress>) -> thread::JoinHandle<()> {
    let progress = progress.clone();
    thread::spawn(move || {
        while progress.done() == 0 {
            thread::sleep(Duration::from_millis(1));
        }
        progress.cancel();
    })
}

#[test]
fn a_cancelled_upload_leaves_nothing_on_the_drive() {
    let instance = instance_with_files(true, &[], &[("/big.bin", b"the old one")]);
    let here = tempfile::tempdir().unwrap();
    let trip = local_trip(here.path());
    let big = vec![5u8; 12 * 1024 * 1024];
    fs::write(trip.join("Day 1/big.bin"), &big).unwrap();
    fs::write(here.path().join("big.bin"), &big).unwrap();
    let client = instance.client();

    let progress = Arc::new(Progress::default());
    let canceller = cancel_partway(&progress);
    let result = upload(&client, &trip, "/", "Trip", &progress);
    canceller.join().unwrap();
    assert_eq!(result, Err(Stopped::Cancelled));

    let progress = Arc::new(Progress::default());
    let canceller = cancel_partway(&progress);
    let result = upload(
        &client,
        &here.path().join("big.bin"),
        "/",
        "big.bin",
        &progress,
    );
    canceller.join().unwrap();
    assert_eq!(result, Err(Stopped::Cancelled));

    assert_eq!(drive_tree(&client, "/"), ["big.bin"]);
    assert_eq!(drive_file(&client, "/big.bin"), b"the old one");
}

#[test]
fn an_upload_to_a_drive_without_storage_accounts_says_what_to_do() {
    let instance = instance(true);
    let here = tempfile::tempdir().unwrap();
    let from = here.path().join("activity-share.png");
    fs::write(&from, b"png").unwrap();

    let stopped = upload(
        &instance.client(),
        &from,
        "/",
        "activity-share.png",
        &Arc::new(Progress::default()),
    );

    assert_eq!(
        stopped,
        Err(Stopped::Failed(
            "not enough Storage Accounts have room: add one, or lower the Replication Factor"
                .into()
        ))
    );
}
