//! A signed-in computer lists, reads, writes and moves the Virtual Drive through its
//! Client (#163, #164, #165, #166, #180).

use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use zenkumo_core::testing::FakeDiscord;
use zenkumo_core::{
    Drive, InitOptions, KdfCost, Login, NewStorageAccount, ReplicationFactor, SignInSecret,
    Takeover,
};
use zenkumo_instance::files::{Entry, Kind};
use zenkumo_instance::{Client, ClientError, Options, serve};

/// An unlocked Instance serving a drive with `files` Put and `folders`
/// made, and a Client to it.
fn instance_with(folders: &[&str], files: &[(&str, &[u8])]) -> (tempfile::TempDir, Client) {
    keeping(1, folders, files)
}

/// The same, with each file kept on `replicas` Storage Accounts, though
/// the drive has one.
fn keeping(
    replicas: u32,
    folders: &[&str],
    files: &[(&str, &[u8])],
) -> (tempfile::TempDir, Client) {
    let dir = tempfile::tempdir().unwrap();
    let account = dir.path().join("account");
    std::fs::create_dir(&account).unwrap();
    let login = Login::LocalDir { path: account };
    let (client, _) = serving(&dir, replicas, login, folders, files);
    (dir, client)
}

/// Serves, from `dir`, a drive with one Storage Account at `login`, and
/// gives a Client to it and the means to make more.
fn serving(
    dir: &tempfile::TempDir,
    replicas: u32,
    login: Login,
    folders: &[&str],
    files: &[(&str, &[u8])],
) -> (Client, impl Fn() -> Client + Send + 'static) {
    let home = dir.path().join("home");
    let mut drive = Drive::init(
        &home,
        &InitOptions {
            passphrase: "pw".into(),
            kdf: KdfCost::Testing,
            replication_factor: ReplicationFactor::new(replicas).unwrap(),
        },
    )
    .unwrap();
    let token = drive
        .make_owner("Khanh", "correct horse battery", "laptop")
        .unwrap()
        .expose()
        .to_owned();
    drive
        .add_storage_account(NewStorageAccount::new("a", login), Takeover::Refuse)
        .unwrap();
    for folder in folders {
        drive.mkdir(folder).unwrap();
    }
    for (path, content) in files {
        drive.put(path, *content).unwrap();
    }
    // Served unlocked from the start.
    drive.unlock_itself(Some("pw")).unwrap();
    drop(drive);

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
    let another = move || Client::new(&url, SignInSecret::new(token.clone()), false).unwrap();
    (another(), another)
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

fn read_all(client: &Client, path: &str) -> Vec<u8> {
    let mut got = Vec::new();
    std::io::Read::read_to_end(&mut client.read(path).unwrap(), &mut got).unwrap();
    got
}

#[test]
fn a_file_is_written_whole_and_a_second_write_replaces_it() {
    let big: Vec<u8> = (0..9 * 1024 * 1024_u32)
        .map(|i| u8::try_from(i % 249).unwrap())
        .collect();
    let (_dir, client) = instance_with(&["/Ảnh"], &[]);

    client
        .write(
            "/Ảnh/bé #1.bin",
            std::io::Cursor::new(big.clone()),
            big.len() as u64,
        )
        .unwrap();
    assert!(
        read_all(&client, "/Ảnh/bé #1.bin") == big,
        "came back different"
    );

    client.write("/Ảnh/bé #1.bin", &b"short"[..], 5).unwrap();
    assert_eq!(read_all(&client, "/Ảnh/bé #1.bin"), b"short");
    client.write("/empty.txt", &b""[..], 0).unwrap();
    assert_eq!(read_all(&client, "/empty.txt"), b"");
}

/// Gives `good` bytes, then fails, as a cancelled upload's reader does.
struct Breaks {
    good: usize,
}

impl std::io::Read for Breaks {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.good == 0 {
            return Err(std::io::Error::other("cancelled"));
        }
        let n = buf.len().min(self.good);
        buf[..n].fill(3);
        self.good -= n;
        Ok(n)
    }
}

#[test]
fn a_write_whose_reader_fails_leaves_the_drive_as_it_was() {
    let (_dir, client) = instance_with(&[], &[("/notes.txt", b"the old notes")]);

    let error = client
        .write(
            "/notes.txt",
            Breaks {
                good: 6 * 1024 * 1024,
            },
            20 * 1024 * 1024,
        )
        .unwrap_err();
    assert!(
        matches!(error, ClientError::Unreachable { .. }),
        "{error:?}"
    );
    client
        .write("/new.txt", Breaks { good: 1000 }, 5000)
        .unwrap_err();

    assert_eq!(read_all(&client, "/notes.txt"), b"the old notes");
    assert_eq!(
        names(&client.list("/").unwrap()),
        [("notes.txt", Kind::File)]
    );
}

#[test]
fn a_folder_is_made_and_one_already_there_is_said() {
    let (_dir, client) = instance_with(&["/Photos"], &[]);

    client.make_folder("/Photos/Summer 2026").unwrap();
    assert_eq!(
        names(&client.list("/Photos").unwrap()),
        [("Summer 2026", Kind::Folder)]
    );
    let error = client.make_folder("/Photos").unwrap_err();
    assert!(
        matches!(&error, ClientError::AlreadyThere(path) if path == "/Photos"),
        "{error:?}"
    );
}

#[test]
fn a_file_or_a_whole_folder_is_deleted() {
    let (_dir, client) = instance_with(
        &["/Photos", "/Photos/Summer"],
        &[("/notes.txt", b"x"), ("/Photos/Summer/sea.jpg", b"waves")],
    );

    client.delete("/notes.txt").unwrap();
    client.delete("/Photos").unwrap();
    assert_eq!(names(&client.list("/").unwrap()), []);
    let error = client.delete("/notes.txt").unwrap_err();
    assert!(matches!(error, ClientError::NotFound(_)), "{error:?}");
}

#[test]
fn a_file_or_a_folder_is_renamed_with_what_is_in_it() {
    let (_dir, client) = instance_with(
        &["/Photos", "/Photos/Summer"],
        &[
            ("/notes.txt", b"hello"),
            ("/Photos/Summer/sea.jpg", b"waves"),
        ],
    );

    client.move_to("/notes.txt", "/todo é.txt", false).unwrap();
    client.move_to("/Photos", "/Ảnh", false).unwrap();
    assert_eq!(
        names(&client.list("/").unwrap()),
        [("todo é.txt", Kind::File), ("Ảnh", Kind::Folder)]
    );
    assert_eq!(read_all(&client, "/todo é.txt"), b"hello");
    assert_eq!(read_all(&client, "/Ảnh/Summer/sea.jpg"), b"waves");
}

#[test]
fn a_move_onto_a_name_already_there_is_refused_unless_it_replaces() {
    let (_dir, client) = instance_with(
        &["/Photos"],
        &[("/notes.txt", b"new"), ("/Photos/notes.txt", b"old")],
    );

    let error = client
        .move_to("/notes.txt", "/Photos/notes.txt", false)
        .unwrap_err();
    assert!(
        matches!(&error, ClientError::AlreadyThere(path) if path == "/Photos/notes.txt"),
        "{error:?}"
    );
    assert_eq!(read_all(&client, "/Photos/notes.txt"), b"old");

    client
        .move_to("/notes.txt", "/Photos/notes.txt", true)
        .unwrap();
    assert_eq!(read_all(&client, "/Photos/notes.txt"), b"new");
    assert_eq!(
        names(&client.list("/").unwrap()),
        [("Photos", Kind::Folder)]
    );
}

#[test]
fn a_folder_moved_onto_a_folder_replaces_it_when_asked() {
    let (_dir, client) = instance_with(
        &["/A", "/Into", "/Into/A"],
        &[("/A/new.txt", b"new"), ("/Into/A/old.txt", b"old")],
    );

    client.move_to("/A", "/Into/A", true).unwrap();
    assert_eq!(
        names(&client.list("/Into/A").unwrap()),
        [("new.txt", Kind::File)]
    );
    assert_eq!(names(&client.list("/").unwrap()), [("Into", Kind::Folder)]);
}

#[test]
fn a_write_with_too_few_storage_accounts_says_what_to_do() {
    let (_dir, client) = keeping(2, &[], &[]);

    let err = client.write("/a.txt", &b"hi"[..], 2).unwrap_err();

    assert!(matches!(err, ClientError::NoRoom), "{err:?}");
    assert_eq!(
        err.to_string(),
        "not enough Storage Accounts have room: add one, or lower the Replication Factor"
    );
}

#[test]
fn a_rename_is_answered_while_a_chunk_is_on_its_way() {
    let dir = tempfile::tempdir().unwrap();
    let discord = FakeDiscord::start();
    let (client, another) = serving(
        &dir,
        1,
        discord.login(),
        &["/Photos"],
        &[("/notes.txt", b"hello")],
    );
    let held = discord.hold_upload("", 1);
    let writer = thread::spawn(move || {
        another().write("/Photos/new.bin", std::io::Cursor::new(vec![1u8; 10]), 10)
    });
    held.wait_until_reached();

    let (renamed, done) = mpsc::channel();
    thread::spawn(move || {
        let started = Instant::now();
        let result = client
            .move_to("/notes.txt", "/todo.txt", false)
            .and_then(|()| client.move_to("/Photos", "/Pictures", false));
        let _ = renamed.send((result.map(|()| started.elapsed()), client));
    });
    let (took, client) = done
        .recv_timeout(Duration::from_secs(10))
        .expect("the renames waited for the upload");
    drop(held);

    assert!(took.unwrap() < Duration::from_secs(1));
    writer.join().unwrap().unwrap();
    assert_eq!(read_all(&client, "/Pictures/new.bin"), vec![1u8; 10]);
    assert_eq!(read_all(&client, "/todo.txt"), b"hello");
}
