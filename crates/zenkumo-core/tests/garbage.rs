//! Garbage: blobs no file uses any more, deleted after the change that
//! made them, by a worker of its own when deferred (#267).

use common::{FULL_BLOB, Fixture, content};
use zenkumo_core::{CHUNK_SIZE, Login, NewStorageAccount};

mod common;

/// Puts `n` one-byte files.
fn put_small_files(f: &mut Fixture, n: usize) {
    f.drive.mkdir("/many").unwrap();
    for i in 0..n {
        f.drive.put(&format!("/many/{i}"), &b"x"[..]).unwrap();
    }
}

#[test]
fn a_deleted_files_blobs_wait_for_the_worker_when_garbage_is_deferred() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.defer_garbage();
    f.drive.put("/big", &content(2)[..]).unwrap();

    f.drive.rm("/big").unwrap();
    assert_eq!(f.blobs("a").len(), 2, "rm leaves the blobs to the worker");
    assert_eq!(f.drive.garbage_left().unwrap(), 2);

    let deletion = f.drive.garbage_deletion().unwrap();
    f.drive.record_deleted(deletion.run());
    assert_eq!(f.blobs("a").len(), 0);
    assert_eq!(f.drive.garbage_left().unwrap(), 0);
    assert!(f.drive.garbage_deletion().is_none());
}

#[test]
fn garbage_is_deleted_a_batch_at_a_time() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.defer_garbage();
    put_small_files(&mut f, 70);
    f.drive.rm("/many").unwrap();

    let deletion = f.drive.garbage_deletion().unwrap();
    f.drive.record_deleted(deletion.run());
    assert_eq!(f.drive.garbage_left().unwrap(), 70 - 64);
    let deletion = f.drive.garbage_deletion().unwrap();
    f.drive.record_deleted(deletion.run());
    assert_eq!(f.drive.garbage_left().unwrap(), 0);
    assert_eq!(f.blobs("a").len(), 0);
}

#[test]
fn without_a_worker_a_change_deletes_all_its_garbage_however_much() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    put_small_files(&mut f, 70);

    f.drive.rm("/many").unwrap();
    assert_eq!(f.drive.garbage_left().unwrap(), 0);
    assert_eq!(f.blobs("a").len(), 0);
}

#[test]
fn garbage_counts_against_a_capped_accounts_room_until_deleted() {
    let mut f = Fixture::new(1);
    let login = Login::LocalDir { path: f.dir("a") };
    f.add(NewStorageAccount::new("a", login).capacity_cap(FULL_BLOB + FULL_BLOB / 2));
    f.drive.defer_garbage();
    f.drive.put("/old", &vec![1u8; CHUNK_SIZE][..]).unwrap();
    f.drive.rm("/old").unwrap();

    let used = f.drive.storage_accounts().unwrap()[0].used_bytes;
    assert_eq!(used, FULL_BLOB, "the deleted file's blob still takes room");
    assert!(
        f.drive.put("/new", &vec![2u8; CHUNK_SIZE][..]).is_err(),
        "nothing is placed on room the old blob still takes"
    );

    let deletion = f.drive.garbage_deletion().unwrap();
    f.drive.record_deleted(deletion.run());
    assert_eq!(f.drive.storage_accounts().unwrap()[0].used_bytes, 0);
    f.drive.put("/new", &vec![2u8; CHUNK_SIZE][..]).unwrap();
}

#[test]
fn garbage_left_over_from_before_a_restart_is_still_deleted() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.defer_garbage();
    f.drive.put("/f", &b"x"[..]).unwrap();
    f.drive.rm("/f").unwrap();

    f.reopen();
    f.drive.defer_garbage();
    assert_eq!(f.drive.garbage_left().unwrap(), 1);
    let deletion = f.drive.garbage_deletion().unwrap();
    f.drive.record_deleted(deletion.run());
    assert_eq!(f.blobs("a").len(), 0);
}
