//! Entry points for the fuzz targets in `fuzz/` (#81): each decodes bytes
//! as they might come back from a Storage Account, which may hold anything.
//! None may panic; bad bytes must be refused. Not part of the API.

use std::sync::OnceLock;

use crate::crypto::{KdfCost, MasterKey, SnapshotPart};
use crate::{owner_marker, snapshot};

/// The Passphrase the fuzzing Master Key is locked with.
pub const PASSPHRASE: &str = "fuzz";

/// One Master Key for every run, so its cost is paid once.
fn key() -> &'static MasterKey {
    static KEY: OnceLock<MasterKey> = OnceLock::new();
    KEY.get_or_init(|| MasterKey::generate(PASSPHRASE, KdfCost::Testing).unwrap().0)
}

/// Reads an Owner Marker; whether it names an Instance.
#[must_use]
pub fn owner_marker(bytes: &[u8]) -> bool {
    matches!(
        owner_marker::parse(bytes),
        owner_marker::Owner::Instance { .. }
    )
}

/// Reads a Catalog Snapshot index and, where their costs are cheap enough
/// to try many times, unlocks the Master Keys it carries. `None` if the
/// index is not one; else whether any Master Key unlocked.
#[must_use]
pub fn snapshot_index(bytes: &[u8]) -> Option<bool> {
    let headers = snapshot::parse_index(bytes)?;
    Some(headers.iter().any(|header| {
        let kdf = header.locked_master_key.kdf;
        // The bounds themselves are tested directly; here, the decoding.
        kdf.memory_kib <= 64
            && kdf.iterations <= 2
            && kdf.parallelism <= 2
            && MasterKey::unlock(PASSPHRASE, &header.locked_master_key).is_ok()
    }))
}

/// Opens bytes as part `index` of `parts` of snapshot `seq`.
#[must_use]
pub fn snapshot_part(seq: u64, index: u32, parts: u32, bytes: &[u8]) -> Option<Vec<u8>> {
    key().open_snapshot_part(SnapshotPart { seq, index, parts }, bytes)
}

/// Opens bytes as the blob of Chunk `chunk_id`.
#[must_use]
pub fn chunk(chunk_id: &str, bytes: &[u8]) -> Option<Vec<u8>> {
    key().open_chunk(chunk_id, bytes)
}

/// Seals `plain` as the blob of Chunk `chunk_id`, for a target that
/// alters a genuine blob.
#[must_use]
pub fn seal_chunk(chunk_id: &str, plain: &[u8]) -> Vec<u8> {
    key().seal_chunk(chunk_id, plain)
}
