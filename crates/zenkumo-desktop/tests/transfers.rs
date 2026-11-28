//! Downloads from the Virtual Drive to this computer (#164), against a
//! real Instance.

mod common;

use std::fs;
use std::path::Path;

use common::instance_with_files;
use zenkumo_desktop::transfers::{Progress, Stopped, Transfers, download, free_path};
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
