mod common;

use std::path::PathBuf;

use tempfile::TempDir;
use zenkumo_core::provider::ProviderError;
use zenkumo_core::{
    Drive, InitOptions, KdfCost, Login, NewStorageAccount, ReplicationFactor, StorageAccountState,
    Takeover,
};

struct Fixture {
    _tmp: TempDir,
    home: PathBuf,
    blobs: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let blobs = tmp.path().join("blobs");
    Fixture {
        _tmp: tmp,
        home,
        blobs,
    }
}

fn init(f: &Fixture) -> Drive {
    let mut drive = Drive::init(
        &f.home,
        &InitOptions {
            passphrase: "correct horse".into(),
            kdf: KdfCost::Testing,
            replication_factor: ReplicationFactor::new(1).unwrap(),
        },
    )
    .unwrap();
    drive
        .add_storage_account(
            NewStorageAccount::new(
                "main",
                Login::LocalDir {
                    path: f.blobs.clone(),
                },
            ),
            Takeover::Refuse,
        )
        .unwrap();
    drive
}

fn get(drive: &Drive, path: &str) -> Vec<u8> {
    let mut out = Vec::new();
    drive.get(path, &mut out).unwrap();
    out
}

#[test]
fn small_file_round_trips() {
    let f = fixture();
    let mut drive = init(&f);

    drive
        .put("/notes/hello.txt", &b"hello zenkumo"[..])
        .unwrap();

    assert_eq!(get(&drive, "/notes/hello.txt"), b"hello zenkumo");
}

/// Deterministic, non-repeating-looking content of a given length.
fn content(len: usize) -> Vec<u8> {
    let mut x: u32 = 0x9e37_79b9;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x.to_le_bytes()[0]
        })
        .collect()
}

#[test]
fn files_of_every_chunk_boundary_round_trip_after_reopening() {
    let f = fixture();
    let cases = [
        ("/empty", 0),
        ("/small", 1000),
        ("/exactly-one-chunk", 8 * 1024 * 1024),
        ("/multi-chunk", 2 * 8 * 1024 * 1024 + 12345),
    ];
    {
        let mut drive = init(&f);
        for (path, len) in cases {
            drive.put(path, &content(len)[..]).unwrap();
        }
    }

    let drive = Drive::open(&f.home, "correct horse").unwrap();
    for (path, len) in cases {
        assert_eq!(get(&drive, path), content(len), "{path}");
    }
}

fn blob_files(f: &Fixture) -> Vec<PathBuf> {
    fn walk(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if !common::is_zenkumo_blob(&path) {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&f.blobs, &mut out);
    out
}

#[test]
fn wrong_passphrase_is_rejected() {
    let f = fixture();
    drop(init(&f));

    let err = Drive::open(&f.home, "wrong horse").err().unwrap();

    assert!(
        matches!(err, zenkumo_core::Error::WrongPassphrase),
        "{err:?}"
    );
}

#[test]
fn blobs_on_disk_do_not_reveal_file_content() {
    let f = fixture();
    let mut drive = init(&f);
    let secret = b"the treasure is buried under the old oak tree".repeat(100);

    drive.put("/secret.txt", &secret[..]).unwrap();

    let blobs = blob_files(&f);
    assert_eq!(blobs.len(), 1);
    let stored = std::fs::read(&blobs[0]).unwrap();
    assert!(
        !stored
            .windows(16)
            .any(|w| secret.windows(16).any(|s| s == w))
    );
}

#[test]
fn tampered_blob_fails_get_with_an_integrity_error() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/doc", &content(5000)[..]).unwrap();
    let blob = &blob_files(&f)[0];
    let mut bytes = std::fs::read(blob).unwrap();
    bytes[100] ^= 0x01;
    std::fs::write(blob, bytes).unwrap();

    let err = drive.get("/doc", &mut Vec::new()).unwrap_err();

    assert!(
        matches!(err, zenkumo_core::Error::Integrity { index: 0, .. }),
        "{err:?}"
    );
}

/// A sink that deletes every blob on the Storage Account the first time it is
/// written to.
struct DeleteBlobsOnFirstWrite<'a> {
    fixture: &'a Fixture,
    received: usize,
}

impl std::io::Write for DeleteBlobsOnFirstWrite<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.received == 0 {
            for blob in blob_files(self.fixture) {
                std::fs::remove_file(blob)?;
            }
        }
        self.received += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn get_streams_one_chunk_at_a_time_instead_of_buffering_the_file() {
    let f = fixture();
    let mut drive = init(&f);
    drive
        .put("/big", &content(3 * 8 * 1024 * 1024)[..])
        .unwrap();
    let mut sink = DeleteBlobsOnFirstWrite {
        fixture: &f,
        received: 0,
    };

    // Had Get fetched every Chunk before writing, it would succeed.
    let err = drive.get("/big", &mut sink).unwrap_err();

    assert!(
        matches!(err, zenkumo_core::Error::ChunkUnavailable { index: 1, .. }),
        "{err:?}"
    );
    assert_eq!(sink.received, 8 * 1024 * 1024);
}

#[test]
fn putting_to_an_existing_path_replaces_the_whole_file_and_drops_its_old_chunks() {
    let f = fixture();
    let mut drive = init(&f);
    drive
        .put("/report", &content(2 * 8 * 1024 * 1024)[..])
        .unwrap();

    drive.put("/report", &b"v2"[..]).unwrap();

    assert_eq!(get(&drive, "/report"), b"v2");
    assert_eq!(blob_files(&f).len(), 1);
}

#[test]
fn deleting_a_file_removes_it_and_its_chunks() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/a/one", &b"1"[..]).unwrap();
    drive.put("/a/two", &b"2"[..]).unwrap();

    drive.rm("/a/one").unwrap();

    assert!(matches!(
        drive.get("/a/one", &mut Vec::new()),
        Err(zenkumo_core::Error::NotFound(_))
    ));
    assert_eq!(get(&drive, "/a/two"), b"2");
    assert_eq!(blob_files(&f).len(), 1);
}

use zenkumo_core::{Entry, Error};

fn file(name: &str, size: u64) -> Entry {
    Entry::File {
        name: name.into(),
        size,
    }
}

fn folder(name: &str) -> Entry {
    Entry::Folder { name: name.into() }
}

#[test]
fn listing_a_folder_shows_its_files_and_subfolders_by_name() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/photos/cat.jpg", &b"meow"[..]).unwrap();
    drive.put("/photos/2024/dog.jpg", &b"woof"[..]).unwrap();
    drive.put("/readme", &b"hi"[..]).unwrap();

    assert_eq!(
        drive.list("/").unwrap(),
        vec![folder("photos"), file("readme", 2)]
    );
    assert_eq!(
        drive.list("/photos/").unwrap(),
        vec![folder("2024"), file("cat.jpg", 4)]
    );
    assert!(matches!(drive.list("/nope"), Err(Error::NotFound(_))));
}

#[test]
fn listing_an_empty_drive_shows_nothing() {
    let f = fixture();
    assert_eq!(init(&f).list("/").unwrap(), vec![]);
}

#[test]
fn moving_a_file_renames_it_without_touching_its_content() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/draft.txt", &b"words"[..]).unwrap();

    drive.mv("/draft.txt", "/docs/final.txt").unwrap();

    assert_eq!(get(&drive, "/docs/final.txt"), b"words");
    assert!(matches!(
        drive.get("/draft.txt", &mut Vec::new()),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn moving_a_folder_moves_everything_under_it() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/old/a", &b"a"[..]).unwrap();
    drive.put("/old/sub/b", &b"b"[..]).unwrap();
    drive.put("/older", &b"not inside /old"[..]).unwrap();

    drive.mv("/old", "/new").unwrap();

    assert_eq!(get(&drive, "/new/a"), b"a");
    assert_eq!(get(&drive, "/new/sub/b"), b"b");
    assert_eq!(get(&drive, "/older"), b"not inside /old");
}

#[test]
fn moving_onto_an_existing_path_or_into_itself_is_refused() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/a/x", &b"x"[..]).unwrap();
    drive.put("/b", &b"b"[..]).unwrap();

    assert!(matches!(
        drive.mv("/a/x", "/b"),
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        drive.mv("/a", "/a/inner"),
        Err(Error::MoveIntoSelf { .. })
    ));
    assert!(matches!(
        drive.mv("/missing", "/c"),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn a_path_cannot_be_both_a_file_and_a_folder() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/a/b", &b"b"[..]).unwrap();

    assert!(matches!(
        drive.put("/a", &b"x"[..]),
        Err(Error::IsAFolder(_))
    ));
    assert!(matches!(
        drive.put("/a/b/c", &b"x"[..]),
        Err(Error::NotAFolder(_))
    ));
    assert!(matches!(
        drive.get("/a", &mut Vec::new()),
        Err(Error::IsAFolder(_))
    ));
}

#[test]
fn deleting_a_folder_deletes_everything_under_it() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/tmp/a", &b"a"[..]).unwrap();
    drive.put("/tmp/b/c", &b"c"[..]).unwrap();
    drive.put("/keep", &b"k"[..]).unwrap();

    drive.rm("/tmp").unwrap();

    assert_eq!(drive.list("/").unwrap(), vec![file("keep", 1)]);
    assert_eq!(blob_files(&f).len(), 1);
}

#[test]
fn relative_and_dot_dot_paths_are_rejected() {
    let f = fixture();
    let mut drive = init(&f);

    assert!(matches!(
        drive.put("relative", &b""[..]),
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        drive.put("/a/../b", &b""[..]),
        Err(Error::InvalidPath(_))
    ));
}

#[test]
fn initialising_twice_in_the_same_home_is_refused() {
    let f = fixture();
    drop(init(&f));

    let err = Drive::init(
        &f.home,
        &InitOptions {
            passphrase: "x".into(),
            kdf: KdfCost::Testing,
            replication_factor: ReplicationFactor::new(1).unwrap(),
        },
    )
    .err()
    .unwrap();

    assert!(matches!(err, Error::AlreadyInitialised(_)), "{err:?}");
}

#[test]
fn swapping_two_blobs_fails_get_with_an_integrity_error() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/a", &b"aaaa"[..]).unwrap();
    drive.put("/b", &b"bbbb"[..]).unwrap();
    let blobs = blob_files(&f);
    let (a, b) = (
        std::fs::read(&blobs[0]).unwrap(),
        std::fs::read(&blobs[1]).unwrap(),
    );
    std::fs::write(&blobs[0], b).unwrap();
    std::fs::write(&blobs[1], a).unwrap();

    let err = drive.get("/a", &mut Vec::new()).unwrap_err();

    assert!(matches!(err, Error::Integrity { .. }), "{err:?}");
}

/// Yields `ok_bytes` of content, then fails.
struct FailingReader {
    ok_bytes: usize,
}

impl std::io::Read for FailingReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.ok_bytes == 0 {
            return Err(std::io::Error::other("disk on fire"));
        }
        let n = buf.len().min(self.ok_bytes);
        buf[..n].fill(7);
        self.ok_bytes -= n;
        Ok(n)
    }
}

#[test]
fn a_failed_put_leaves_no_file_and_no_chunks_behind() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/keep", &b"old"[..]).unwrap();

    let failed = drive.put(
        "/keep",
        FailingReader {
            ok_bytes: 8 * 1024 * 1024 + 10,
        },
    );

    assert!(failed.is_err());
    assert_eq!(get(&drive, "/keep"), b"old");
    assert_eq!(blob_files(&f).len(), 1);
}

#[test]
fn a_missing_local_directory_makes_its_account_unavailable_without_recreating_it() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/a", &b"data"[..]).unwrap();
    drop(drive);
    std::fs::remove_dir_all(&f.blobs).unwrap();

    let mut drive = Drive::open(&f.home, "correct horse").unwrap();

    let accounts = drive.storage_accounts().unwrap();
    assert_eq!(accounts[0].state, StorageAccountState::Unavailable);
    let err = drive.get("/a", Vec::new()).unwrap_err();
    assert!(matches!(err, Error::ChunkUnavailable { .. }), "{err:?}");
    // The Put says why, rather than that there is no Room.
    let err = drive.put("/b", &b"data"[..]).unwrap_err();
    assert!(
        matches!(err, Error::Provider(ProviderError::Unavailable(_))),
        "{err:?}"
    );
    assert!(!f.blobs.exists());
}

#[test]
fn an_empty_passphrase_is_refused() {
    let f = fixture();
    let err = Drive::init(
        &f.home,
        &InitOptions {
            passphrase: String::new(),
            kdf: KdfCost::Testing,
            replication_factor: ReplicationFactor::new(1).unwrap(),
        },
    )
    .err()
    .unwrap();

    assert!(matches!(err, Error::EmptyPassphrase), "{err:?}");
}

#[test]
fn an_empty_folder_stays_until_it_is_removed() {
    let f = fixture();
    let mut drive = init(&f);

    drive.mkdir("/empty").unwrap();
    drive.mkdir("/empty/inner").unwrap();

    assert_eq!(drive.list("/").unwrap(), vec![folder("empty")]);
    assert_eq!(drive.list("/empty").unwrap(), vec![folder("inner")]);
    assert_eq!(drive.list("/empty/inner").unwrap(), vec![]);

    drive.mv("/empty", "/moved").unwrap();
    assert_eq!(drive.list("/moved").unwrap(), vec![folder("inner")]);

    drive.rm("/moved").unwrap();
    assert_eq!(drive.list("/").unwrap(), vec![]);
}

#[test]
fn removing_the_last_file_in_a_folder_keeps_the_folder() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/a/only", &b"1"[..]).unwrap();

    drive.rm("/a/only").unwrap();

    assert_eq!(drive.list("/").unwrap(), vec![folder("a")]);
    assert_eq!(drive.list("/a").unwrap(), vec![]);
}

#[test]
fn a_folder_is_made_only_inside_an_existing_folder_and_where_nothing_is() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/a/file", &b"x"[..]).unwrap();

    assert!(matches!(drive.mkdir("/a"), Err(Error::AlreadyExists(_))));
    assert!(matches!(
        drive.mkdir("/a/file"),
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        drive.mkdir("/a/file/sub"),
        Err(Error::NotAFolder(_))
    ));
    assert!(matches!(
        drive.mkdir("/missing/sub"),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(drive.mkdir("/"), Err(Error::AlreadyExists(_))));
}

#[test]
fn stat_tells_a_file_from_a_folder_and_when_it_last_changed() {
    use std::time::{Duration, SystemTime};
    use zenkumo_core::Stat;

    let f = fixture();
    let mut drive = init(&f);
    let before = SystemTime::now() - Duration::from_secs(1);
    drive.put("/docs/note", &b"hello"[..]).unwrap();
    let after = SystemTime::now() + Duration::from_secs(1);

    let Stat::File { size, modified } = drive.stat("/docs/note").unwrap() else {
        panic!("not a file");
    };
    assert_eq!(size, 5);
    assert!(before <= modified && modified <= after, "{modified:?}");
    assert!(matches!(drive.stat("/docs").unwrap(), Stat::Folder { .. }));
    assert!(matches!(drive.stat("/").unwrap(), Stat::Folder { .. }));
    assert!(matches!(drive.stat("/nope"), Err(Error::NotFound(_))));
}

fn get_range(drive: &Drive, path: &str, offset: u64, len: u64) -> zenkumo_core::Result<Vec<u8>> {
    let mut out = Vec::new();
    drive.get_range(path, offset, len, &mut out)?;
    Ok(out)
}

#[test]
fn a_range_read_returns_exactly_the_bytes_asked_for() {
    const C: usize = zenkumo_core::CHUNK_SIZE;
    let f = fixture();
    let mut drive = init(&f);
    let data = content(2 * C + 100);
    drive.put("/big", &data[..]).unwrap();
    let at =
        |offset: usize, len: usize| get_range(&drive, "/big", offset as u64, len as u64).unwrap();

    assert_eq!(at(10, 20), &data[10..30]);
    // Across a Chunk boundary.
    assert_eq!(at(C - 5, 10), &data[C - 5..C + 5]);
    // Spanning a whole Chunk and parts of both neighbours.
    assert_eq!(at(C - 1, C + 2), &data[C - 1..=2 * C]);
    // At the end of the file, and asking past it.
    assert_eq!(at(2 * C + 90, 10), &data[2 * C + 90..]);
    assert_eq!(at(2 * C + 90, 1000), &data[2 * C + 90..]);
    assert_eq!(at(data.len(), 10), b"");
    assert_eq!(at(5, 0), b"");
}

#[test]
fn a_range_read_needs_only_the_chunks_covering_the_range() {
    const C: usize = zenkumo_core::CHUNK_SIZE;
    let f = fixture();
    let mut drive = init(&f);
    let data = content(3 * C);
    drive.put("/big", &data[..]).unwrap();
    let aside = f.blobs.with_file_name("aside");
    std::fs::create_dir(&aside).unwrap();
    let blobs: Vec<(PathBuf, PathBuf)> = blob_files(&f)
        .into_iter()
        .map(|blob| {
            let moved = aside.join(blob.file_name().unwrap());
            std::fs::rename(&blob, &moved).unwrap();
            (blob, moved)
        })
        .collect();
    assert_eq!(blobs.len(), 3);

    // With only one Chunk's Replica in place, a range inside the middle
    // Chunk is readable for exactly one of them.
    let mut readable = 0;
    for (blob, moved) in &blobs {
        std::fs::rename(moved, blob).unwrap();
        if let Ok(bytes) = get_range(&drive, "/big", (C + 7) as u64, 100) {
            assert_eq!(bytes, &data[C + 7..C + 107]);
            readable += 1;
        }
        std::fs::rename(blob, moved).unwrap();
    }
    assert_eq!(readable, 1);
}

#[test]
fn opening_a_home_never_initialised_says_so() {
    let f = fixture();
    assert!(matches!(
        Drive::open(&f.home, "correct horse"),
        Err(Error::NotInitialised(_))
    ));
}

#[test]
fn the_root_folder_cannot_be_deleted_or_moved() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/a", &b"a"[..]).unwrap();

    assert!(matches!(drive.rm("/"), Err(Error::InvalidPath(_))));
    assert!(matches!(drive.mv("/", "/b"), Err(Error::InvalidPath(_))));
    assert_eq!(get(&drive, "/a"), b"a");
}

#[test]
fn deleting_a_path_that_is_not_there_is_refused() {
    let f = fixture();
    let mut drive = init(&f);
    assert!(matches!(drive.rm("/missing"), Err(Error::NotFound(_))));
}

#[test]
fn nothing_is_moved_to_a_path_under_a_file() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/a", &b"a"[..]).unwrap();
    drive.put("/b", &b"b"[..]).unwrap();

    assert!(matches!(drive.mv("/b", "/a/b"), Err(Error::NotAFolder(_))));
    assert_eq!(get(&drive, "/b"), b"b");
}

#[test]
fn listing_a_file_shows_just_that_file() {
    let f = fixture();
    let mut drive = init(&f);
    drive.put("/docs/a.txt", &b"abc"[..]).unwrap();
    assert_eq!(drive.list("/docs/a.txt").unwrap(), vec![file("a.txt", 3)]);
}
