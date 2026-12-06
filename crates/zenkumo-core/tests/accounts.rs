use std::io::Read;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zenkumo_core::{
    CHUNK_SIZE, Drive, Error, InitOptions, KdfCost, Login, NewStorageAccount, Removal,
    ReplicationFactor, StorageAccountEdit, StorageAccountState, Takeover,
};

const PASSPHRASE: &str = "correct horse";

fn new_drive(home: &Path) -> Drive {
    Drive::init(
        home,
        &InitOptions {
            passphrase: PASSPHRASE.into(),
            kdf: KdfCost::Testing,
            replication_factor: ReplicationFactor::new(1).unwrap(),
        },
    )
    .unwrap()
}

fn local(name: &str, path: &Path) -> NewStorageAccount {
    NewStorageAccount::new(
        name,
        Login::LocalDir {
            path: path.to_path_buf(),
        },
    )
}

struct Fixture {
    tmp: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            tmp: TempDir::new().unwrap(),
        }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }
}

#[test]
fn added_storage_accounts_are_listed_with_their_settings() {
    let f = Fixture::new();
    let mut drive = new_drive(&f.path("home"));

    drive
        .add_storage_account(local("disk-a", &f.path("a")), Takeover::Refuse)
        .unwrap();
    drive
        .add_storage_account(
            local("disk-b", &f.path("b"))
                .capacity_cap(100_000_000)
                .reserve(5_000),
            Takeover::Refuse,
        )
        .unwrap();

    let accounts = drive.storage_accounts().unwrap();
    let names: Vec<_> = accounts.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["disk-a", "disk-b"]);
    let b = &accounts[1];
    assert_eq!(b.provider, "local-dir");
    assert_eq!(b.state, StorageAccountState::Available);
    assert_eq!(b.capacity_cap, Some(100_000_000));
    assert_eq!(b.reserve, 5_000);
    assert_eq!(b.room, Some(100_000_000));
    assert_eq!(b.used_bytes, 0);
    assert_eq!(b.replicas, 0);
    let room = accounts[0]
        .room
        .expect("a folder's Room is bounded by its disk");
    assert!(room > 0, "the disk has room for the folder");
}

const GIB: u64 = 1 << 30;

#[test]
fn a_folder_account_given_no_folder_is_kept_in_the_drives_own_folder() {
    let f = Fixture::new();
    let home = f.path("home");
    let mut drive = new_drive(&home);

    drive
        .add_storage_account(NewStorageAccount::own_folder("disk"), Takeover::Refuse)
        .unwrap();
    drive.put("/a.txt", &b"kept here"[..]).unwrap();

    let disk = &drive.storage_accounts().unwrap()[0];
    let folder = disk
        .folder
        .clone()
        .expect("a folder account says where it is");
    assert_eq!(folder.parent(), Some(home.join("storage").as_path()));
    assert!(
        files_under(&folder).iter().any(|p| !p
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("zenkumo-")),
        "the Replica is in that folder"
    );
    assert_eq!(get(&reopen_dropping(drive, &home), "/a.txt"), b"kept here");
}

fn reopen_dropping(drive: Drive, home: &Path) -> Drive {
    drop(drive);
    reopen(home)
}

#[test]
fn a_folder_account_with_no_reserve_keeps_some_of_its_disk_free() {
    let f = Fixture::new();
    let mut drive = new_drive(&f.path("home"));
    drive
        .add_storage_account(NewStorageAccount::own_folder("disk"), Takeover::Refuse)
        .unwrap();

    let disk = &drive.storage_accounts().unwrap()[0];
    assert!(
        disk.reserve >= 2 * GIB,
        "at least 2 GiB, said {}",
        disk.reserve
    );
}

#[test]
fn a_reserve_set_by_hand_wins_over_the_automatic_one() {
    let f = Fixture::new();
    let mut drive = new_drive(&f.path("home"));
    drive
        .add_storage_account(local("disk", &f.path("d")).reserve(5_000), Takeover::Refuse)
        .unwrap();

    assert_eq!(drive.storage_accounts().unwrap()[0].reserve, 5_000);
}

fn reopen(home: &Path) -> Drive {
    Drive::open(home, PASSPHRASE).unwrap()
}

fn get(drive: &Drive, path: &str) -> Vec<u8> {
    let mut out = Vec::new();
    drive.get(path, &mut out).unwrap();
    out
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out
}

#[test]
fn putting_with_no_storage_accounts_fails_clearly() {
    let f = Fixture::new();
    let mut drive = new_drive(&f.path("home"));

    let err = drive.put("/a", &b"data"[..]).unwrap_err();

    assert!(matches!(err, Error::NoRoom { .. }), "{err:?}");
    assert_eq!(drive.list("/").unwrap().len(), 0);
}

#[test]
fn logins_are_never_stored_in_plaintext() {
    let f = Fixture::new();
    let home = f.path("home");
    let secret = f.path("secret-login-canary-7f3a9c");
    let mut drive = new_drive(&home);
    drive
        .add_storage_account(local("disk", &secret), Takeover::Refuse)
        .unwrap();
    drive.put("/a", &b"data"[..]).unwrap();
    drop(drive);

    for file in files_under(&home) {
        let bytes = std::fs::read(&file).unwrap();
        assert!(
            !bytes
                .windows(b"canary-7f3a9c".len())
                .any(|w| w == b"canary-7f3a9c"),
            "{} contains the login",
            file.display()
        );
    }
    // ...and the encrypted login still works after reopening.
    assert_eq!(get(&reopen(&home), "/a"), b"data");
}

#[test]
fn usage_is_reported_per_storage_account() {
    let f = Fixture::new();
    let mut drive = new_drive(&f.path("home"));
    drive
        .add_storage_account(
            local("disk", &f.path("a")).capacity_cap(100_000_000),
            Takeover::Refuse,
        )
        .unwrap();

    drive.put("/a", &[7u8; 1000][..]).unwrap();
    drive.put("/b", &[7u8; 500][..]).unwrap();

    let disk = &drive.storage_accounts().unwrap()[0];
    assert_eq!(disk.replicas, 2);
    // Each blob carries a version byte, a 24-byte nonce and a 16-byte tag.
    assert_eq!(disk.used_bytes, 1000 + 500 + 2 * 41);
    assert_eq!(disk.room, Some(100_000_000 - disk.used_bytes));
}

#[test]
fn usage_follows_every_change_to_the_drive() {
    let f = Fixture::new();
    let home = f.path("home");
    let mut drive = new_drive(&home);
    drive
        .add_storage_account(local("disk", &f.path("a")), Takeover::Refuse)
        .unwrap();
    let usage = |drive: &Drive| {
        let disk = &drive.storage_accounts().unwrap()[0];
        (disk.replicas, disk.used_bytes)
    };
    // Each blob carries 41 bytes on top of its content.
    drive.put("/docs/a", &[7u8; 1000][..]).unwrap();
    drive.put("/docs/b", &[7u8; 500][..]).unwrap();
    drive.put("/c", &[7u8; 100][..]).unwrap();
    assert_eq!(usage(&drive), (3, 1600 + 3 * 41));

    // Replaced by a smaller file.
    drive.put("/docs/a", &[7u8; 10][..]).unwrap();
    assert_eq!(usage(&drive), (3, 610 + 3 * 41));
    drive.mv("/docs", "/papers").unwrap();
    assert_eq!(usage(&drive), (3, 610 + 3 * 41));
    // A folder and everything in it.
    drive.rm("/papers").unwrap();
    assert_eq!(usage(&drive), (1, 100 + 41));

    drop(drive);
    let mut drive = reopen(&home);
    assert_eq!(usage(&drive), (1, 100 + 41));
    drive.put("/d", &[7u8; 200][..]).unwrap();
    drop(drive);
    // A Catalog restored from its snapshot counts the same.
    std::fs::remove_dir_all(&home).unwrap();
    let (drive, _) = Drive::restore(
        &home,
        &zenkumo_core::RestoreOptions {
            passphrase: PASSPHRASE.into(),
            login: Login::LocalDir { path: f.path("a") },
        },
    )
    .unwrap();
    assert_eq!(usage(&drive), (2, 300 + 2 * 41));
}

#[test]
fn chunks_go_elsewhere_once_a_capacity_cap_is_reached() {
    let f = Fixture::new();
    let mut drive = new_drive(&f.path("home"));
    drive
        .add_storage_account(
            local("small", &f.path("a")).capacity_cap(FULL_BLOB + 1000),
            Takeover::Refuse,
        )
        .unwrap();

    drive.put("/fits", &[1u8; 1000][..]).unwrap();
    let err = drive.put("/too-much", &[2u8; 1][..]).unwrap_err();
    assert!(matches!(err, Error::NoRoom { .. }), "{err:?}");
    assert_eq!(
        drive.storage_accounts().unwrap()[0].state,
        StorageAccountState::Full
    );

    drive
        .add_storage_account(local("big", &f.path("b")), Takeover::Refuse)
        .unwrap();
    drive.put("/elsewhere", &[2u8; 1][..]).unwrap();

    let accounts = drive.storage_accounts().unwrap();
    assert_eq!((accounts[0].replicas, accounts[1].replicas), (1, 1));
    assert_eq!(get(&drive, "/elsewhere"), [2u8]);
}

#[test]
fn names_must_be_unique_and_known() {
    let f = Fixture::new();
    let mut drive = new_drive(&f.path("home"));
    drive
        .add_storage_account(local("disk", &f.path("a")), Takeover::Refuse)
        .unwrap();
    drive
        .add_storage_account(local("other", &f.path("c")), Takeover::Refuse)
        .unwrap();

    let err = drive
        .add_storage_account(local("disk", &f.path("b")), Takeover::Refuse)
        .unwrap_err();
    assert!(matches!(err, Error::StorageAccountExists(_)), "{err:?}");
    assert!(!f.path("b").exists(), "a refused add touches no storage");
    let err = drive
        .edit_storage_account("other", StorageAccountEdit::default().rename("disk"))
        .unwrap_err();
    assert!(matches!(err, Error::StorageAccountExists(_)), "{err:?}");
    let err = drive
        .remove_storage_account("nope", Removal::Drain)
        .unwrap_err();
    assert!(matches!(err, Error::UnknownStorageAccount(_)), "{err:?}");
    let err = drive
        .edit_storage_account("nope", StorageAccountEdit::default())
        .unwrap_err();
    assert!(matches!(err, Error::UnknownStorageAccount(_)), "{err:?}");
}

#[test]
fn the_same_storage_cannot_be_added_twice() {
    let f = Fixture::new();
    let mut drive = new_drive(&f.path("home"));
    drive
        .add_storage_account(local("disk", &f.path("a")), Takeover::Refuse)
        .unwrap();

    for takeover in [Takeover::Refuse, Takeover::Allow] {
        let err = drive
            .add_storage_account(local("again", &f.path("a")), takeover)
            .unwrap_err();
        assert!(
            matches!(err, Error::StorageAccountAlreadyAdded { .. }),
            "{err:?}"
        );
    }
    assert_eq!(drive.storage_accounts().unwrap().len(), 1);
}

#[test]
fn editing_changes_settings_and_survives_reopening() {
    let f = Fixture::new();
    let home = f.path("home");
    let mut drive = new_drive(&home);
    drive
        .add_storage_account(
            local("disk", &f.path("a")).capacity_cap(10),
            Takeover::Refuse,
        )
        .unwrap();

    drive
        .edit_storage_account(
            "disk",
            StorageAccountEdit::default()
                .rename("renamed")
                .capacity_cap(None)
                .reserve(42),
        )
        .unwrap();

    let a = &reopen(&home).storage_accounts().unwrap()[0];
    assert_eq!(a.name, "renamed");
    assert_eq!(a.capacity_cap, None);
    assert!(a.room.is_some(), "no cap: bounded by the disk alone");
    assert_eq!(a.reserve, 42);
}

#[test]
fn a_moved_local_directory_can_be_followed_but_not_swapped_for_another_account() {
    let f = Fixture::new();
    let home = f.path("home");
    let mut drive = new_drive(&home);
    drive
        .add_storage_account(local("disk", &f.path("a")), Takeover::Refuse)
        .unwrap();
    drive
        .add_storage_account(local("other", &f.path("b")), Takeover::Refuse)
        .unwrap();
    drive.put("/file", &b"data"[..]).unwrap();
    std::fs::rename(f.path("a"), f.path("moved")).unwrap();

    let swap = StorageAccountEdit::default().login(Login::LocalDir { path: f.path("b") });
    let err = drive.edit_storage_account("disk", swap).unwrap_err();
    assert!(matches!(err, Error::NotThisStorageAccount(_)), "{err:?}");
    let follow = StorageAccountEdit::default().login(Login::LocalDir {
        path: f.path("moved"),
    });
    drive.edit_storage_account("disk", follow).unwrap();

    assert_eq!(get(&reopen(&home), "/file"), b"data");
}

#[test]
fn removing_the_only_account_is_refused_while_it_holds_replicas() {
    let f = Fixture::new();
    let mut drive = new_drive(&f.path("home"));
    drive
        .add_storage_account(local("disk", &f.path("a")), Takeover::Refuse)
        .unwrap();
    drive.put("/file", &b"data"[..]).unwrap();

    let err = drive
        .remove_storage_account("disk", Removal::Drain)
        .unwrap_err();
    assert!(
        matches!(&err, Error::NoRoomToDrain { chunks: 1, .. }),
        "{err:?}"
    );
    assert!(err.to_string().contains("disk"), "{err}");

    drive.rm("/file").unwrap();
    drive
        .remove_storage_account("disk", Removal::Drain)
        .unwrap();
    assert_eq!(drive.storage_accounts().unwrap().len(), 0);
    assert!(
        files_under(&f.path("a")).is_empty(),
        "blobs and Owner Marker are gone"
    );
    // Nobody owns it now, so another Instance may add it without a takeover.
    new_drive(&f.path("home2"))
        .add_storage_account(local("disk", &f.path("a")), Takeover::Refuse)
        .unwrap();
}

#[test]
fn a_second_instance_is_refused_unless_it_takes_the_account_over() {
    let f = Fixture::new();
    let (home1, home2, shared) = (f.path("home1"), f.path("home2"), f.path("shared"));
    let mut first = new_drive(&home1);
    first
        .add_storage_account(local("disk", &shared), Takeover::Refuse)
        .unwrap();
    first.put("/old", &b"old"[..]).unwrap();
    first.put("/doomed", &b"doomed"[..]).unwrap();

    let mut second = new_drive(&home2);
    let err = second
        .add_storage_account(local("disk", &shared), Takeover::Refuse)
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::OwnedByAnotherInstance {
                holds_another_drive: true,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(second.storage_accounts().unwrap().len(), 0);
    first.put("/still-mine", &b"yes"[..]).unwrap();

    second
        .add_storage_account(local("disk", &shared), Takeover::Allow)
        .unwrap();
    second.put("/new", &b"new"[..]).unwrap();

    // The first Instance no longer writes to it, even without reopening...
    let blobs_before = files_under(&shared).len();
    let err = first.put("/more", &b"more"[..]).unwrap_err();
    assert!(matches!(err, Error::NoRoom { .. }), "{err:?}");
    first.rm("/doomed").unwrap();
    assert_eq!(
        files_under(&shared).len(),
        blobs_before,
        "no blob deleted from a Taken Over account"
    );
    // ...but its Replicas still count and stay readable.
    let first = reopen(&home1);
    let disk = &first.storage_accounts().unwrap()[0];
    assert_eq!(disk.state, StorageAccountState::TakenOver);
    assert_eq!(disk.replicas, 2);
    assert_eq!(get(&first, "/old"), b"old");
    assert_eq!(get(&reopen(&home2), "/new"), b"new");
}

#[test]
fn a_taken_over_account_can_be_removed_once_empty_without_touching_its_new_owner() {
    let f = Fixture::new();
    let shared = f.path("shared");
    let mut first = new_drive(&f.path("home1"));
    first
        .add_storage_account(local("disk", &shared), Takeover::Refuse)
        .unwrap();
    let mut second = new_drive(&f.path("home2"));
    second
        .add_storage_account(local("disk", &shared), Takeover::Allow)
        .unwrap();
    second.put("/new", &b"new"[..]).unwrap();

    first
        .remove_storage_account("disk", Removal::Drain)
        .unwrap();

    let second = reopen(&f.path("home2"));
    assert_eq!(
        second.storage_accounts().unwrap()[0].state,
        StorageAccountState::Available
    );
    assert_eq!(get(&second, "/new"), b"new");
}

/// Bytes a full Chunk occupies on a Storage Account once encrypted.
const FULL_BLOB: u64 = CHUNK_SIZE as u64 + 41;

#[test]
fn an_account_without_room_for_a_whole_chunk_is_full() {
    let f = Fixture::new();
    let mut drive = new_drive(&f.path("home"));
    drive
        .add_storage_account(
            local("disk", &f.path("a")).capacity_cap(FULL_BLOB + 999),
            Takeover::Refuse,
        )
        .unwrap();
    assert_eq!(
        drive.storage_accounts().unwrap()[0].state,
        StorageAccountState::Available
    );

    drive.put("/a", &[1u8; 1000][..]).unwrap();

    let disk = &drive.storage_accounts().unwrap()[0];
    assert_eq!(disk.room, Some(FULL_BLOB - 42));
    assert_eq!(disk.state, StorageAccountState::Full);
    let err = drive.put("/b", &[1u8; 1][..]).unwrap_err();
    assert!(
        matches!(err, Error::NoRoom { .. }),
        "a Full account takes no new Replicas: {err:?}"
    );
}

#[test]
fn removing_waits_until_leftover_blobs_have_been_deleted() {
    let f = Fixture::new();
    let (home, disk) = (f.path("home"), f.path("a"));
    let mut drive = new_drive(&home);
    drive
        .add_storage_account(local("disk", &disk), Takeover::Refuse)
        .unwrap();
    drive.put("/file", &b"data"[..]).unwrap();
    drop(drive);
    std::fs::rename(&disk, f.path("away")).unwrap();
    let mut drive = reopen(&home);
    drive.rm("/file").unwrap(); // the blob cannot be deleted right now

    let err = drive
        .remove_storage_account("disk", Removal::Drain)
        .unwrap_err();
    assert!(
        matches!(err, Error::StorageAccountHasGarbage { blobs: 1, .. }),
        "{err:?}"
    );

    std::fs::rename(f.path("away"), &disk).unwrap();
    reopen(&home)
        .remove_storage_account("disk", Removal::Drain)
        .unwrap();
    assert_eq!(files_under(&disk), Vec::<PathBuf>::new());
}

/// Yields `len` bytes, running `on_second_chunk` just before the second
/// Chunk's first byte.
struct HookedReader {
    remaining: usize,
    sent: usize,
    on_second_chunk: Option<Box<dyn FnOnce()>>,
}

impl Read for HookedReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.sent == CHUNK_SIZE
            && let Some(hook) = self.on_second_chunk.take()
        {
            hook();
        }
        let n = buf
            .len()
            .min(self.remaining)
            .min(CHUNK_SIZE - self.sent % CHUNK_SIZE);
        buf[..n].fill(9);
        self.remaining -= n;
        self.sent += n;
        Ok(n)
    }
}

#[test]
fn a_takeover_during_a_put_stops_the_put_before_its_next_chunk() {
    let f = Fixture::new();
    let shared = f.path("shared");
    let mut first = new_drive(&f.path("home1"));
    first
        .add_storage_account(local("disk", &shared), Takeover::Refuse)
        .unwrap();
    let home2 = f.path("home2");
    let shared2 = shared.clone();
    let content = HookedReader {
        remaining: 2 * CHUNK_SIZE,
        sent: 0,
        on_second_chunk: Some(Box::new(move || {
            new_drive(&home2)
                .add_storage_account(local("disk", &shared2), Takeover::Allow)
                .unwrap();
        })),
    };

    let err = first.put("/big", content).unwrap_err();

    assert!(matches!(err, Error::NoRoom { .. }), "{err:?}");
    assert_eq!(first.list("/").unwrap().len(), 0);
    assert_eq!(first.storage_accounts().unwrap()[0].replicas, 0);
}

#[test]
fn a_catalog_from_another_schema_version_is_refused_clearly() {
    let f = Fixture::new();
    let home = f.path("home");
    Drive::check_format(&home).unwrap();
    drop(new_drive(&home));
    Drive::check_format(&home).unwrap();
    rusqlite::Connection::open(home.join("catalog.db"))
        .unwrap()
        .execute("UPDATE meta SET value = 1 WHERE key = 'schema_version'", [])
        .unwrap();

    let err = Drive::open(&home, PASSPHRASE).err().unwrap();

    assert!(
        matches!(err, Error::UnsupportedCatalog { found: 1, .. }),
        "{err:?}"
    );
    // As an upgrade asks, before it replaces the binary (ADR 0015).
    let err = Drive::check_format(&home).unwrap_err();
    assert!(
        matches!(err, Error::UnsupportedCatalog { found: 1, .. }),
        "{err:?}"
    );
}

#[test]
fn an_account_owned_elsewhere_without_a_catalog_snapshot_holds_no_other_drive() {
    let f = Fixture::new();
    let (home1, home2, shared) = (f.path("home1"), f.path("home2"), f.path("shared"));
    new_drive(&home1)
        .add_storage_account(local("disk", &shared), Takeover::Refuse)
        .unwrap();
    // Whatever Catalog Snapshot it stored, gone: the Owner Marker alone.
    std::fs::remove_file(shared.join("ze").join("zenkumo-snapshots")).unwrap();

    let err = new_drive(&home2)
        .add_storage_account(local("disk", &shared), Takeover::Refuse)
        .unwrap_err();

    assert!(
        matches!(
            err,
            Error::OwnedByAnotherInstance {
                holds_another_drive: false,
                ..
            }
        ),
        "{err:?}"
    );
}
