//! Replication across Storage Accounts: placement, failed Puts, and reading
//! from whichever Replica still works.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zenkumo_core::{
    CHUNK_SIZE, Drive, Error, FakeKind, InitOptions, KdfCost, Login, NewStorageAccount,
    ReplicationFactor, StorageAccountState,
};

/// Bytes a full Chunk occupies once encrypted.
const FULL_BLOB: u64 = CHUNK_SIZE as u64 + 41;
const OWNER_MARKER: &str = "zenkumo-owner";

struct Fixture {
    tmp: TempDir,
    drive: Drive,
}

impl Fixture {
    fn new(replication_factor: u32) -> Fixture {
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

    fn dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn add(&mut self, account: NewStorageAccount) {
        self.drive
            .add_storage_account(account, zenkumo_core::Takeover::Refuse)
            .unwrap();
    }

    fn add_local(&mut self, name: &str) {
        let login = Login::LocalDir {
            path: self.dir(name),
        };
        self.add(NewStorageAccount::new(name, login));
    }

    fn add_fake(&mut self, name: &str, kind: FakeKind) {
        let login = Login::Fake {
            path: self.dir(name),
            kind,
        };
        self.add(NewStorageAccount::new(name, login));
    }

    /// Paths, relative to the account's folder, of the Chunk blobs it holds.
    fn blobs(&self, name: &str) -> Vec<PathBuf> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else if path.file_name().unwrap() != OWNER_MARKER {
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
    fn set_free_space(&self, name: &str, bytes: u64) {
        fs::write(free_space_file(&self.dir(name)), bytes.to_string()).unwrap();
    }

    fn state(&self, name: &str) -> StorageAccountState {
        let accounts = self.drive.storage_accounts().unwrap();
        accounts.into_iter().find(|a| a.name == name).unwrap().state
    }

    fn get(&self, path: &str) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        self.drive.get(path, &mut out).map(|_| out)
    }
}

/// Content spanning `chunks` Chunks, the last one partial.
fn content(chunks: usize) -> Vec<u8> {
    (0..(chunks - 1) * CHUNK_SIZE + 1000)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect()
}

#[test]
fn with_factor_two_every_chunk_is_on_both_accounts() {
    let mut f = Fixture::new(2);
    f.add_local("a");
    f.add_local("b");
    let data = content(2);
    f.drive.put("/f", &data[..]).unwrap();

    let a = f.blobs("a");
    assert_eq!(a.len(), 2);
    assert_eq!(a, f.blobs("b"));
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn placement_prefers_a_different_provider_over_a_second_account_on_the_same_one() {
    let mut f = Fixture::new(2);
    f.add_fake("alpha-1", FakeKind::Alpha);
    f.add_fake("alpha-2", FakeKind::Alpha);
    f.add_fake("beta", FakeKind::Beta);
    f.drive.put("/f", &content(2)[..]).unwrap();

    assert_eq!(f.blobs("alpha-1").len(), 2);
    assert_eq!(f.blobs("beta"), f.blobs("alpha-1"));
    assert_eq!(f.blobs("alpha-2").len(), 0);
}

#[test]
fn replicas_share_a_provider_when_no_other_provider_has_room() {
    let mut f = Fixture::new(2);
    f.add_fake("alpha-1", FakeKind::Alpha);
    f.add_fake("alpha-2", FakeKind::Alpha);
    let full_beta = Login::Fake {
        path: f.dir("beta"),
        kind: FakeKind::Beta,
    };
    f.add(NewStorageAccount::new("beta", full_beta).capacity_cap(FULL_BLOB - 1));
    f.drive.put("/f", &content(2)[..]).unwrap();

    assert_eq!(f.blobs("alpha-1").len(), 2);
    assert_eq!(f.blobs("alpha-2"), f.blobs("alpha-1"));
    assert_eq!(f.blobs("beta").len(), 0);
}

#[test]
fn a_put_fails_cleanly_when_the_replication_factor_cannot_be_met() {
    let mut f = Fixture::new(3);
    f.add_local("a");
    f.add_local("b");
    let err = f.drive.put("/f", &content(1)[..]).unwrap_err();
    assert!(
        matches!(
            err,
            Error::NoRoom {
                needed: 3,
                found: 2
            }
        ),
        "{err:?}"
    );
    assert!(matches!(f.get("/f"), Err(Error::NotFound(_))));
    assert_eq!(f.blobs("a").len() + f.blobs("b").len(), 0);
}

#[test]
fn a_put_that_runs_out_of_room_part_way_leaves_no_file_and_no_chunks() {
    let mut f = Fixture::new(2);
    f.add_local("a");
    // Room for /old's small Chunk plus one full Chunk, but not a second.
    let small_blob = 1000 + 41;
    let b = Login::LocalDir { path: f.dir("b") };
    f.add(NewStorageAccount::new("b", b).capacity_cap(small_blob + FULL_BLOB + 1000));
    f.drive.put("/old", &content(1)[..]).unwrap();

    let err = f.drive.put("/f", &content(2)[..]).unwrap_err();
    assert!(
        matches!(
            err,
            Error::NoRoom {
                needed: 2,
                found: 1
            }
        ),
        "{err:?}"
    );
    assert!(matches!(f.get("/f"), Err(Error::NotFound(_))));
    // Only /old's single Chunk is left, on both accounts.
    assert_eq!(f.blobs("a").len(), 1);
    assert_eq!(f.blobs("b"), f.blobs("a"));
}

/// Two accounts with the same 2-Chunk file on both; returns its content.
fn replicated_file(f: &mut Fixture) -> Vec<u8> {
    f.add_local("a");
    f.add_local("b");
    let data = content(2);
    f.drive.put("/f", &data[..]).unwrap();
    data
}

#[test]
fn get_reads_another_replica_when_one_is_deleted() {
    let mut f = Fixture::new(2);
    let data = replicated_file(&mut f);
    for blob in f.blobs("a") {
        fs::remove_file(f.dir("a").join(blob)).unwrap();
    }
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn get_reads_another_replica_when_one_is_corrupted() {
    let mut f = Fixture::new(2);
    let data = replicated_file(&mut f);
    for blob in f.blobs("a") {
        let path = f.dir("a").join(blob);
        let mut bytes = fs::read(&path).unwrap();
        bytes[30] ^= 0xff;
        fs::write(&path, bytes).unwrap();
    }
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn changing_the_replication_factor_applies_to_new_puts_only() {
    let mut f = Fixture::new(2);
    replicated_file(&mut f);
    f.drive
        .set_replication_factor(ReplicationFactor::new(1).unwrap())
        .unwrap();

    let mut drive = Drive::open(&f.tmp.path().join("home"), "correct horse").unwrap();
    assert_eq!(drive.replication_factor().unwrap().get(), 1);
    drive.put("/g", &content(1)[..]).unwrap();
    // /f keeps its 2 Chunks on both accounts; /g's one Chunk is on one.
    assert_eq!(f.blobs("a").len() + f.blobs("b").len(), 2 + 2 + 1);
}

#[cfg(unix)]
#[test]
fn a_failed_upload_moves_the_replica_to_another_account() {
    use std::os::unix::fs::PermissionsExt;
    let mut f = Fixture::new(2);
    f.add_local("a");
    f.add_local("broken");
    f.add_local("c");
    f.add_local("spare");
    // The Owner Marker stays readable, but nothing new can be written.
    fs::set_permissions(f.dir("broken"), fs::Permissions::from_mode(0o555)).unwrap();
    let data = content(2);
    f.drive.put("/f", &data[..]).unwrap();

    fs::set_permissions(f.dir("broken"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(f.blobs("broken").len(), 0);
    assert_eq!(f.blobs("a").len(), 2);
    assert_eq!(f.blobs("c"), f.blobs("a"));
    // Exactly one replacement per failed upload, not a whole new set.
    assert_eq!(f.blobs("spare").len(), 0);
    assert_eq!(f.get("/f").unwrap(), data);
}

/// Where a fake Provider account's reported free space is kept.
fn free_space_file(dir: &Path) -> PathBuf {
    let mut name = dir.as_os_str().to_owned();
    name.push(".free-space");
    PathBuf::from(name)
}

/// Content of two Chunks that runs `hook` once the first has been read,
/// i.e. after the Put has chosen where its Chunks go.
struct HookedReader {
    data: Vec<u8>,
    sent: usize,
    hook: Option<Box<dyn FnOnce()>>,
}

impl std::io::Read for HookedReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.sent == CHUNK_SIZE
            && let Some(hook) = self.hook.take()
        {
            hook();
        }
        let end = self
            .data
            .len()
            .min(self.sent + buf.len())
            .min((self.sent / CHUNK_SIZE + 1) * CHUNK_SIZE);
        let n = end - self.sent;
        buf[..n].copy_from_slice(&self.data[self.sent..end]);
        self.sent = end;
        Ok(n)
    }
}

#[test]
fn free_space_that_shrinks_after_placement_sends_the_chunk_elsewhere() {
    let mut f = Fixture::new(1);
    f.add_fake("shrinking", FakeKind::Alpha);
    f.add_local("b");
    f.set_free_space("shrinking", 100 * FULL_BLOB);
    let data = content(2);
    let free_space = free_space_file(&f.dir("shrinking"));
    let reader = HookedReader {
        data: data.clone(),
        sent: 0,
        // Someone else fills the account while the Put is running.
        hook: Some(Box::new(move || fs::write(free_space, "10").unwrap())),
    };
    f.drive.put("/f", reader).unwrap();

    assert_eq!(f.blobs("shrinking").len(), 1);
    assert_eq!(f.blobs("b").len(), 1);
    assert_eq!(f.get("/f").unwrap(), data);
}

#[test]
fn the_reserve_keeps_an_account_full_until_room_frees_up() {
    let mut f = Fixture::new(1);
    let login = Login::Fake {
        path: f.dir("shared"),
        kind: FakeKind::Alpha,
    };
    f.add(NewStorageAccount::new("shared", login).reserve(5_000));
    f.add_local("b");
    // Free space for a whole Chunk, but not once the Reserve is left free.
    f.set_free_space("shared", FULL_BLOB + 1_000);
    assert_eq!(f.state("shared"), StorageAccountState::Full);
    f.drive.put("/f", &content(1)[..]).unwrap();
    assert_eq!(f.blobs("shared").len(), 0);
    assert_eq!(f.blobs("b").len(), 1);

    // The user frees space on their account.
    f.set_free_space("shared", FULL_BLOB + 5_000);
    assert_eq!(f.state("shared"), StorageAccountState::Available);
    f.drive.put("/g", &content(1)[..]).unwrap();
    assert_eq!(f.blobs("shared").len(), 1);

    // Full again: its Replica still reads.
    f.set_free_space("shared", 0);
    assert_eq!(f.state("shared"), StorageAccountState::Full);
    assert_eq!(f.get("/g").unwrap(), content(1));
}

#[test]
fn a_put_reports_why_free_space_could_not_be_read() {
    let mut f = Fixture::new(1);
    f.add_fake("broken", FakeKind::Alpha);
    fs::write(free_space_file(&f.dir("broken")), "not a number").unwrap();

    let err = f.drive.put("/f", &content(1)[..]).unwrap_err();
    assert!(matches!(err, Error::Provider(_)), "{err:?}");
    let accounts = f.drive.storage_accounts().unwrap();
    assert_eq!(accounts[0].state, StorageAccountState::Unavailable);
    assert_eq!(accounts[0].room, Some(0), "it takes nothing");
}

#[test]
fn a_taken_over_account_shows_as_taken_over_even_if_its_free_space_cannot_be_read() {
    let mut f = Fixture::new(1);
    f.add_fake("gone", FakeKind::Alpha);
    fs::write(
        f.dir("gone").join("ze").join(OWNER_MARKER),
        "another instance",
    )
    .unwrap();
    fs::write(free_space_file(&f.dir("gone")), "not a number").unwrap();

    assert_eq!(f.state("gone"), StorageAccountState::TakenOver);
}
