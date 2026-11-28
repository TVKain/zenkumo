//! Any Catalog Snapshot header reads back without panicking, and none but
//! one locked under the fuzzing Master Key's Passphrase unlocks.
#![no_main]

use libfuzzer_sys::fuzz_target;
use zenkumo_core::fuzzing;

fuzz_target!(|bytes: &[u8]| {
    let _ = fuzzing::snapshot_header(bytes);
});
