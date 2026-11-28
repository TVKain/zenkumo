//! Any Owner Marker reads back without panicking, and only one in the form
//! Zenkumo writes names an Instance.
#![no_main]

use libfuzzer_sys::fuzz_target;
use zenkumo_core::fuzzing;

fuzz_target!(|bytes: &[u8]| {
    if fuzzing::owner_marker(bytes) {
        assert!(String::from_utf8_lossy(bytes).starts_with("zenkumo-owner/v1"));
    }
});
