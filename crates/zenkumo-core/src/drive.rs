//! The Virtual Drive: Put, Get, List, Move and Delete over Storage Accounts.

pub mod accounts;

use std::collections::{BTreeMap, HashMap};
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
        fs::create_dir_all(home)?;
        let (key, locked) = MasterKey::generate(&options.passphrase, options.kdf)?;
        let instance_id = random_id();
        let catalog = Catalog::create(&catalog_file, &locked, &instance_id)?;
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

    /// Stores a whole file at `path`, replacing any file already there.
    pub fn put(&mut self, path: &str, mut content: impl Read) -> Result<()> {
        let path = normalise(path)?;
        self.catalog.check_can_hold_file(&path)?;
        // Replication Factor is 1 for now: each Chunk goes to the first
        // Storage Account that is ours and not Full.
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
                // The Owner Marker is checked before every Chunk, so a
                // takeover mid-Put stops this Instance writing at once.
                let target = loop {
                    let i = targets
                        .iter()
                        .position(|t| !is_full(t.room))
                        .ok_or(Error::NoRoom)?;
                    if targets[i].account.is_ours(&self.instance_id) {
                        break &mut targets[i];
                    }
                    targets.remove(i);
                };
                self.catalog.expect_blob(&id, target.account.id)?;
                target.account.provider()?.put_blob(&id, &blob)?;
                if let Some(room) = &mut target.room {
                    *room -= blob_size;
                }
                stored.push(NewChunk {
                    id,
                    storage_account_id: target.account.id,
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
            let blob = self
                .fetch(chunk_id, holders)
                .map_err(|source| Error::ChunkUnavailable {
                    path: path.clone(),
                    index,
                    source,
                })?;
            let plain = self
                .key
                .open_chunk(chunk_id, &blob)
                .ok_or_else(|| Error::Integrity {
                    path: path.clone(),
                    index,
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
                })
            })
            .collect()
    }

    /// Reads a Chunk's blob from the first Replica that can be read. Taken
    /// Over accounts are still read from: their Replicas still count.
    fn fetch(&self, chunk_id: &str, holders: &[i64]) -> Result<Vec<u8>, ProviderError> {
        let mut last_error = None;
        for account in holders.iter().filter_map(|id| self.storage_account(*id)) {
            match account.provider().and_then(|p| p.get_blob(chunk_id)) {
                Ok(blob) => return Ok(blob),
                Err(e) => last_error = Some(e),
            }
        }
        Err(last_error.expect("every Chunk has a Replica on a known Storage Account"))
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
