//! Shared fixture for Drive tests: a fresh Virtual Drive in a temporary
//! folder, with local-folder and fake Provider Storage Accounts.
#![allow(dead_code)] // Each test file uses a different part.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zenkumo_core::{
    CHUNK_SIZE, Drive, Error, FakeKind, InitOptions, KdfCost, Login, NewStorageAccount,
    ReplicationFactor, StorageAccountState,
};

/// Bytes a full Chunk occupies once encrypted.
pub const FULL_BLOB: u64 = CHUNK_SIZE as u64 + 41;
pub const OWNER_MARKER: &str = "zenkumo-owner";

pub struct Fixture {
    pub tmp: TempDir,
    pub drive: Drive,
}

impl Fixture {
    pub fn new(replication_factor: u32) -> Fixture {
        let tmp = TempDir::new().unwrap();
        let drive = Drive::init(
            &tmp.path().join("home"),
            &InitOptions {
                passphrase: "correct horse".into(),
                kdf: KdfCost::Testing,
                replication_factor: ReplicationFactor::new(replication_factor).unwrap(),
            },
        )
        .unwrap();
        Fixture { tmp, drive }
    }

    /// Opens the drive afresh, as after a restart.
    pub fn reopen(&mut self) {
        self.drive = Drive::open(&self.tmp.path().join("home"), "correct horse").unwrap();
    }

    pub fn dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    pub fn add(&mut self, account: NewStorageAccount) {
        self.drive
            .add_storage_account(account, zenkumo_core::Takeover::Refuse)
            .unwrap();
    }

    pub fn add_local(&mut self, name: &str) {
        let login = Login::LocalDir {
            path: self.dir(name),
        };
        self.add(NewStorageAccount::new(name, login));
    }

    pub fn add_fake(&mut self, name: &str, kind: FakeKind) {
        let login = Login::Fake {
            path: self.dir(name),
            kind,
        };
        self.add(NewStorageAccount::new(name, login));
    }

    /// Paths, relative to the account's folder, of the Chunk blobs it holds.
    pub fn blobs(&self, name: &str) -> Vec<PathBuf> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else if !is_zenkumo_blob(&path) {
                    out.push(path.strip_prefix(root).unwrap().to_owned());
                }
            }
        }
        let root = self.dir(name);
        let mut out = Vec::new();
        walk(&root, &root, &mut out);
        out.sort();
        out
    }

    /// Sets the free space a fake Provider account reports.
    pub fn set_free_space(&self, name: &str, bytes: u64) {
        fs::write(free_space_file(&self.dir(name)), bytes.to_string()).unwrap();
    }

    pub fn state(&self, name: &str) -> StorageAccountState {
        let accounts = self.drive.storage_accounts().unwrap();
        accounts.into_iter().find(|a| a.name == name).unwrap().state
    }

    pub fn get(&self, path: &str) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        self.drive.get(path, &mut out).map(|_| out)
    }
}

/// Whether a file is Zenkumo's own (the Owner Marker or a Catalog
/// Snapshot) rather than a Chunk's blob.
pub fn is_zenkumo_blob(path: &Path) -> bool {
    file_name_starts_with(path, "zenkumo-")
}

pub fn file_name_starts_with(path: &Path, prefix: &str) -> bool {
    path.file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with(prefix)
}

/// Content spanning `chunks` Chunks, the last one partial.
pub fn content(chunks: usize) -> Vec<u8> {
    (0..(chunks - 1) * CHUNK_SIZE + 1000)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect()
}

/// Where a fake Provider account's reported free space is kept.
pub fn free_space_file(dir: &Path) -> PathBuf {
    let mut name = dir.as_os_str().to_owned();
    name.push(".free-space");
    PathBuf::from(name)
}
