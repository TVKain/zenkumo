//! Purging a Storage Account taken over (#265).

use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zenkumo_core::{
    Drive, InitOptions, KdfCost, Login, NewStorageAccount, ReplicationFactor, Takeover,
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
    out.sort();
    out
}

fn is_chunk(path: &Path) -> bool {
    let name = path.file_name().unwrap().to_str().unwrap();
    name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Runs every pending Purge to its end, as the Instance's upkeep does.
fn purge(drive: &mut Drive) -> u64 {
    let mut deleted = 0;
    while let Some(mut purge) = drive.begin_purge().unwrap() {
        while drive.purge_step(&mut purge).unwrap() {}
        deleted += drive.finish_purge(purge).deleted;
    }
    deleted
}

struct Account {
    _tmp: TempDir,
    home: PathBuf,
    shared: PathBuf,
    /// The first drive's Chunks on the shared account.
    old_chunks: Vec<PathBuf>,
}

/// A folder account a first drive stored three files on, then lost.
fn shared_account() -> Account {
    let tmp = TempDir::new().unwrap();
    let shared = tmp.path().join("shared");
    let mut first = new_drive(&tmp.path().join("home1"));
    first
        .add_storage_account(local("disk", &shared), Takeover::Refuse)
        .unwrap();
    for name in ["/a", "/b", "/c"] {
        first.put(name, name.as_bytes()).unwrap();
    }
    first.snapshot().unwrap();
    drop(first);
    // Something on the account Zenkumo did not write.
    std::fs::write(shared.join("notes.txt"), b"mine").unwrap();
    let old_chunks = files_under(&shared)
        .into_iter()
        .filter(|p| is_chunk(p))
        .collect();
    Account {
        home: tmp.path().join("home2"),
        _tmp: tmp,
        shared,
        old_chunks,
    }
}

#[test]
fn a_purge_deletes_what_the_other_drive_left_and_keeps_our_own() {
    let s = shared_account();
    assert_eq!(s.old_chunks.len(), 3);
    let mut drive = new_drive(&s.home);
    drive
        .add_storage_account(local("disk", &s.shared), Takeover::Purge)
        .unwrap();
    assert!(drive.purge_pending().unwrap());
    drive.put("/mine", &b"mine"[..]).unwrap();
    drive.snapshot().unwrap();

    let deleted = purge(&mut drive);

    assert!(deleted >= 3, "{deleted} deleted");
    for old in &s.old_chunks {
        assert!(!old.exists(), "{} left", old.display());
    }
    assert!(
        s.shared.join("notes.txt").exists(),
        "a file Zenkumo did not write stays"
    );
    assert_eq!(get(&drive, "/mine"), b"mine");
    assert!(!drive.purge_pending().unwrap());
    // Our own Catalog Snapshot is still whole: a restore would find it.
    let left: Vec<_> = files_under(&s.shared)
        .into_iter()
        .filter(|p| is_chunk(p))
        .collect();
    assert_eq!(left.len(), 1, "only our own Chunk: {left:?}");
    assert!(
        files_under(&s.shared).iter().any(|p| p
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("zenkumo-snapshot")),
        "our Catalog Snapshot stays"
    );
}

#[test]
fn taking_over_without_a_purge_leaves_everything() {
    let s = shared_account();
    let mut drive = new_drive(&s.home);
    drive
        .add_storage_account(local("disk", &s.shared), Takeover::Allow)
        .unwrap();
    assert!(!drive.purge_pending().unwrap());
    assert_eq!(purge(&mut drive), 0);
    for old in &s.old_chunks {
        assert!(old.exists());
    }
}

#[test]
fn a_purge_carries_on_after_a_restart() {
    let s = shared_account();
    let mut drive = new_drive(&s.home);
    drive
        .add_storage_account(local("disk", &s.shared), Takeover::Purge)
        .unwrap();
    // One step lists the account; its Chunks are not deleted yet.
    let mut purge_now = drive.begin_purge().unwrap().unwrap();
    assert!(drive.purge_step(&mut purge_now).unwrap());
    drop(purge_now);
    drop(drive);

    let mut drive = Drive::open(&s.home, PASSPHRASE).unwrap();
    assert!(drive.purge_pending().unwrap());
    purge(&mut drive);
    for old in &s.old_chunks {
        assert!(!old.exists(), "{} left", old.display());
    }
    assert!(!drive.purge_pending().unwrap());
}

#[test]
fn a_purge_ends_once_the_account_is_removed() {
    let s = shared_account();
    let mut drive = new_drive(&s.home);
    drive
        .add_storage_account(local("disk", &s.shared), Takeover::Purge)
        .unwrap();
    drive
        .remove_storage_account("disk", zenkumo_core::Removal::Drain)
        .unwrap();
    assert!(!drive.purge_pending().unwrap());
    assert_eq!(purge(&mut drive), 0);
}
