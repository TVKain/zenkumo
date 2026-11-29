//! A Device lists the Virtual Drive's folders through its Client (#163).

use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime};

use zenkumo_core::{
    DeviceToken, Drive, InitOptions, KdfCost, Login, NewStorageAccount, ReplicationFactor, Takeover,
};
use zenkumo_instance::files::{Entry, Kind};
use zenkumo_instance::{Client, ClientError, Options, serve};

/// An unlocked Instance serving a drive with `files` Put and `folders`
/// made, and a Client to it.
fn instance_with(folders: &[&str], files: &[(&str, &[u8])]) -> (tempfile::TempDir, Client) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let mut drive = Drive::init(
        &home,
        &InitOptions {
            passphrase: "pw".into(),
            kdf: KdfCost::Testing,
            replication_factor: ReplicationFactor::new(1).unwrap(),
        },
    )
    .unwrap();
    let token = drive.add_device("laptop").unwrap().expose().to_owned();
    let account = dir.path().join("account");
    std::fs::create_dir(&account).unwrap();
    let login = Login::LocalDir { path: account };
    drive
        .add_storage_account(NewStorageAccount::new("a", login), Takeover::Refuse)
        .unwrap();
    for folder in folders {
        drive.mkdir(folder).unwrap();
    }
    for (path, content) in files {
        drive.put(path, *content).unwrap();
    }
    drop(drive);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (ready, started) = mpsc::channel();
    thread::spawn(move || {
        let options = Options {
            passphrase: Some("pw".into()),
            ..Options::default()
        };
        serve(&home, listener, &options, move || {
            let _ = ready.send(());
            Ok(())
        })
    });
    started.recv().unwrap();
    let client = Client::new(&url, DeviceToken::new(token), false).unwrap();
    (dir, client)
}

fn names(entries: &[Entry]) -> Vec<(&str, Kind)> {
    let mut names: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.kind)).collect();
    names.sort();
    names
}

#[test]
fn a_folder_lists_its_folders_and_files() {
    let (_dir, client) = instance_with(
        &["/Photos", "/Photos/Summer", "/Empty"],
        &[
            ("/notes.txt", b"hello"),
            ("/Photos/beach.jpg", b"sand"),
            ("/Photos/Summer/sea.jpg", b"waves"),
        ],
    );

    let top = client.list("/").unwrap();
    assert_eq!(
        names(&top),
        [
            ("Empty", Kind::Folder),
            ("Photos", Kind::Folder),
            ("notes.txt", Kind::File)
        ]
    );
    let notes = top.iter().find(|e| e.name == "notes.txt").unwrap();
    assert_eq!(notes.size, 5);
    let age = SystemTime::now().duration_since(notes.modified).unwrap();
    assert!(age < Duration::from_secs(600), "modified {age:?} ago");

    assert_eq!(
        names(&client.list("/Photos").unwrap()),
        [("Summer", Kind::Folder), ("beach.jpg", Kind::File)]
    );
    assert_eq!(names(&client.list("/Empty").unwrap()), []);
}

#[test]
fn names_with_spaces_and_accents_come_back_as_they_are() {
    let (_dir, client) = instance_with(
        &["/Ảnh gia đình"],
        &[
            ("/Ảnh gia đình/bé & mẹ #1.jpg", b"x"),
            ("/100% done?.txt", b""),
        ],
    );

    assert_eq!(
        names(&client.list("/").unwrap()),
        [
            ("100% done?.txt", Kind::File),
            ("Ảnh gia đình", Kind::Folder)
        ]
    );
    assert_eq!(
        names(&client.list("/Ảnh gia đình").unwrap()),
        [("bé & mẹ #1.jpg", Kind::File)]
    );
}

#[test]
fn a_folder_that_is_not_there_is_said() {
    let (_dir, client) = instance_with(&[], &[]);

    let error = client.list("/Gone").unwrap_err();
    assert!(
        matches!(&error, ClientError::NotFound(path) if path == "/Gone"),
        "{error:?}"
    );
}

#[test]
fn a_file_is_read_whole_with_its_size_known_first() {
    // Bigger than a Chunk, so it comes from more than one.
    let big: Vec<u8> = (0..9 * 1024 * 1024_u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    let (_dir, client) = instance_with(&["/Ảnh"], &[("/Ảnh/bé #1.bin", &big), ("/empty.txt", b"")]);

    let mut file = client.read("/Ảnh/bé #1.bin").unwrap();
    assert_eq!(file.size(), big.len() as u64);
    let mut got = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut got).unwrap();
    assert!(got == big, "the file came back different");

    let mut empty = client.read("/empty.txt").unwrap();
    assert_eq!(empty.size(), 0);
    let mut got = Vec::new();
    std::io::Read::read_to_end(&mut empty, &mut got).unwrap();
    assert_eq!(got, b"");
}

#[test]
fn reading_a_file_that_is_not_there_is_said() {
    let (_dir, client) = instance_with(&[], &[]);

    let error = client.read("/Gone.txt").unwrap_err();
    assert!(
        matches!(&error, ClientError::NotFound(path) if path == "/Gone.txt"),
        "{error:?}"
    );
}
