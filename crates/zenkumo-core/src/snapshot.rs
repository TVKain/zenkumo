//! Catalog Snapshots (ADR 0003): encrypted copies of the Catalog kept on
//! every Storage Account, so recovery can start from any one of them with
//! just the Passphrase.
//!
//! Each account keeps the last three snapshots. A snapshot is the Catalog,
//! encrypted under the Master Key in parts of at most [`PART_SIZE`] bytes,
//! each an ordinary blob. One small plaintext index under a well-known name
//! lists the kept snapshots: each one's sequence number, the locked Master
//! Key and where its parts are. A snapshot's parts go up first and the index
//! is rewritten last, so a snapshot cut off on its way up is never listed.

use serde::{Deserialize, Serialize};

use crate::crypto::{LockedMasterKey, MasterKey, SnapshotPart};
use crate::provider::{Locator, Provider, ProviderError, SNAPSHOT_INDEX};

/// How many Catalog Snapshots every Storage Account keeps.
const KEPT: usize = 3;

/// The most Catalog bytes in one part.
const PART_SIZE: usize = 8 * 1024 * 1024;

const MAGIC: &[u8] = b"zenkumo-snapshots/v1\n";

/// One kept snapshot, as the index lists it.
#[derive(Serialize, Deserialize, Clone)]
pub struct Header {
    /// Grows by one with every snapshot; the highest is the newest.
    pub seq: u64,
    pub locked_master_key: LockedMasterKey,
    parts: Vec<PartAt>,
}

/// Where one part of a snapshot is.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
struct PartAt {
    id: String,
    /// The Provider's [`Locator`], if it hands one out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<String>,
}

impl PartAt {
    fn locator(&self) -> Option<Locator> {
        self.at.clone().map(Locator)
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Index {
    /// Newest first.
    snapshots: Vec<Header>,
}

fn part_blob(seq: u64, index: u32) -> String {
    format!("zenkumo-snapshot-{seq}-{index}")
}

/// A Catalog Snapshot encrypted and ready to upload to any number of
/// Storage Accounts.
pub struct Sealed {
    seq: u64,
    locked: LockedMasterKey,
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
        seq,
        locked: locked.clone(),
        parts: sealed_parts,
    }
}

impl Index {
    fn encode(&self) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend(serde_json::to_vec(self).expect("an index serialises"));
        bytes
    }

    fn parts(&self) -> impl Iterator<Item = &PartAt> {
        self.snapshots.iter().flat_map(|s| &s.parts)
    }
}

impl Sealed {
    /// Stores the snapshot on `provider`, in place of the oldest one kept
    /// there. Every part is bound to its snapshot's number, so a part
    /// swapped for another fails to decrypt. The snapshots still kept are
    /// relocked like this one, so after a Passphrase change none of them
    /// opens with the old one; their parts stay as they are, as the Master
    /// Key is the same.
    pub fn upload(&self, provider: &dyn Provider) -> Result<(), ProviderError> {
        let old = match read_index(provider)? {
            Read::Index(index) => index,
            Read::Missing | Read::Unreadable => Index::default(),
        };
        let mut parts = Vec::with_capacity(self.parts.len());
        for (index, part) in (0..).zip(&self.parts) {
            let id = part_blob(self.seq, index);
            match provider.put_blob(&id, part) {
                Ok(at) => parts.push(PartAt {
                    id,
                    at: at.map(|Locator(at)| at),
                }),
                Err(e) => {
                    forget(provider, &parts, &old);
                    return Err(e);
                }
            }
        }
        let mut new = Index {
            snapshots: vec![Header {
                seq: self.seq,
                locked_master_key: self.locked.clone(),
                parts,
            }],
        };
        new.snapshots.extend(
            old.snapshots
                .iter()
                .filter(|s| s.seq < self.seq)
                .take(KEPT - 1)
                .map(|s| Header {
                    locked_master_key: self.locked.clone(),
                    ..s.clone()
                }),
        );
        if let Err(e) = provider.put_blob(SNAPSHOT_INDEX, &new.encode()) {
            forget(provider, &new.snapshots[0].parts, &old);
            return Err(e);
        }
        // The snapshot is stored; a part left behind is only clutter.
        let dropped: Vec<PartAt> = old
            .parts()
            .filter(|p| !new.parts().any(|n| n == *p))
            .cloned()
            .collect();
        forget(provider, &dropped, &new);
        Ok(())
    }
}

/// Deletes `parts`, but none `index` still lists, as a part of the same name
/// overwritten in place is. Failing to is no failure: they are not listed.
fn forget(provider: &dyn Provider, parts: &[PartAt], index: &Index) {
    for part in parts {
        if !index
            .parts()
            .any(|kept| kept.id == part.id && kept.at == part.at)
        {
            let _ = provider.delete_blob(&part.id, part.locator().as_ref());
        }
    }
}

/// Deletes every Catalog Snapshot on `provider`.
pub fn remove_all(provider: &dyn Provider) -> Result<(), ProviderError> {
    if let Read::Index(index) = read_index(provider)? {
        for part in index.parts() {
            provider.delete_blob(&part.id, part.locator().as_ref())?;
        }
    }
    provider.delete_blob(SNAPSHOT_INDEX, None)
}

/// The blobs of the Catalog Snapshots `provider`'s index lists, each with
/// where it is; none if there is no readable index.
pub(crate) fn parts(
    provider: &dyn Provider,
) -> Result<Vec<(String, Option<String>)>, ProviderError> {
    Ok(match read_index(provider)? {
        Read::Index(index) => index
            .parts()
            .map(|p| (p.id.clone(), p.at.clone()))
            .collect(),
        Read::Missing | Read::Unreadable => Vec::new(),
    })
}

/// The Catalog Snapshots on a Storage Account.
pub struct Found {
    /// The kept snapshots, newest first.
    pub headers: Vec<Header>,
    /// Snapshots there may be but that cannot be read: one if the index
    /// cannot.
    pub unreadable: u64,
}

pub fn find(provider: &dyn Provider) -> Result<Found, ProviderError> {
    Ok(match read_index(provider)? {
        Read::Missing => Found {
            headers: Vec::new(),
            unreadable: 0,
        },
        Read::Unreadable => Found {
            headers: Vec::new(),
            unreadable: 1,
        },
        Read::Index(mut index) => {
            index.snapshots.sort_by_key(|h| std::cmp::Reverse(h.seq));
            Found {
                headers: index.snapshots,
                unreadable: 0,
            }
        }
    })
}

/// Downloads and decrypts the snapshot `header` describes; `None` if any
/// part is missing, altered or corrupted.
pub fn download(
    provider: &dyn Provider,
    key: &MasterKey,
    header: &Header,
) -> Result<Option<Vec<u8>>, ProviderError> {
    let Ok(parts) = u32::try_from(header.parts.len()) else {
        return Ok(None);
    };
    let mut catalog = Vec::new();
    for (index, part) in (0..).zip(&header.parts) {
        let sealed = match provider.get_blob(&part.id, part.locator().as_ref()) {
            Ok(sealed) => sealed,
            Err(ProviderError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(plain) = key.open_snapshot_part(
            SnapshotPart {
                seq: header.seq,
                index,
                parts,
            },
            &sealed,
        ) else {
            return Ok(None);
        };
        catalog.extend(plain);
    }
    Ok(Some(catalog))
}

enum Read {
    Missing,
    Unreadable,
    Index(Index),
}

fn read_index(provider: &dyn Provider) -> Result<Read, ProviderError> {
    let bytes = match provider.get_blob(SNAPSHOT_INDEX, None) {
        Ok(bytes) => bytes,
        Err(ProviderError::NotFound(_)) => return Ok(Read::Missing),
        Err(e) => return Err(e),
    };
    Ok(parse_index(&bytes).map_or(Read::Unreadable, |snapshots| {
        Read::Index(Index { snapshots })
    }))
}

/// Reads a Catalog Snapshot index blob: the snapshots it lists; `None` if
/// it is not one.
pub fn parse_index(bytes: &[u8]) -> Option<Vec<Header>> {
    bytes
        .strip_prefix(MAGIC)
        .and_then(|json| serde_json::from_slice::<Index>(json).ok())
        .map(|index| index.snapshots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::KdfCost;
    use crate::provider::LocalDirProvider;

    #[test]
    fn only_the_last_three_snapshots_and_their_parts_are_kept() {
        let tmp = tempfile::TempDir::new().unwrap();
        let provider = LocalDirProvider::create(tmp.path()).unwrap();
        let (key, locked) = MasterKey::generate("pw", KdfCost::Testing).unwrap();
        let blobs = || std::fs::read_dir(tmp.path().join("ze")).unwrap().count();

        seal_in_parts(&key, &locked, 1, &[7; 40], 10)
            .upload(&provider)
            .unwrap();
        assert_eq!(blobs(), 5, "an index and four parts");
        for seq in 2..=4 {
            seal_in_parts(&key, &locked, seq, &[8; 15], 10)
                .upload(&provider)
                .unwrap();
        }

        assert_eq!(blobs(), 7, "an index and two parts each of three");
        let found = find(&provider).unwrap();
        let seqs: Vec<u64> = found.headers.iter().map(|h| h.seq).collect();
        assert_eq!(seqs, [4, 3, 2]);
        let catalog = download(&provider, &key, &found.headers[2]).unwrap();
        assert_eq!(catalog, Some(vec![8; 15]));
    }

    #[test]
    fn a_snapshot_whose_index_will_not_store_leaves_no_parts() {
        let tmp = tempfile::TempDir::new().unwrap();
        let provider = LocalDirProvider::create(tmp.path()).unwrap();
        let (key, locked) = MasterKey::generate("pw", KdfCost::Testing).unwrap();
        seal(&key, &locked, 1, b"first").upload(&provider).unwrap();
        let before = std::fs::read_dir(tmp.path().join("ze")).unwrap().count();
        // A folder where the index goes makes storing it fail.
        let index = tmp.path().join("ze").join(SNAPSHOT_INDEX);
        std::fs::remove_file(&index).unwrap();
        std::fs::create_dir(&index).unwrap();

        seal(&key, &locked, 2, b"second")
            .upload(&provider)
            .unwrap_err();

        let after = std::fs::read_dir(tmp.path().join("ze")).unwrap().count();
        assert_eq!(after, before, "the first part and the index's folder");
    }
}
