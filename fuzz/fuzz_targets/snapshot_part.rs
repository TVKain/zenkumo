//! No bytes but a part sealed under the Master Key open as a Catalog
//! Snapshot part, and none panic.
#![no_main]

use libfuzzer_sys::fuzz_target;
use zenkumo_core::fuzzing;

fuzz_target!(|bytes: &[u8]| {
    let Some((place, sealed)) = bytes.split_at_checked(16) else {
        return;
    };
    let seq = u64::from_le_bytes(place[..8].try_into().unwrap());
    let index = u32::from_le_bytes(place[8..12].try_into().unwrap());
    let parts = u32::from_le_bytes(place[12..].try_into().unwrap());
    assert!(fuzzing::snapshot_part(seq, index, parts, sealed).is_none());
});
