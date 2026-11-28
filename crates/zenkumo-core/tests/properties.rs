//! Properties of putting and getting files (#81): any content reads back
//! the same, whole or in any range, and any change to a stored blob is
//! caught rather than read back.

mod common;

use std::fs;

use common::{Fixture, content};
use proptest::prelude::*;
use zenkumo_core::{CHUNK_SIZE, Error};

/// Lengths around the Chunk boundaries, where off-by-ones would hide.
fn length() -> impl Strategy<Value = usize> {
    prop_oneof![
        0..4096usize,
        (CHUNK_SIZE - 2..=CHUNK_SIZE + 2),
        (2 * CHUNK_SIZE - 1..=2 * CHUNK_SIZE + 1),
        0..3 * CHUNK_SIZE,
    ]
}

/// `len` bytes from `seed`, unlike any other seed's.
fn bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            // xorshift64: cheap, and enough to make every Chunk differ.
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()[0]
        })
        .collect()
}

proptest! {
    // Each case puts up to three Chunks; a few dozen cover the boundaries.
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn any_content_reads_back_the_same(
        len in length(),
        seed: u64,
        range in (0.0..=1.0f64, 0.0..=1.0f64),
    ) {
        let mut f = Fixture::new(1);
        f.add_local("disk");
        let data = bytes(len, seed);
        f.drive.put("/file", &data[..]).unwrap();

        prop_assert!(f.get("/file").unwrap() == data);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
        let (offset, take) = {
            let offset = (range.0 * len as f64) as usize;
            (offset, (range.1 * (len - offset) as f64) as usize)
        };
        let mut part = Vec::new();
        f.drive.get_range("/file", offset as u64, take as u64, &mut part).unwrap();
        prop_assert!(part == data[offset..offset + take]);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn any_change_to_a_blob_fails_the_integrity_check(
        which: prop::sample::Index,
        at: prop::sample::Index,
        change in 0..3u8,
        byte in 1..=255u8,
    ) {
        let mut f = Fixture::new(1);
        f.add_local("disk");
        f.drive.put("/file", &content(2)[..]).unwrap();
        let blobs = f.blobs("disk");
        let blob = f.dir("disk").join(which.get(&blobs));
        let mut stored = fs::read(&blob).unwrap();
        let at = at.index(stored.len());
        match change {
            0 => stored[at] ^= byte,
            1 => stored.truncate(at),
            _ => stored.insert(at, byte),
        }
        fs::write(&blob, stored).unwrap();

        let err = f.get("/file").unwrap_err();
        prop_assert!(matches!(err, Error::Integrity { .. }), "{err:?}");
    }
}
