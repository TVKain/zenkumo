//! Replication across Storage Accounts: placement, failed Puts, and reading
//! from whichever Replica still works.

use std::fs;

use common::{FULL_BLOB, Fixture, OWNER_MARKER, content, free_space_file};
use zenkumo_core::{
    CHUNK_SIZE, Drive, Error, FakeKind, Login, NewStorageAccount, ReplicationFactor,
    StorageAccountState,
};

mod common;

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
fn chunks_go_where_there_is_the_most_room_so_the_drive_fills_up_evenly() {
    // #116: taken in the order they were added, a and b filled up while c
    // stayed empty, and the drive refused Puts with most of its Room left.
    let mut f = Fixture::new(2);
    for (name, blobs) in [("a", 2), ("b", 2), ("c", 4)] {
        add_capped(&mut f, name, blobs * FULL_BLOB);
    }
    let one_chunk = vec![7u8; CHUNK_SIZE];
    for i in 0..4 {
        f.drive.put(&format!("/f{i}"), &one_chunk[..]).unwrap();
    }

    assert_eq!(
        [f.blobs("a").len(), f.blobs("b").len(), f.blobs("c").len()],
        [2, 2, 4]
    );
    assert!(matches!(
        f.drive.put("/one-too-many", &one_chunk[..]),
        Err(Error::NoRoom { .. })
    ));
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
/// A local-dir account whose Room is `cap`, not the whole disk's free space.
fn add_capped(f: &mut Fixture, name: &str, cap: u64) {
    let login = Login::LocalDir { path: f.dir(name) };
    f.add(NewStorageAccount::new(name, login).capacity_cap(cap));
}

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
    add_capped(&mut f, "b", 10 * FULL_BLOB);
    // The most Room, so the first Chunk goes there.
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
    add_capped(&mut f, "b", 2 * FULL_BLOB);
    // Free space for a whole Chunk, but not once the Reserve is left free.
    f.set_free_space("shared", FULL_BLOB + 1_000);
    assert_eq!(f.state("shared"), StorageAccountState::Full);
    f.drive.put("/f", &content(1)[..]).unwrap();
    assert_eq!(f.blobs("shared").len(), 0);
    assert_eq!(f.blobs("b").len(), 1);

    // The user frees space on their account, more than b has.
    f.set_free_space("shared", 10 * FULL_BLOB + 5_000);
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

#[test]
fn a_chunk_corrupt_on_one_account_and_unreachable_on_the_other_is_reported_corrupt() {
    let mut f = Fixture::new(2);
    replicated_file(&mut f);
    for blob in f.blobs("a") {
        let path = f.dir("a").join(blob);
        let mut bytes = fs::read(&path).unwrap();
        bytes[30] ^= 0xff;
        fs::write(&path, bytes).unwrap();
    }
    fs::rename(f.dir("b"), f.dir("b-away")).unwrap();

    // Corruption says more than an unreachable account: it will not come
    // back by itself.
    let err = f.get("/f").unwrap_err();
    assert!(matches!(err, Error::Integrity { index: 0, .. }), "{err:?}");
}
