//! Catalog Snapshots (ADR 0003): encrypted copies of the Catalog kept on
//! every Storage Account under well-known names, so recovery can start from
//! any one of them with just the Passphrase.
//!
//! Each account keeps the last three snapshots in rotating slots. A slot
//! holds a plaintext header (the snapshot's sequence number, its part count
//! and the locked Master Key) and the Catalog itself, encrypted under the
//! Master Key in parts of at most [`PART_SIZE`] bytes.

use serde::{Deserialize, Serialize};

use crate::crypto::{LockedMasterKey, MasterKey, SnapshotPart};
use crate::provider::{Provider, ProviderError};

/// How many Catalog Snapshots every Storage Account keeps.
const KEPT: u64 = 3;

/// The most Catalog bytes in one part.
const PART_SIZE: usize = 8 * 1024 * 1024;

const MAGIC: &[u8] = b"zenkumo-snapshot/v1\n";

#[derive(Serialize, Deserialize)]
pub struct Header {
    /// Grows by one with every snapshot; the highest is the newest.
    pub seq: u64,
    parts: u32,
    pub locked_master_key: LockedMasterKey,
}

fn header_blob(slot: u64) -> String {
    format!("zenkumo-snapshot-{slot}")
}

fn part_blob(slot: u64, index: u32) -> String {
    format!("zenkumo-snapshot-{slot}-{index}")
}

/// A Catalog Snapshot encrypted and ready to upload to any number of
/// Storage Accounts.
pub struct Sealed {
    header: Header,
    parts: Vec<Vec<u8>>,
}

pub fn seal(key: &MasterKey, locked: &LockedMasterKey, seq: u64, catalog: &[u8]) -> Sealed {
    seal_in_parts(key, locked, seq, catalog, PART_SIZE)
}

fn seal_in_parts(
    key: &MasterKey,
    locked: &LockedMasterKey,
    seq: u64,
    catalog: &[u8],
    part_size: usize,
) -> Sealed {
    let pieces: Vec<&[u8]> = if catalog.is_empty() {
        vec![catalog]
    } else {
        catalog.chunks(part_size).collect()
    };
    let parts = u32::try_from(pieces.len()).expect("a Catalog of under 32 PiB");
    let sealed_parts = (0..parts)
        .zip(pieces)
        .map(|(index, piece)| key.seal_snapshot_part(SnapshotPart { seq, index, parts }, piece))
        .collect();
    Sealed {
        header: Header {
            seq,
            parts,
            locked_master_key: locked.clone(),
        },
        parts: sealed_parts,
    }
}

impl Header {
    fn encode(&self) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend(serde_json::to_vec(self).expect("a header serialises"));
        bytes
    }
}

impl Sealed {
    /// Stores the snapshot in its slot on `provider`, replacing the oldest
    /// one kept there. Every part is bound to its snapshot's number, so an
    /// interrupted upload leaves a slot that fails to decrypt and is passed
    /// over. The snapshots kept in the other slots are then relocked like
    /// this one (see [`relock_kept`]).
    pub fn upload(&self, provider: &dyn Provider) -> Result<(), ProviderError> {
        let slot = self.header.seq % KEPT;
        let old_parts = read_header(provider, slot)?.parts();
        let mut index = 0;
        for part in &self.parts {
            provider.put_blob(&part_blob(slot, index), part)?;
            index += 1;
        }
        for stale in index..old_parts {
            provider.delete_blob(&part_blob(slot, stale), None)?;
        }
        provider.put_blob(&header_blob(slot), &self.header.encode())?;
        relock_kept(provider, slot, &self.header.locked_master_key)
    }
}

/// Rewrites the header of every snapshot kept outside `slot` to carry
/// `locked`, so after a Passphrase change none of them opens with the old
/// one. Their parts stay as they are: the Master Key is the same.
fn relock_kept(
    provider: &dyn Provider,
    slot: u64,
    locked: &LockedMasterKey,
) -> Result<(), ProviderError> {
    for other in (0..KEPT).filter(|&s| s != slot) {
        if let Slot::Snapshot(mut kept) = read_header(provider, other)?
            && kept.locked_master_key != *locked
        {
            kept.locked_master_key = locked.clone();
            provider.put_blob(&header_blob(other), &kept.encode())?;
        }
    }
    Ok(())
}

/// Deletes every Catalog Snapshot on `provider`.
pub fn remove_all(provider: &dyn Provider) -> Result<(), ProviderError> {
    for slot in 0..KEPT {
        let parts = read_header(provider, slot)?.parts();
        provider.delete_blob(&header_blob(slot), None)?;
        for index in 0..parts {
            provider.delete_blob(&part_blob(slot, index), None)?;
        }
    }
    Ok(())
}

/// The Catalog Snapshots on a Storage Account.
pub struct Found {
    /// Readable headers, newest first.
    pub headers: Vec<Header>,
    /// Slots whose header is there but cannot be read.
    pub unreadable_slots: u64,
}

pub fn find(provider: &dyn Provider) -> Result<Found, ProviderError> {
    let mut found = Found {
        headers: Vec::new(),
        unreadable_slots: 0,
    };
    let mut failure = None;
    for slot in 0..KEPT {
        match read_header(provider, slot) {
            Ok(Slot::Empty) => {}
            Ok(Slot::Unreadable) => found.unreadable_slots += 1,
            Ok(Slot::Snapshot(header)) => found.headers.push(header),
            // A slot that will not download is passed over like a corrupt
            // one, unless no snapshot could be read at all: then why is
            // worth reporting.
            Err(e) => {
                found.unreadable_slots += 1;
                failure.get_or_insert(e);
            }
        }
    }
    if let Some(e) = failure
        && found.headers.is_empty()
    {
        return Err(e);
    }
    found.headers.sort_by_key(|h| std::cmp::Reverse(h.seq));
    Ok(found)
}

/// Downloads and decrypts the snapshot `header` describes; `None` if any
/// part is missing, altered or corrupted.
pub fn download(
    provider: &dyn Provider,
    key: &MasterKey,
    header: &Header,
) -> Result<Option<Vec<u8>>, ProviderError> {
    let slot = header.seq % KEPT;
    let mut catalog = Vec::new();
    for index in 0..header.parts {
        let sealed = match provider.get_blob(&part_blob(slot, index), None) {
            Ok(sealed) => sealed,
            Err(ProviderError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(plain) = key.open_snapshot_part(
            SnapshotPart {
                seq: header.seq,
                index,
                parts: header.parts,
            },
            &sealed,
        ) else {
            return Ok(None);
        };
        catalog.extend(plain);
    }
    Ok(Some(catalog))
}

enum Slot {
    Empty,
    Unreadable,
    Snapshot(Header),
}

impl Slot {
    /// How many parts the slot's snapshot has, for deleting them.
    fn parts(&self) -> u32 {
        match self {
            Slot::Snapshot(h) => h.parts,
            Slot::Empty | Slot::Unreadable => 0,
        }
    }
}

fn read_header(provider: &dyn Provider, slot: u64) -> Result<Slot, ProviderError> {
    let bytes = match provider.get_blob(&header_blob(slot), None) {
        Ok(bytes) => bytes,
        Err(ProviderError::NotFound(_)) => return Ok(Slot::Empty),
        Err(e) => return Err(e),
    };
    Ok(parse_header(&bytes).map_or(Slot::Unreadable, Slot::Snapshot))
}

/// Reads a Catalog Snapshot's header blob; `None` if it is not one.
pub fn parse_header(bytes: &[u8]) -> Option<Header> {
    bytes
        .strip_prefix(MAGIC)
        .and_then(|json| serde_json::from_slice::<Header>(json).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::KdfCost;
    use crate::provider::LocalDirProvider;

    #[test]
    fn a_smaller_snapshot_leaves_no_stale_parts_in_its_slot() {
        let tmp = tempfile::TempDir::new().unwrap();
        let provider = LocalDirProvider::create(tmp.path()).unwrap();
        let (key, locked) = MasterKey::generate("pw", KdfCost::Testing).unwrap();
        let blobs = || std::fs::read_dir(tmp.path().join("ze")).unwrap().count();

        seal_in_parts(&key, &locked, 3, &[7; 40], 10)
            .upload(&provider)
            .unwrap();
        assert_eq!(blobs(), 5, "a header and four parts");
        let smaller = seal_in_parts(&key, &locked, 6, &[8; 15], 10);
        smaller.upload(&provider).unwrap();

        assert_eq!(blobs(), 3, "a header and two parts");
        let found = find(&provider).unwrap();
        let catalog = download(&provider, &key, &found.headers[0]).unwrap();
        assert_eq!(catalog, Some(vec![8; 15]));
    }
}
