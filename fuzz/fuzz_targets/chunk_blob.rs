//! No blob opens as a Chunk unless sealed for it: neither arbitrary bytes
//! nor a genuine blob with any byte changed, cut or added.
#![no_main]

use libfuzzer_sys::fuzz_target;
use zenkumo_core::fuzzing;

const CHUNK_ID: &str = "chunk";

fuzz_target!(|bytes: &[u8]| {
    assert!(fuzzing::chunk(CHUNK_ID, bytes).is_none());

    // The first two bytes say where to alter a genuine blob of the rest.
    let Some((&[at, how], plain)) = bytes.split_first_chunk::<2>() else {
        return;
    };
    let mut blob = fuzzing::seal_chunk(CHUNK_ID, plain);
    assert_eq!(fuzzing::chunk(CHUNK_ID, &blob).as_deref(), Some(plain));
    let at = usize::from(at) % blob.len();
    match how % 3 {
        0 => blob[at] ^= how | 1,
        1 => blob.truncate(at),
        _ => blob.insert(at, how),
    }
    assert!(fuzzing::chunk(CHUNK_ID, &blob).is_none());
});
