//! A Put made a Chunk at a time, so an Instance can serve other requests
//! between its Chunks instead of waiting for the whole file (#118).

use common::{FULL_BLOB, Fixture, content};
use zenkumo_core::{CHUNK_SIZE, Error, Login, NewStorageAccount, Removal};

mod common;

fn add_capped(f: &mut Fixture, name: &str, cap: u64) {
    let login = Login::LocalDir { path: f.dir(name) };
    f.add(NewStorageAccount::new(name, login).capacity_cap(cap));
}

#[test]
fn a_put_in_parts_is_stored_whole_though_other_changes_run_between_its_chunks() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    let data = content(2);
    let (first, rest) = data.split_at(CHUNK_SIZE);

    let mut put = f.drive.begin_put("/big").unwrap();
    put = f.drive.put_chunk(put, first).unwrap();
    // A change between Chunks deletes garbage, which the Chunks already
    // uploaded must not be taken for; nor may it list the unfinished file.
    f.drive.put("/other", &b"x"[..]).unwrap();
    f.drive.rm("/other").unwrap();
    assert_eq!(f.drive.list("/").unwrap(), vec![]);
    assert!(
        matches!(f.drive.stat("/big"), Err(Error::NotFound(_))),
        "a Put shows no file until it is finished"
    );
    put = f.drive.put_chunk(put, rest).unwrap();
    f.drive.finish_put(put).unwrap();

    assert_eq!(f.get("/big").unwrap(), data);
    assert_eq!(f.blobs("a").len(), 2);
}

#[test]
fn an_abandoned_put_leaves_no_file_and_deletes_its_chunks() {
    let mut f = Fixture::new(1);
    f.add_local("a");

    let mut put = f.drive.begin_put("/big").unwrap();
    put = f.drive.put_chunk(put, &content(1)).unwrap();
    assert_eq!(f.blobs("a").len(), 1);
    f.drive.abandon_put(put);

    assert!(matches!(f.drive.stat("/big"), Err(Error::NotFound(_))));
    assert_eq!(f.blobs("a").len(), 0);
}

#[test]
fn a_put_dropped_unfinished_has_its_chunks_deleted_when_the_next_put_begins() {
    let mut f = Fixture::new(1);
    f.add_local("a");

    let mut put = f.drive.begin_put("/big").unwrap();
    put = f.drive.put_chunk(put, &content(1)).unwrap();
    drop(put);
    f.drive.put("/other", &b"x"[..]).unwrap();

    assert_eq!(f.blobs("a").len(), 1, "only /other's Chunk is left");
}

#[test]
fn two_puts_in_parts_at_once_keep_within_a_capacity_cap() {
    let mut f = Fixture::new(1);
    add_capped(&mut f, "a", 3 * FULL_BLOB);
    let chunk = vec![7u8; CHUNK_SIZE];

    let mut one = f.drive.begin_put("/one").unwrap();
    let mut two = f.drive.begin_put("/two").unwrap();
    one = f.drive.put_chunk(one, &chunk).unwrap();
    two = f.drive.put_chunk(two, &chunk).unwrap();
    one = f.drive.put_chunk(one, &chunk).unwrap();
    let fourth = f.drive.put_chunk(two, &chunk);

    assert!(
        matches!(fourth, Err(Error::NoRoom { .. })),
        "the Room the other Put is using counts: {fourth:?}"
    );
    f.drive.finish_put(one).unwrap();
    assert_eq!(f.get("/one").unwrap().len(), 2 * CHUNK_SIZE);
}

#[test]
#[should_panic(expected = "after the last")]
fn a_chunk_after_a_short_one_is_a_mistake() {
    let mut f = Fixture::new(1);
    f.add_local("a");

    let mut put = f.drive.begin_put("/f").unwrap();
    put = f.drive.put_chunk(put, b"short").unwrap();
    let _ = f.drive.put_chunk(put, b"more");
}

#[test]
fn a_put_the_instance_never_finished_is_gone_when_the_drive_is_opened_again() {
    let mut f = Fixture::new(1);
    f.add_local("a");

    let mut put = f.drive.begin_put("/big").unwrap();
    put = f.drive.put_chunk(put, &content(1)).unwrap();
    // As if the Instance crashed: nothing gave the Put up.
    std::mem::forget(put);
    f.reopen();
    f.drive.put("/other", &b"x"[..]).unwrap();

    assert!(matches!(f.drive.stat("/big"), Err(Error::NotFound(_))));
    assert_eq!(f.blobs("a").len(), 1, "only /other's Chunk is left");
}

#[test]
fn removing_an_account_mid_put_moves_the_chunks_already_stored() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    let data = content(2);
    let (first, rest) = data.split_at(CHUNK_SIZE);

    let mut put = f.drive.begin_put("/big").unwrap();
    put = f.drive.put_chunk(put, first).unwrap();
    f.add_local("b");
    f.drive.remove_storage_account("a", Removal::Drain).unwrap();
    put = f.drive.put_chunk(put, rest).unwrap();
    f.drive.finish_put(put).unwrap();

    assert_eq!(f.get("/big").unwrap(), data);
    assert_eq!(f.blobs("b").len(), 2);
}

#[test]
fn a_put_lands_in_its_folder_though_the_folder_was_renamed_meanwhile() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.mkdir("/Photos").unwrap();

    let mut put = f.drive.begin_put("/Photos/cat.jpg").unwrap();
    put = f.drive.put_chunk(put, b"meow").unwrap();
    f.drive.mv("/Photos", "/Pictures").unwrap();
    f.drive.finish_put(put).unwrap();

    assert_eq!(f.get("/Pictures/cat.jpg").unwrap(), b"meow");
    assert!(matches!(f.drive.stat("/Photos"), Err(Error::NotFound(_))));
}

#[test]
fn a_put_into_a_folder_deleted_meanwhile_fails_and_leaves_garbage_deleted() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.mkdir("/Photos").unwrap();

    let mut put = f.drive.begin_put("/Photos/cat.jpg").unwrap();
    put = f.drive.put_chunk(put, b"meow").unwrap();
    f.drive.rm("/Photos").unwrap();
    let finished = f.drive.finish_put(put);

    assert!(
        matches!(&finished, Err(Error::FolderDeleted(p)) if p == "/Photos/cat.jpg"),
        "{finished:?}"
    );
    assert!(matches!(f.drive.stat("/Photos"), Err(Error::NotFound(_))));
    assert_eq!(f.blobs("a").len(), 0);
}

#[test]
fn a_chunk_is_uploaded_while_other_changes_are_made() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    f.drive.mkdir("/Photos").unwrap();

    let mut put = f.drive.begin_put("/Photos/cat.jpg").unwrap();
    let upload = f.drive.prepare_chunk(&mut put, 4).unwrap();
    // Made while the Chunk is on its way, without the Drive.
    f.drive.mv("/Photos", "/Pictures").unwrap();
    f.drive.put("/other", &b"x"[..]).unwrap();
    f.drive.rm("/other").unwrap();
    f.drive.record_chunk(&mut put, upload.run(b"meow")).unwrap();
    f.drive.finish_put(put).unwrap();

    assert_eq!(f.get("/Pictures/cat.jpg").unwrap(), b"meow");
    assert_eq!(f.blobs("a").len(), 1);
}

#[test]
fn chunks_uploaded_side_by_side_keep_within_a_capacity_cap() {
    let mut f = Fixture::new(1);
    add_capped(&mut f, "a", FULL_BLOB + FULL_BLOB / 2);
    let chunk = vec![7u8; CHUNK_SIZE];

    let mut put_one = f.drive.begin_put("/one").unwrap();
    let mut put_two = f.drive.begin_put("/two").unwrap();
    let one = f.drive.prepare_chunk(&mut put_one, CHUNK_SIZE).unwrap();
    let two = f.drive.prepare_chunk(&mut put_two, CHUNK_SIZE).unwrap();
    let one = one.run(&chunk);
    let two = two.run(&chunk);

    assert!(f.drive.record_chunk(&mut put_one, one).is_ok());
    assert!(matches!(
        f.drive.record_chunk(&mut put_two, two),
        Err(Error::NoRoom { .. })
    ));
}

#[test]
fn a_file_read_in_parts_is_fetched_without_the_drive() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    let data = content(2);
    f.drive.put("/big", &data[..]).unwrap();

    let file = f.drive.pin("/big").unwrap();
    let second = f.drive.prepare_fetch(&file, 1).unwrap();
    f.drive.rm("/big").unwrap();

    assert_eq!(second.run().unwrap(), &data[CHUNK_SIZE..]);
}

#[test]
fn chunks_of_one_put_recorded_out_of_order_make_the_file_in_order() {
    let mut f = Fixture::new(1);
    f.add_local("a");
    let data = content(3);
    let (first, rest) = data.split_at(CHUNK_SIZE);
    let (second, third) = rest.split_at(CHUNK_SIZE);

    let mut put = f.drive.begin_put("/big").unwrap();
    let one = f.drive.prepare_chunk(&mut put, first.len()).unwrap();
    let two = f.drive.prepare_chunk(&mut put, second.len()).unwrap();
    let three = f.drive.prepare_chunk(&mut put, third.len()).unwrap();
    let (one, two, three) = (one.run(first), two.run(second), three.run(third));
    f.drive.record_chunk(&mut put, three).unwrap();
    f.drive.record_chunk(&mut put, one).unwrap();
    f.drive.record_chunk(&mut put, two).unwrap();
    f.drive.finish_put(put).unwrap();

    assert_eq!(f.get("/big").unwrap(), data);
    assert!(matches!(
        f.drive.stat("/big").unwrap(),
        zenkumo_core::Stat::File { size, .. } if size == data.len() as u64
    ));
}
