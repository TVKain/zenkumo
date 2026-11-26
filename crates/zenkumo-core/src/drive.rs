//! The Virtual Drive: Put, Get, List, Move and Delete over Storage Accounts.

pub mod accounts;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use crate::catalog::{Catalog, NewChunk};
use crate::crypto::{BLOB_OVERHEAD, KdfCost, MasterKey, random_id};
use crate::path::{folder_prefix, normalise};
use crate::provider::ProviderError;
use crate::{Error, Result};
use accounts::{StorageAccount, is_full};

/// Every Chunk holds this many bytes of file content, except a file's last.
pub const CHUNK_SIZE: usize = 8 * 1024 * 1024;

/// Bytes a full Chunk occupies on a Storage Account once encrypted.
const MAX_BLOB_SIZE: u64 = (CHUNK_SIZE + BLOB_OVERHEAD) as u64;

const CATALOG_FILE: &str = "catalog.db";

pub struct InitOptions {
    pub passphrase: String,
    pub kdf: KdfCost,
    /// How many Replicas every Chunk gets; 2 is the usual choice.
    pub replication_factor: u32,
}

/// One entry in a folder listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    File { name: String, size: u64 },
    Folder { name: String },
}

pub struct Drive {
    catalog: Catalog,
    key: MasterKey,
    /// This Zenkumo Instance's identity, as written in Owner Markers.
    instance_id: String,
    accounts: Vec<StorageAccount>,
}

/// A Storage Account Put may place Replicas on, and how much more it may
/// take.
struct PlacementTarget<'a> {
    account: &'a StorageAccount,
    room: Option<u64>,
    /// Set once its Owner Marker no longer names us; never written to again.
    taken_over: bool,
}

/// Picks `factor` distinct Storage Accounts for one Chunk's Replicas, in the
/// order given, preferring Providers this Chunk has no Replica on yet. Each
/// pick's Owner Marker is checked, so a takeover mid-Put stops writes at once.
fn choose_replica_targets(
    targets: &mut [PlacementTarget<'_>],
    factor: u32,
    instance_id: &str,
) -> Result<Vec<usize>> {
    let needed = factor as usize;
    let mut chosen: Vec<usize> = Vec::with_capacity(needed);
    let mut providers: HashSet<&str> = HashSet::new();
    for distinct_providers_only in [true, false] {
        for (i, target) in targets.iter_mut().enumerate() {
            if chosen.len() == needed {
                break;
            }
            let provider = target.account.provider_name();
            if target.taken_over
                || is_full(target.room)
                || chosen.contains(&i)
                || (distinct_providers_only && providers.contains(provider))
            {
                continue;
            }
            if !target.account.is_ours(instance_id) {
                target.taken_over = true;
                continue;
            }
            providers.insert(provider);
            chosen.push(i);
        }
    }
    if chosen.len() < needed {
        return Err(Error::NoRoom {
            needed: factor,
            found: u32::try_from(chosen.len()).unwrap_or(u32::MAX),
        });
    }
    Ok(chosen)
}

impl Drive {
    /// Creates a new, empty Virtual Drive whose Zenkumo Instance lives in
    /// `home`. It has no Storage Accounts until some are added.
    pub fn init(home: &Path, options: &InitOptions) -> Result<Drive> {
        if options.passphrase.is_empty() {
            return Err(Error::EmptyPassphrase);
        }
        let catalog_file = home.join(CATALOG_FILE);
        if catalog_file.exists() {
            return Err(Error::AlreadyInitialised(home.display().to_string()));
        }
        if options.replication_factor == 0 {
            return Err(Error::InvalidReplicationFactor);
        }
        fs::create_dir_all(home)?;
        let (key, locked) = MasterKey::generate(&options.passphrase, options.kdf)?;
        let instance_id = random_id();
        let catalog = Catalog::create(
            &catalog_file,
            &locked,
            &instance_id,
            options.replication_factor,
        )?;
        Ok(Drive {
            catalog,
            key,
            instance_id,
            accounts: Vec::new(),
        })
    }

    /// Opens an existing Virtual Drive; a wrong Passphrase is rejected.
    pub fn open(home: &Path, passphrase: &str) -> Result<Drive> {
        let catalog_file = home.join(CATALOG_FILE);
        if !catalog_file.exists() {
            return Err(Error::NotInitialised(home.display().to_string()));
        }
        let catalog = Catalog::open(&catalog_file)?;
        let key = MasterKey::unlock(passphrase, &catalog.locked_master_key()?)?;
        let accounts = accounts::load(&catalog, &key)?;
        Ok(Drive {
            instance_id: catalog.instance_id()?,
            catalog,
            key,
            accounts,
        })
    }

    /// How many Replicas every Chunk is meant to have.
    pub fn replication_factor(&self) -> Result<u32> {
        self.catalog.replication_factor()
    }

    /// Changes the Replication Factor for new Puts. Existing Chunks keep the
    /// Replicas they have until Repair runs.
    pub fn set_replication_factor(&mut self, factor: u32) -> Result<()> {
        if factor == 0 {
            return Err(Error::InvalidReplicationFactor);
        }
        self.catalog.set_replication_factor(factor)
    }

    /// Stores a whole file at `path`, replacing any file already there.
    pub fn put(&mut self, path: &str, mut content: impl Read) -> Result<()> {
        let path = normalise(path)?;
        self.catalog.check_can_hold_file(&path)?;
        let factor = self.catalog.replication_factor()?;
        let mut targets = self.placement_targets()?;

        let mut stored: Vec<NewChunk> = Vec::new();
        let mut size = 0u64;
        let mut buf = vec![0u8; CHUNK_SIZE];
        let result = (|| -> Result<()> {
            loop {
                let n = read_full(&mut content, &mut buf)?;
                if n == 0 {
                    break;
                }
                let id = random_id();
                let blob = self.key.seal_chunk(&id, &buf[..n]);
                let blob_size = blob.len() as u64;
                let chosen = choose_replica_targets(&mut targets, factor, &self.instance_id)?;
                let mut storage_account_ids = Vec::with_capacity(chosen.len());
                for i in chosen {
                    let target = &mut targets[i];
                    self.catalog.expect_blob(&id, target.account.id)?;
                    target.account.provider()?.put_blob(&id, &blob)?;
                    if let Some(room) = &mut target.room {
                        *room -= blob_size;
                    }
                    storage_account_ids.push(target.account.id);
                }
                stored.push(NewChunk {
                    id,
                    storage_account_ids,
                    stored_size: blob_size,
                });
                size += n as u64;
                if n < CHUNK_SIZE {
                    break;
                }
            }
            Ok(())
        })();
        drop(targets);
        let result = result.and_then(|()| self.catalog.put_file(&path, size, &stored));
        // On failure the uploaded Chunks are still garbage, so this also
        // cleans them up.
        self.collect_garbage();
        result
    }

    /// Streams the file at `path` into `out`, one Chunk at a time, checking
    /// each Chunk's integrity. Returns the number of bytes written.
    pub fn get(&self, path: &str, mut out: impl Write) -> Result<u64> {
        let path = normalise(path)?;
        let Some(file) = self.catalog.file(&path)? else {
            return Err(if self.catalog.is_folder(&path)? {
                Error::IsAFolder(path)
            } else {
                Error::NotFound(path)
            });
        };
        let mut written = 0u64;
        for (index, (chunk_id, holders)) in file.chunks.iter().enumerate() {
            let index = index as u64;
            let plain = self
                .read_chunk(chunk_id, holders)
                .map_err(|failure| match failure {
                    ChunkFailure::Corrupt => Error::Integrity {
                        path: path.clone(),
                        index,
                    },
                    ChunkFailure::Unavailable(source) => Error::ChunkUnavailable {
                        path: path.clone(),
                        index,
                        source,
                    },
                })?;
            out.write_all(&plain)?;
            written += plain.len() as u64;
        }
        if written != file.size {
            return Err(Error::Integrity {
                path,
                index: file.chunks.len() as u64,
            });
        }
        out.flush()?;
        Ok(written)
    }

    /// Lists the files and folders directly inside `folder`.
    pub fn list(&self, folder: &str) -> Result<Vec<Entry>> {
        let folder = normalise(folder)?;
        if let Some(file) = self.catalog.file(&folder)? {
            let name = folder.rsplit('/').next().unwrap_or_default().to_owned();
            return Ok(vec![Entry::File {
                name,
                size: file.size,
            }]);
        }
        let prefix = folder_prefix(&folder);
        let files = self.catalog.files_under(&prefix)?;
        if files.is_empty() && folder != "/" {
            return Err(Error::NotFound(folder));
        }
        let mut entries = BTreeMap::new();
        for (path, size) in files {
            let rest = &path[prefix.len()..];
            let entry = match rest.split_once('/') {
                Some((dir, _)) => Entry::Folder {
                    name: dir.to_owned(),
                },
                None => Entry::File {
                    name: rest.to_owned(),
                    size,
                },
            };
            let name = match &entry {
                Entry::File { name, .. } | Entry::Folder { name } => name.clone(),
            };
            entries.insert(name, entry);
        }
        Ok(entries.into_values().collect())
    }

    /// Moves a file or folder. The destination must not exist.
    pub fn mv(&mut self, from: &str, to: &str) -> Result<()> {
        self.catalog.rename(&normalise(from)?, &normalise(to)?)
    }

    /// Deletes a file, or a folder and everything in it.
    pub fn rm(&mut self, path: &str) -> Result<()> {
        let path = normalise(path)?;
        if path == "/" {
            return Err(Error::InvalidPath(path));
        }
        self.catalog.remove(&path)?;
        self.collect_garbage();
        Ok(())
    }

    /// Every Storage Account with the Room it has left. Ownership is
    /// checked as each Chunk is placed.
    fn placement_targets(&self) -> Result<Vec<PlacementTarget<'_>>> {
        self.accounts
            .iter()
            .map(|account| {
                let used = self.catalog.storage_account_usage(account.id)?.bytes;
                Ok(PlacementTarget {
                    account,
                    room: account.room(used),
                    taken_over: false,
                })
            })
            .collect()
    }

    /// Reads a Chunk from the first Replica that can be fetched and passes
    /// its integrity check. Taken Over accounts are still read from: their
    /// Replicas still count.
    fn read_chunk(&self, chunk_id: &str, holders: &[i64]) -> Result<Vec<u8>, ChunkFailure> {
        let mut failure = None;
        for account in holders.iter().filter_map(|id| self.storage_account(*id)) {
            match account.provider().and_then(|p| p.get_blob(chunk_id)) {
                Ok(blob) => match self.key.open_chunk(chunk_id, &blob) {
                    Some(plain) => return Ok(plain),
                    None => failure = Some(ChunkFailure::Corrupt),
                },
                // A corrupt Replica says more about the Chunk than a missing one.
                Err(e) if !matches!(failure, Some(ChunkFailure::Corrupt)) => {
                    failure = Some(ChunkFailure::Unavailable(e));
                }
                Err(_) => {}
            }
        }
        Err(failure.expect("every Chunk has a Replica on a known Storage Account"))
    }

    fn storage_account(&self, id: i64) -> Option<&StorageAccount> {
        self.accounts.iter().find(|a| a.id == id)
    }

    /// Deletes blobs no file refers to any more, only from Storage Accounts
    /// this Instance still owns. Failures are left for the next attempt.
    fn collect_garbage(&self) {
        let Ok(garbage) = self.catalog.garbage() else {
            return;
        };
        let mut owned_by_us = HashMap::new();
        for g in garbage {
            let Some(account) = self.storage_account(g.account_id) else {
                continue;
            };
            let owned = *owned_by_us
                .entry(account.id)
                .or_insert_with(|| account.is_ours(&self.instance_id));
            if owned
                && let Ok(provider) = account.provider()
                && provider.delete_blob(&g.blob_id).is_ok()
            {
                let _ = self.catalog.forget_garbage(&g);
            }
        }
    }
}

/// Why no Replica of a Chunk could be read.
enum ChunkFailure {
    /// At least one Replica was fetched, but none passed its integrity check.
    Corrupt,
    /// No Replica could be fetched; holds the last error.
    Unavailable(ProviderError),
}

/// Reads until `buf` is full or the input ends.
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}
